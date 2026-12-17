//! 실행 중인 작업의 실시간 로그 꼬리 수집·정규화·원자적 파일 입출력.
//!
//! 외부 크레이트 없이 표준 라이브러리만으로 동작하며, 다음을 보장한다:
//! - ANSI 이스케이프(CSI/OSC/2바이트 ESC)·`\r` 진행바 덮어쓰기·제어문자 제거
//! - 토큰/비밀 패턴 마스킹(방어 심층)
//! - 메모리 상한(줄 수·줄당 문자 수·미완성 줄 바이트 상한)

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub const DEFAULT_TAIL_LINES: usize = 12;
pub const DEFAULT_MAX_LINE_CHARS: usize = 180;
const MAX_PARTIAL_BYTES: usize = 4096;
const FILE_TAIL_READ_BYTES: u64 = 16 * 1024;
const TAIL_FILE_MAX_BYTES: usize = 8192;

/// ANSI 이스케이프 시퀀스(CSI, OSC, nF/2바이트 ESC)를 UTF-8 문자 경계를 보존하며 제거한다.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    // CSI: ESC [ params/intermediates(0x20..=0x3f) final(0x40..=0x7e)
                    chars.next();
                    while let Some(&c) = chars.peek() {
                        if (' '..='?').contains(&c) {
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if let Some(&c) = chars.peek() {
                        if ('@'..='~').contains(&c) {
                            chars.next();
                        }
                    }
                }
                Some(']') => {
                    // OSC: ESC ] ... (BEL | ESC \)
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    // ECMA-48 nF / 2바이트 ESC: intermediates(0x20..=0x2f)* final(0x30..=0x7e)
                    while let Some(&c) = chars.peek() {
                        if (' '..='/').contains(&c) {
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if let Some(&c) = chars.peek() {
                        if ('0'..='~').contains(&c) {
                            chars.next();
                        }
                    }
                }
                None => break,
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.'
}

/// 로그에 우연히 섞인 토큰·인증키·웹훅 경로를 마스킹한다.
pub fn redact_secrets(input: &str) -> String {
    let mut s = input.to_string();

    // 1. GitHub 토큰 접두사
    for prefix in ["github_pat_", "ghp_", "gho_", "ghu_", "ghs_", "ghr_"] {
        s = redact_after_prefix(&s, prefix, 10, is_token_byte);
    }

    // 2. Discord 웹훅 URL
    for prefix in [
        "https://discord.com/api/webhooks/",
        "https://discordapp.com/api/webhooks/",
    ] {
        s = redact_after_prefix(&s, prefix, 4, |b| !b.is_ascii_whitespace() && b != b'"' && b != b'\'');
    }

    // 3. Authorization Bearer 토큰 (대소문자 무관)
    s = redact_bearer(&s);

    // 4. API 인증키 질의·환경변수(OC=...)
    s = redact_oc(&s);

    s
}

fn redact_after_prefix<F>(input: &str, prefix: &str, min_len: usize, pred: F) -> String
where
    F: Fn(u8) -> bool,
{
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(prefix) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + prefix.len()..];
        let bytes = after.as_bytes();
        let mut n = 0;
        while n < bytes.len() && pred(bytes[n]) {
            n += 1;
        }
        if n >= min_len {
            out.push_str(prefix);
            out.push_str("[REDACTED]");
            rest = &after[n..];
        } else {
            out.push_str(prefix);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn redact_bearer(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut idx = 0usize;
    let mut scan = 0usize;
    while scan + 6 <= bytes.len() {
        if bytes[scan..scan + 6].eq_ignore_ascii_case(b"bearer") {
            let after = scan + 6;
            let mut j = after;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            // `Bearer` 뒤에는 공백류(스페이스·탭·연속 공백)가 하나 이상 있어야 한다.
            if j > after {
                let tok_start = j;
                let mut end = tok_start;
                while end < bytes.len()
                    && !bytes[end].is_ascii_whitespace()
                    && bytes[end] != b'"'
                    && bytes[end] != b'\''
                {
                    end += 1;
                }
                if end - tok_start >= 16 {
                    out.push_str(&input[idx..after]);
                    out.push(' ');
                    out.push_str("[REDACTED]");
                    idx = end;
                    scan = end;
                    continue;
                }
            }
        }
        scan += 1;
    }
    out.push_str(&input[idx..]);
    out
}

fn is_kv_boundary(b: u8) -> bool {
    // 명령줄 `--oc=...` 처럼 하이픈이 앞에 오는 표기도 키의 시작으로 본다.
    matches!(
        b,
        b'?' | b'&' | b' ' | b'\t' | b'"' | b'\'' | b'(' | b';' | b'-'
    )
}

fn is_kv_value_end(b: u8) -> bool {
    b.is_ascii_whitespace() || matches!(b, b'&' | b'"' | b'\'' | b')' | b';')
}

/// 인증키 표기를 마스킹한다. `oc`는 대소문자를 가리지 않고
/// `=`·`:` 구분자, `OC: 값`, `"OC": "값"` 같은 따옴표 형태도 받아들인다.
fn redact_oc(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut idx = 0usize;
    let mut scan = 0usize;
    while scan + 1 < bytes.len() {
        let is_oc = (bytes[scan] == b'o' || bytes[scan] == b'O')
            && (bytes[scan + 1] == b'c' || bytes[scan + 1] == b'C');
        if is_oc && (scan == 0 || is_kv_boundary(bytes[scan - 1])) {
            let mut j = scan + 2;
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                j += 1;
            }
            // JSON 키처럼 닫는 따옴표가 이어지는 형태
            if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                j += 1;
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
            }
            if j < bytes.len() && (bytes[j] == b'=' || bytes[j] == b':') {
                j += 1;
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                if j < bytes.len() {
                    if bytes[j] == b'"' || bytes[j] == b'\'' {
                        let quote = bytes[j];
                        let mut k = j + 1;
                        while k < bytes.len() && bytes[k] != quote {
                            k += 1;
                        }
                        if k > j + 1 {
                            out.push_str(&input[idx..j + 1]);
                            out.push_str("[REDACTED]");
                            if k < bytes.len() {
                                out.push(quote as char);
                                idx = k + 1;
                                scan = idx;
                            } else {
                                // 닫는 따옴표가 없어도 줄 끝까지 마스킹한다.
                                idx = bytes.len();
                                scan = idx;
                            }
                            continue;
                        }
                    } else {
                        let mut k = j;
                        while k < bytes.len() && !is_kv_value_end(bytes[k]) {
                            k += 1;
                        }
                        if k > j {
                            out.push_str(&input[idx..j]);
                            out.push_str("[REDACTED]");
                            idx = k;
                            scan = k;
                            continue;
                        }
                    }
                }
            }
        }
        scan += 1;
    }
    out.push_str(&input[idx..]);
    out
}

const GITHUB_TOKEN_PREFIXES: [&str; 6] = [
    "github_pat_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
];
const WEBHOOK_PREFIXES: [&str; 2] = [
    "https://discord.com/api/webhooks/",
    "https://discordapp.com/api/webhooks/",
];

fn is_webhook_value_byte(b: u8) -> bool {
    !b.is_ascii_whitespace() && b != b'"' && b != b'\''
}

/// 강제 방출 경계에 걸쳐 다음 조각으로 이어질 수 있는 비밀 패턴을 찾는다.
/// 반환값은 `(시작, 접두부 끝)`이며, 시작 위치부터 다음 조각으로 넘긴다.
fn find_open_secret(bytes: &[u8]) -> Option<(usize, usize)> {
    let len = bytes.len();
    let mut best: Option<(usize, usize)> = None;
    fn consider(best: &mut Option<(usize, usize)>, start: usize, keep_end: usize) {
        match best {
            Some((s, _)) if *s <= start => {}
            _ => *best = Some((start, keep_end)),
        }
    }
    for i in 0..len {
        // GitHub 토큰 접두사
        for prefix in GITHUB_TOKEN_PREFIXES {
            let pb = prefix.as_bytes();
            if bytes[i..].starts_with(pb) {
                let mut j = i + pb.len();
                while j < len && is_token_byte(bytes[j]) {
                    j += 1;
                }
                if j == len {
                    consider(&mut best, i, i + pb.len());
                }
            }
        }
        // Discord 웹훅 URL
        for prefix in WEBHOOK_PREFIXES {
            let pb = prefix.as_bytes();
            if bytes[i..].starts_with(pb) {
                let mut j = i + pb.len();
                while j < len && is_webhook_value_byte(bytes[j]) {
                    j += 1;
                }
                if j == len {
                    consider(&mut best, i, i + pb.len());
                }
            }
        }
        // Bearer 토큰 (대소문자 무관)
        if i + 6 <= len && bytes[i..i + 6].eq_ignore_ascii_case(b"bearer") {
            let after = i + 6;
            let mut j = after;
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j == len {
                consider(&mut best, i, (after + 1).min(len));
            } else if j > after && bytes[j] != b'"' && bytes[j] != b'\'' {
                let mut k = j;
                while k < len
                    && !bytes[k].is_ascii_whitespace()
                    && bytes[k] != b'"'
                    && bytes[k] != b'\''
                {
                    k += 1;
                }
                if k == len {
                    consider(&mut best, i, (after + 1).min(len));
                }
            }
        }
        // OC 인증키 (대소문자 무관, =/:, 따옴표 키·값)
        let is_o = bytes[i] == b'o' || bytes[i] == b'O';
        let is_oc = is_o && i + 1 < len && (bytes[i + 1] == b'c' || bytes[i + 1] == b'C');
        if is_oc && (i == 0 || is_kv_boundary(bytes[i - 1])) {
            let mut j = i + 2;
            while j < len && matches!(bytes[j], b' ' | b'\t') {
                j += 1;
            }
            if j < len && (bytes[j] == b'"' || bytes[j] == b'\'') {
                j += 1;
                while j < len && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
            }
            if j == len {
                consider(&mut best, i, j);
            } else if bytes[j] == b'=' || bytes[j] == b':' {
                j += 1;
                while j < len && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                if j == len {
                    consider(&mut best, i, j);
                } else if bytes[j] == b'"' || bytes[j] == b'\'' {
                    let quote = bytes[j];
                    let mut k = j + 1;
                    while k < len && bytes[k] != quote {
                        k += 1;
                    }
                    if k == len {
                        consider(&mut best, i, j + 1);
                    }
                } else {
                    let mut k = j;
                    while k < len && !is_kv_value_end(bytes[k]) {
                        k += 1;
                    }
                    if k == len {
                        consider(&mut best, i, j);
                    }
                }
            }
        } else if is_o && i + 1 == len && (i == 0 || is_kv_boundary(bytes[i - 1])) {
            // 버퍼가 'o'/'O'에서 끝나 다음에 'c'가 올 수 있다.
            consider(&mut best, i, len);
        }
    }
    // 마지막이 마커의 부분 접두사인 경우(예: "gh", "Bear")
    for marker in GITHUB_TOKEN_PREFIXES.iter().chain(WEBHOOK_PREFIXES.iter()) {
        let mb = marker.as_bytes();
        let max_l = mb.len().min(len);
        for l in (1..=max_l).rev() {
            if bytes[len - l..] == mb[..l] {
                consider(&mut best, len - l, len);
                break;
            }
        }
    }
    for l in (1..=6.min(len)).rev() {
        if bytes[len - l..].eq_ignore_ascii_case(&b"bearer"[..l]) {
            consider(&mut best, len - l, len);
            break;
        }
    }
    best
}

/// 방출 위치가 ANSI 이스케이프 시퀀스 한가운데에 걸치면 시퀀스 시작으로 물러난다.
fn ansi_safe_split_before(bytes: &[u8], cut: usize) -> usize {
    let mut i = 0;
    while i < cut {
        if bytes[i] != 0x1b {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = i + 1;
        if j >= bytes.len() {
            return start;
        }
        match bytes[j] {
            b'[' => {
                j += 1;
                while j < bytes.len() && (0x20..=0x3f).contains(&bytes[j]) {
                    j += 1;
                }
                if j < bytes.len() && (0x40..=0x7e).contains(&bytes[j]) {
                    j += 1;
                } else {
                    return start;
                }
            }
            b']' => {
                j += 1;
                let mut done = false;
                while j < bytes.len() {
                    if bytes[j] == 0x07 {
                        j += 1;
                        done = true;
                        break;
                    }
                    if bytes[j] == 0x1b
                        && j + 1 < bytes.len()
                        && bytes[j + 1] == b'\\'
                    {
                        j += 2;
                        done = true;
                        break;
                    }
                    j += 1;
                }
                if !done {
                    return start;
                }
            }
            _ => {
                while j < bytes.len() && (0x20..=0x2f).contains(&bytes[j]) {
                    j += 1;
                }
                if j < bytes.len() && (0x30..=0x7e).contains(&bytes[j]) {
                    j += 1;
                } else {
                    return start;
                }
            }
        }
        if j > cut {
            return start;
        }
        i = j;
    }
    cut
}

/// UTF-8 문자가 방출 경계에 걸치지 않도록 분할 위치를 안전한 경계로 되돌린다.
fn utf8_safe_split_before(bytes: &[u8], cut: usize) -> usize {
    let mut c = cut.min(bytes.len());
    if c == 0 {
        return 0;
    }
    if c < bytes.len() {
        while c > 0 && (bytes[c] & 0xC0) == 0x80 {
            c -= 1;
        }
        return c;
    }
    // 끝에서 읽을 때 마지막 문자가 아직 다 오지 않았으면 그 앞으로 물러난다.
    let mut i = c - 1;
    while i > 0 && (bytes[i] & 0xC0) == 0x80 {
        i -= 1;
    }
    let need = match bytes[i] {
        b if b < 0x80 => 1,
        b if b >= 0xF0 => 4,
        b if b >= 0xE0 => 3,
        b if b >= 0xC0 => 2,
        _ => 1,
    };
    if i + need > c {
        c = i;
    }
    c
}

/// 원시 로그 한 줄을 현황판 표시용으로 정규화한다.
/// `\r` 덮어쓰기는 마지막 비어 있지 않은 조각만 남긴다.
pub fn sanitize_log_line(raw: &str, max_chars: usize) -> String {
    let mut chosen = String::new();
    for seg in raw.split('\r') {
        let stripped = strip_ansi(seg);
        let mut clean = String::with_capacity(stripped.len());
        for ch in stripped.chars() {
            if ch == '\t' {
                clean.push(' ');
            } else if !ch.is_control() {
                clean.push(ch);
            }
        }
        let trimmed = clean.trim();
        if !trimmed.is_empty() {
            chosen.clear();
            chosen.push_str(trimmed);
        }
    }
    if chosen.is_empty() {
        return String::new();
    }
    let safe = redact_secrets(&chosen);
    let chars: Vec<char> = safe.chars().collect();
    if chars.len() <= max_chars {
        safe
    } else if max_chars <= 1 {
        chars.into_iter().take(max_chars).collect()
    } else {
        let mut out: String = chars[..max_chars - 1].iter().collect();
        out.push('…');
        out
    }
}

/// stdout·stderr 바이트 스트림에서 최근 N줄만 O(1) 메모리에 유지하는 링 버퍼.
pub struct TailRing {
    lines: VecDeque<String>,
    partial_out: Vec<u8>,
    partial_err: Vec<u8>,
    max_lines: usize,
    max_chars: usize,
    saw_any: bool,
    dirty: bool,
}

impl TailRing {
    pub fn new(max_lines: usize, max_chars: usize) -> Self {
        Self {
            lines: VecDeque::with_capacity(max_lines.max(1)),
            partial_out: Vec::new(),
            partial_err: Vec::new(),
            max_lines: max_lines.max(1),
            max_chars: max_chars.max(16),
            saw_any: false,
            dirty: false,
        }
    }

    pub fn push_bytes(&mut self, is_stderr: bool, chunk: &[u8]) {
        for &b in chunk {
            if b == b'\n' {
                let raw = {
                    let partial = if is_stderr {
                        &mut self.partial_err
                    } else {
                        &mut self.partial_out
                    };
                    let s = String::from_utf8_lossy(partial).into_owned();
                    partial.clear();
                    s
                };
                self.push_sanitized(&raw);
            } else {
                let flush_raw = {
                    let partial = if is_stderr {
                        &mut self.partial_err
                    } else {
                        &mut self.partial_out
                    };
                    if b == b'\r' {
                        // `\r` 덮어쓰기 진행 줄도 즉시 반영되도록 dirty 표시
                        partial.push(b);
                        if partial.len() > MAX_PARTIAL_BYTES {
                            // 최근 마지막 `\r` 이전 구간은 버리고 메모리 상한 유지
                            let s = String::from_utf8_lossy(partial).into_owned();
                            let cleaned = sanitize_log_line(&s, self.max_chars);
                            partial.clear();
                            partial.extend_from_slice(cleaned.as_bytes());
                        }
                        None
                    } else {
                        partial.push(b);
                        if partial.len() >= MAX_PARTIAL_BYTES {
                            let (flushed, keep) = match find_open_secret(partial) {
                                // 비밀이 버퍼 첫 자리부터 시작해 통째로 이어지는 경우:
                                // 지금까지를 마스킹해 내보내고, 접두부만 남겨 다음 조각도 이어서 마스킹한다.
                                // 접두부가 버퍼 절반 이상이면 메모리 상한을 지키기 위해 비운다.
                                Some((0, keep_end)) => {
                                    let s = String::from_utf8_lossy(partial).into_owned();
                                    let keep = if keep_end > 0 && keep_end < MAX_PARTIAL_BYTES / 2 {
                                        Some(partial[..keep_end].to_vec())
                                    } else {
                                        None
                                    };
                                    (s, keep)
                                }
                                // 경계가 비밀 패턴 안에 걸치면 패턴 시작 전까지만 방출하고
                                // 꼬리를 다음 조각으로 넘긴다.
                                Some((start, _)) => {
                                    let cut = ansi_safe_split_before(
                                        partial,
                                        utf8_safe_split_before(partial, start),
                                    );
                                    let cut = if cut == 0 { partial.len() } else { cut };
                                    let s = String::from_utf8_lossy(&partial[..cut]).into_owned();
                                    let keep = partial[cut..].to_vec();
                                    (s, Some(keep))
                                }
                                None => {
                                    let cut = ansi_safe_split_before(
                                        partial,
                                        utf8_safe_split_before(partial, partial.len()),
                                    );
                                    let cut = if cut == 0 { partial.len() } else { cut };
                                    let s = String::from_utf8_lossy(&partial[..cut]).into_owned();
                                    let keep = partial[cut..].to_vec();
                                    (s, Some(keep))
                                }
                            };
                            partial.clear();
                            if let Some(k) = keep {
                                partial.extend_from_slice(&k);
                            }
                            Some(flushed)
                        } else {
                            None
                        }
                    }
                };
                if let Some(raw) = flush_raw {
                    self.push_sanitized(&raw);
                } else {
                    self.dirty = true;
                }
            }
        }
    }

    fn push_sanitized(&mut self, raw: &str) {
        let line = sanitize_log_line(raw, self.max_chars);
        if line.is_empty() {
            return;
        }
        if self.lines.len() >= self.max_lines {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
        self.saw_any = true;
        self.dirty = true;
    }

    pub fn saw_any(&self) -> bool {
        self.saw_any || !self.partial_out.is_empty() || !self.partial_err.is_empty()
    }

    /// 개행 전 진행 중인 partial 줄까지 포함한 최근 로그 스냅샷을 반환한다.
    pub fn snapshot(&self) -> Vec<String> {
        let mut out: Vec<String> = self.lines.iter().cloned().collect();
        for partial in [&self.partial_out, &self.partial_err] {
            if !partial.is_empty() {
                let s = String::from_utf8_lossy(partial);
                let line = sanitize_log_line(&s, self.max_chars);
                if !line.is_empty() && out.last().map(|x| x.as_str()) != Some(line.as_str()) {
                    out.push(line);
                }
            }
        }
        if out.len() > self.max_lines {
            let drop_n = out.len() - self.max_lines;
            out.drain(..drop_n);
        }
        out
    }

    /// 바뀐 내용이 있으면 dirty 를 비우고 스냅샷을 돌려준다.
    pub fn take_dirty_snapshot(&mut self) -> Option<Vec<String>> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        let snap = self.snapshot();
        if !snap.is_empty() {
            self.saw_any = true;
        }
        Some(snap)
    }
}

/// 외부 `--log` 파일의 끝부분(최대 16 KiB)에서 최근 `max_lines`줄을 읽어 정규화한다.
pub fn tail_file(path: &Path, max_lines: usize, max_chars: usize) -> Vec<String> {
    let Ok(mut f) = File::open(path) else {
        return Vec::new();
    };
    let Ok(meta) = f.metadata() else {
        return Vec::new();
    };
    let len = meta.len();
    if len == 0 {
        return Vec::new();
    }
    let start = len.saturating_sub(FILE_TAIL_READ_BYTES);
    let mut starts_mid_line = false;
    if start > 0 {
        // 읽기 시작 바로 앞 바이트가 개행이면 줄 경계에서 시작한 것이므로
        // 완전한 첫 줄을 버리지 않는다.
        if f.seek(SeekFrom::Start(start - 1)).is_err() {
            return Vec::new();
        }
        let mut prev = [0u8; 1];
        if f.read_exact(&mut prev).is_err() {
            return Vec::new();
        }
        starts_mid_line = prev[0] != b'\n';
        if f.seek(SeekFrom::Start(start)).is_err() {
            return Vec::new();
        }
    }
    let mut buf = Vec::new();
    if f.take(FILE_TAIL_READ_BYTES + 1).read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut iter = text.split('\n');
    // 파일 중간에서 읽었으면 잘린 첫 조각은 건너뛴다
    if starts_mid_line {
        iter.next();
    }
    let mut ring = VecDeque::with_capacity(max_lines.max(1));
    for raw in iter {
        let line = sanitize_log_line(raw, max_chars);
        if line.is_empty() {
            continue;
        }
        if ring.len() >= max_lines {
            ring.pop_front();
        }
        ring.push_back(line);
    }
    ring.into_iter().collect()
}

/// `<lock>.run/<id>.log` 파일을 원자적으로 기록한다.
pub fn write_tail_file(path: &Path, lines: &[String], pid: u32) {
    let mut body = lines.join("\n");
    if !body.is_empty() {
        body.push('\n');
    }
    let tmp = path.with_extension(format!("log.{}.tmp", pid));
    if fs::write(&tmp, body).is_ok() && fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// `<lock>.run/<id>.log` 파일에서 최근 `max_lines`줄을 상한 바이트 내에서 읽는다.
pub fn read_tail_file(path: &Path, max_lines: usize) -> Vec<String> {
    let Ok(f) = File::open(path) else {
        return Vec::new();
    };
    let mut buf = Vec::new();
    if f.take(TAIL_FILE_MAX_BYTES as u64).read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<String> = text
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect();
    if lines.len() > max_lines {
        let drop_n = lines.len() - max_lines;
        lines.drain(..drop_n);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn test_strip_ansi_and_carriage_return() {
        let raw = "\x1b[32m[1 parse]\x1b[0m 10%\r\x1b[1;34m[1 parse]\x1b[0m 100%\r";
        assert_eq!(sanitize_log_line(raw, 180), "[1 parse] 100%");

        let osc = "\x1b]0;build title\x07== 5. Lean 커널 빌드";
        assert_eq!(sanitize_log_line(osc, 180), "== 5. Lean 커널 빌드");

        // ESC 직후 멀티바이트 UTF-8, tput sgr0(\x1b(B\x1b[m), 미완결 CSI 뒤 한글 보존 확인
        assert_eq!(sanitize_log_line("\x1b가나다", 180), "가나다");
        assert_eq!(sanitize_log_line("\x1b(B\x1b[m완료", 180), "완료");
        assert_eq!(sanitize_log_line("\x1b[32한글 로그", 180), "한글 로그");
    }

    #[test]
    fn test_redact_secrets() {
        let tok_pat = format!("{}_{}", "ghp", "0123456789abcdef0123456789");
        let line = format!("token {tok_pat} and OC=mysecretkey&type=XML");
        let got = sanitize_log_line(&line, 180);
        assert!(got.contains("ghp_[REDACTED]"), "got={got}");
        assert!(!got.contains("0123456789abcdef"), "got={got}");
        assert!(got.contains("OC=[REDACTED]&type=XML"), "got={got}");
        assert!(!got.contains("mysecretkey"), "got={got}");

        let wh = format!(
            "POST https://discord.com/{}/12345/abcdef_token ok",
            "api/webhooks"
        );
        let got_wh = sanitize_log_line(&wh, 180);
        assert!(got_wh.contains("/api/webhooks/[REDACTED]"), "got_wh={got_wh}");
        assert!(!got_wh.contains("abcdef_token"));

        let bearer = "Authorization: Bearer supersecret_token_1234567890 done";
        let got_b = sanitize_log_line(bearer, 180);
        assert!(got_b.contains("Bearer [REDACTED]"));
        assert!(!got_b.contains("supersecret"));
    }

    #[test]
    fn test_truncate_unicode_safely() {
        let line = "가나다라마바사아자차카타파하";
        let got = sanitize_log_line(line, 6);
        assert_eq!(got, "가나다라마…");
    }

    #[test]
    fn test_tail_ring_bounds_and_partial_streams() {
        let mut ring = TailRing::new(3, 80);
        ring.push_bytes(false, b"line 1\nline 2\nline 3\nline 4\n");
        assert_eq!(ring.snapshot(), vec!["line 2", "line 3", "line 4"]);

        // stdout/stderr 미완성 줄이 서로 섞이지 않고 스냅샷에 보인다
        ring.push_bytes(false, b"progress 50%\rprogress 80%");
        ring.push_bytes(true, b"warn: disk busy");
        assert_eq!(
            ring.snapshot(),
            vec!["line 4", "progress 80%", "warn: disk busy"]
        );

        // 개행 도착 후 중복 없이 정착된다
        ring.push_bytes(false, b"\n");
        assert_eq!(
            ring.snapshot(),
            vec!["line 4", "progress 80%", "warn: disk busy"]
        );
    }

    #[test]
    fn test_tail_file_large_and_roundtrip() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("klaw_logtail_test_{}.log", nanos));
        let mut big = String::new();
        for i in 0..2000 {
            big.push_str(&format!("step {:04} padding_0123456789_abcdef\n", i));
        }
        fs::write(&p, &big).unwrap();
        let tail = tail_file(&p, 3, 180);
        assert_eq!(tail.len(), 3);
        assert!(tail[0].starts_with("step 1997"));
        assert!(tail[2].starts_with("step 1999"));

        let p2 = std::env::temp_dir().join(format!("klaw_logtail_rt_{}.log", nanos));
        write_tail_file(&p2, &tail, std::process::id());
        assert_eq!(read_tail_file(&p2, 2), tail[1..].to_vec());

        let _ = fs::remove_file(&p);
        let _ = fs::remove_file(&p2);
    }

    #[test]
    fn test_redact_bearer_whitespace_variants() {
        let tok = "bearer_secret_token_1234567890";
        for line in [
            format!("Authorization:\tBearer\t{tok} done"),
            format!("Authorization: Bearer  {tok} done"),
            format!("Authorization: bearer\t\t{tok} done"),
        ] {
            let got = redact_secrets(&line);
            assert!(!got.contains("secret_token"), "leaked: {got}");
            assert!(got.contains("[REDACTED]"), "not redacted: {got}");
        }
        // sanitize_log_line은 탭을 공백으로 바꾸므로, 두 칸 이상 공백 경로도 확인한다
        let got2 = sanitize_log_line(&format!("Authorization: Bearer  {tok}"), 180);
        assert!(!got2.contains("secret_token"), "leaked: {got2}");
        assert!(got2.contains("Bearer [REDACTED]"), "got={got2}");
    }

    #[test]
    fn test_redact_oc_variants() {
        let cases = [
            ("?oc=lowercasesecretkey&type=XML", "lowercasesecretkey"),
            ("OC: spaced_out_secret", "spaced_out_secret"),
            ("\"OC\": \"json_secret_value\"", "json_secret_value"),
            ("{'oc':'single_quoted_secret'}", "single_quoted_secret"),
            ("prefix oc=mixedCaseSecret suffix", "mixedCaseSecret"),
            ("run --oc=cli_flag_secret --x", "cli_flag_secret"),
            ("oc=\"quoted_cli_secret\"", "quoted_cli_secret"),
        ];
        for (line, needle) in cases {
            let got = sanitize_log_line(line, 180);
            assert!(!got.contains(needle), "leaked masked oc value: {got}");
            assert!(got.contains("[REDACTED]"), "not redacted: {got}");
        }
        // 경계가 아닌 단어 안의 oc는 건드리지 않는다
        assert_eq!(
            sanitize_log_line("doc=value block=normal", 180),
            "doc=value block=normal"
        );
    }

    #[test]
    fn test_forced_flush_does_not_split_secret_across_boundary() {
        let token = "AbCdEfGhIjKlMnOpQrStUvWxYz012345";
        // 4090 + "ghp_" = 4094, 토큰이 4096 강제 방출 경계를 가로지른다
        let mut raw = "x".repeat(4090);
        raw.push_str("ghp_");
        raw.push_str(token);
        raw.push('\n');
        let mut ring = TailRing::new(5, 180);
        ring.push_bytes(false, raw.as_bytes());
        let all = ring.snapshot().join("\n");
        assert!(!all.contains("AbCdEf"), "leaked: {all}");
        assert!(!all.contains("012345"), "leaked: {all}");
        assert!(all.contains("ghp_[REDACTED]"), "not redacted: {all}");

        // 접두사 자체가 경계에서 갈라지는 경우("gh" | "p_...")
        let mut raw2 = "y".repeat(4094);
        raw2.push_str("ghp_");
        raw2.push_str(token);
        raw2.push('\n');
        let mut ring2 = TailRing::new(5, 180);
        ring2.push_bytes(false, raw2.as_bytes());
        let all2 = ring2.snapshot().join("\n");
        assert!(!all2.contains("AbCdEf"), "leaked: {all2}");
        assert!(!all2.contains("012345"), "leaked: {all2}");
        assert!(all2.contains("ghp_[REDACTED]"), "not redacted: {all2}");

        // Bearer 토큰이 경계에 걸치는 경우
        let bearer_tok = "bearer_token_ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let mut raw3 = "z".repeat(4085);
        raw3.push_str("Bearer ");
        raw3.push_str(bearer_tok);
        raw3.push('\n');
        let mut ring3 = TailRing::new(5, 180);
        ring3.push_bytes(false, raw3.as_bytes());
        let all3 = ring3.snapshot().join("\n");
        assert!(!all3.contains("bearer_token"), "leaked: {all3}");
        assert!(!all3.contains("ABCDEFGHIJ"), "leaked: {all3}");
        assert!(all3.contains("[REDACTED]"), "not redacted: {all3}");
    }

    #[test]
    fn test_forced_flush_keeps_ansi_sequence() {
        let mut raw = "a".repeat(4093);
        raw.push_str("\x1b[31mRED\x1b[0m tail\n");
        let mut ring = TailRing::new(5, 5000);
        ring.push_bytes(false, raw.as_bytes());
        let all = ring.snapshot().join("\n");
        assert!(!all.contains("[31m"), "ansi fragment leaked: {all}");
        assert!(!all.contains("1mRED"), "ansi fragment leaked: {all}");
        assert!(all.contains("RED"), "text lost: {all}");
    }

    #[test]
    fn test_forced_flush_does_not_leak_at_any_offset() {
        let secret = "SECRETVAL1234567890ABCDEFGH";
        let forms: Vec<String> = vec![
            format!("ghp_{secret}"),
            format!("Bearer {secret}"),
            format!("oc={secret}"),
            format!("OC: {secret}"),
            format!("\"OC\": \"{secret}\""),
            format!("https://discord.com/api/webhooks/123456789012345678/{secret}"),
        ];
        for form in forms {
            let flen = form.len();
            for pad in 4096usize.saturating_sub(flen)..4096 {
                let mut line = "p".repeat(pad.saturating_sub(1));
                line.push(' ');
                line.push_str(&form);
                line.push('\n');
                let mut ring = TailRing::new(5, 180);
                ring.push_bytes(false, line.as_bytes());
                let all = ring.snapshot().join("\n");
                assert!(
                    !all.contains("SECRETVAL"),
                    "leak pad={pad} form={form:?}: {all}"
                );
                assert!(
                    !all.contains("7890ABCDEFGH"),
                    "leak pad={pad} form={form:?}: {all}"
                );
            }
        }
    }

    #[test]
    fn test_forced_flush_keeps_utf8_boundary() {
        let mut raw = "가".repeat(1400);
        raw.push('\n');
        let mut ring = TailRing::new(5, 5000);
        ring.push_bytes(false, raw.as_bytes());
        let all = ring.snapshot().join("\n");
        assert!(!all.contains('\u{FFFD}'), "replacement char in snapshot");
    }

    #[test]
    fn test_tail_file_keeps_first_line_when_read_starts_at_line_boundary() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("klaw_logtail_boundary_{}.log", nanos));
        let mut content = String::from("HEADER_LINE\n");
        for i in 0..16 {
            let mut line = format!("LINE_{:02}_", i);
            while line.len() < 1023 {
                line.push('a');
            }
            line.push('\n');
            content.push_str(&line);
        }
        // 전체 길이 = 12 + 16*1024 이므로 시작 위치(전체-16384)는 정확히 줄 경계다.
        assert_eq!(content.len(), 12 + 16 * 1024);
        fs::write(&p, &content).unwrap();
        let tail = tail_file(&p, 20, 180);
        assert_eq!(tail.len(), 16, "tail={:?}", tail);
        assert!(tail[0].starts_with("LINE_00_"), "tail[0]={}", tail[0]);
        assert!(tail[15].starts_with("LINE_15_"), "tail[15]={}", tail[15]);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn test_forced_flush_bounds_partial_memory_on_long_bearer_whitespace() {
        let mut raw = String::from("Bearer");
        raw.push_str(&" ".repeat(MAX_PARTIAL_BYTES * 2));
        raw.push_str("long_ws_token_ABCDEFGHIJKLMNOP\n");
        let mut ring = TailRing::new(5, 180);
        ring.push_bytes(false, raw.as_bytes());
        assert!(ring.partial_out.len() < MAX_PARTIAL_BYTES);
        let all = ring.snapshot().join("\n");
        assert!(!all.contains("ABCDEFGHIJKLMNOP"), "leaked: {all}");
        assert!(all.contains("Bearer [REDACTED]"), "not redacted: {all}");
    }
}
