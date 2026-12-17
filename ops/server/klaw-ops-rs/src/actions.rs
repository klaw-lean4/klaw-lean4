//! GitHub Actions 실행 현황·단계 진행·실패 로그 수집기 (무의존성 순수 std Rust, #516).
//! `gh api`로 진행 중·대기 중·최근 실패 워크플로와 job/step 상태를 읽고,
//! 완료된 실패 job은 스트리밍 링버퍼로 로그 꼬리를 유한 메모리 안에서 추출한다.

use crate::{parse_json, JVal};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const MAX_ACTIVE_RUNS: usize = 6;
const MAX_FAILED_RUNS: usize = 2;
const MAX_FAILURE_CANDIDATES: usize = 10;
const MAX_FAILED_JOBS_PER_RUN: usize = 2;
const MAX_JSON_BYTES: usize = 4 * 1024 * 1024;
const MAX_LOG_DRAIN_BYTES: usize = 64 * 1024 * 1024;
const MAX_LOG_LINE_BYTES: usize = 512;
const MAX_LOG_RING_LINES: usize = 256;
const MAX_LOG_CACHE_ENTRIES: usize = 48;
const MAX_RUN_JOBS_CACHE_ENTRIES: usize = 32;
const MAX_RESOLVED_CACHE_ENTRIES: usize = 64;
const DEFAULT_CMD_TIMEOUT_SECS: u64 = 15;
const EXTRACT_KEEP_LINES: usize = 12;
const MAX_EMPTY_LOG_RETRIES: u8 = 3;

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

