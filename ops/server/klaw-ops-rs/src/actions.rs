//! GitHub Actions 실행 현황·단계 진행·실패 로그 수집기 (무의존성 순수 std Rust, #516, #702).
//! `gh api`로 진행 중·대기 중·최근 실패 워크플로와 job/step 상태를 읽고,
//! 완료된 실패 job은 스트리밍 링버퍼로 로그 꼬리를 유한 메모리 안에서 추출한다.

use crate::{parse_json, wait_child_with_timeout, JVal};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const MAX_ACTIVE_RUNS: usize = 6;
const MAX_FAILED_RUNS: usize = 2;
const FAILURE_PAGE_SIZE: usize = 30;
const MAX_FAILURE_PAGES: usize = 3;
const JOBS_PAGE_SIZE: usize = 50;
const MAX_JOB_PAGES: usize = 4;
const MAX_FAILED_JOBS_PER_RUN: usize = 2;
const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
const MAX_RAW_LOG_LINE_BYTES: usize = 16 * 1024;
const MAX_LOG_LINE_BYTES: usize = 512;
const MAX_LOG_RING_LINES: usize = 256;
const MAX_LOG_CACHE_ENTRIES: usize = 48;
const MAX_RUN_JOBS_CACHE_ENTRIES: usize = 32;
const MAX_RESOLVED_CACHE_ENTRIES: usize = 64;
const DEFAULT_CMD_TIMEOUT_SECS: u64 = 15;
const EXTRACT_KEEP_LINES: usize = 12;
const MAX_EMPTY_LOG_RETRIES: u8 = 3;

