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
    s = redact_kv(&s, "OC=");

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
    let lower = input.to_ascii_lowercase();
    let needle = "bearer ";
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;
    while let Some(rel) = lower[idx..].find(needle) {
        let pos = idx + rel;
        out.push_str(&input[idx..pos]);
        let tok_start = pos + needle.len();
        let bytes = input.as_bytes();
        let mut end = tok_start;
        while end < bytes.len() && !bytes[end].is_ascii_whitespace() && bytes[end] != b'"' && bytes[end] != b'\'' {
            end += 1;
        }
        if end - tok_start >= 16 {
            out.push_str(&input[pos..tok_start]);
            out.push_str("[REDACTED]");
            idx = end;
        } else {
            out.push_str(&input[pos..tok_start]);
            idx = tok_start;
        }
    }
    out.push_str(&input[idx..]);
    out
}

fn redact_kv(input: &str, key_eq: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut idx = 0;
    while let Some(rel) = input[idx..].find(key_eq) {
        let pos = idx + rel;
        let boundary_ok = pos == 0
            || matches!(
                bytes[pos - 1],
                b'?' | b'&' | b' ' | b'\t' | b'"' | b'\'' | b'(' | b';'
            );
        out.push_str(&input[idx..pos]);
        if !boundary_ok {
            out.push_str(key_eq);
            idx = pos + key_eq.len();
            continue;
        }
        let val_start = pos + key_eq.len();
        let mut end = val_start;
        while end < bytes.len()
            && !bytes[end].is_ascii_whitespace()
            && !matches!(bytes[end], b'&' | b'"' | b'\'' | b')' | b';')
        {
            end += 1;
        }
        if end > val_start {
            out.push_str(key_eq);
            out.push_str("[REDACTED]");
            idx = end;
        } else {
            out.push_str(key_eq);
            idx = val_start;
        }
    }
    out.push_str(&input[idx..]);
    out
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
                            let s = String::from_utf8_lossy(partial).into_owned();
                            partial.clear();
                            Some(s)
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
    if start > 0 && f.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    if f.take(FILE_TAIL_READ_BYTES + 1).read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut iter = text.split('\n');
    // 파일 중간에서 읽었으면 잘린 첫 조각은 건너뛴다
    if start > 0 {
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
}
