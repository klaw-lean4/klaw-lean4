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
const MAX_FAILED_JOBS_PER_RUN: usize = 2;
const MAX_JSON_BYTES: usize = 4 * 1024 * 1024;
const MAX_LOG_DRAIN_BYTES: usize = 64 * 1024 * 1024;
const MAX_LOG_LINE_BYTES: usize = 512;
const MAX_LOG_RING_LINES: usize = 256;
const MAX_LOG_CACHE_ENTRIES: usize = 48;
const MAX_RUN_JOBS_CACHE_ENTRIES: usize = 32;
const DEFAULT_CMD_TIMEOUT_SECS: u64 = 15;
const EXTRACT_KEEP_LINES: usize = 12;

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

/// ANSI CSI/OSC 이스케이프 시퀀스를 UTF-8 안전하게 제거한다.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ('@'..='~').contains(&ch) {
                            break;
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
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        out.push(c);
    }
    out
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
    let st = wait_with_timeout(&mut child, timeout)?;
    let bytes = reader.join().ok()?;
    if !st.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&bytes);
    parse_json(text.trim())
}

/// 유한 메모리 스트리밍으로 `Post job cleanup.` 이전의 마지막 `max_keep`줄만 유지한다.
fn read_bounded_log_stream<R: Read>(reader: R, max_keep: usize) -> Vec<String> {
    let mut br = BufReader::new(reader);
    let mut ring: VecDeque<String> = VecDeque::with_capacity(max_keep);
    let mut total_bytes: usize = 0;
    let mut saw_cleanup = false;
    let mut raw = Vec::with_capacity(512);
    loop {
        raw.clear();
        let n = match br.read_until(b'\n', &mut raw) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        total_bytes = total_bytes.saturating_add(n);
        if total_bytes > MAX_LOG_DRAIN_BYTES {
            break;
        }
        if saw_cleanup {
            continue;
        }
        if raw.len() > MAX_LOG_LINE_BYTES {
            raw.truncate(MAX_LOG_LINE_BYTES);
        }
        while matches!(raw.last(), Some(b'\n' | b'\r')) {
            raw.pop();
        }
        let line = String::from_utf8_lossy(&raw).into_owned();
        let check = strip_ansi(strip_gh_timestamp(&line));
        if is_cleanup_boundary(check.trim()) && !ring.is_empty() {
            saw_cleanup = true;
            continue;
        }
        if ring.len() == max_keep {
            ring.pop_front();
        }
        ring.push_back(line);
    }
    ring.into_iter().collect()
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
    let lines = out_handle.join().unwrap_or_default();
    let err_txt = err_handle.join().unwrap_or_default();
    if !st.success() {
        if allow_esc && err_txt.contains("unknown flag") {
            return Err(true);
        }
        return Ok(None);
    }
    Ok(Some(lines))
}

fn fetch_job_failure_log(gh_bin: &str, repo: &str, job_id: u64, timeout: Duration) -> Vec<String> {
    let endpoint = format!("repos/{repo}/actions/jobs/{job_id}/logs");
    let raw = match fetch_job_log_once(gh_bin, &endpoint, true, timeout) {
        Ok(Some(lines)) => lines,
        Err(true) => match fetch_job_log_once(gh_bin, &endpoint, false, timeout) {
            Ok(Some(lines)) => lines,
            _ => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    extract_action_failure_log(&raw, EXTRACT_KEEP_LINES)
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

pub struct ActionsTracker {
    repo: String,
    gh_bin: String,
    fail_window_secs: i64,
    timeout: Duration,
    failed_logs: BTreeMap<u64, Vec<String>>,
    completed_run_jobs: BTreeMap<(u64, u64), Vec<ActionJob>>,
}

impl ActionsTracker {
    pub fn new(repo: String, gh_bin: String, fail_hours: u64) -> Self {
        Self {
            repo,
            gh_bin,
            fail_window_secs: (fail_hours as i64).saturating_mul(3600),
            timeout: Duration::from_secs(DEFAULT_CMD_TIMEOUT_SECS),
            failed_logs: BTreeMap::new(),
            completed_run_jobs: BTreeMap::new(),
        }
    }

    pub fn is_configured(&self) -> bool {
        is_valid_repo(&self.repo)
    }

    fn get_or_fetch_failed_log(&mut self, job_id: u64) -> Vec<String> {
        if let Some(cached) = self.failed_logs.get(&job_id) {
            return cached.clone();
        }
        let log = fetch_job_failure_log(&self.gh_bin, &self.repo, job_id, self.timeout);
        self.failed_logs.insert(job_id, log.clone());
        trim_map_oldest(&mut self.failed_logs, MAX_LOG_CACHE_ENTRIES);
        log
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
                        job.log_tail = self.get_or_fetch_failed_log(job.id);
                        fetched += 1;
                    }
                }
                run.jobs = jobs;
            }
        }

        let mut failed = Vec::new();
        if self.fail_window_secs > 0 {
            let ep_fail = format!("repos/{}/actions/runs?status=failure&per_page=5", self.repo);
            if let Some(f_json) = run_gh_json(&self.gh_bin, &ep_fail, self.timeout) {
                let cutoff = (now as i64).saturating_sub(self.fail_window_secs);
                for mut run in parse_runs_json(&f_json) {
                    if active_ids.contains(&run.id) {
                        continue;
                    }
                    let ts = run.updated_at.or(run.created_at).unwrap_or(0);
                    if ts < cutoff {
                        continue;
                    }
                    let key = (run.id, run.run_attempt);
                    if let Some(cached_jobs) = self.completed_run_jobs.get(&key) {
                        run.jobs = cached_jobs.clone();
                    } else {
                        let ep_jobs = format!("repos/{}/actions/runs/{}/jobs?per_page=30", self.repo, run.id);
                        if let Some(j_json) = run_gh_json(&self.gh_bin, &ep_jobs, self.timeout) {
                            let mut jobs = parse_jobs_json(&j_json);
                            let mut fetched = 0usize;
                            for job in &mut jobs {
                                if matches!(job.conclusion.as_str(), "failure" | "timed_out")
                                    && fetched < MAX_FAILED_JOBS_PER_RUN
                                {
                                    job.log_tail = self.get_or_fetch_failed_log(job.id);
                                    fetched += 1;
                                }
                            }
                            self.completed_run_jobs.insert(key, jobs.clone());
                            trim_map_oldest(&mut self.completed_run_jobs, MAX_RUN_JOBS_CACHE_ENTRIES);
                            run.jobs = jobs;
                        }
                    }
                    failed.push(run);
                    if failed.len() >= MAX_FAILED_RUNS {
                        break;
                    }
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
    }

    #[test]
    fn test_strip_ansi_utf8_safe_and_timestamp() {
        assert_eq!(
            strip_ansi("\x1b[31;1m오류\x1b[0m: 실패 \x1b]0;title\x07끝"),
            "오류: 실패 끝"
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
        let lines = read_bounded_log_stream(payload.as_bytes(), 5);
        assert_eq!(lines.len(), 5);
        assert!(lines.last().unwrap().ends_with("line-49"));
        assert!(!lines.iter().any(|l| l.contains("should-not-appear")));
    }

    #[test]
    fn test_parse_runs_and_jobs_json() {
        let rj = parse_json(
            r#"{
                "workflow_runs": [{
                    "id": 49732576697,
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
}