const SENSITIVE_KEYS: &[&[u8]] = &[
    b"discord_bot_token",
    b"webhook_secret",
    b"client_secret",
    b"refresh_token",
    b"session_token",
    b"access_token",
    b"bearer_token",
    b"github_token",
    b"gitlab_token",
    b"secret_token",
    b"private_key",
    b"secret_key",
    b"access_key",
    b"auth_token",
    b"bot_token",
    b"api_token",
    b"npm_token",
    b"gh_token",
    b"id_token",
    b"password",
    b"api_key",
    b"api-key",
    b"klaw_oc",
    b"apikey",
    b"passwd",
    b"secret",
    b"law_oc",
    b"token",
    b"pwd",
    b"oc",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionStep {
    pub number: u64,
    pub name: String,
    pub status: String,
    pub conclusion: String,
    pub started_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionJob {
    pub id: u64,
    pub name: String,
    pub status: String,
    pub conclusion: String,
    pub runner_name: String,
    pub html_url: String,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub steps: Vec<ActionStep>,
    pub log_tail: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionRun {
    pub id: u64,
    pub workflow_id: u64,
    pub run_attempt: u64,
    pub name: String,
    pub head_branch: String,
    pub head_sha: String,
    pub event: String,
    pub status: String,
    pub conclusion: String,
    pub html_url: String,
    pub created_at: Option<i64>,
    pub updated_at: Option<i64>,
    pub jobs: Vec<ActionJob>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActionsSnap {
    pub active: Vec<ActionRun>,
    pub failed: Vec<ActionRun>,
}

impl ActionsSnap {
    pub fn is_empty(&self) -> bool {
        self.active.is_empty() && self.failed.is_empty()
    }
}

/// `owner/repo` 형식 검증 (경로 이탈·쿼리 인젝션·점 전용·선행 하이픈 방지, #702).
pub fn is_valid_repo(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    if owner.is_empty() || name.is_empty() || name.contains('/') {
        return false;
    }
    let valid_part = |s: &str| {
        !s.starts_with('-')
            && !s.bytes().all(|b| b == b'.')
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    valid_part(owner) && valid_part(name)
}

fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(y) => 29,
        2 => 28,
        _ => 0,
    }
}

fn parse_exact_digits_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

/// ISO-8601 / RFC 3339 타임스탬프(`2026-12-16T06:11:11Z`, 소수 초, `±HH:MM` 오프셋)를 Unix 초로 변환한다.
/// 존재하지 않는 달력 날짜, 한 자리 필드, 비숫자 소수 초, 부호 연도, 60초는 모두 거부한다 (#702).
pub fn parse_iso8601_utc(s: &str) -> Option<i64> {
    let s = s.trim();
    let (date_part, rest) = s.split_once('T')?;
    let db = date_part.as_bytes();
    if db.len() != 10 || db[4] != b'-' || db[7] != b'-' {
        return None;
    }
    let y = parse_exact_digits_u32(&db[0..4])? as i64;
    let m = parse_exact_digits_u32(&db[5..7])?;
    let d = parse_exact_digits_u32(&db[8..10])?;
    if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
        return None;
    }

    let (time_part, offset_secs) = if let Some(t) = rest.strip_suffix('Z') {
        (t, 0i64)
    } else if rest.len() >= 6 {
        let split_at = rest.len() - 6;
        let tz = rest.as_bytes().get(split_at..)?;
        if !matches!(tz[0], b'+' | b'-') || tz[3] != b':' {
            return None;
        }
        let tz_h = parse_exact_digits_u32(&tz[1..3])? as i64;
        let tz_m = parse_exact_digits_u32(&tz[4..6])? as i64;
        if tz_h > 23 || tz_m > 59 {
            return None;
        }
        let sign = if tz[0] == b'+' { 1i64 } else { -1i64 };
        (&rest[..split_at], sign * (tz_h * 3600 + tz_m * 60))
    } else {
        return None;
    };

    let tb = time_part.as_bytes();
    if tb.len() < 8 || tb[2] != b':' || tb[5] != b':' {
        return None;
    }
    let hh = parse_exact_digits_u32(&tb[0..2])? as i64;
    let mm = parse_exact_digits_u32(&tb[3..5])? as i64;
    let ss = parse_exact_digits_u32(&tb[6..8])? as i64;
    if hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    if tb.len() > 8 {
        if tb[8] != b'.' || tb.len() == 9 || !tb[9..].iter().all(u8::is_ascii_digit) {
            return None;
        }
    }

    let days = days_from_civil(y, m, d);
    Some(days * 86400 + hh * 3600 + mm * 60 + ss - offset_secs)
}

pub(crate) fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe as i64 - 719468
}

/// ANSI CSI/OSC/DCS/SOS/PM/APC/nF 이스케이프 시퀀스를 UTF-8 안전하게 제거한다 (#702).
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    while let Some(&ch) = chars.peek() {
                        if ('\x20'..='\x3f').contains(&ch) {
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if let Some(&ch) = chars.peek() {
                        if ('@'..='~').contains(&ch) {
                            chars.next();
                        }
                    }
                }
                // OSC (`]`), DCS (`P`), SOS (`X`), PM (`^`), APC (`_`) 문자열 시퀀스 본문까지 제거 (#702)
                Some(']' | 'P' | 'X' | '^' | '_') => {
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ch == '\x07' || ch == '\u{9c}' {
                            break;
                        }
                        if ch == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(ch) if ('\x20'..='\x2f').contains(&ch) => {
                    chars.next();
                    while let Some(&p) = chars.peek() {
                        if ('\x20'..='\x2f').contains(&p) {
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if let Some(&p) = chars.peek() {
                        if ('0'..='~').contains(&p) {
                            chars.next();
                        }
                    }
                }
                Some(ch) if ('@'..='_').contains(&ch) => {
                    chars.next();
                }
                _ => {}
            }
            continue;
        }
        if matches!(c, '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}') {
            while let Some(ch) = chars.next() {
                if ch == '\x07' || ch == '\u{9c}' {
                    break;
                }
                if ch == '\x1b' && chars.peek() == Some(&'\\') {
                    chars.next();
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

fn is_key_boundary_before(bytes: &[u8], pos: usize) -> bool {
    pos == 0
        || !(bytes[pos - 1].is_ascii_alphanumeric()
            || bytes[pos - 1] == b'_'
            || bytes[pos - 1] == b'-')
}

fn match_ascii_ci(bytes: &[u8], pos: usize, needle: &[u8]) -> bool {
    pos + needle.len() <= bytes.len()
        && bytes[pos..pos + needle.len()]
            .iter()
            .zip(needle.iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn mask_prefix_tokens(input: &str, prefix: &str, min_tail: usize, replacement: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(prefix) {
        let before_ok = pos == 0
            || !rest[..pos]
                .chars()
                .next_back()
                .map(|c| c.is_ascii_alphanumeric() || c == '_')
                .unwrap_or(false);
        if !before_ok {
            out.push_str(&rest[..pos + prefix.len()]);
            rest = &rest[pos + prefix.len()..];
            continue;
        }
        out.push_str(&rest[..pos]);
        let after = &rest[pos + prefix.len()..];
        let tail_len: usize = after
            .chars()
            .take_while(|&c| is_token_char(c))
            .map(char::len_utf8)
            .sum();
        // 원시 버퍼 상한 경계에서 잘린 토큰 꼬리도 누출되지 않도록 끝자락에서는 짧은 꼬리도 마스킹한다 (#702).
        let at_end = tail_len == after.len() && tail_len >= 4;
        if tail_len >= min_tail || at_end {
            out.push_str(replacement);
            rest = &after[tail_len..];
        } else {
            out.push_str(prefix);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn is_path_stop_char(c: char) -> bool {
    matches!(c, '"' | '\'' | ')' | ']' | '}' | ',' | ';' | ':' | '<' | '>')
}

/// 공백 포함 경로(따옴표 감싼 경로, `\ ` 이스케이프, 다음 토큰에 경로 구분자 포함)까지 소비한다 (#702).
fn scan_path_tail_len(input: &str, prefix_start: usize, after_start: usize) -> usize {
    let bytes = input.as_bytes();
    if prefix_start > 0 && matches!(bytes[prefix_start - 1], b'"' | b'\'') {
        let q = bytes[prefix_start - 1];
        if let Some(rel_end) = bytes[after_start..].iter().position(|&b| b == q) {
            return rel_end;
        }
    }
    let after = &input[after_start..];
    let ab = after.as_bytes();
    let mut i = 0usize;
    while i < ab.len() {
        let ch = after[i..].chars().next().unwrap();
        if is_path_stop_char(ch) {
            break;
        }
        if ch == '\\' && ab.get(i + 1) == Some(&b' ') {
            i += 2;
            continue;
        }
        if ch.is_whitespace() {
            // 단일 공백 바로 뒤 토큰에 `/` 또는 `\`가 이어지면 공백 포함 경로의 일부로 본다.
            if ch == ' ' && i + 1 < ab.len() && !ab[i + 1].is_ascii_whitespace() {
                let next_seg = &after[i + 1..];
                let tok_len: usize = next_seg
                    .chars()
                    .take_while(|&c| !c.is_whitespace() && !is_path_stop_char(c))
                    .map(char::len_utf8)
                    .sum();
                let tok = &next_seg[..tok_len];
                if (tok.contains('/') || tok.contains('\\')) && !tok.contains("://") {
                    i += 1 + tok_len;
                    continue;
                }
            }
            break;
        }
        i += ch.len_utf8();
    }
    i
}

fn mask_unix_path_prefix(
    input: &str,
    prefix: &str,
    require_slash_or_delim: bool,
    replacement: &str,
) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = input[cursor..].find(prefix) {
        let pos = cursor + rel;
        let valid_boundary = pos == 0
            || !input[..pos]
                .chars()
                .next_back()
                .map(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '/'))
                .unwrap_or(false);
        let after_pos = pos + prefix.len();
        let next_ok = if require_slash_or_delim {
            match input[after_pos..].chars().next() {
                None => true,
                Some(c) => c == '/' || c == '\\' || c.is_whitespace() || is_path_stop_char(c),
            }
        } else {
            true
        };
        if !valid_boundary || !next_ok {
            out.push_str(&input[cursor..after_pos]);
            cursor = after_pos;
            continue;
        }
        out.push_str(&input[cursor..pos]);
        let seg_len = scan_path_tail_len(input, pos, after_pos);
        out.push_str(replacement);
        cursor = after_pos + seg_len;
    }
    out.push_str(&input[cursor..]);
    out
}

fn mask_windows_users_path(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 9 <= bytes.len()
            && bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && matches!(bytes[i + 2], b'\\' | b'/')
            && match_ascii_ci(bytes, i + 3, b"users")
            && matches!(bytes[i + 8], b'\\' | b'/')
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let after_pos = i + 9;
            let seg_len = scan_path_tail_len(input, i, after_pos);
            out.push_str("<users>/");
            i = after_pos + seg_len;
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn mask_discord_webhooks(input: &str) -> String {
    let bytes = input.as_bytes();
    let rep = concat!("https://discord.com/", "api", "/webhooks_[REDACTED]");
    let hosts: &[&[u8]] = &[
        b"discord.com/api/",
        b"discordapp.com/api/",
        b"canary.discord.com/api/",
        b"ptb.discord.com/api/",
        b"canary.discordapp.com/api/",
        b"ptb.discordapp.com/api/",
    ];
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let scheme_len = if match_ascii_ci(bytes, i, b"https://") {
            Some(8usize)
        } else if match_ascii_ci(bytes, i, b"http://") {
            Some(7usize)
        } else {
            None
        };
        if let Some(slen) = scheme_len {
            let hpos = i + slen;
            let mut matched_after = None;
            for host in hosts {
                if match_ascii_ci(bytes, hpos, host) {
                    let mut p = hpos + host.len();
                    if bytes.get(p).copied().map(|b| b.eq_ignore_ascii_case(&b'v')) == Some(true) {
                        let mut d = p + 1;
                        while d < bytes.len() && bytes[d].is_ascii_digit() {
                            d += 1;
                        }
                        if d > p + 1 && bytes.get(d) == Some(&b'/') {
                            p = d + 1;
                        }
                    }
                    if match_ascii_ci(bytes, p, b"webhooks/") {
                        matched_after = Some(p + b"webhooks/".len());
                        break;
                    }
                }
            }
            if let Some(mut end) = matched_after {
                while end < bytes.len()
                    && !bytes[end].is_ascii_whitespace()
                    && !matches!(
                        bytes[end],
                        b'"' | b'\'' | b')' | b']' | b'}' | b',' | b';' | b'<' | b'>'
                    )
                {
                    end += 1;
                }
                out.push_str(rep);
                i = end;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_b64url_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

fn mask_jwt_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 18 <= bytes.len()
            && &bytes[i..i + 3] == b"eyJ"
            && is_key_boundary_before(bytes, i)
        {
            let mut p1 = i + 3;
            while p1 < bytes.len() && is_b64url_byte(bytes[p1]) {
                p1 += 1;
            }
            if p1 - i >= 8 && bytes.get(p1) == Some(&b'.') && bytes.get(p1 + 1..p1 + 4) == Some(b"eyJ") {
                let mut p2 = p1 + 4;
                while p2 < bytes.len() && is_b64url_byte(bytes[p2]) {
                    p2 += 1;
                }
                if p2 - (p1 + 1) >= 8 && bytes.get(p2) == Some(&b'.') {
                    let mut p3 = p2 + 1;
                    while p3 < bytes.len() && is_b64url_byte(bytes[p3]) {
                        p3 += 1;
                    }
                    if p3 - (p2 + 1) >= 6 {
                        out.push_str("[REDACTED_JWT]");
                        i = p3;
                        continue;
                    }
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_unquoted_secret_delim(b: u8) -> bool {
    matches!(
        b,
        b'&' | b'#' | b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\'' | b',' | b'}' | b']' | b')' | b';' | b'<' | b'>'
    )
}

fn consume_quoted_span(bytes: &[u8], open_pos: usize) -> (usize, bool) {
    let quote = bytes[open_pos];
    let mut j = open_pos + 1;
    while j < bytes.len() && bytes[j] != quote {
        if bytes[j] == b'\\' && j + 1 < bytes.len() {
            j += 2;
        } else {
            j += 1;
        }
    }
    if j < bytes.len() && bytes[j] == quote {
        (j + 1, true)
    } else {
        (bytes.len(), false)
    }
}

fn mask_auth_and_bearer(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let schemes: &[&[u8]] = &[b"bearer", b"bot", b"basic", b"token", b"digest"];

    while i < bytes.len() {
        // 1) 따옴표 감싼 JSON/맵 `"Authorization": "..."` 또는 `'Authorization': '...'`
        if matches!(bytes[i], b'"' | b'\'') {
            let q = bytes[i];
            if match_ascii_ci(bytes, i + 1, b"authorization")
                && bytes.get(i + 1 + 13) == Some(&q)
            {
                let mut j = i + 15;
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                if bytes.get(j) == Some(&b':') {
                    j += 1;
                    while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                        j += 1;
                    }
                    if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                        let vq = bytes[j] as char;
                        let (next_i, closed) = consume_quoted_span(bytes, j);
                        out.push_str(&input[i..j]);
                        out.push(vq);
                        out.push_str("[REDACTED]");
                        if closed {
                            out.push(vq);
                        }
                        i = next_i;
                        continue;
                    }
                }
            }
        }

        // 2) 비따옴표 `Authorization: Bot <val>` / `Authorization = Bearer <val>`
        if is_key_boundary_before(bytes, i) && match_ascii_ci(bytes, i, b"authorization") {
            let mut j = i + 13;
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                j += 1;
            }
            if j < bytes.len()
                && matches!(bytes[j], b':' | b'=')
                && bytes.get(j + 1) != Some(&b':')
            {
                let sep_end = j + 1;
                j = sep_end;
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                let val_start = j;
                if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                    let vq = bytes[j] as char;
                    let (next_i, closed) = consume_quoted_span(bytes, j);
                    out.push_str(&input[i..val_start]);
                    out.push(vq);
                    out.push_str("[REDACTED]");
                    if closed {
                        out.push(vq);
                    }
                    i = next_i;
                    continue;
                }
                // `Bot <tok>`, `Bearer <tok>` 등 스킴 + 공백 + 자격증명을 한꺼번에 소비한다.
                for sch in schemes {
                    if match_ascii_ci(bytes, j, sch)
                        && bytes.get(j + sch.len()).copied().map(|b| matches!(b, b' ' | b'\t')) == Some(true)
                    {
                        j += sch.len();
                        while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                            j += 1;
                        }
                        break;
                    }
                }
                if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                    let (next_i, _) = consume_quoted_span(bytes, j);
                    out.push_str(&input[i..val_start]);
                    out.push_str("[REDACTED]");
                    i = next_i;
                    continue;
                }
                let tok_start = j;
                while j < bytes.len() && !is_unquoted_secret_delim(bytes[j]) {
                    j += 1;
                }
                if j > tok_start {
                    out.push_str(&input[i..val_start]);
                    out.push_str("[REDACTED]");
                    i = j;
                    continue;
                }
            }
        }

        // 3) 단독 `Bearer <token>` 마스킹
        if is_key_boundary_before(bytes, i)
            && match_ascii_ci(bytes, i, b"bearer")
            && bytes.get(i + 6).copied().map(|b| matches!(b, b' ' | b'\t')) == Some(true)
        {
            let mut j = i + 6;
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                j += 1;
            }
            if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                let (next_i, _) = consume_quoted_span(bytes, j);
                out.push_str(&input[i..i + 6]);
                out.push_str(" [REDACTED]");
                i = next_i;
                continue;
            }
            if input[j..].starts_with("[REDACTED") {
                if let Some(close_rel) = input[j..].find(']') {
                    out.push_str(&input[i..i + 6]);
                    out.push_str(" [REDACTED]");
                    i = j + close_rel + 1;
                    continue;
                }
            }
            let tok_start = j;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric()
                    || matches!(bytes[j], b'_' | b'-' | b'.' | b'~' | b'+' | b'/' | b'='))
            {
                j += 1;
            }
            if j - tok_start >= 4 {
                out.push_str(&input[i..i + 6]);
                out.push_str(" [REDACTED]");
                i = j;
                continue;
            }
        }

        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn match_sensitive_key_len(bytes: &[u8], pos: usize) -> Option<usize> {
    for key in SENSITIVE_KEYS {
        if match_ascii_ci(bytes, pos, key) {
            let end = pos + key.len();
            let after_ok = end == bytes.len()
                || !(bytes[end].is_ascii_alphanumeric()
                    || bytes[end] == b'_'
                    || bytes[end] == b'-');
            if after_ok {
                return Some(key.len());
            }
        }
    }
    None
}

fn consume_json_number_len(bytes: &[u8], pos: usize) -> Option<usize> {
    let mut j = pos;
    if bytes.get(j) == Some(&b'-') {
        j += 1;
    }
    let digits_start = j;
    while j < bytes.len() && bytes[j].is_ascii_digit() {
        j += 1;
    }
    if j == digits_start {
        return None;
    }
    if bytes.get(j) == Some(&b'.') {
        j += 1;
        let frac_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j == frac_start {
            return None;
        }
    }
    if matches!(bytes.get(j), Some(b'e' | b'E')) {
        j += 1;
        if matches!(bytes.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        let exp_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j == exp_start {
            return None;
        }
    }
    Some(j - pos)
}

fn mask_query_oc(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        // 1) 큰따옴표/작은따옴표 JSON·맵 필드 (`"oc": "sec"`, `'oc': 'sec'`, `"oc": 12345`) 마스킹 (#540, #631, #702)
        if matches!(bytes[i], b'"' | b'\'') {
            let key_q = bytes[i];
            if let Some(klen) = match_sensitive_key_len(bytes, i + 1) {
                let close_q = i + 1 + klen;
                if close_q < bytes.len() && bytes[close_q] == key_q {
                    let mut j = close_q + 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b':' {
                        j += 1;
                        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                            let val_q = bytes[j] as char;
                            let (next_i, closed) = consume_quoted_span(bytes, j);
                            out.push_str(&input[i..j]);
                            out.push(val_q);
                            out.push_str("[REDACTED]");
                            if closed {
                                out.push(val_q);
                            }
                            i = next_i;
                            continue;
                        }
                        if j < bytes.len() {
                            if let Some(nlen) = consume_json_number_len(bytes, j) {
                                out.push_str(&input[i..j]);
                                out.push_str("\"[REDACTED]\"");
                                i = j + nlen;
                                continue;
                            }
                        }
                    }
                }
            }
        }

        // 2) 쿼리·폼·환경변수·콜론/공백 변형(`KEY=val`, `KEY = val`, `KEY: val`) 대소문자 무시 마스킹 (#702)
        if is_key_boundary_before(bytes, i) {
            if let Some(klen) = match_sensitive_key_len(bytes, i) {
                let mut j = i + klen;
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                if j < bytes.len()
                    && matches!(bytes[j], b'=' | b':')
                    && bytes.get(j + 1) != Some(&b':')
                {
                    let sep = bytes[j];
                    j += 1;
                    while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                        j += 1;
                    }
                    // `token://...` 같은 스킴 오탐 방지
                    if sep == b':' && input[j..].starts_with("//") {
                        let ch = input[i..].chars().next().unwrap();
                        out.push(ch);
                        i += ch.len_utf8();
                        continue;
                    }
                    let val_start = j;
                    if val_start < bytes.len() && matches!(bytes[val_start], b'"' | b'\'') {
                        let quote = bytes[val_start] as char;
                        let (next_i, closed) = consume_quoted_span(bytes, val_start);
                        out.push_str(&input[i..val_start]);
                        out.push(quote);
                        out.push_str("[REDACTED]");
                        if closed {
                            out.push(quote);
                        }
                        i = next_i;
                        continue;
                    }
                    if input[val_start..].starts_with("[REDACTED") {
                        if let Some(end_rel) = input[val_start..].find(']') {
                            out.push_str(&input[i..val_start + end_rel + 1]);
                            i = val_start + end_rel + 1;
                            continue;
                        }
                    }
                    let mut end = val_start;
                    while end < bytes.len() && !is_unquoted_secret_delim(bytes[end]) {
                        end += 1;
                    }
                    if end > val_start || sep == b'=' {
                        out.push_str(&input[i..val_start]);
                        out.push_str("[REDACTED]");
                        i = end;
                        continue;
                    }
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Discord 현황판에 게시하기 전 서버 로컬 경로·웹훅·JWT·인증 헤더·토큰·인증키를 마스킹한다 (#702).
pub fn redact_sensitive_log_line(line: &str) -> String {
    let ws_pfx = concat!("/", "data", "/", "workspace");
    let home_pfx = concat!("/", "home", "/");
    let users_pfx = concat!("/", "Users", "/");
    let root_pfx = concat!("/", "root");

    let mut s = mask_discord_webhooks(line);
    s = mask_unix_path_prefix(&s, ws_pfx, true, "<workspace>");
    s = mask_unix_path_prefix(&s, home_pfx, false, "<home>/");
    s = mask_unix_path_prefix(&s, users_pfx, false, "<users>/");
    s = mask_unix_path_prefix(&s, root_pfx, true, "<root>");
    s = mask_windows_users_path(&s);
    s = mask_jwt_tokens(&s);
    for pfx in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"] {
        s = mask_prefix_tokens(&s, pfx, 8, "[REDACTED_GH_TOKEN]");
    }
    s = mask_prefix_tokens(&s, "github_pat_", 8, "[REDACTED_GH_TOKEN]");
    for pfx in ["sk-proj-", "sk-ant-", "sk-"] {
        s = mask_prefix_tokens(&s, pfx, 12, "[REDACTED_KEY]");
    }
    for pfx in ["AKIA", "ASIA"] {
        s = mask_prefix_tokens(&s, pfx, 12, "[REDACTED_AWS_KEY]");
    }
    for pfx in ["glpat-", "xoxb-", "xoxp-", "xoxa-", "xoxr-", "npm_"] {
        s = mask_prefix_tokens(&s, pfx, 8, "[REDACTED_TOKEN]");
    }
    s = mask_auth_and_bearer(&s);
    mask_query_oc(&s)
}

/// GitHub Actions 로그 앞머리 BOM 및 유효한 RFC3339 UTC 타임스탬프(`YYYY-MM-DDTHH:MM:SS(.frac)Z `)만 벗긴다 (#702).
pub fn strip_gh_timestamp(line: &str) -> &str {
    let stripped_bom = line.strip_prefix('\u{feff}').unwrap_or(line);
    let bytes = stripped_bom.as_bytes();
    if bytes.len() >= 21
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[13] == b':'
        && bytes[16] == b':'
    {
        if let Some(sp) = stripped_bom.find(' ') {
            if (20..=36).contains(&sp) && bytes[sp - 1] == b'Z' {
                if parse_iso8601_utc(&stripped_bom[..sp]).is_some() {
                    return &stripped_bom[sp + 1..];
                }
            }
        }
    }
    line
}

fn is_cleanup_boundary(line: &str) -> bool {
    line == "Post job cleanup."
        || line.starts_with("Post job cleanup")
        || line.starts_with("Cleaning up orphan processes")
}

fn is_noise_line(line: &str) -> bool {
    if line.is_empty() {
        return true;
    }
    if line.starts_with("##[group]")
        || line == "##[endgroup]"
        || line.starts_with("##[debug]")
        || line.starts_with("##[command]")
        || line.starts_with("shell: ")
        || line == "env:"
    {
        return true;
    }
    false
}

/// 완료된 실패 job 로그에서 `Post job cleanup.` 이전의 핵심 오류 꼬리 줄을 추출한다.
/// 앞부분이 노이즈뿐이라 수집 목록이 비어 있어도 cleanup 경계에서 즉시 중단한다 (#702).
pub fn extract_action_failure_log(raw_lines: &[String], max_lines: usize) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let mut cleaned: Vec<(String, bool)> = Vec::new();
    for raw in raw_lines {
        let no_ts = strip_gh_timestamp(raw);
        let stripped = strip_ansi(no_ts);
        let line = stripped.trim();
        if is_cleanup_boundary(line) {
            break;
        }
        if is_noise_line(line) {
            continue;
        }
        let redacted = redact_sensitive_log_line(line);
        let line = redacted.as_str();
        if let Some(rest) = line.strip_prefix("##[error]") {
            let msg = rest.trim();
            if !msg.is_empty() {
                cleaned.push((format!("[error] {msg}"), true));
            }
        } else if let Some(rest) = line.strip_prefix("##[warning]") {
            let msg = rest.trim();
            // Node.js 20 deprecation 경고 등은 실패 원인에서 제외
            if !msg.is_empty() && !msg.contains("Node.js 20 is deprecated") {
                cleaned.push((format!("[warn] {msg}"), false));
            }
        } else {
            cleaned.push((line.to_string(), false));
        }
    }
    if cleaned.is_empty() {
        return Vec::new();
    }
    // 마지막 ##[error] 지점을 앵커로 삼아 직전 맥락 + 오류 메시지를 함께 보여준다.
    let end_idx = cleaned
        .iter()
        .rposition(|(_, is_err)| *is_err)
        .map(|i| i + 1)
        .unwrap_or(cleaned.len());
    let start_idx = end_idx.saturating_sub(max_lines);
    cleaned[start_idx..end_idx]
        .iter()
        .map(|(s, _)| s.clone())
        .collect()
}

pub fn parse_runs_json(val: &JVal) -> Vec<ActionRun> {
    let Some(arr) = val.get("workflow_runs").and_then(JVal::as_arr) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(id) = item.get("id").and_then(JVal::as_u64).filter(|&id| id > 0) else {
            continue;
        };
        let workflow_id = item.get("workflow_id").and_then(JVal::as_u64).unwrap_or(0);
        let run_attempt = item
            .get("run_attempt")
            .and_then(JVal::as_u64)
            .filter(|&a| a > 0)
            .unwrap_or(1);
        let name = item
            .get("name")
            .and_then(JVal::as_str)
            .unwrap_or("workflow")
            .to_string();
        let head_branch = item
            .get("head_branch")
            .and_then(JVal::as_str)
            .unwrap_or("")
            .to_string();
        let sha_full = item.get("head_sha").and_then(JVal::as_str).unwrap_or("");
        let head_sha: String = sha_full.chars().take(12).collect();
        let event = item
            .get("event")
            .and_then(JVal::as_str)
            .unwrap_or("")
            .to_string();
        let status = item
            .get("status")
            .and_then(JVal::as_str)
            .unwrap_or("")
            .to_string();
        let conclusion = item
            .get("conclusion")
            .and_then(JVal::as_str)
            .unwrap_or("")
            .to_string();
        let html_url = item
            .get("html_url")
            .and_then(JVal::as_str)
            .unwrap_or("")
            .to_string();
        let created_at = item
            .get("created_at")
            .and_then(JVal::as_str)
            .and_then(parse_iso8601_utc);
        let updated_at = item
            .get("updated_at")
            .and_then(JVal::as_str)
            .and_then(parse_iso8601_utc);
        out.push(ActionRun {
            id,
            workflow_id,
            run_attempt,
            name,
            head_branch,
            head_sha,
            event,
            status,
            conclusion,
            html_url,
            created_at,
            updated_at,
            jobs: Vec::new(),
        });
    }
    out
}

pub fn parse_jobs_json(val: &JVal) -> Vec<ActionJob> {
    let Some(arr) = val.get("jobs").and_then(JVal::as_arr) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(id) = item.get("id").and_then(JVal::as_u64).filter(|&id| id > 0) else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(JVal::as_str)
            .unwrap_or("job")
            .to_string();
        let status = item
            .get("status")
            .and_then(JVal::as_str)
            .unwrap_or("")
            .to_string();
        let conclusion = item
            .get("conclusion")
            .and_then(JVal::as_str)
            .unwrap_or("")
            .to_string();
        let runner_name = item
            .get("runner_name")
            .and_then(JVal::as_str)
            .unwrap_or("")
            .to_string();
        let html_url = item
            .get("html_url")
            .and_then(JVal::as_str)
            .unwrap_or("")
            .to_string();
        let started_at = item
            .get("started_at")
            .and_then(JVal::as_str)
            .and_then(parse_iso8601_utc);
        let completed_at = item
            .get("completed_at")
            .and_then(JVal::as_str)
            .and_then(parse_iso8601_utc);
        let mut steps = Vec::new();
        if let Some(sarr) = item.get("steps").and_then(JVal::as_arr) {
            for s in sarr {
                let number = s.get("number").and_then(JVal::as_u64).unwrap_or(0);
                let sname = s
                    .get("name")
                    .and_then(JVal::as_str)
                    .unwrap_or("")
                    .to_string();
                let sstatus = s
                    .get("status")
                    .and_then(JVal::as_str)
                    .unwrap_or("")
                    .to_string();
                let sconcl = s
                    .get("conclusion")
                    .and_then(JVal::as_str)
                    .unwrap_or("")
                    .to_string();
                let sstart = s
                    .get("started_at")
                    .and_then(JVal::as_str)
                    .and_then(parse_iso8601_utc);
                steps.push(ActionStep {
                    number,
                    name: sname,
                    status: sstatus,
                    conclusion: sconcl,
                    started_at: sstart,
                });
            }
        }
        out.push(ActionJob {
            id,
            name,
            status,
            conclusion,
            runner_name,
            html_url,
            started_at,
            completed_at,
            steps,
            log_tail: Vec::new(),
        });
    }
    out
}

fn run_gh_json(gh_bin: &str, endpoint: &str, timeout: Duration) -> Option<JVal> {
    let mut child = Command::new(gh_bin)
        .args(["api", endpoint])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let mut limited = stdout.take((MAX_JSON_BYTES + 1) as u64);
        let _ = limited.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    // 시간 초과 후 손자 프로세스가 파이프를 물고 있어도 join()으로 묶이지 않고 즉시 반환한다 (#702).
    let st = wait_child_with_timeout(&mut child, timeout)?;
    if !st.success() {
        return None;
    }
    let bytes = rx.recv_timeout(Duration::from_millis(250)).ok()?;
    if bytes.len() > MAX_JSON_BYTES {
        return None;
    }
    let text = String::from_utf8_lossy(&bytes);
    parse_json(text.trim())
}

fn lossy_utf8_capped(bytes: &[u8], max_bytes: usize) -> String {
    let slice = if bytes.len() > max_bytes {
        &bytes[..max_bytes]
    } else {
        bytes
    };
    match std::str::from_utf8(slice) {
        Ok(s) => s.to_string(),
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&slice[..e.valid_up_to()])
            .unwrap_or_default()
            .to_string(),
        Err(_) => {
            let mut s = String::from_utf8_lossy(slice).into_owned();
            while s.len() > max_bytes {
                s.pop();
            }
            s
        }
    }
}

fn truncate_utf8_safe(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// 유한 메모리 스트리밍으로 `Post job cleanup.` 이전의 마지막 `max_keep`줄만 유지한다.
/// 한 줄을 `MAX_RAW_LOG_LINE_BYTES`까지 읽어 전체 줄에 대해 cleanup 판정과 비밀 마스킹을 먼저 수행한 뒤
/// `MAX_LOG_LINE_BYTES`로 잘라, 512바이트 경계에 걸친 토큰이 누출되지 않게 한다 (#702).
fn read_bounded_log_stream<R: Read>(reader: R, max_keep: usize) -> (Vec<String>, bool) {
    let mut br = BufReader::new(reader);
    let mut ring: VecDeque<String> = VecDeque::with_capacity(max_keep);
    let mut stopped_early = false;
    let mut line_buf: Vec<u8> = Vec::with_capacity(MAX_LOG_LINE_BYTES);

    let push_line = |raw: &mut Vec<u8>, ring: &mut VecDeque<String>| -> bool {
        while matches!(raw.last(), Some(b'\n' | b'\r')) {
            raw.pop();
        }
        let full_line = lossy_utf8_capped(raw, MAX_RAW_LOG_LINE_BYTES);
        raw.clear();
        let no_ansi = strip_ansi(&full_line);
        let check = strip_gh_timestamp(&no_ansi);
        if is_cleanup_boundary(check.trim()) {
            return true;
        }
        let redacted = redact_sensitive_log_line(&no_ansi);
        let line = truncate_utf8_safe(&redacted, MAX_LOG_LINE_BYTES);
        if max_keep > 0 {
            if ring.len() == max_keep {
                ring.pop_front();
            }
            ring.push_back(line);
        }
        false
    };

    loop {
        let (consumed, found_nl) = match br.fill_buf() {
            Ok([]) => {
                if !line_buf.is_empty() {
                    let _ = push_line(&mut line_buf, &mut ring);
                }
                break;
            }
            Ok(chunk) => {
                if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
                    let slice = &chunk[..=pos];
                    if line_buf.len() < MAX_RAW_LOG_LINE_BYTES {
                        let room = MAX_RAW_LOG_LINE_BYTES - line_buf.len();
                        line_buf.extend_from_slice(&slice[..slice.len().min(room)]);
                    }
                    (pos + 1, true)
                } else {
                    if line_buf.len() < MAX_RAW_LOG_LINE_BYTES {
                        let room = MAX_RAW_LOG_LINE_BYTES - line_buf.len();
                        line_buf.extend_from_slice(&chunk[..chunk.len().min(room)]);
                    }
                    (chunk.len(), false)
                }
            }
            Err(_) => break,
        };
        br.consume(consumed);
        if found_nl && push_line(&mut line_buf, &mut ring) {
            stopped_early = true;
            break;
        }
    }
    (ring.into_iter().collect(), stopped_early)
}

fn fetch_job_log_once(
    gh_bin: &str,
    endpoint: &str,
    allow_esc: bool,
    timeout: Duration,
) -> Result<Option<Vec<String>>, bool> {
    let mut cmd = Command::new(gh_bin);
    cmd.arg("api").arg(endpoint);
    if allow_esc {
        cmd.arg("--allow-escape-sequences");
    }
    let mut child = match cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return Ok(None),
    };
    let stdout = match child.stdout.take() {
        Some(s) => s,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
    };
    let stderr = child.stderr.take();
    let (out_tx, out_rx) = mpsc::channel();
    thread::spawn(move || {
        let res = read_bounded_log_stream(stdout, MAX_LOG_RING_LINES);
        let _ = out_tx.send(res);
    });
    let (err_tx, err_rx) = mpsc::channel();
    thread::spawn(move || {
        let mut s = Vec::new();
        if let Some(e) = stderr {
            let _ = e.take(4096).read_to_end(&mut s);
        }
        let _ = err_tx.send(String::from_utf8_lossy(&s).into_owned());
    });
    let Some(st) = wait_child_with_timeout(&mut child, timeout) else {
        return Ok(None);
    };
    let (lines, stopped_early) = out_rx
        .recv_timeout(Duration::from_millis(250))
        .unwrap_or_default();
    let err_txt = err_rx
        .recv_timeout(Duration::from_millis(100))
        .unwrap_or_default();
    if !st.success() {
        if allow_esc && err_txt.contains("unknown flag") {
            return Err(true);
        }
        // Post job cleanup. 도달로 파이프를 일찍 닫아 SIGPIPE가 난 경우에는 빈 결과여도 수집된 꼬리를 확정한다 (#702).
        if stopped_early {
            return Ok(Some(lines));
        }
        return Ok(None);
    }
    Ok(Some(lines))
}

fn fetch_job_failure_log(
    gh_bin: &str,
    repo: &str,
    job_id: u64,
    timeout: Duration,
) -> Option<Vec<String>> {
    let endpoint = format!("repos/{repo}/actions/jobs/{job_id}/logs");
    let raw = match fetch_job_log_once(gh_bin, &endpoint, true, timeout) {
        Ok(Some(lines)) => lines,
        Err(true) => match fetch_job_log_once(gh_bin, &endpoint, false, timeout) {
            Ok(Some(lines)) => lines,
            _ => return None,
        },
        _ => return None,
    };
    Some(extract_action_failure_log(&raw, EXTRACT_KEEP_LINES))
}

fn trim_map_oldest<K: Ord + Clone, V>(map: &mut BTreeMap<K, V>, max_len: usize) {
    while map.len() > max_len {
        if let Some(first) = map.keys().next().cloned() {
            map.remove(&first);
        } else {
            break;
        }
    }
}

fn trim_set_oldest<K: Ord + Clone>(set: &mut BTreeSet<K>, max_len: usize) {
    while set.len() > max_len {
        if let Some(first) = set.iter().next().cloned() {
            set.remove(&first);
        } else {
            break;
        }
    }
}

/// URL 쿼리 값에 들어가는 문자열을 RFC 3986 기준으로 퍼센트 인코딩한다.
pub fn url_encode_query_component(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn run_finish_time(run: &ActionRun) -> i64 {
    run.updated_at.or(run.created_at).unwrap_or(0)
}

fn run_start_time(run: &ActionRun) -> i64 {
    run.created_at.or(run.updated_at).unwrap_or(0)
}

/// 같은 워크플로·같은 브랜치에서 실패 실행보다 뒤에 생성되었거나 뒤에 완료된 `success` 실행이 있으면 해소로 본다.
/// 재실행(`run_attempt > 1`)이 섞인 경우에도 `(완료 시각, run ID, attempt)` 튜플 비교로 같은 초 후속 성공까지 판별한다 (#630, #702).
pub fn is_superseded_by_success(failed: &ActionRun, completed: &[ActionRun]) -> bool {
    if failed.head_branch.is_empty() {
        return false;
    }
    let fail_done = run_finish_time(failed);
    let fail_start = run_start_time(failed);
    completed.iter().any(|c| {
        let same_wf = if failed.workflow_id != 0 {
            c.workflow_id == failed.workflow_id
        } else {
            c.workflow_id == 0 && c.name == failed.name
        };
        if !same_wf || c.head_branch != failed.head_branch || c.conclusion != "success" {
            return false;
        }
        if c.id == failed.id {
            return c.run_attempt > failed.run_attempt;
        }
        let c_done = run_finish_time(c);
        if failed.run_attempt > 1 || c.run_attempt > 1 {
            (c_done, c.id, c.run_attempt) > (fail_done, failed.id, failed.run_attempt)
        } else {
            let c_start = run_start_time(c);
            (c_start, c.id) > (fail_start, failed.id) || (c_done, c.id) > (fail_done, failed.id)
        }
    })
}

fn failure_dedup_key(run: &ActionRun) -> Option<(u64, String, String)> {
    if run.head_branch.is_empty() {
        return None;
    }
    if run.workflow_id != 0 {
        Some((run.workflow_id, String::new(), run.head_branch.clone()))
    } else {
        Some((0, run.name.clone(), run.head_branch.clone()))
    }
}

/// 진행 중(`in_progress`) 실행이 `max_total` 이상이어도 대기(`queued`/`waiting`/`requested`/`pending`) 실행 슬롯을
/// 예약해 대기 중 워크플로가 현황판에서 완전히 가려지지 않게 병합한다 (#702).
pub fn merge_active_and_queued_runs(
    in_progress: Vec<ActionRun>,
    queued: Vec<ActionRun>,
    max_total: usize,
) -> Vec<ActionRun> {
    if max_total == 0 {
        return Vec::new();
    }
    let mut seen = BTreeSet::new();
    let mut prog_unique = Vec::with_capacity(in_progress.len());
    for r in in_progress {
        if seen.insert(r.id) {
            prog_unique.push(r);
        }
    }
    let mut queued_unique = Vec::with_capacity(queued.len());
    for r in queued {
        if seen.insert(r.id) {
            queued_unique.push(r);
        }
    }

    let reserved_queued = if max_total >= 2 {
        queued_unique.len().min(2).min(max_total / 2)
    } else {
        0
    };
    let keep_prog = prog_unique
        .len()
        .min(max_total.saturating_sub(reserved_queued));
    let mut out: Vec<ActionRun> = prog_unique.into_iter().take(keep_prog).collect();
    let rem = max_total.saturating_sub(out.len());
    out.extend(queued_unique.into_iter().take(rem));
    out
}

/// 실패 후보 중 실행 중·만료·후속 성공으로 해소된 항목을 제외하고,
/// 같은 `(워크플로, 브랜치)`에서는 가장 최근 실패 1건만 남겨 최대 `max_failed`건 고른다 (#702).
pub fn filter_unresolved_failures<F>(
    mut candidates: Vec<ActionRun>,
    active_ids: &BTreeSet<u64>,
    cutoff: i64,
    max_failed: usize,
    mut is_resolved: F,
) -> Vec<ActionRun>
where
    F: FnMut(&ActionRun) -> bool,
{
    if max_failed == 0 {
        return Vec::new();
    }
    // 만료 판정과 정렬 모두 동일한 완료/갱신 시각(`updated_at` 우선)을 사용해 불일치를 없앤다 (#702).
    candidates.sort_by(|a, b| {
        (run_finish_time(b), b.id, b.run_attempt).cmp(&(
            run_finish_time(a),
            a.id,
            a.run_attempt,
        ))
    });
    let mut out = Vec::new();
    let mut seen_wf_branch: BTreeSet<(u64, String, String)> = BTreeSet::new();
    for run in candidates {
        if active_ids.contains(&run.id) {
            continue;
        }
        if run_finish_time(&run) < cutoff {
            continue;
        }
        if is_resolved(&run) {
            continue;
        }
        if let Some(key) = failure_dedup_key(&run) {
            if !seen_wf_branch.insert(key) {
                continue;
            }
        }
        out.push(run);
        if out.len() >= max_failed {
            break;
        }
    }
    out
}

pub struct ActionsTracker {
    repo: String,
    gh_bin: String,
    fail_window_secs: i64,
    timeout: Duration,
    failed_logs: BTreeMap<u64, Vec<String>>,
    failed_log_retries: BTreeMap<u64, u8>,
    completed_run_jobs: BTreeMap<(u64, u64), Vec<ActionJob>>,
    resolved_failed_runs: BTreeSet<(u64, u64)>,
}

impl ActionsTracker {
    pub fn new(repo: String, gh_bin: String, fail_hours: u64) -> Self {
        let fail_window_secs = i64::try_from(fail_hours)
            .unwrap_or(i64::MAX)
            .saturating_mul(3600);
        Self {
            repo,
            gh_bin,
            fail_window_secs,
            timeout: Duration::from_secs(DEFAULT_CMD_TIMEOUT_SECS),
            failed_logs: BTreeMap::new(),
            failed_log_retries: BTreeMap::new(),
            completed_run_jobs: BTreeMap::new(),
            resolved_failed_runs: BTreeSet::new(),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn is_configured(&self) -> bool {
        is_valid_repo(&self.repo)
    }

    /// 로그를 가져오되, 직후 404(`BlobNotFound`) 등 일시적 미업로드 상태에서는
    /// 최대 `MAX_EMPTY_LOG_RETRIES`회까지 다음 폴링 재시도를 허용한다.
    fn get_or_fetch_failed_log(&mut self, job_id: u64) -> (Vec<String>, bool) {
        if let Some(cached) = self.failed_logs.get(&job_id) {
            return (cached.clone(), true);
        }
        match fetch_job_failure_log(&self.gh_bin, &self.repo, job_id, self.timeout) {
            Some(log) if !log.is_empty() => {
                self.failed_log_retries.remove(&job_id);
                self.failed_logs.insert(job_id, log.clone());
                trim_map_oldest(&mut self.failed_logs, MAX_LOG_CACHE_ENTRIES);
                (log, true)
            }
            Some(empty_log) => {
                // HTTP 200으로 빈 로그(또는 노이즈만 있는 로그)가 확정된 경우 즉시 캐시
                self.failed_log_retries.remove(&job_id);
                self.failed_logs.insert(job_id, empty_log.clone());
                trim_map_oldest(&mut self.failed_logs, MAX_LOG_CACHE_ENTRIES);
                (empty_log, true)
            }
            None => {
                let tries = self
                    .failed_log_retries
                    .entry(job_id)
                    .and_modify(|n| *n = n.saturating_add(1))
                    .or_insert(1);
                let finalized = *tries >= MAX_EMPTY_LOG_RETRIES;
                if finalized {
                    self.failed_log_retries.remove(&job_id);
                    self.failed_logs.insert(job_id, Vec::new());
                    trim_map_oldest(&mut self.failed_logs, MAX_LOG_CACHE_ENTRIES);
                } else {
                    trim_map_oldest(&mut self.failed_log_retries, MAX_LOG_CACHE_ENTRIES);
                }
                (Vec::new(), finalized)
            }
        }
    }

    /// `total_count`를 확인해 31번째 이후의 실패 job도 누락되지 않도록 페이지를 순회한다 (#702).
    fn fetch_run_jobs_paginated(&self, run_id: u64) -> Option<Vec<ActionJob>> {
        let mut all_jobs = Vec::new();
        let mut seen_ids = BTreeSet::new();
        for page in 1..=MAX_JOB_PAGES {
            let ep = format!(
                "repos/{}/actions/runs/{run_id}/jobs?per_page={JOBS_PAGE_SIZE}&page={page}",
                self.repo
            );
            let Some(j_json) = run_gh_json(&self.gh_bin, &ep, self.timeout) else {
                return if page == 1 { None } else { Some(all_jobs) };
            };
            let total_count = j_json
                .get("total_count")
                .and_then(JVal::as_u64)
                .unwrap_or(0) as usize;
            let batch = parse_jobs_json(&j_json);
            let batch_len = batch.len();
            for job in batch {
                if seen_ids.insert(job.id) {
                    all_jobs.push(job);
                }
            }
            if batch_len < JOBS_PAGE_SIZE || (total_count > 0 && all_jobs.len() >= total_count) {
                break;
            }
            if total_count == 0 {
                break;
            }
        }
        Some(all_jobs)
    }

    /// GitHub Actions API를 1회 조회해 진행 중·대기 중·최근 실패 실행 상태를 반환한다.
    /// 기본 조회(`in_progress`)가 실패하면 `None`을 반환해 일시적 네트워크 장애 시 폴백한다.
    pub fn poll_once(&mut self, now: f64) -> Option<ActionsSnap> {
        if !self.is_configured() {
            return None;
        }
        let ep_prog = format!("repos/{}/actions/runs?status=in_progress&per_page=8", self.repo);
        let prog_json = run_gh_json(&self.gh_bin, &ep_prog, self.timeout)?;
        let in_progress = parse_runs_json(&prog_json);

        let mut waiting = Vec::new();
        for st in ["queued", "waiting", "requested", "pending"] {
            let ep_w = format!("repos/{}/actions/runs?status={st}&per_page=5", self.repo);
            if let Some(w_json) = run_gh_json(&self.gh_bin, &ep_w, self.timeout) {
                waiting.extend(parse_runs_json(&w_json));
            }
        }
        let mut active = merge_active_and_queued_runs(in_progress, waiting, MAX_ACTIVE_RUNS);

        let active_ids: BTreeSet<u64> = active.iter().map(|r| r.id).collect();
        for run in &mut active {
            if let Some(mut jobs) = self.fetch_run_jobs_paginated(run.id) {
                let mut fetched = 0usize;
                for job in &mut jobs {
                    if job.status == "completed"
                        && matches!(job.conclusion.as_str(), "failure" | "timed_out")
                        && fetched < MAX_FAILED_JOBS_PER_RUN
                    {
                        let (log, _) = self.get_or_fetch_failed_log(job.id);
                        job.log_tail = log;
                        fetched += 1;
                    }
                }
                run.jobs = jobs;
            }
        }

        let mut failed = Vec::new();
        if self.fail_window_secs > 0 {
            let cutoff = (now as i64).saturating_sub(self.fail_window_secs);
            let mut branch_success_cache: BTreeMap<(u64, String), Option<Vec<ActionRun>>> =
                BTreeMap::new();
            let repo = self.repo.clone();
            let gh_bin = self.gh_bin.clone();
            let timeout = self.timeout;
            let mut resolved_set = std::mem::take(&mut self.resolved_failed_runs);

            let mut all_candidates: Vec<ActionRun> = Vec::new();
            let mut seen_cand_ids: BTreeSet<(u64, u64)> = BTreeSet::new();

            for fail_status in ["failure", "timed_out"] {
                let mut status_seen = 0usize;
                for page in 1..=MAX_FAILURE_PAGES {
                    let ep_fail = format!(
                        "repos/{repo}/actions/runs?status={fail_status}&per_page={FAILURE_PAGE_SIZE}&page={page}"
                    );
                    let Some(f_json) = run_gh_json(&gh_bin, &ep_fail, timeout) else {
                        break;
                    };
                    let total_count = f_json
                        .get("total_count")
                        .and_then(JVal::as_u64)
                        .unwrap_or(0) as usize;
                    let batch = parse_runs_json(&f_json);
                    let batch_len = batch.len();
                    status_seen += batch_len;
                    let oldest_in_batch = batch.iter().map(run_finish_time).min().unwrap_or(0);
                    for r in batch {
                        if seen_cand_ids.insert((r.id, r.run_attempt)) {
                            all_candidates.push(r);
                        }
                    }
                    // 앞쪽 페이지 후보가 모두 해소된 경우에만 창 내 다음 페이지를 추가로 읽는다 (#702).
                    let probe = filter_unresolved_failures(
                        all_candidates.clone(),
                        &active_ids,
                        cutoff,
                        MAX_FAILED_RUNS,
                        |run| {
                            let run_key = (run.id, run.run_attempt);
                            if resolved_set.contains(&run_key) {
                                return true;
                            }
                            if run.workflow_id == 0 || run.head_branch.is_empty() {
                                return false;
                            }
                            let cache_key = (run.workflow_id, run.head_branch.clone());
                            let entry = branch_success_cache.entry(cache_key).or_insert_with(|| {
                                let encoded = url_encode_query_component(&run.head_branch);
                                let ep = format!(
                                    "repos/{repo}/actions/workflows/{}/runs?branch={encoded}&status=success&per_page=5",
                                    run.workflow_id
                                );
                                run_gh_json(&gh_bin, &ep, timeout).map(|v| parse_runs_json(&v))
                            });
                            let resolved = entry
                                .as_ref()
                                .map(|succ| is_superseded_by_success(run, succ))
                                .unwrap_or(false);
                            if resolved {
                                resolved_set.insert(run_key);
                                trim_set_oldest(&mut resolved_set, MAX_RESOLVED_CACHE_ENTRIES);
                            }
                            resolved
                        },
                    );
                    if probe.len() >= MAX_FAILED_RUNS
                        || batch_len < FAILURE_PAGE_SIZE
                        || total_count == 0
                        || status_seen >= total_count
                        || oldest_in_batch < cutoff
                    {
                        break;
                    }
                }
            }

            let unresolved = filter_unresolved_failures(
                all_candidates,
                &active_ids,
                cutoff,
                MAX_FAILED_RUNS,
                |run| {
                    let run_key = (run.id, run.run_attempt);
                    if resolved_set.contains(&run_key) {
                        return true;
                    }
                    if run.workflow_id == 0 || run.head_branch.is_empty() {
                        return false;
                    }
                    let cache_key = (run.workflow_id, run.head_branch.clone());
                    let entry = branch_success_cache.entry(cache_key).or_insert_with(|| {
                        let encoded = url_encode_query_component(&run.head_branch);
                        let ep = format!(
                            "repos/{repo}/actions/workflows/{}/runs?branch={encoded}&status=success&per_page=5",
                            run.workflow_id
                        );
                        run_gh_json(&gh_bin, &ep, timeout).map(|v| parse_runs_json(&v))
                    });
                    let resolved = entry
                        .as_ref()
                        .map(|succ| is_superseded_by_success(run, succ))
                        .unwrap_or(false);
                    if resolved {
                        resolved_set.insert(run_key);
                        trim_set_oldest(&mut resolved_set, MAX_RESOLVED_CACHE_ENTRIES);
                    }
                    resolved
                },
            );
            self.resolved_failed_runs = resolved_set;

            for mut run in unresolved {
                let key = (run.id, run.run_attempt);
                if let Some(cached_jobs) = self.completed_run_jobs.get(&key) {
                    run.jobs = cached_jobs.clone();
                } else if let Some(mut jobs) = self.fetch_run_jobs_paginated(run.id) {
                    let mut fetched = 0usize;
                    let mut all_logs_final = true;
                    for job in &mut jobs {
                        if matches!(job.conclusion.as_str(), "failure" | "timed_out")
                            && fetched < MAX_FAILED_JOBS_PER_RUN
                        {
                            let (log, finalized) = self.get_or_fetch_failed_log(job.id);
                            job.log_tail = log;
                            if !finalized {
                                all_logs_final = false;
                            }
                            fetched += 1;
                        }
                    }
                    if all_logs_final {
                        self.completed_run_jobs.insert(key, jobs.clone());
                        trim_map_oldest(
                            &mut self.completed_run_jobs,
                            MAX_RUN_JOBS_CACHE_ENTRIES,
                        );
                    }
                    run.jobs = jobs;
                }
                failed.push(run);
            }
        }

        Some(ActionsSnap { active, failed })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utc_iso8601;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    #[test]
    fn test_repo_validation() {
        assert!(is_valid_repo("klaw-lean4/klaw-lean4"));
        assert!(is_valid_repo("org_1/repo.name-2"));
        assert!(!is_valid_repo(""));
        assert!(!is_valid_repo("only-owner"));
        assert!(!is_valid_repo("a/b/c"));
        assert!(!is_valid_repo("../evil"));
        assert!(!is_valid_repo("owner/..."));
        assert!(!is_valid_repo("-owner/repo"));
        assert!(!is_valid_repo("owner/-repo"));
        assert!(!is_valid_repo("owner/repo?foo=bar"));
        assert!(!is_valid_repo("owner/repo name"));
    }

    #[test]
    fn test_iso8601_round_trip_and_strict_calendar_702() {
        let samples = [
            ("1970-01-01T00:00:00Z", 0),
            ("2026-12-16T06:11:11Z", 1797401471),
            ("2026-12-16T06:11:11.1234567Z", 1797401471),
            ("2026-12-16T15:11:11+09:00", 1797401471),
            ("2026-12-16T01:11:11-05:00", 1797401471),
            ("2024-02-29T23:59:59+00:00", 1709251199),
        ];
        for (s, expected) in samples {
            let ts = parse_iso8601_utc(s).expect(s);
            assert_eq!(ts, expected, "input={s}");
            assert_eq!(utc_iso8601(ts), utc_iso8601(expected));
        }
        for bad in [
            "not-a-date",
            "2026-13-01T00:00:00Z",
            "2026-02-29T00:00:00Z",
            "2026-02-30T00:00:00Z",
            "2026-04-31T00:00:00Z",
            "2100-02-29T00:00:00Z",
            "2026-2-03T00:00:00Z",
            "2026-02-3T00:00:00Z",
            "2026-02-03T1:00:00Z",
            "2026-02-03T01:00:60Z",
            "2026-02-03T01:00:00.Z",
            "2026-02-03T01:00:00.abcZ",
            "+2026-01-01T00:00:00Z",
            "-0001-01-01T00:00:00Z",
            "999999999999999-01-01T00:00:00Z",
            "2026-01-01T00:00:00+25:00",
        ] {
            assert_eq!(parse_iso8601_utc(bad), None, "must reject {bad}");
        }
    }

    #[test]
    fn test_strip_ansi_utf8_safe_and_timestamp() {
        assert_eq!(
            strip_ansi("\x1b[31;1m오류\x1b[0m\x1b(B: 실패 \x1b]0;title\x07끝"),
            "오류: 실패 끝"
        );
        // DCS (`ESC P`) 및 APC (`ESC _`) 문자열 시퀀스 본문이 로그에 남지 않아야 한다 (#702)
        assert_eq!(
            strip_ansi("앞\x1bPdcs-hidden-payload\x1b\\중간\x1b_apc-hidden\x07뒤"),
            "앞중간뒤"
        );
        // 미완결 CSI 시퀀스 뒤에 한글이 와도 삼키지 않아야 한다
        assert_eq!(strip_ansi("\x1b[31한글보존"), "한글보존");
        let sample_secret = format!(
            "err at /{}/workspace/run and {}OC=mysecret123 token {}_{}",
            "data", "?", "ghp", "0123456789abcdefghij"
        );
        assert_eq!(
            redact_sensitive_log_line(&sample_secret),
            "err at <workspace> and ?OC=[REDACTED] token [REDACTED_GH_TOKEN]"
        );
        // 대소문자 무시·경계 기반·JSON 필드 OC 마스킹 (#540, #631)
        assert_eq!(
            mask_query_oc("?oc=sec1&OC=sec2 OC=sec3 doc=keep {\"oc\": \"sec4\"}"),
            "?oc=[REDACTED]&OC=[REDACTED] OC=[REDACTED] doc=keep {\"oc\": \"[REDACTED]\"}"
        );
        // 환경변수 형태 KLAW_OC / LAW_OC (따옴표 포함) 및 JSON 키 마스킹 (#631)
        assert_eq!(
            mask_query_oc(
                "KLAW_OC=secret1 LAW_OC=secret2 klaw_oc=\"sec 3\" law_oc='sec4' mylaw_oc=keep {\"KLAW_OC\": \"sec5\", \"LAW_OC\": \"sec6\"}"
            ),
            "KLAW_OC=[REDACTED] LAW_OC=[REDACTED] klaw_oc=\"[REDACTED]\" law_oc='[REDACTED]' mylaw_oc=keep {\"KLAW_OC\": \"[REDACTED]\", \"LAW_OC\": \"[REDACTED]\"}"
        );
        // UTF-16 서러게이트 페어 디코딩 (#540)
        assert_eq!(
            parse_json(r#"{"emoji":"\uD83D\uDE00","ok":"가"}"#)
                .and_then(|v| v.get("emoji").and_then(|x| x.as_str()).map(String::from)),
            Some("😀".to_string())
        );
        assert_eq!(
            strip_gh_timestamp("\u{feff}2026-12-15T10:14:23.0322401Z Failed to connect"),
            "Failed to connect"
        );
        assert_eq!(strip_gh_timestamp("plain line without ts"), "plain line without ts");
        // 구두점 위치만 날짜 모양인 일반 줄은 앞머리를 벗기면 안 된다 (#702)
        let fake_ts = "abcd-ef-ghTij:kl:mnZ keep-this-prefix";
        assert_eq!(strip_gh_timestamp(fake_ts), fake_ts);
        let bad_cal_ts = "2026-02-30T10:14:23Z keep-bad-date";
        assert_eq!(strip_gh_timestamp(bad_cal_ts), bad_cal_ts);
    }

    #[test]
    fn test_redaction_covers_bearer_auth_passwords_jwt_paths_webhooks_and_boundary_702() {
        let jwt = concat!("eyJhbGciOiJIUzI1NiJ9", ".", "eyJzdWIiOiIxMjM0NTYifQ", ".", "SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c");
        let wh_canary = concat!("https://canary.discord.com/", "api/webhooks/111/secret_wh_tok");
        let wh_ptb = concat!("https://ptb.discordapp.com/", "api/v10/webhooks/222/secret_wh_tok2");
        let line = format!(
            "Bearer tok_abcdef123 Authorization: Bot bot_placeholder_99 password=pass_val_1 api_key: key_val_2 OC: oc_colon OC = oc_space 'oc': 'sq_sec' {{\"oc\": 987654}} {jwt} /{}/sub/file \"/{}/Alice Smith/my dir/secret.txt\" C:\\Users\\Bob Lee\\AppData\\cfg.ini {wh_canary} {wh_ptb}",
            "root", "Users"
        );
        let red = redact_sensitive_log_line(&line);
        for leaked in [
            "tok_abcdef123",
            "bot_placeholder_99",
            "pass_val_1",
            "key_val_2",
            "oc_colon",
            "oc_space",
            "sq_sec",
            "987654",
            "eyJhbGciOiJIUzI1NiJ9",
            "SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c",
            "/root/sub",
            "Alice Smith",
            "my dir/secret.txt",
            "Bob Lee",
            "cfg.ini",
            "secret_wh_tok",
        ] {
            assert!(!red.contains(leaked), "leaked `{leaked}` in `{red}`");
        }

        // 500바이트 뒤에 놓여 512바이트 절단 경계에 걸치는 토큰도 절단 전에 완전히 마스킹되어야 한다 (#702)
        let boundary_tok = format!("{}_{}", "ghp", "0123456789abcdefghij");
        let boundary_line = format!("{} {}\n", "x".repeat(500), boundary_tok);
        let (stream_lines, _) = read_bounded_log_stream(boundary_line.as_bytes(), 4);
        assert_eq!(stream_lines.len(), 1);
        assert!(stream_lines[0].len() <= MAX_LOG_LINE_BYTES);
        assert!(
            !stream_lines[0].contains("ghp_") && !stream_lines[0].contains("01234567"),
            "512B 경계 토큰 누출: {}",
            stream_lines[0]
        );
    }

    #[test]
    fn test_extract_failure_log_stops_before_cleanup_even_when_only_noise_702() {
        let raw: Vec<String> = vec![
            "2026-12-15T10:14:22.9401710Z ##[group]Run scripts/check.sh",
            "2026-12-15T10:14:22.9435203Z shell: /usr/bin/bash -e {0}",
            "2026-12-15T10:14:22.9436204Z ##[endgroup]",
            "2026-12-15T10:14:23.0100000Z \x1b[36;1m[step 3] rust test\x1b[0m",
            "2026-12-15T10:14:23.0322401Z Failed to connect to bus: No such file or directory",
            "2026-12-15T10:14:23.5345173Z ##[error]Process completed with exit code 1.",
            "2026-12-15T10:14:23.5597661Z Post job cleanup.",
            "2026-12-15T10:14:23.6359580Z [command]/usr/bin/git version",
            "2026-12-15T10:14:23.8500003Z ##[warning]Node.js 20 is deprecated.",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let got = extract_action_failure_log(&raw, 4);
        assert_eq!(
            got,
            vec![
                "[step 3] rust test",
                "Failed to connect to bus: No such file or directory",
                "[error] Process completed with exit code 1.",
            ]
        );

        // 앞부분이 노이즈뿐이어도 Post job cleanup. 이후 정리 구간을 실패 로그로 모으면 안 된다 (#702)
        let noise_then_cleanup: Vec<String> = vec![
            "2026-12-15T10:14:22.9401710Z ##[group]Set up",
            "2026-12-15T10:14:22.9435203Z ##[debug]runner debug",
            "2026-12-15T10:14:22.9436204Z ##[endgroup]",
            "2026-12-15T10:14:23.5597661Z Post job cleanup.",
            "2026-12-15T10:14:23.6359580Z [command]/usr/bin/git clean -ffdx",
            "2026-12-15T10:14:23.7000000Z ##[warning]cleanup warning should not leak",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert!(extract_action_failure_log(&noise_then_cleanup, 12).is_empty());

        let immediate_cleanup = "2026-12-16T06:01:00.0000000Z Post job cleanup.\n2026-12-16T06:01:01.0000000Z after-cleanup\n";
        let (ring_lines, stopped) = read_bounded_log_stream(immediate_cleanup.as_bytes(), 10);
        assert!(stopped);
        assert!(ring_lines.is_empty());
    }

    #[test]
    fn test_read_bounded_log_stream_respects_ring_and_cleanup() {
        let mut payload = String::new();
        for i in 0..50 {
            payload.push_str(&format!("2026-12-16T06:00:{:02}.0000000Z line-{i}\n", i % 60));
        }
        payload.push_str("2026-12-16T06:01:00.0000000Z Post job cleanup.\n");
        payload.push_str("2026-12-16T06:01:01.0000000Z should-not-appear\n");
        let (lines, stopped_early) = read_bounded_log_stream(payload.as_bytes(), 5);
        assert!(stopped_early);
        assert_eq!(lines.len(), 5);
        assert!(lines.last().unwrap().ends_with("line-49"));
        assert!(!lines.iter().any(|l| l.contains("should-not-appear")));

        // 개행 없는 초대형 멀티바이트 UTF-8 단일 줄도 MAX_LOG_LINE_BYTES 이하의 유효 UTF-8 경계로 안전하게 절단된다
        let huge_utf8 = "가".repeat(2000);
        let (huge_lines, _) = read_bounded_log_stream(huge_utf8.as_bytes(), 3);
        assert_eq!(huge_lines.len(), 1);
        assert!(huge_lines[0].len() <= MAX_LOG_LINE_BYTES);
        assert!(!huge_lines[0].contains('\u{fffd}'));
    }

    #[test]
    fn test_parse_runs_and_jobs_json_rejects_invalid_ids_702() {
        let rj = parse_json(
            r#"{
                "workflow_runs": [
                    {"id": -5, "name": "neg"},
                    {"id": 0, "name": "zero"},
                    {"id": 12.75, "name": "frac"},
                    {
                        "id": 49732576697,
                        "workflow_id": 448226337,
                        "run_attempt": 1,
                        "name": "check",
                        "head_branch": "dev/feat-x",
                        "head_sha": "3e1646597374f25a96b98fd82b5ea54eebbceb7f",
                        "event": "pull_request",
                        "status": "in_progress",
                        "conclusion": null,
                        "html_url": "https://github.com/o/r/actions/runs/49732576697",
                        "created_at": "2026-12-16T06:10:50Z",
                        "updated_at": "2026-12-16T06:11:11Z"
                    }
                ]
            }"#,
        )
        .unwrap();
        let runs = parse_runs_json(&rj);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].id, 49732576697);
        assert_eq!(runs[0].workflow_id, 448226337);
        assert_eq!(runs[0].head_sha, "3e1646597374");
        assert_eq!(runs[0].updated_at, Some(1797401471));

        let jj = parse_json(
            r#"{
                "jobs": [
                    {"id": -1, "name": "bad-neg"},
                    {"id": 3.14, "name": "bad-frac"},
                    {
                        "id": 153201921261,
                        "name": "check",
                        "status": "in_progress",
                        "conclusion": null,
                        "runner_name": "GitHub Actions 1000004171",
                        "html_url": "https://github.com/o/r/actions/runs/49732576697/job/153201921261",
                        "started_at": "2026-12-16T06:10:53Z",
                        "completed_at": null,
                        "steps": [
                            {"number": 1, "name": "Set up job", "status": "completed", "conclusion": "success", "started_at": "2026-12-16T06:10:53Z"},
                            {"number": 2, "name": "scripts/check.sh", "status": "in_progress", "conclusion": null, "started_at": "2026-12-16T06:11:11Z"}
                        ]
                    }
                ]
            }"#,
        )
        .unwrap();
        let jobs = parse_jobs_json(&jj);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].id, 153201921261);
        assert_eq!(jobs[0].steps.len(), 2);
        assert_eq!(jobs[0].steps[1].name, "scripts/check.sh");
        assert_eq!(jobs[0].steps[1].started_at, Some(1797401471));
    }

    fn make_run(
        id: u64,
        workflow_id: u64,
        name: &str,
        branch: &str,
        conclusion: &str,
        created_at: i64,
        updated_at: i64,
    ) -> ActionRun {
        ActionRun {
            id,
            workflow_id,
            run_attempt: 1,
            name: name.to_string(),
            head_branch: branch.to_string(),
            head_sha: "abcdef123456".to_string(),
            event: "pull_request".to_string(),
            status: "completed".to_string(),
            conclusion: conclusion.to_string(),
            html_url: format!("https://github.com/o/r/actions/runs/{id}"),
            created_at: Some(created_at),
            updated_at: Some(updated_at),
            jobs: Vec::new(),
        }
    }

    #[test]
    fn test_url_encode_query_component() {
        assert_eq!(
            url_encode_query_component("dev/fix-548-guide-build-out"),
            "dev%2Ffix-548-guide-build-out"
        );
        assert_eq!(
            url_encode_query_component("feat/a#b?c&d e"),
            "feat%2Fa%23b%3Fc%26d%20e"
        );
        assert_eq!(url_encode_query_component("dev/한글"), "dev%2F%ED%95%9C%EA%B8%80");
    }

    #[test]
    fn test_is_superseded_by_success_cases() {
        let failed = make_run(100, 448226337, "guide-pdf", "dev/fix-548", "failure", 1000, 1060);
        let newer_ok = make_run(105, 448226337, "guide-pdf", "dev/fix-548", "success", 1300, 1360);
        assert!(is_superseded_by_success(&failed, &[newer_ok]));

        let older_ok = make_run(90, 450067907, "corpus-build", "develop", "success", 500, 600);
        let newer_fail = make_run(110, 450067907, "corpus-build", "develop", "failure", 1500, 1600);
        assert!(!is_superseded_by_success(&newer_fail, &[older_ok]));

        let cancelled = make_run(106, 448226337, "guide-pdf", "dev/fix-548", "cancelled", 1400, 1410);
        let skipped = make_run(107, 448226337, "guide-pdf", "dev/fix-548", "skipped", 1420, 1425);
        let other_branch = make_run(108, 448226337, "guide-pdf", "develop", "success", 1500, 1550);
        let other_wf = make_run(109, 999999, "check", "dev/fix-548", "success", 1500, 1550);
        assert!(!is_superseded_by_success(
            &failed,
            &[cancelled, skipped, other_branch, other_wf]
        ));

        let slow_old_fail = make_run(200, 448226337, "guide-pdf", "dev/a", "failure", 1000, 2000);
        let fast_new_ok = make_run(205, 448226337, "guide-pdf", "dev/a", "success", 1100, 1500);
        assert!(is_superseded_by_success(&slow_old_fail, &[fast_new_ok]));

        // 먼저 시작했으나 실패보다 늦게 끝난 성공 실행도 해소로 인정한다 (#702)
        let early_start_late_ok = make_run(195, 448226337, "guide-pdf", "dev/b", "success", 900, 2500);
        let fast_fail = make_run(200, 448226337, "guide-pdf", "dev/b", "failure", 1000, 1200);
        assert!(is_superseded_by_success(&fast_fail, &[early_start_late_ok]));

        // 재실행(attempt 2) 실패와 같은 초에 뒤이어 성공한 새 실행(더 큰 ID)도 해소로 본다 (#702)
        let mut rerun_fail = make_run(100, 448226337, "check", "develop", "failure", 1000, 3000);
        rerun_fail.run_attempt = 2;
        let earlier_ok = make_run(105, 448226337, "check", "develop", "success", 2000, 2100);
        assert!(!is_superseded_by_success(&rerun_fail, &[earlier_ok.clone()]));
        let same_sec_later_ok = make_run(110, 448226337, "check", "develop", "success", 3000, 3000);
        assert!(is_superseded_by_success(&rerun_fail, &[same_sec_later_ok]));

        let mut same_id_attempt3_ok = make_run(100, 448226337, "check", "develop", "success", 1000, 3500);
        same_id_attempt3_ok.run_attempt = 3;
        assert!(is_superseded_by_success(&rerun_fail, &[same_id_attempt3_ok]));
    }

    #[test]
    fn test_resolved_cache_separates_run_attempts() {
        let mut tracker = ActionsTracker::new("o/r".into(), "gh".into(), 24);
        tracker.resolved_failed_runs.insert((100, 1));
        assert!(tracker.resolved_failed_runs.contains(&(100, 1)));
        assert!(!tracker.resolved_failed_runs.contains(&(100, 2)));

        let old_fail = make_run(105, 1, "check", "develop", "failure", 2000, 2050);
        let mut rerun_fail = make_run(100, 1, "check", "develop", "failure", 1000, 3000);
        rerun_fail.run_attempt = 2;
        let got = filter_unresolved_failures(
            vec![old_fail, rerun_fail],
            &BTreeSet::new(),
            500,
            MAX_FAILED_RUNS,
            |r| tracker.resolved_failed_runs.contains(&(r.id, r.run_attempt)),
        );
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, 100);
        assert_eq!(got[0].run_attempt, 2);
    }

    #[test]
    fn test_filter_unresolved_failures_dedup_cap_zero_and_window_overflow_702() {
        let resolved_fail = make_run(100, 1, "guide-pdf", "dev/fix-548", "failure", 1000, 1050);
        let repeat_old = make_run(101, 2, "check", "dev/pr-a", "failure", 1100, 1150);
        let repeat_new = make_run(102, 2, "check", "dev/pr-a", "failure", 1200, 1250);
        let active_fail = make_run(103, 3, "check", "dev/pr-b", "failure", 1300, 1350);
        let expired_fail = make_run(99, 4, "check", "dev/old", "failure", 100, 150);
        let other_fail = make_run(104, 5, "corpus-build", "develop", "failure", 1180, 1220);

        // max_failed=0이면 즉시 빈 벡터를 반환해야 한다 (#702)
        assert!(filter_unresolved_failures(
            vec![repeat_new.clone()],
            &BTreeSet::new(),
            0,
            0,
            |_| false
        )
        .is_empty());

        let active_ids = BTreeSet::from([103]);
        let got = filter_unresolved_failures(
            vec![
                resolved_fail,
                repeat_old,
                repeat_new,
                active_fail,
                expired_fail,
                other_fail,
            ],
            &active_ids,
            500,
            MAX_FAILED_RUNS,
            |r| r.id == 100,
        );
        let ids: Vec<u64> = got.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![102, 104]);

        // 초대형 fail_hours가 음수 창으로 뒤집히지 않아야 한다 (#702)
        let huge_tracker = ActionsTracker::new("o/r".into(), "gh".into(), u64::MAX);
        assert_eq!(huge_tracker.fail_window_secs, i64::MAX);
    }

    #[test]
    fn test_merge_active_and_queued_reserves_waiting_slot_702() {
        let in_prog: Vec<ActionRun> = (1..=6)
            .map(|id| {
                let mut r = make_run(id, 1, "check", "dev/p", "", 1000, 1010);
                r.status = "in_progress".to_string();
                r
            })
            .collect();
        let mut waiting_run = make_run(99, 2, "guide-pdf", "dev/w", "", 1020, 1020);
        waiting_run.status = "waiting".to_string();

        let merged = merge_active_and_queued_runs(in_prog, vec![waiting_run], MAX_ACTIVE_RUNS);
        assert_eq!(merged.len(), MAX_ACTIVE_RUNS);
        assert!(
            merged.iter().any(|r| r.id == 99 && r.status == "waiting"),
            "진행 중 6건이어도 대기 1건이 표시되어야 함: {merged:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_poll_once_waiting_timed_out_pagination_and_hanging_gh_timeout_702() {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("klaw-ops-gh-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 가짜 gh 1: 진행 중 6건 + waiting 1건 + timed_out 실패 1건(35번째 job이 실패) 응답
        let mut jobs_p1 = Vec::new();
        for jid in 1..=50 {
            let concl = if jid == 35 { "timed_out" } else { "success" };
            jobs_p1.push(format!(
                "{{\"id\":{jid},\"name\":\"job-{jid}\",\"status\":\"completed\",\"conclusion\":\"{concl}\",\"runner_name\":\"GitHub Actions\",\"html_url\":\"https://github.com/o/r/job/{jid}\",\"steps\":[]}}"
            ));
        }
        let jobs_json = format!("{{\"total_count\":50,\"jobs\":[{}]}}", jobs_p1.join(","));
        let jobs_file = dir.join("jobs.json");
        std::fs::write(&jobs_file, jobs_json).unwrap();

        let fake_gh = dir.join("fake-gh.sh");
        let script = format!(
            r#"#!/usr/bin/env bash
ep="$2"
case "$ep" in
  *"status=in_progress"*)
    cat <<'EOF'
{{"total_count":6,"workflow_runs":[
  {{"id":1,"workflow_id":10,"name":"ci","head_branch":"b1","status":"in_progress","created_at":"2026-12-16T06:00:00Z","updated_at":"2026-12-16T06:01:00Z"}},
  {{"id":2,"workflow_id":10,"name":"ci","head_branch":"b2","status":"in_progress","created_at":"2026-12-16T06:00:00Z","updated_at":"2026-12-16T06:01:00Z"}},
  {{"id":3,"workflow_id":10,"name":"ci","head_branch":"b3","status":"in_progress","created_at":"2026-12-16T06:00:00Z","updated_at":"2026-12-16T06:01:00Z"}},
  {{"id":4,"workflow_id":10,"name":"ci","head_branch":"b4","status":"in_progress","created_at":"2026-12-16T06:00:00Z","updated_at":"2026-12-16T06:01:00Z"}},
  {{"id":5,"workflow_id":10,"name":"ci","head_branch":"b5","status":"in_progress","created_at":"2026-12-16T06:00:00Z","updated_at":"2026-12-16T06:01:00Z"}},
  {{"id":6,"workflow_id":10,"name":"ci","head_branch":"b6","status":"in_progress","created_at":"2026-12-16T06:00:00Z","updated_at":"2026-12-16T06:01:00Z"}}
]}}
EOF
    ;;
  *"status=waiting"*)
    echo '{{"total_count":1,"workflow_runs":[{{"id":77,"workflow_id":11,"name":"deploy","head_branch":"main","status":"waiting","created_at":"2026-12-16T06:05:00Z","updated_at":"2026-12-16T06:05:00Z"}}]}}'
    ;;
  *"status=timed_out"*)
    echo '{{"total_count":1,"workflow_runs":[{{"id":88,"workflow_id":12,"name":"nightly","head_branch":"develop","status":"completed","conclusion":"timed_out","created_at":"2026-12-16T06:02:00Z","updated_at":"2026-12-16T06:10:00Z"}}]}}'
    ;;
  *"runs/88/jobs"*)
    cat '{}'
    ;;
  *"jobs/35/logs"*)
    printf '2026-12-16T06:10:00.0000000Z ##[error]Job timed out after 30m\n2026-12-16T06:10:01.0000000Z Post job cleanup.\n'
    ;;
  *"/jobs"*)
    echo '{{"total_count":0,"jobs":[]}}'
    ;;
  *)
    echo '{{"total_count":0,"workflow_runs":[]}}'
    ;;
esac
"#,
            jobs_file.display()
        );
        std::fs::write(&fake_gh, script).unwrap();
        std::fs::set_permissions(&fake_gh, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut tracker = ActionsTracker::new(
            "klaw-lean4/klaw-lean4".into(),
            fake_gh.to_string_lossy().into_owned(),
            24,
        );
        let snap = tracker.poll_once(1797402000.0).expect("poll_once ok");
        assert!(snap.active.iter().any(|r| r.id == 77 && r.status == "waiting"));
        assert_eq!(snap.failed.len(), 1);
        assert_eq!(snap.failed[0].id, 88);
        let j35 = snap.failed[0]
            .jobs
            .iter()
            .find(|j| j.id == 35)
            .expect("35번째 job 수집");
        assert_eq!(j35.log_tail, vec!["[error] Job timed out after 30m"]);

        // 가짜 gh 2: 손자 프로세스가 stdout을 붙잡고 멈춰도 타임아웃 내에 반환해야 한다 (#702)
        let hang_gh = dir.join("hang-gh.sh");
        std::fs::write(&hang_gh, "#!/usr/bin/env bash\n(sleep 30) &\nsleep 30\n").unwrap();
        std::fs::set_permissions(&hang_gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut hang_tracker = ActionsTracker::new(
            "klaw-lean4/klaw-lean4".into(),
            hang_gh.to_string_lossy().into_owned(),
            24,
        )
        .with_timeout(Duration::from_millis(150));
        let t0 = Instant::now();
        assert!(hang_tracker.poll_once(1797402000.0).is_none());
        assert!(t0.elapsed() < Duration::from_secs(3));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