/// `owner/repo` 형식 검증 (경로 이탈·쿼리 인젝션 방지).
pub fn is_valid_repo(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    if owner.is_empty() || name.is_empty() || name.contains('/') {
        return false;
    }
    let valid_part = |s: &str| {
        s != "."
            && s != ".."
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    valid_part(owner) && valid_part(name)
}

/// ISO-8601 UTC 타임스탬프(`2026-12-16T06:11:11Z` 또는 소수 초 포함)를 Unix 초로 변환한다.
pub fn parse_iso8601_utc(s: &str) -> Option<i64> {
    let s = s.trim();
    let core = s
        .strip_suffix('Z')
        .or_else(|| s.strip_suffix("+00:00"))?;
    let (date_part, time_part) = core.split_once('T')?;
    let mut dp = date_part.split('-');
    let y: i64 = dp.next()?.parse().ok()?;
    if !(0..=9999).contains(&y) {
        return None;
    }
    let m: u32 = dp.next()?.parse().ok()?;
    let d: u32 = dp.next()?.parse().ok()?;
    if dp.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let hms_part = time_part.split('.').next()?;
    let mut tp = hms_part.split(':');
    let hh: i64 = tp.next()?.parse().ok()?;
    let mm: i64 = tp.next()?.parse().ok()?;
    let ss: i64 = tp.next()?.parse().ok()?;
    if tp.next().is_some() || !(0..=23).contains(&hh) || !(0..=59).contains(&mm) || !(0..=60).contains(&ss) {
        return None;
    }
    let days = days_from_civil(y, m, d);
    Some(days * 86400 + hh * 3600 + mm * 60 + ss)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe as i64 - 719468
}

/// ANSI CSI/OSC/nF 이스케이프 시퀀스를 UTF-8 안전하게 제거한다.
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
                Some(']') => {
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ch == '\x07' {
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
        out.push(c);
    }
    out
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

fn mask_prefix_tokens(input: &str, prefix: &str, min_tail: usize, replacement: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(prefix) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + prefix.len()..];
        let tail_len: usize = after
            .chars()
            .take_while(|&c| is_token_char(c))
            .map(char::len_utf8)
            .sum();
        if tail_len >= min_tail {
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

fn mask_path_prefix(input: &str, prefix: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(prefix) {
        let valid_boundary = pos == 0
            || !rest[..pos]
                .chars()
                .next_back()
                .map(|c| c.is_ascii_alphanumeric() || c == '_')
                .unwrap_or(false);
        if !valid_boundary {
            out.push_str(&rest[..pos + prefix.len()]);
            rest = &rest[pos + prefix.len()..];
            continue;
        }
        out.push_str(&rest[..pos]);
        let after = &rest[pos + prefix.len()..];
        let seg_len: usize = after
            .chars()
            .take_while(|&c| {
                !c.is_whitespace() && !matches!(c, '"' | '\'' | ')' | ']' | '}' | ',' | ';' | ':')
            })
            .map(char::len_utf8)
            .sum();
        out.push_str(replacement);
        rest = &after[seg_len..];
    }
    out.push_str(rest);
    out
}

fn match_ascii_ci(bytes: &[u8], pos: usize, needle: &[u8]) -> bool {
    pos + needle.len() <= bytes.len()
        && bytes[pos..pos + needle.len()]
            .iter()
            .zip(needle.iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn match_oc_key_len(bytes: &[u8], pos: usize) -> Option<usize> {
    for key in [b"klaw_oc".as_slice(), b"law_oc".as_slice(), b"oc".as_slice()] {
        if match_ascii_ci(bytes, pos, key) {
            return Some(key.len());
        }
    }
    None
}

fn mask_query_oc(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        // JSON 필드 형태 `"OC":"secret"` / `"KLAW_OC": "secret"` / `"LAW_OC": "secret"` 마스킹 (#540, #631)
        if bytes[i] == b'"' {
            if let Some(klen) = match_oc_key_len(bytes, i + 1) {
                let close_q = i + 1 + klen;
                if close_q < bytes.len() && bytes[close_q] == b'"' {
                    let mut j = close_q + 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b':' {
                        j += 1;
                        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j < bytes.len() && bytes[j] == b'"' {
                            j += 1;
                            out.push_str(&input[i..j]);
                            out.push_str("[REDACTED]");
                            while j < bytes.len() && bytes[j] != b'"' {
                                if bytes[j] == b'\\' && j + 1 < bytes.len() {
                                    j += 2;
                                } else {
                                    j += 1;
                                }
                            }
                            i = j;
                            continue;
                        }
                    }
                }
            }
        }
        // 쿼리·폼 본문·환경변수·로그의 `OC=`/`LAW_OC=`/`KLAW_OC=` 대소문자 무시 마스킹 (#540, #631)
        let at_boundary = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if at_boundary {
            if let Some(klen) = match_oc_key_len(bytes, i) {
                let eq_pos = i + klen;
                if eq_pos < bytes.len() && bytes[eq_pos] == b'=' {
                    out.push_str(&input[i..eq_pos + 1]);
                    i = eq_pos + 1;
                    if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                        let quote = bytes[i];
                        out.push(quote as char);
                        out.push_str("[REDACTED]");
                        i += 1;
                        while i < bytes.len() && bytes[i] != quote {
                            if quote == b'"' && bytes[i] == b'\\' && i + 1 < bytes.len() {
                                i += 2;
                            } else {
                                i += 1;
                            }
                        }
                        if i < bytes.len() && bytes[i] == quote {
                            out.push(quote as char);
                            i += 1;
                        }
                    } else {
                        out.push_str("[REDACTED]");
                        while i < bytes.len()
                            && !matches!(
                                bytes[i],
                                b'&' | b'#' | b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\'' | b',' | b'}' | b']' | b')' | b';' | b'<' | b'>'
                            )
                        {
                            i += 1;
                        }
                    }
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Discord 현황판에 게시하기 전 서버 로컬 경로·토큰·인증키를 마스킹한다.
pub fn redact_sensitive_log_line(line: &str) -> String {
    let ws_pfx = concat!("/", "data", "/", "workspace");
    let home_pfx = concat!("/", "home", "/");
    let users_pfx = concat!("/", "Users", "/");
    let wh1 = concat!("https://discord.com/", "api/webhooks/");
    let wh2 = concat!("https://discordapp.com/", "api/webhooks/");
    let wh_rep = concat!("https://discord.com/", "api", "/webhooks_[REDACTED]");

    let mut s = mask_path_prefix(line, ws_pfx, "<workspace>");
    s = mask_path_prefix(&s, home_pfx, "<home>/");
    s = mask_path_prefix(&s, users_pfx, "<users>/");
    for pfx in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"] {
        s = mask_prefix_tokens(&s, pfx, 16, "[REDACTED_GH_TOKEN]");
    }
    s = mask_prefix_tokens(&s, "github_pat_", 16, "[REDACTED_GH_TOKEN]");
    s = mask_prefix_tokens(&s, "sk-", 20, "[REDACTED_KEY]");
    s = mask_prefix_tokens(&s, "AKIA", 16, "[REDACTED_AWS_KEY]");
    s = mask_path_prefix(&s, wh1, wh_rep);
    s = mask_path_prefix(&s, wh2, wh_rep);
    mask_query_oc(&s)
}

/// GitHub Actions 로그 앞머리 BOM 및 RFC3339 UTC 타임스탬프(`YYYY-MM-DDTHH:MM:SS...Z `)를 벗긴다.
pub fn strip_gh_timestamp(line: &str) -> &str {
    let line = line.strip_prefix('\u{feff}').unwrap_or(line);
    let bytes = line.as_bytes();
    if bytes.len() >= 21
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[13] == b':'
        && bytes[16] == b':'
    {
        if let Some(sp) = line.find(' ') {
            if sp >= 20 && sp <= 36 && bytes[sp - 1] == b'Z' {
                return &line[sp + 1..];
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
pub fn extract_action_failure_log(raw_lines: &[String], max_lines: usize) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let mut cleaned: Vec<(String, bool)> = Vec::new();
    for raw in raw_lines {
        let no_ts = strip_gh_timestamp(raw);
        let stripped = strip_ansi(no_ts);
        let line = stripped.trim();
        if is_cleanup_boundary(line) && !cleaned.is_empty() {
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
        let Some(id) = item.get("id").and_then(JVal::as_u64) else {
            continue;
        };
        let workflow_id = item.get("workflow_id").and_then(JVal::as_u64).unwrap_or(0);
        let run_attempt = item.get("run_attempt").and_then(JVal::as_u64).unwrap_or(1);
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
        let Some(id) = item.get("id").and_then(JVal::as_u64) else {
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

fn wait_with_timeout(child: &mut std::process::Child, timeout: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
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
    let reader = thread::spawn(move || {
        let mut buf = Vec::new();
        let mut limited = stdout.take(MAX_JSON_BYTES as u64);
        let _ = limited.read_to_end(&mut buf);
        buf
    });
    let st = wait_with_timeout(&mut child, timeout);
    let bytes = reader.join().ok();
    let st = st?;
    let bytes = bytes?;
    if !st.success() {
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

/// 유한 메모리 스트리밍으로 `Post job cleanup.` 이전의 마지막 `max_keep`줄만 유지한다.
/// 개행 없는 초대형 단일 줄이 들어와도 한 줄 버퍼를 `MAX_LOG_LINE_BYTES`로 제한해 OOM을 방지한다.
fn read_bounded_log_stream<R: Read>(reader: R, max_keep: usize) -> (Vec<String>, bool) {
    let mut br = BufReader::new(reader);
    let mut ring: VecDeque<String> = VecDeque::with_capacity(max_keep);
    let mut stopped_early = false;
    let mut line_buf: Vec<u8> = Vec::with_capacity(MAX_LOG_LINE_BYTES);

    let push_line = |raw: &mut Vec<u8>, ring: &mut VecDeque<String>| -> bool {
        while matches!(raw.last(), Some(b'\n' | b'\r')) {
            raw.pop();
        }
        let line = lossy_utf8_capped(raw, MAX_LOG_LINE_BYTES);
        raw.clear();
        let check = strip_ansi(strip_gh_timestamp(&line));
        if is_cleanup_boundary(check.trim()) && !ring.is_empty() {
            return true;
        }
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
                    if line_buf.len() < MAX_LOG_LINE_BYTES {
                        let room = MAX_LOG_LINE_BYTES - line_buf.len();
                        line_buf.extend_from_slice(&slice[..slice.len().min(room)]);
                    }
                    (pos + 1, true)
                } else {
                    if line_buf.len() < MAX_LOG_LINE_BYTES {
                        let room = MAX_LOG_LINE_BYTES - line_buf.len();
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
    // 링버퍼(max_keep * MAX_LOG_LINE_BYTES)가 이미 메모리를 유한하게 상한 짓므로
    // 스트림 앞부분에서 byte cap 으로 중단하지 않고 최신 꼬리까지 끝까지 드레인한다 (#540).
    let _ = MAX_LOG_DRAIN_BYTES;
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
    let out_handle = thread::spawn(move || read_bounded_log_stream(stdout, MAX_LOG_RING_LINES));
    let err_handle = thread::spawn(move || {
        let mut s = Vec::new();
        if let Some(e) = stderr {
            let _ = e.take(4096).read_to_end(&mut s);
        }
        String::from_utf8_lossy(&s).into_owned()
    });
    let st = match wait_with_timeout(&mut child, timeout) {
        Some(s) => s,
        None => {
            let _ = out_handle.join();
            let _ = err_handle.join();
            return Ok(None);
        }
    };
    let (lines, stopped_early) = out_handle.join().unwrap_or_default();
    let err_txt = err_handle.join().unwrap_or_default();
    if !st.success() {
        if allow_esc && err_txt.contains("unknown flag") {
            return Err(true);
        }
        // Post job cleanup. 도달 또는 최대 드레인 상한 도달로 파이프를 일찍 닫아 SIGPIPE가 난 경우에는 수집된 꼬리를 유지한다.
        if stopped_early && !lines.is_empty() {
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

/// 재실행(`run_attempt > 1`)은 최초 생성 시각(`created_at`)이 과거에 고정되므로
/// `updated_at`을 기준 시각으로 쓰고, 1차 실행은 `created_at`을 쓴다 (#630).
fn effective_run_time(run: &ActionRun) -> i64 {
    if run.run_attempt > 1 {
        run.updated_at.or(run.created_at).unwrap_or(0)
    } else {
        run.created_at.or(run.updated_at).unwrap_or(0)
    }
}

/// 같은 워크플로·같은 브랜치에서 실패 실행보다 뒤에 `success` 실행이 있으면 해소로 본다.
/// 재실행(`run_attempt > 1`)은 `updated_at` 기준으로 비교해 이전 성공에 가려지지 않게 한다 (#630).
pub fn is_superseded_by_success(failed: &ActionRun, completed: &[ActionRun]) -> bool {
    if failed.head_branch.is_empty() {
        return false;
    }
    let fail_ts = effective_run_time(failed);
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
        let c_ts = effective_run_time(c);
        if failed.run_attempt > 1 || c.run_attempt > 1 {
            c_ts > fail_ts
        } else {
            (c_ts, c.id) > (fail_ts, failed.id)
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

/// 실패 후보 중 실행 중·만료·후속 성공으로 해소된 항목을 제외하고,
/// 같은 `(워크플로, 브랜치)`에서는 가장 최근 실패 1건만 남겨 최대 `max_failed`건 고른다.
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
    candidates.sort_by(|a, b| {
        (effective_run_time(b), b.id, b.run_attempt).cmp(&(
            effective_run_time(a),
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
        let ts = run.updated_at.or(run.created_at).unwrap_or(0);
        if ts < cutoff {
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
        Self {
            repo,
            gh_bin,
            fail_window_secs: (fail_hours as i64).saturating_mul(3600),
            timeout: Duration::from_secs(DEFAULT_CMD_TIMEOUT_SECS),
            failed_logs: BTreeMap::new(),
            failed_log_retries: BTreeMap::new(),
            completed_run_jobs: BTreeMap::new(),
            resolved_failed_runs: BTreeSet::new(),
        }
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

    /// GitHub Actions API를 1회 조회해 진행 중·대기 중·최근 실패 실행 상태를 반환한다.
    /// 기본 조회(`in_progress`)가 실패하면 `None`을 반환해 일시적 네트워크 장애 시 폴백한다.
    pub fn poll_once(&mut self, now: f64) -> Option<ActionsSnap> {
        if !self.is_configured() {
            return None;
        }
        let ep_prog = format!("repos/{}/actions/runs?status=in_progress&per_page=8", self.repo);
        let prog_json = run_gh_json(&self.gh_bin, &ep_prog, self.timeout)?;
        let mut active = parse_runs_json(&prog_json);

        let ep_queued = format!("repos/{}/actions/runs?status=queued&per_page=5", self.repo);
        if let Some(q_json) = run_gh_json(&self.gh_bin, &ep_queued, self.timeout) {
            let seen: BTreeSet<u64> = active.iter().map(|r| r.id).collect();
            for r in parse_runs_json(&q_json) {
                if !seen.contains(&r.id) {
                    active.push(r);
                }
            }
        }
        active.truncate(MAX_ACTIVE_RUNS);

        let active_ids: BTreeSet<u64> = active.iter().map(|r| r.id).collect();
        for run in &mut active {
            let ep_jobs = format!("repos/{}/actions/runs/{}/jobs?per_page=30", self.repo, run.id);
            if let Some(j_json) = run_gh_json(&self.gh_bin, &ep_jobs, self.timeout) {
                let mut jobs = parse_jobs_json(&j_json);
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
            let ep_fail = format!(
                "repos/{}/actions/runs?status=failure&per_page={}",
                self.repo, MAX_FAILURE_CANDIDATES
            );
            if let Some(f_json) = run_gh_json(&self.gh_bin, &ep_fail, self.timeout) {
                let cutoff = (now as i64).saturating_sub(self.fail_window_secs);
                let mut branch_success_cache: BTreeMap<(u64, String), Option<Vec<ActionRun>>> =
                    BTreeMap::new();
                let repo = self.repo.clone();
                let gh_bin = self.gh_bin.clone();
                let timeout = self.timeout;
                let unresolved = filter_unresolved_failures(
                    parse_runs_json(&f_json),
                    &active_ids,
                    cutoff,
                    MAX_FAILED_RUNS,
                    |run| {
                        let run_key = (run.id, run.run_attempt);
                        if self.resolved_failed_runs.contains(&run_key) {
                            return true;
                        }
                        if run.workflow_id == 0 || run.head_branch.is_empty() {
                            return false;
                        }
                        let cache_key = (run.workflow_id, run.head_branch.clone());
                        let entry = branch_success_cache.entry(cache_key).or_insert_with(|| {
                            let encoded = url_encode_query_component(&run.head_branch);
                            let ep = format!(
                                "repos/{repo}/actions/workflows/{}/runs?branch={encoded}&status=success&per_page=3",
                                run.workflow_id
                            );
                            run_gh_json(&gh_bin, &ep, timeout).map(|v| parse_runs_json(&v))
                        });
                        let resolved = entry
                            .as_ref()
                            .map(|succ| is_superseded_by_success(run, succ))
                            .unwrap_or(false);
                        if resolved {
                            self.resolved_failed_runs.insert(run_key);
                            trim_set_oldest(
                                &mut self.resolved_failed_runs,
                                MAX_RESOLVED_CACHE_ENTRIES,
                            );
                        }
                        resolved
                    },
                );
                for mut run in unresolved {
                    let key = (run.id, run.run_attempt);
                    if let Some(cached_jobs) = self.completed_run_jobs.get(&key) {
                        run.jobs = cached_jobs.clone();
                    } else {
                        let ep_jobs = format!("repos/{}/actions/runs/{}/jobs?per_page=30", self.repo, run.id);
                        if let Some(j_json) = run_gh_json(&self.gh_bin, &ep_jobs, self.timeout) {
                            let mut jobs = parse_jobs_json(&j_json);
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
                    }
                    failed.push(run);
                }
            }
        }

        Some(ActionsSnap { active, failed })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utc_iso8601;

    #[test]
    fn test_repo_validation() {
        assert!(is_valid_repo("klaw-lean4/klaw-lean4"));
        assert!(is_valid_repo("org_1/repo.name-2"));
        assert!(!is_valid_repo(""));
        assert!(!is_valid_repo("only-owner"));
        assert!(!is_valid_repo("a/b/c"));
        assert!(!is_valid_repo("../evil"));
        assert!(!is_valid_repo("owner/repo?foo=bar"));
        assert!(!is_valid_repo("owner/repo name"));
    }

    #[test]
    fn test_iso8601_round_trip() {
        let samples = [
            ("1970-01-01T00:00:00Z", 0),
            ("2026-12-16T06:11:11Z", 1797401471),
            ("2026-12-16T06:11:11.1234567Z", 1797401471),
            ("2024-02-29T23:59:59+00:00", 1709251199),
        ];
        for (s, expected) in samples {
            let ts = parse_iso8601_utc(s).expect(s);
            assert_eq!(ts, expected, "input={s}");
            assert_eq!(utc_iso8601(ts), utc_iso8601(expected));
        }
        assert_eq!(parse_iso8601_utc("not-a-date"), None);
        assert_eq!(parse_iso8601_utc("2026-13-01T00:00:00Z"), None);
        assert_eq!(parse_iso8601_utc("999999999999999-01-01T00:00:00Z"), None);
        assert_eq!(parse_iso8601_utc("-0001-01-01T00:00:00Z"), None);
    }

    #[test]
    fn test_strip_ansi_utf8_safe_and_timestamp() {
        assert_eq!(
            strip_ansi("\x1b[31;1m오류\x1b[0m\x1b(B: 실패 \x1b]0;title\x07끝"),
            "오류: 실패 끝"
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
    }

    #[test]
    fn test_extract_failure_log_stops_before_cleanup_and_anchors_error() {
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
    fn test_parse_runs_and_jobs_json() {
        let rj = parse_json(
            r#"{
                "workflow_runs": [{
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
                }]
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
                "jobs": [{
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
                }]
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
        // 같은 워크플로·같은 브랜치에 더 늦은 성공 실행이 있으면 해소로 본다 (#570 재현)
        let failed = make_run(100, 448226337, "guide-pdf", "dev/fix-548", "failure", 1000, 1060);
        let newer_ok = make_run(105, 448226337, "guide-pdf", "dev/fix-548", "success", 1300, 1360);
        assert!(is_superseded_by_success(&failed, &[newer_ok]));

        // 이전 성공만 있고 그 뒤에 실패했다면 해소되지 않은 실패다 (corpus-build develop 사례)
        let older_ok = make_run(90, 450067907, "corpus-build", "develop", "success", 500, 600);
        let newer_fail = make_run(110, 450067907, "corpus-build", "develop", "failure", 1500, 1600);
        assert!(!is_superseded_by_success(&newer_fail, &[older_ok]));

        // cancelled·skipped·다른 브랜치·다른 워크플로의 성공은 해소가 아니다
        let cancelled = make_run(106, 448226337, "guide-pdf", "dev/fix-548", "cancelled", 1400, 1410);
        let skipped = make_run(107, 448226337, "guide-pdf", "dev/fix-548", "skipped", 1420, 1425);
        let other_branch = make_run(108, 448226337, "guide-pdf", "develop", "success", 1500, 1550);
        let other_wf = make_run(109, 999999, "check", "dev/fix-548", "success", 1500, 1550);
        assert!(!is_superseded_by_success(
            &failed,
            &[cancelled, skipped, other_branch, other_wf]
        ));

        // 구 커밋이 느리게 끝나 updated_at이 더 크더라도, 신 커밋(created_at 더 큼)이 성공했으면 해소다
        let slow_old_fail = make_run(200, 448226337, "guide-pdf", "dev/a", "failure", 1000, 2000);
        let fast_new_ok = make_run(205, 448226337, "guide-pdf", "dev/a", "success", 1100, 1500);
        assert!(is_superseded_by_success(&slow_old_fail, &[fast_new_ok]));

        // 재실행(attempt 2) 실패는 created_at이 과거여도 updated_at이 더 늦으므로 이전 성공에 가려지지 않는다 (#630)
        let mut rerun_fail = make_run(100, 448226337, "check", "develop", "failure", 1000, 3000);
        rerun_fail.run_attempt = 2;
        let earlier_ok = make_run(105, 448226337, "check", "develop", "success", 2000, 2100);
        assert!(!is_superseded_by_success(&rerun_fail, &[earlier_ok.clone()]));

        // 재실행 실패 이후에 새로 실행되어 성공한 건이라면 해소된다 (#630)
        let later_ok = make_run(110, 448226337, "check", "develop", "success", 3100, 3200);
        assert!(is_superseded_by_success(&rerun_fail, &[earlier_ok, later_ok]));

        // 같은 run ID의 더 큰 attempt 성공만 해소로 인정한다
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

        // 동일 워크플로·브랜치에서 재실행 attempt 2 실패가 구 실패보다 최신으로 우선 보존된다 (#630)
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
    fn test_filter_unresolved_failures_dedup_and_cap() {
        let resolved_fail = make_run(100, 1, "guide-pdf", "dev/fix-548", "failure", 1000, 1050);
        let repeat_old = make_run(101, 2, "check", "dev/pr-a", "failure", 1100, 1150);
        let repeat_new = make_run(102, 2, "check", "dev/pr-a", "failure", 1200, 1250);
        let active_fail = make_run(103, 3, "check", "dev/pr-b", "failure", 1300, 1350);
        let expired_fail = make_run(99, 4, "check", "dev/old", "failure", 100, 150);
        let other_fail = make_run(104, 5, "corpus-build", "develop", "failure", 1180, 1220);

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
        // 100(해소), 103(실행 중), 99(만료), 101(같은 워크플로·브랜치 구 실패) 제외 → 102, 104만 남는다
        let ids: Vec<u64> = got.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![102, 104]);
    }
}
