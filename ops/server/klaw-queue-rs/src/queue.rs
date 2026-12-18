//! 상태 파일 관리, 대기·실행·바이패스·선점·동적 재조정·상태 보고(텍스트/JSON).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::json::{self, obj, Value};
use crate::logtail::{
    read_tail_file, tail_file, write_tail_file, TailRing, DEFAULT_MAX_LINE_CHARS,
    DEFAULT_TAIL_LINES,
};
use crate::scheduler::{
    compute_memory_high, cpu_lease, display_estimate, estimate, evaluate_psi, fits_budget,
    floor_mem,
    is_exclusive_name, is_heavy_cmd, is_heavy_name, job_key, lease, next_slots_gradient,
    parse_size, plan, safe_or_soft_overcommit, sanitize_slots_state, share, start_mem,
    ticket_rank, GrantState, HistEntry, Job, Lane, RunInfo, AGE_SEC_MAX, AGE_SEC_MIN, BLOCK_SEC,
    G, GRANT_SEC, KEEP_FREE, M, MIN_CPU, MIN_SAMPLES, RAISE_SEC, SLOT_SEC,
};
use crate::sysfs::{
    self, cgroup_set_freeze, cgroup_try_reclaim, cgroup_usage, clear_cloexec, cpu_count,
    current_pid, current_uid, current_user, flock_blocking, meminfo, now_nanos, now_secs,
    page_size_bytes, proc_alive, read_disk, read_loadavg, read_mem_telemetry, read_psi,
    read_vmstat_pswpin, received_signal, set_cpu_io_weight, set_memory_high,
    systemctl_set_property, try_flock, user_systemd_available, InotifyWatcher, LOCK_EX, LOCK_SH,
};

pub const SLICE: &str = "klawqueue.slice";

pub fn load_conf() -> BTreeMap<String, String> {
    let env: Vec<(String, String)> = std::env::vars().collect();
    load_conf_with(&env, &env_file_paths())
}

fn env_file_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(exe) = std::env::current_exe().and_then(fs::canonicalize) {
        if let Some(dir) = exe.parent() {
            paths.push(dir.join("queue.env"));
        }
    }
    // 빈 값은 미설정으로 보고 사용자 파일을 읽는다(#903).
    let user_env = std::env::var("KLAW_QUEUE_ENV")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
            format!("{}/.config/klaw/queue.env", home)
        });
    paths.push(PathBuf::from(user_env));
    paths
}

fn load_conf_with(env: &[(String, String)], paths: &[PathBuf]) -> BTreeMap<String, String> {
    let mut conf = BTreeMap::new();
    // 파일을 먼저 읽고 호출자가 지정한 프로세스 환경변수를 마지막에 덮어쓴다 (#658).
    for p in paths {
        let Ok(text) = fs::read_to_string(p) else {
            continue;
        };
        apply_env_text(&text, &mut conf);
    }
    for (k, v) in env {
        if k.starts_with("QUEUE_") || k == "KLAW_BUILD_LOCK" || k == "KLAW_NOTIFY_WEBHOOK" {
            conf.insert(k.clone(), v.clone());
        }
    }
    conf
}

/// 참·거짓 문자열을 읽는다. 운영 도구(`klaw-ops-rs/src/env_contract.rs`)와 같은 규칙이다(#903).
pub fn parse_bool_token(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" | "y" | "t" => Some(true),
        "0" | "false" | "no" | "off" | "n" | "f" | "disabled" | "disable" => Some(false),
        _ => None,
    }
}

/// 설정 불리언. 없거나 비면 기본값, 해석할 수 없으면 경고하고 기본값(#903).
pub fn conf_bool(conf: &BTreeMap<String, String>, key: &str, default: bool) -> bool {
    let Some(raw) = conf.get(key) else {
        return default;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return default;
    }
    match parse_bool_token(trimmed) {
        Some(v) => v,
        None => {
            eprintln!(
                "klaw-queue: {key}={trimmed:?} 를 참·거짓으로 해석할 수 없어 기본값({default})을 씁니다"
            );
            default
        }
    }
}

/// 0 이상의 유한한 실수 설정. 없거나 비면 기본값, 잘못되면 오류(#903).
fn conf_nonneg_f64(conf: &BTreeMap<String, String>, key: &str, default: f64) -> Result<f64, String> {
    match conf.get(key).map(|s| s.trim()) {
        Some(s) if !s.is_empty() => {
            let v: f64 = s
                .parse()
                .map_err(|_| format!("klaw-queue: 잘못된 {key} 값: {s}"))?;
            if !v.is_finite() || v < 0.0 {
                return Err(format!("klaw-queue: {key} 는 0 이상의 유한한 수여야 함: {s}"));
            }
            Ok(v)
        }
        _ => Ok(default),
    }
}

/// 0 보다 큰 유한한 실수 설정. 없거나 비면 기본값, 잘못되면 오류(#903).
fn conf_positive_f64(conf: &BTreeMap<String, String>, key: &str, default: f64) -> Result<f64, String> {
    match conf.get(key).map(|s| s.trim()) {
        Some(s) if !s.is_empty() => {
            let v: f64 = s
                .parse()
                .map_err(|_| format!("klaw-queue: 잘못된 {key} 값: {s}"))?;
            if !v.is_finite() || v <= 0.0 {
                return Err(format!("klaw-queue: {key} 는 0 보다 큰 유한한 수여야 함: {s}"));
            }
            Ok(v)
        }
        _ => Ok(default),
    }
}

fn apply_env_text(text: &str, conf: &mut BTreeMap<String, String>) {
    for line in text.lines() {
        let body = strip_env_comment(line).trim();
        if body.is_empty() {
            continue;
        }
        for token in split_env_tokens(body) {
            if let Some((k, v)) = token.split_once('=') {
                let clean_v = expand_env_vars(v);
                conf.insert(k.trim().to_string(), clean_v);
            }
        }
    }
}

/// 인용부호(`'`/`"`) 밖의 `#`부터 주석으로 본다 (#658).
fn strip_env_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    for (i, ch) in line.char_indices() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch == '#' => return &line[..i],
            None => {}
        }
    }
    line
}

fn split_env_tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in line.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn expand_env_vars(s: &str) -> String {
    let mut out = String::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                let start = i + 2;
                if start < bytes.len() && is_ident_start(bytes[start]) {
                    let mut end = start + 1;
                    while end < bytes.len() && is_ident_cont(bytes[end]) {
                        end += 1;
                    }
                    if end < bytes.len() && bytes[end] == b'}' {
                        if let Ok(val) = std::env::var(&s[start..end]) {
                            out.push_str(&val);
                        }
                        i = end + 1;
                        continue;
                    }
                }
            } else if i + 1 < bytes.len() && is_ident_start(bytes[i + 1]) {
                let start = i + 1;
                let mut end = start + 1;
                while end < bytes.len() && is_ident_cont(bytes[end]) {
                    end += 1;
                }
                if let Ok(val) = std::env::var(&s[start..end]) {
                    out.push_str(&val);
                }
                i = end;
                continue;
            }
            out.push('$');
            i += 1;
        } else {
            let rest = &s[i..];
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

pub struct MutexGuard {
    _file: File,
}

pub struct Queue {
    pub conf: BTreeMap<String, String>,
    pub lock: String,
    pub waitd: PathBuf,
    pub rund: PathBuf,
    pub doned: PathBuf,
    pub pause: PathBuf,
    pub histf: PathBuf,
    pub age: i64,
    pub key_ttl: f64,
    pub cap_cpu: f64,
    pub dynamic: bool,
    pub cap_mem: u64,
    pub max_jobs: Option<usize>,
}

impl Queue {
    pub fn new(conf: BTreeMap<String, String>) -> Result<Self, String> {
        let lock = conf
            .get("QUEUE_LOCK")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                conf.get("KLAW_BUILD_LOCK")
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
            })
            .map(String::from)
            .unwrap_or_default();
        if lock.is_empty() {
            return Err("klaw-queue: 잠금 파일이 정해지지 않음 (QUEUE_LOCK 또는 KLAW_BUILD_LOCK)".into());
        }
        let age = match conf.get("QUEUE_AGE_SEC").map(|s| s.trim()) {
            Some(s) if !s.is_empty() => {
                let v: i64 = s
                    .parse()
                    .map_err(|_| format!("klaw-queue: 잘못된 QUEUE_AGE_SEC 값: {}", s))?;
                if !(AGE_SEC_MIN..=AGE_SEC_MAX).contains(&v) {
                    return Err(format!(
                        "klaw-queue: QUEUE_AGE_SEC 은 {}..={} 범위여야 함: {}",
                        AGE_SEC_MIN, AGE_SEC_MAX, s
                    ));
                }
                v
            }
            _ => 3600,
        };
        let cap_cpu = match conf.get("QUEUE_CPUS").map(|s| s.trim()) {
            Some(s) if !s.is_empty() => {
                let v: f64 = s
                    .parse()
                    .map_err(|_| format!("klaw-queue: 잘못된 QUEUE_CPUS 값: {}", s))?;
                if !v.is_finite() || v <= 0.0 {
                    return Err(format!("klaw-queue: QUEUE_CPUS 는 0보다 커야 함: {}", s));
                }
                v
            }
            _ => cpu_count(),
        };
        let max_jobs = match conf.get("QUEUE_MAX_JOBS").map(|s| s.trim()) {
            Some(s) if !s.is_empty() => {
                let v: usize = s
                    .parse()
                    .map_err(|_| format!("klaw-queue: 잘못된 QUEUE_MAX_JOBS 값: {}", s))?;
                Some(v)
            }
            _ => None,
        };
        let dynamic = conf_bool(&conf, "QUEUE_DYNAMIC", true);
        let default_budget = ((meminfo("MemTotal") as f64) * 0.78 / (G as f64)) as u64;
        let cap_mem = match conf.get("QUEUE_BUDGET_MEM").map(|s| s.trim()) {
            Some(s) if !s.is_empty() => {
                let v = parse_size(s)?;
                if v == 0 {
                    return Err(format!(
                        "klaw-queue: QUEUE_BUDGET_MEM 은 0보다 커야 함: {}",
                        s
                    ));
                }
                v
            }
            _ => default_budget.max(1) * G,
        };
        let key_ttl = conf_nonneg_f64(&conf, "QUEUE_KEY_TTL", 3600.0)?;
        // 침묵 기본값으로 돌아가던 큐 숫자 키들도 잘못된 값을 오류로 드러낸다(#903).
        conf_positive_f64(&conf, "QUEUE_RAISE_SEC", 15.0)?;
        conf_positive_f64(&conf, "QUEUE_QUANTUM", 900.0)?;
        for wkey in ["QUEUE_CPU_WEIGHT", "QUEUE_IO_WEIGHT"] {
            if let Some(s) = conf.get(wkey).map(|s| s.trim()) {
                if !s.is_empty() {
                    match s.parse::<u32>() {
                        Ok(v) if (1..=10000).contains(&v) => {}
                        _ => {
                            return Err(format!(
                                "klaw-queue: 잘못된 {wkey} 값: {s} (1..=10000)"
                            ))
                        }
                    }
                }
            }
        }
        Ok(Self {
            conf,
            waitd: PathBuf::from(format!("{}.wait", lock)),
            rund: PathBuf::from(format!("{}.run", lock)),
            doned: PathBuf::from(format!("{}.done", lock)),
            pause: PathBuf::from(format!("{}.pause", lock)),
            histf: PathBuf::from(format!("{}.hist", lock)),
            lock,
            age,
            key_ttl,
            cap_cpu,
            dynamic,
            cap_mem,
            max_jobs,
        })
    }

    pub fn setup(&self) {
        let _ = fs::create_dir_all(&self.waitd);
        let _ = fs::create_dir_all(&self.rund);
        let _ = fs::create_dir_all(&self.doned);
    }

    pub fn mutex(&self) -> MutexGuard {
        let path = format!("{}.mutex", self.lock);
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .expect("mutex 파일 열기 실패");
        // 잠금을 얻지 못한 채 임계구역에 들어가면 입장·dedup·완료 기록이 조용히 경합한다 (#911).
        flock_blocking(&file, LOCK_EX)
            .unwrap_or_else(|e| panic!("뮤텍스 잠금 실패 {}: {e}", path));
        MutexGuard { _file: file }
    }

    fn read_locked_json(&self, path: &Path) -> Option<Value> {
        let mut f = File::open(path).ok()?;
        if try_flock(&f, LOCK_SH) {
            let _ = fs::remove_file(path);
            if path.extension().and_then(|s| s.to_str()) == Some("json") {
                let _ = fs::remove_file(path.with_extension("grant"));
                let _ = fs::remove_file(path.with_extension("log"));
            }
            return None;
        }
        let mut content = String::new();
        f.read_to_string(&mut content).ok()?;
        let (_, json_part) = content.split_once('\n')?;
        json::parse(json_part).ok()
    }

    pub fn running(&self) -> Vec<Value> {
        let mut out = Vec::new();
        let Ok(rd) = fs::read_dir(&self.rund) else {
            return out;
        };
        let mut paths: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
            .collect();
        paths.sort();
        let me_user = current_user();
        for p in paths {
            if let Some(mut v) = self.read_locked_json(&p) {
                let claim = v.get("claim").and_then(|x| x.as_u64()).unwrap_or(0);
                let res_mem = v.get("res_mem").and_then(|x| x.as_u64()).unwrap_or(0);
                let pid = v.get("pid").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                if claim > res_mem && pid > 0 && !proc_alive(pid) {
                    if let Some(m) = v.as_obj_mut() {
                        m.insert("res_mem".into(), Value::Int(claim as i64));
                    }
                    let user = v.get("user").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    if user == me_user {
                        set_memory_high(&format!("klaw-queue-{}.scope", pid), None);
                        if let Ok(mut f) = OpenOptions::new().read(true).write(true).open(&p) {
                            let _ = rewrite_file(&mut f, &format!("{} {}", user, name), &v);
                        }
                    }
                }
                out.push(v);
            }
        }
        out
    }

    pub fn outsider(&self) -> Option<String> {
        let f = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&self.lock)
            .ok()?;
        if try_flock(&f, LOCK_SH) {
            return None;
        }
        if let Ok(t) = fs::read_to_string(format!("{}.holder", self.lock)) {
            let s = t.trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
        Some("(정보 없음: 이 도구 밖에서 잡음)".into())
    }

    pub fn tickets(&self) -> Vec<Value> {
        let mut out = Vec::new();
        let now = now_secs();
        let Ok(rd) = fs::read_dir(&self.waitd) else {
            return out;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            let Some(fname) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some((prio, ns, pid)) = parse_ticket_name(fname) else {
                continue;
            };
            let Ok(text) = fs::read_to_string(&p) else {
                continue;
            };
            let mut t = if text.contains("\n{") {
                match self.read_locked_json(&p) {
                    Some(v) => v,
                    None => continue,
                }
            } else {
                if !proc_alive(pid) {
                    let _ = fs::remove_file(&p);
                    continue;
                }
                let trimmed = text.trim();
                let (user, name) = trimmed.split_once(' ').unwrap_or((trimmed, ""));
                obj(vec![
                    ("user", Value::Str(user.into())),
                    ("name", Value::Str(name.into())),
                    ("old", Value::Bool(true)),
                    ("mem", Value::Int(self.cap_mem as i64)),
                    ("cpu", Value::Num(self.cap_cpu)),
                    ("heavy", Value::Bool(true)),
                ])
            };
            let (cls, rank_primary) = ticket_rank(prio, self.age, now, ns);
            if let Some(m) = t.as_obj_mut() {
                m.insert("id".into(), Value::Str(fname.into()));
                m.insert("prio".into(), Value::Int(prio));
                m.insert("ns".into(), Value::Str(ns.to_string()));
                m.insert("cls".into(), Value::Int(cls));
                m.insert("rank0".into(), Value::Int(rank_primary));
            }
            out.push(t);
        }
        out.sort_by(|a, b| {
            let ra = a.get("rank0").and_then(|x| x.as_i64()).unwrap_or(0);
            let rb = b.get("rank0").and_then(|x| x.as_i64()).unwrap_or(0);
            let na = get_ns(a);
            let nb = get_ns(b);
            ra.cmp(&rb).then_with(|| na.cmp(&nb))
        });
        out
    }

    pub fn tickets_with_self(&self, name: &str, me: &Value, ns: u128) -> Vec<Value> {
        let mut ts = self.tickets();
        if !ts.iter().any(|t| t.get("id").and_then(|x| x.as_str()) == Some(name)) {
            let mut copy = me.clone();
            let prio = me.get("prio").and_then(|x| x.as_i64()).unwrap_or(5);
            let (cls, rank_primary) = ticket_rank(prio, self.age, now_secs(), ns);
            if let Some(m) = copy.as_obj_mut() {
                m.insert("id".into(), Value::Str(name.into()));
                m.insert("ns".into(), Value::Str(ns.to_string()));
                m.insert("cls".into(), Value::Int(cls));
                m.insert("rank0".into(), Value::Int(rank_primary));
            }
            ts.push(copy);
        }
        ts
    }

    pub fn history(&self) -> HashMap<String, Vec<HistEntry>> {
        let mut out: HashMap<String, Vec<HistEntry>> = HashMap::new();
        let Ok(text) = fs::read_to_string(&self.histf) else {
            return out;
        };
        let lines: Vec<&str> = text.lines().collect();
        let start = lines.len().saturating_sub(2000);
        for line in &lines[start..] {
            if let Ok(v) = json::parse(line) {
                let Some(key) = v.get("key").and_then(|x| x.as_str()) else {
                    continue;
                };
                let cpu = v.get("cpu").and_then(|x| x.as_f64()).unwrap_or(0.0);
                // measured 표시가 없는 예전 기록은 rc==0 이면 cpu>0 이었으므로 그 값으로 판단한다 (#658).
                let measured = v
                    .get("measured")
                    .and_then(|x| x.as_bool())
                    .unwrap_or(cpu > 0.0);
                let entry = HistEntry {
                    dur: v.get("dur").and_then(|x| x.as_f64()).unwrap_or(0.0),
                    cpu,
                    anon: v.get("anon").and_then(|x| x.as_u64()).unwrap_or(0),
                    rc: v.get("rc").and_then(|x| x.as_i64()).unwrap_or(1) as i32,
                    measured,
                };
                out.entry(key.to_string()).or_default().push(entry);
            }
        }
        out
    }

    pub fn recent_done(&self, max_n: usize) -> Vec<Value> {
        let Ok(text) = fs::read_to_string(&self.histf) else {
            return Vec::new();
        };
        let lines: Vec<&str> = text.lines().collect();
        let start = lines.len().saturating_sub(max_n);
        let mut out = Vec::new();
        for line in lines[start..].iter().rev() {
            if let Ok(v) = json::parse(line) {
                out.push(v);
            }
        }
        out
    }

    pub fn ask(&self, t: &Value, hist: &HashMap<String, Vec<HistEntry>>) -> (f64, u64, f64) {
        let name = t.get("name").and_then(|x| x.as_str()).unwrap_or("");
        let req_mem = t.get("mem").and_then(|x| x.as_u64()).unwrap_or(self.cap_mem);
        let req_cpu = t.get("cpu").and_then(|x| x.as_f64());
        let heavy = t.get("heavy").and_then(|x| x.as_bool()).unwrap_or(false);
        let build = t.get("build").and_then(|x| x.as_bool()).unwrap_or(false);
        let min_mem = t.get("min_mem").and_then(|x| x.as_u64());
        let exclusive = t.get("exclusive").and_then(|x| x.as_bool()).unwrap_or(false);
        let key = job_key(name);
        let h = hist.get(&key).map(|v| v.as_slice()).unwrap_or(&[]);
        let (d, mem, cpu) = estimate(name, req_mem, req_cpu, heavy, build, min_mem, h);
        let sm = if self.dynamic {
            start_mem(min_mem, exclusive, h, mem.min(self.cap_mem))
        } else {
            mem
        };
        (d, sm, cpu)
    }

    /// 현황판 표시용 예상치 (#854). 정확한 이름 키의 표본이 모자라면, 이름에 check.sh·corpus
    /// 토큰이 있는 작업은 그 대표 이력으로, `r2` 같은 회차 토큰을 뺀 키로 차례로 물러난다.
    /// 스케줄러 키(`job_key`) 자체는 오인 병합을 막기 위해 그대로 둔다.
    pub fn display_est(
        &self,
        name: &str,
        hist: &HashMap<String, Vec<HistEntry>>,
        dur_floor: f64,
        cpu_floor: f64,
    ) -> Option<(f64, f64, usize)> {
        let ok_n = |k: &str| {
            hist.get(k)
                .map(|v| v.iter().filter(|h| h.rc == 0 && h.measured).count())
                .unwrap_or(0)
        };
        let mut candidates = vec![job_key(name)];
        let toks: Vec<&str> = name.split_whitespace().collect();
        if toks.iter().any(|t| *t == "check.sh" || t.ends_with("/check.sh")) {
            candidates.push("check.sh".to_string());
        }
        if toks.iter().any(|t| *t == "corpus") {
            candidates.push("actions corpus".to_string());
        }
        let stripped: Vec<&str> = toks
            .iter()
            .copied()
            .filter(|t| {
                !(t.len() > 1
                    && t.starts_with('r')
                    && t[1..].chars().all(|c| c.is_ascii_digit()))
            })
            .collect();
        if stripped.len() != toks.len() {
            candidates.push(job_key(&stripped.join(" ")));
        }
        candidates.dedup();
        let key = candidates
            .iter()
            .find(|k| ok_n(k) >= MIN_SAMPLES)
            .or_else(|| candidates.iter().max_by_key(|k| ok_n(k)))?;
        display_estimate(hist.get(key).map(|v| v.as_slice()).unwrap_or(&[]), dur_floor, cpu_floor)
    }

    pub fn schedule(&self, run: &[Value], waiting: &[Value]) -> HashMap<String, f64> {
        let now = now_secs();
        let mut sig_buf = format!(
            "rs334|{}|{}|{}|{}|",
            self.dynamic,
            (now as u64) / 20,
            self.cap_mem,
            self.cap_cpu
        );
        for r in run {
            sig_buf.push_str(&format!(
                "R:{}:{}:{}:{};",
                r.get("id").and_then(|x| x.as_str()).unwrap_or(""),
                r.get("res_mem").and_then(|x| x.as_u64()).unwrap_or(0) / G,
                r.get("heavy").and_then(|x| x.as_bool()).unwrap_or(false),
                r.get("serial_on_heavy").and_then(|x| x.as_bool()).unwrap_or(false),
            ));
        }
        for t in waiting {
            sig_buf.push_str(&format!(
                "W:{}:{}:{}:{};",
                t.get("id").and_then(|x| x.as_str()).unwrap_or(""),
                t.get("cls").and_then(|x| x.as_i64()).unwrap_or(0),
                t.get("heavy").and_then(|x| x.as_bool()).unwrap_or(false),
                t.get("serial_on_heavy").and_then(|x| x.as_bool()).unwrap_or(false),
            ));
        }
        let sig = fnv1a_hex(sig_buf.as_bytes());
        let cache = PathBuf::from(format!("{}.plan", self.lock));
        if let Ok(text) = fs::read_to_string(&cache) {
            if let Ok(v) = json::parse(&text) {
                if v.get("sig").and_then(|x| x.as_str()) == Some(sig.as_str()) {
                    if let Some(m) = v.get("starts").and_then(|x| x.as_obj()) {
                        let mut res = HashMap::new();
                        for (k, val) in m {
                            if let Some(f) = val.as_f64() {
                                res.insert(k.clone(), f);
                            }
                        }
                        return res;
                    }
                }
            }
        }

        let hist = self.history();
        let make_job = |t: &Value, elapsed: Option<f64>| -> Job {
            let (mut dur, mut mem, mut cpu) = self.ask(t, &hist);
            if let Some(el) = elapsed {
                dur = (dur - el).max(el * 0.25).max(5.0);
                if t.get("min_mem").and_then(|x| x.as_u64()).is_none() {
                    mem = t.get("res_mem").and_then(|x| x.as_u64()).unwrap_or(mem);
                    cpu = t.get("res_cpu").and_then(|x| x.as_f64()).unwrap_or(cpu);
                }
            }
            if t.get("exclusive").and_then(|x| x.as_bool()).unwrap_or(false) {
                mem = self.cap_mem;
                cpu = self.cap_cpu;
            }
            let deadline = t
                .get("deadline")
                .and_then(|x| x.as_f64())
                .map(|abs| (abs - now).max(1.0));
            Job {
                id: t.get("id").and_then(|x| x.as_str()).unwrap_or("").into(),
                dur,
                mem,
                cpu,
                heavy: t.get("heavy").and_then(|x| x.as_bool()).unwrap_or(false),
                cls: t.get("cls").and_then(|x| x.as_i64()).unwrap_or(0),
                seq: get_ns(t),
                serial_on_heavy: t
                    .get("serial_on_heavy")
                    .and_then(|x| x.as_bool())
                    .unwrap_or(false),
                deadline,
            }
        };

        let w_jobs: Vec<Job> = waiting.iter().map(|t| make_job(t, None)).collect();
        let r_jobs: Vec<Job> = run
            .iter()
            .map(|r| {
                let st = r.get("start").and_then(|x| x.as_f64()).unwrap_or(now);
                make_job(r, Some((now - st).max(0.0)))
            })
            .collect();
        let fixed = waiting
            .iter()
            .any(|t| t.get("old").and_then(|x| x.as_bool()).unwrap_or(false));
        let starts = plan(&w_jobs, &r_jobs, self.cap_mem, self.cap_cpu, fixed, 0.15, 0);

        let mut starts_obj = BTreeMap::new();
        for (k, v) in &starts {
            starts_obj.insert(k.clone(), Value::Num(*v));
        }
        let payload = obj(vec![
            ("sig", Value::Str(sig)),
            ("starts", Value::Obj(starts_obj)),
        ]);
        let tmp = PathBuf::from(format!("{}.{}", cache.display(), current_pid()));
        if fs::write(&tmp, payload.to_json_string()).is_ok() {
            let _ = fs::rename(&tmp, &cache);
        }
        starts
    }

    pub fn slots(&self, running: Option<usize>, waiting: usize) -> (usize, bool, usize) {
        let top = self
            .max_jobs
            .unwrap_or_else(|| self.cap_cpu.max(1.0) as usize);
        let f = PathBuf::from(format!("{}.slots", self.lock));
        let st = fs::read_to_string(&f)
            .ok()
            .and_then(|s| json::parse(&s).ok());
        if let Some(fixed) = st
            .as_ref()
            .and_then(|v| v.get("fixed"))
            .and_then(|x| x.as_u64())
        {
            let lim = if self.max_jobs.is_some() {
                (fixed as usize).min(top)
            } else {
                fixed as usize
            };
            return (lim, false, top);
        }
        if top == 0 {
            return (0, self.dynamic, 0);
        }
        if !self.dynamic {
            return (1_000_000, false, top);
        }
        let now = now_secs();
        let (mut n, at, prev_psi, prev_pswpin, _) = sanitize_slots_state(
            st.as_ref()
                .and_then(|v| v.get("n"))
                .and_then(|x| x.as_u64())
                .map(|x| x as usize),
            st.as_ref().and_then(|v| v.get("at")).and_then(|x| x.as_f64()),
            st.as_ref()
                .and_then(|v| v.get("prev_psi"))
                .and_then(|x| x.as_f64()),
            st.as_ref()
                .and_then(|v| v.get("prev_pswpin"))
                .and_then(|x| x.as_u64()),
            now,
            top,
        );
        if let Some(run_n) = running {
            if now - at >= SLOT_SEC {
                let psi = read_psi();
                let mem = read_mem_telemetry();
                let cur_pswpin = read_vmstat_pswpin();
                let dt = now - at;
                let swap_in_mb_s = if at > 0.0 && dt > 0.0 && cur_pswpin >= prev_pswpin {
                    ((cur_pswpin - prev_pswpin) as f64) * (page_size_bytes() as f64)
                        / 1_048_576.0
                        / dt
                } else {
                    0.0
                };
                let eff = evaluate_psi(&psi, &mem, swap_in_mb_s);
                n = next_slots_gradient(n, run_n, waiting, &eff, prev_psi, top);
                self.put_slots(&obj(vec![
                    ("n", Value::Int(n as i64)),
                    ("at", Value::Num(now)),
                    ("prev_psi", Value::Num(eff.mem_some10)),
                    ("prev_pswpin", Value::Int(cur_pswpin as i64)),
                ]));
            }
        }
        (n, true, top)
    }

    pub fn put_slots(&self, st: &Value) {
        let tmp = format!("{}.slots.{}", self.lock, current_pid());
        if fs::write(&tmp, st.to_json_string()).is_ok() {
            let _ = fs::rename(&tmp, format!("{}.slots", self.lock));
        }
    }

    pub fn fits_now(&self, run: &[Value], mem: u64) -> bool {
        if run.is_empty() {
            return true;
        }
        let owed: u64 = run
            .iter()
            .map(|r| {
                let res = r.get("res_mem").and_then(|x| x.as_u64()).unwrap_or(0);
                let used = r.get("used").and_then(|x| x.as_u64()).unwrap_or(0);
                res.saturating_sub(used)
            })
            .sum();
        let avail = meminfo("MemAvailable");
        avail >= owed.saturating_add(mem).saturating_add(KEEP_FREE)
    }

    pub fn lease_of(&self, info: &mut Value, growth_rate: f64, high_throttled: bool) -> bool {
        let my_id = info.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let others_val: Vec<Value> = self
            .running()
            .into_iter()
            .filter(|r| r.get("id").and_then(|x| x.as_str()) != Some(my_id.as_str()))
            .collect();
        let others: Vec<RunInfo> = others_val.iter().map(val_to_runinfo).collect();
        let has_elastic = others.iter().any(|r| r.min_mem.is_some());
        let has_bypass = others.iter().any(|r| r.lane == Lane::Bypass);
        let contended = self.pause.exists() || has_elastic || has_bypass || !self.tickets().is_empty();

        let start = info.get("start").and_then(|x| x.as_f64()).unwrap_or(now_secs());
        let elapsed = (now_secs() - start).max(0.0);
        let start_mem_v = info.get("start_mem").and_then(|x| x.as_u64()).unwrap_or(0);
        let known = info.get("known").and_then(|x| x.as_bool()).unwrap_or(false);
        let fl = floor_mem(start_mem_v, known, elapsed);
        if let Some(m) = info.as_obj_mut() {
            m.insert("floor".into(), Value::Int(fl as i64));
        }

        let mut me_ri = val_to_runinfo(info);
        me_ri.growth_rate = growth_rate;
        me_ri.high_throttled = high_throttled;
        let psi = read_psi();
        let mem = read_mem_telemetry();
        let eff = evaluate_psi(&psi, &mem, 0.0);
        let (new_res, new_claim, want) =
            lease(&me_ri, &others, contended, self.cap_mem, &eff, elapsed);
        let start_cpu = info.get("start_cpu").and_then(|x| x.as_f64()).unwrap_or(1.0);
        let rate = info.get("rate").and_then(|x| x.as_f64());
        let new_cpu = cpu_lease(start_cpu, rate, contended);
        if let Some(m) = info.as_obj_mut() {
            m.insert("res_mem".into(), Value::Int(new_res as i64));
            m.insert("claim".into(), Value::Int(new_claim as i64));
            m.insert(
                "ask".into(),
                Value::Int(if want > new_res { want as i64 } else { 0 }),
            );
            m.insert("res_cpu".into(), Value::Num(new_cpu));
        }
        others.is_empty()
    }

    pub fn share_of(&self, info: &Value) -> (u64, f64) {
        let min_mem = info.get("min_mem").and_then(|x| x.as_u64()).unwrap_or(self.cap_mem);
        if self.pause.exists() {
            return (min_mem, MIN_CPU);
        }
        let run = self.running();
        let waiting = self.tickets();
        let hist = self.history();
        let starts = if waiting.is_empty() {
            HashMap::new()
        } else {
            self.schedule(&run, &waiting)
        };
        let mut wants = Vec::new();
        for t in &waiting {
            let tid = t.get("id").and_then(|x| x.as_str()).unwrap_or("");
            let excl = t.get("exclusive").and_then(|x| x.as_bool()).unwrap_or(false);
            let old = t.get("old").and_then(|x| x.as_bool()).unwrap_or(false);
            if starts.get(tid).copied() == Some(0.0) && !excl && !old {
                let (_, mem, cpu) = self.ask(t, &hist);
                wants.push((mem.min(self.cap_mem), cpu.min(self.cap_cpu)));
            }
        }
        let my_id = info.get("id").and_then(|x| x.as_str()).unwrap_or("");
        let others: Vec<RunInfo> = run
            .iter()
            .filter(|r| r.get("id").and_then(|x| x.as_str()) != Some(my_id))
            .map(val_to_runinfo)
            .collect();
        let me_ri = val_to_runinfo(info);
        share(
            &me_ri,
            &others,
            &wants,
            self.cap_mem,
            self.cap_cpu,
            meminfo("MemAvailable"),
        )
    }
}

pub fn val_to_runinfo(v: &Value) -> RunInfo {
    let prio = v.get("prio").and_then(|x| x.as_i64()).unwrap_or(5);
    let heavy = v.get("heavy").and_then(|x| x.as_bool()).unwrap_or(false);
    let lane = v
        .get("lane")
        .and_then(|x| x.as_str())
        .and_then(Lane::from_str)
        .unwrap_or_else(|| Lane::infer(false, heavy, prio));
    let mem = v.get("mem").and_then(|x| x.as_u64()).unwrap_or(0);
    let res_mem = v.get("res_mem").and_then(|x| x.as_u64()).unwrap_or(mem);
    RunInfo {
        id: v.get("id").and_then(|x| x.as_str()).unwrap_or("").into(),
        pid: v.get("pid").and_then(|x| x.as_u64()).unwrap_or(0) as u32,
        start: v.get("start").and_then(|x| x.as_f64()).unwrap_or(0.0),
        mem,
        res_mem,
        res_cpu: v.get("res_cpu").and_then(|x| x.as_f64()).unwrap_or(1.0),
        used: v.get("used").and_then(|x| x.as_u64()).unwrap_or(0),
        claim: v.get("claim").and_then(|x| x.as_u64()),
        min_mem: v.get("min_mem").and_then(|x| x.as_u64()),
        start_mem: v.get("start_mem").and_then(|x| x.as_u64()).unwrap_or(res_mem),
        start_cpu: v.get("start_cpu").and_then(|x| x.as_f64()).unwrap_or(1.0),
        known: v.get("known").and_then(|x| x.as_bool()).unwrap_or(false),
        ask: v.get("ask").and_then(|x| x.as_u64()).unwrap_or(0),
        cpu_limit: v.get("cpu").and_then(|x| x.as_f64()),
        rate: v.get("rate").and_then(|x| x.as_f64()),
        growth_rate: 0.0,
        high_throttled: false,
        lane,
        prio,
        heavy,
        serial_on_heavy: v
            .get("serial_on_heavy")
            .and_then(|x| x.as_bool())
            .unwrap_or(false),
        exclusive: v.get("exclusive").and_then(|x| x.as_bool()).unwrap_or(false),
    }
}

fn parse_ticket_name(s: &str) -> Option<(i64, u128, u32)> {
    let mut parts = s.split('.');
    let p1 = parts.next()?.parse::<i64>().ok()?;
    let p2 = parts.next()?.parse::<u128>().ok()?;
    let p3 = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((p1, p2, p3))
}

fn get_ns(v: &Value) -> u128 {
    match v.get("ns") {
        Some(Value::Str(s)) => s.parse().unwrap_or(0),
        Some(Value::Int(i)) if *i >= 0 => *i as u128,
        Some(Value::Num(f)) if *f >= 0.0 => *f as u128,
        _ => 0,
    }
}

fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", h)
}

fn write_locked(path: &Path, head: &str, data: &Value) -> std::io::Result<File> {
    // 잠금 전에 절단하지 않는다: 다른 프로세스가 잠금을 잡고 읽는 중일 수 있다 (#911).
    let mut f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(path)?;
    flock_blocking(&f, LOCK_EX)?;
    rewrite_file(&mut f, head, data)?;
    Ok(f)
}

fn rewrite_file(f: &mut File, head: &str, data: &Value) -> std::io::Result<()> {
    f.seek(SeekFrom::Start(0))?;
    let payload = format!("{}\n{}", head, data.to_json_string());
    f.write_all(payload.as_bytes())?;
    f.set_len(payload.len() as u64)?;
    f.flush()
}

// ---------- 상태 출력 (--status / --status --json) ----------

fn fmt_dur(s: f64) -> String {
    if s >= 3600.0 {
        format!("{}시간 {}분", (s / 3600.0) as u64, ((s % 3600.0) / 60.0) as u64)
    } else {
        format!("{}분", ((s / 60.0).round() as u64).max(1))
    }
}

fn strays(q: &Queue, known: &HashSet<u32>) -> Vec<(u32, String)> {
    let me = current_pid();
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir("/proc") else {
        return out;
    };
    for entry in rd.flatten() {
        let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid == me || known.contains(&pid) {
            continue;
        }
        let Ok(cmd) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let argv: Vec<&[u8]> = cmd.split(|&b| b == 0).collect();
        let idx = argv
            .iter()
            .take(3)
            .position(|a| a.ends_with(b"klaw-queue") || a.ends_with(b"klaw-queue-rs"));
        let Some(i) = idx else { continue };
        let Ok(fds) = fs::read_dir(entry.path().join("fd")) else {
            continue;
        };
        let holds = fds.flatten().any(|f| {
            fs::read_link(f.path())
                .ok()
                .and_then(|p| p.to_str().map(|s| s.starts_with(&q.lock)))
                .unwrap_or(false)
        });
        if !holds {
            continue;
        }
        let mut label = if argv.len() > 1 {
            String::from_utf8_lossy(argv[argv.len() - 2]).to_string()
        } else {
            String::new()
        };
        for j in (i + 1)..argv.len().saturating_sub(1) {
            if argv[j] == b"--name" {
                label = String::from_utf8_lossy(argv[j + 1]).to_string();
                break;
            }
        }
        let truncated: String = label.chars().take(80).collect();
        out.push((pid, truncated));
    }
    out
}

pub fn print_status(q: &Queue, as_json: bool) -> i32 {
    q.setup();
    let (out, run, wait, starts, (slot_n, slot_auto, slot_top), paused) = {
        let _g = q.mutex();
        let out = q.outsider();
        let run = q.running();
        let wait = q.tickets();
        let starts = if out.is_none() {
            q.schedule(&run, &wait)
        } else {
            HashMap::new()
        };
        let slots = q.slots(None, wait.len());
        let paused = fs::read_to_string(&q.pause)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        (out, run, wait, starts, slots, paused)
    };

    if as_json {
        let mem = read_mem_telemetry();
        let psi = read_psi();
        let eff_psi = evaluate_psi(&psi, &mem, 0.0);
        let (l1, l5, l15) = read_loadavg();
        let disk = read_disk("/");
        let hist = q.history();
        let now = now_secs();
        let mut reclaimable_mem: u64 = 0;

        let running_arr: Vec<Value> = run
            .iter()
            .map(|r| {
                let pid = r.get("pid").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                let scope = format!("klaw-queue-{}.scope", pid);
                let cg = cgroup_usage(pid, &scope);
                let used = cg
                    .as_ref()
                    .map(|u| u.anon_mem)
                    .unwrap_or_else(|| r.get("used").and_then(|x| x.as_u64()).unwrap_or(0));
                let res_mem = r.get("res_mem").and_then(|x| x.as_u64()).unwrap_or(0);
                let slack = res_mem.saturating_sub(used.saturating_add(512 * 1024 * 1024));
                reclaimable_mem = reclaimable_mem.saturating_add(slack);
                let frozen = cg.as_ref().map(|u| u.frozen).unwrap_or(false);
                // 현황판이 두 스냅샷 차이로 작업별 사용 코어를 구할 수 있게 cgroup 누적 CPU 시간을 내보낸다 (#854).
                let cpu_usec = cg
                    .as_ref()
                    .map(|u| Value::Int((u.cpu_sec * 1e6) as i64))
                    .unwrap_or(Value::Null);
                // 이력 기반 예상 소요·총 CPU 시간. 현황판 진행 바·예상 완료 시각의 기준이다 (#854).
                // 이미 지난 경과·누적 CPU를 하한으로 조건부 예상치를 잡는다.
                let name = r.get("name").and_then(|x| x.as_str()).unwrap_or("");
                let start = r.get("start").and_then(|x| x.as_f64()).unwrap_or(now);
                let cpu_done = cg.as_ref().map(|u| u.cpu_sec).unwrap_or(0.0);
                let (est_dur, est_cpu, est_n) = match q.display_est(
                    name,
                    &hist,
                    (now - start).max(0.0),
                    cpu_done,
                ) {
                    Some((d, c, n)) => (d, Value::Num(c), n),
                    None => (q.ask(r, &hist).0, Value::Null, 0),
                };
                let id_str = r.get("id").and_then(|x| x.as_str()).unwrap_or("");
                let log_tail = load_running_log_tail(q, id_str, r, DEFAULT_TAIL_LINES);
                obj(vec![
                    ("id", r.get("id").cloned().unwrap_or(Value::Null)),
                    ("name", r.get("name").cloned().unwrap_or(Value::Str("?".into()))),
                    ("user", r.get("user").cloned().unwrap_or(Value::Str("".into()))),
                    ("pid", Value::Int(pid as i64)),
                    ("start", r.get("start").cloned().unwrap_or(Value::Num(0.0))),
                    ("prio", r.get("prio").cloned().unwrap_or(Value::Int(5))),
                    ("lane", r.get("lane").cloned().unwrap_or(Value::Str("build".into()))),
                    ("res_mem", Value::Int(res_mem as i64)),
                    ("res_cpu", r.get("res_cpu").cloned().unwrap_or(Value::Num(1.0))),
                    ("used", Value::Int(used as i64)),
                    ("claim", r.get("claim").cloned().unwrap_or(Value::Null)),
                    ("min_mem", r.get("min_mem").cloned().unwrap_or(Value::Null)),
                    ("frozen", Value::Bool(frozen)),
                    ("cpu_usec", cpu_usec),
                    ("est_dur", Value::Num(est_dur)),
                    ("est_cpu", est_cpu),
                    ("est_n", Value::Int(est_n as i64)),
                    ("log", r.get("log").cloned().unwrap_or(Value::Null)),
                    (
                        "log_tail",
                        Value::Arr(log_tail.into_iter().map(Value::Str).collect()),
                    ),
                ])
            })
            .collect();

        let waiting_arr: Vec<Value> = wait
            .iter()
            .map(|t| {
                let tid = t.get("id").and_then(|x| x.as_str()).unwrap_or("");
                let alone = t.get("old").and_then(|x| x.as_bool()).unwrap_or(false)
                    || t.get("exclusive").and_then(|x| x.as_bool()).unwrap_or(false);
                let (ask_dur, em, ec) = q.ask(t, &hist);
                let tname = t.get("name").and_then(|x| x.as_str()).unwrap_or("");
                let (est_dur, est_cpu, est_n) = match q.display_est(tname, &hist, 0.0, 0.0) {
                    Some((d, c, n)) => (d, Value::Num(c), n),
                    None => (ask_dur, Value::Null, 0),
                };
                let (m, c) = if alone {
                    (q.cap_mem, q.cap_cpu)
                } else {
                    (em.min(q.cap_mem), ec.min(q.cap_cpu))
                };
                let eta = starts
                    .get(tid)
                    .copied()
                    .filter(|&s| s > 0.0)
                    .map(|s| Value::Num(now + s))
                    .unwrap_or(Value::Null);
                obj(vec![
                    ("id", Value::Str(tid.into())),
                    ("name", t.get("name").cloned().unwrap_or(Value::Str("?".into()))),
                    ("user", t.get("user").cloned().unwrap_or(Value::Str("".into()))),
                    ("prio", t.get("prio").cloned().unwrap_or(Value::Int(5))),
                    ("lane", t.get("lane").cloned().unwrap_or(Value::Str("build".into()))),
                    ("mem", Value::Int(m as i64)),
                    ("cpu", Value::Num(c)),
                    ("alone", Value::Bool(alone)),
                    ("eta", eta),
                    ("est_dur", Value::Num(est_dur)),
                    ("est_cpu", est_cpu),
                    ("est_n", Value::Int(est_n as i64)),
                ])
            })
            .collect();

        let disk_val = match disk {
            Some(d) => obj(vec![
                ("mount", Value::Str(d.mount)),
                ("total", Value::Int(d.total as i64)),
                ("used", Value::Int(d.used as i64)),
                ("avail", Value::Int(d.avail as i64)),
                ("pct", Value::Num((d.pct * 10.0).round() / 10.0)),
            ]),
            None => Value::Null,
        };

        let snap = obj(vec![
            ("engine", Value::Str("klaw-queue-rs".into())),
            (
                "mem",
                obj(vec![
                    ("total", Value::Int(mem.total as i64)),
                    ("used", Value::Int(mem.used as i64)),
                    ("available", Value::Int(mem.available as i64)),
                    ("swap", Value::Int(mem.swap_total as i64)),
                    ("swap_used", Value::Int(mem.swap_used as i64)),
                    ("cached", Value::Int(mem.cached as i64)),
                ]),
            ),
            (
                "psi",
                obj(vec![
                    ("cpu_some10", Value::Num(psi.cpu_some10)),
                    ("cpu_some60", Value::Num(psi.cpu_some60)),
                    ("mem_some10", Value::Num(psi.mem_some10)),
                    ("mem_full10", Value::Num(psi.mem_full10)),
                    ("io_some10", Value::Num(psi.io_some10)),
                    ("io_full10", Value::Num(psi.io_full10)),
                    ("eff_mem_some10", Value::Num(eff_psi.mem_some10)),
                    ("eff_mem_full10", Value::Num(eff_psi.mem_full10)),
                    ("mem_pressure_active", Value::Bool(eff_psi.mem_pressure_active)),
                    ("io_thrashing", Value::Bool(eff_psi.io_thrashing)),
                    ("disk_io_busy", Value::Bool(eff_psi.disk_io_busy)),
                    ("level", Value::Str(eff_psi.level().into())),
                ]),
            ),
            (
                "load",
                Value::Arr(vec![Value::Num(l1), Value::Num(l5), Value::Num(l15)]),
            ),
            ("disk", disk_val),
            ("budget", Value::Int(q.cap_mem as i64)),
            ("cap_cpu", Value::Num(q.cap_cpu)),
            ("reclaimable_mem", Value::Int(reclaimable_mem as i64)),
            (
                "slots",
                obj(vec![
                    ("n", Value::Int(slot_n as i64)),
                    ("auto", Value::Bool(slot_auto)),
                    ("top", Value::Int(slot_top as i64)),
                ]),
            ),
            (
                "outsider",
                out.map(Value::Str).unwrap_or(Value::Null),
            ),
            ("paused", Value::Str(paused)),
            ("running", Value::Arr(running_arr)),
            ("waiting", Value::Arr(waiting_arr)),
            ("done", Value::Arr(q.recent_done(6))),
        ]);
        println!("{}", snap.to_json_string());
        return 0;
    }

    if let Some(ref o) = out {
        println!("사용 중: {}", o);
    } else if run.is_empty() {
        println!("비어 있음");
    }
    for r in &run {
        let user = r.get("user").and_then(|x| x.as_str()).unwrap_or("");
        let name = r.get("name").and_then(|x| x.as_str()).unwrap_or("");
        let pid = r.get("pid").and_then(|x| x.as_u64()).unwrap_or(0);
        let lane = r.get("lane").and_then(|x| x.as_str()).unwrap_or("build");
        let res_mem = r.get("res_mem").and_then(|x| x.as_u64()).unwrap_or(0) as f64 / G as f64;
        let res_cpu = r.get("res_cpu").and_then(|x| x.as_f64()).unwrap_or(1.0);
        let used = r.get("used").and_then(|x| x.as_u64()).unwrap_or(0) as f64 / G as f64;
        let min_str = r
            .get("min_mem")
            .and_then(|x| x.as_u64())
            .map(|m| format!(" (최소 {:.0}G)", m as f64 / G as f64))
            .unwrap_or_default();
        let claim_str = r
            .get("claim")
            .and_then(|x| x.as_u64())
            .map(|c| format!(", 최대 {:.0}G", c as f64 / G as f64))
            .unwrap_or_default();
        let kind = if r.get("min_mem").is_some() || r.get("claim").is_some() {
            "몫"
        } else {
            "예약"
        };
        let badge = if lane == "bypass" { "[BYPASS] " } else { "" };
        println!(
            "사용 중: {}{} {} (pid {}, 레인 {}, {} {:.0}G·{:.1}코어{}, 사용 {:.1}G{})",
            badge, user, name, pid, lane, kind, res_mem, res_cpu, min_str, used, claim_str
        );
        let id_str = r.get("id").and_then(|x| x.as_str()).unwrap_or("");
        if let Some(last) = load_running_log_tail(q, id_str, r, 1).pop() {
            println!("  최근 로그: {}", last);
        }
    }
    if !run.is_empty() && (slot_auto || slot_n < 1_000_000) {
        println!(
            "  동시에 {}개까지({}), 지금 {}개",
            slot_n,
            if slot_auto { "자동" } else { "고정" },
            run.len()
        );
    }
    if !paused.is_empty() {
        println!("  새 일 받지 않음: {}", paused);
    }
    let mut sorted_wait = wait.clone();
    sorted_wait.sort_by(|a, b| {
        let sa = starts
            .get(a.get("id").and_then(|x| x.as_str()).unwrap_or(""))
            .copied()
            .unwrap_or(0.0);
        let sb = starts
            .get(b.get("id").and_then(|x| x.as_str()).unwrap_or(""))
            .copied()
            .unwrap_or(0.0);
        sa.total_cmp(&sb).then_with(|| {
            let ra = a.get("rank0").and_then(|x| x.as_i64()).unwrap_or(0);
            let rb = b.get("rank0").and_then(|x| x.as_i64()).unwrap_or(0);
            ra.cmp(&rb)
        })
    });
    for t in &sorted_wait {
        let tid = t.get("id").and_then(|x| x.as_str()).unwrap_or("");
        let prio = t.get("prio").and_then(|x| x.as_i64()).unwrap_or(5);
        let user = t.get("user").and_then(|x| x.as_str()).unwrap_or("");
        let name = t.get("name").and_then(|x| x.as_str()).unwrap_or("");
        let eta = starts
            .get(tid)
            .copied()
            .filter(|&s| s > 0.0)
            .map(|s| format!(" (약 {} 뒤)", fmt_dur(s)))
            .unwrap_or_default();
        println!("  기다림 p{}: {} {}{}", prio, user, name, eta);
    }

    let mut known = HashSet::new();
    for t in &wait {
        if let Some(id) = t.get("id").and_then(|x| x.as_str()) {
            if let Some((_, _, pid)) = parse_ticket_name(id) {
                known.insert(pid);
            }
        }
    }
    for r in &run {
        if let Some(pid) = r.get("pid").and_then(|x| x.as_u64()) {
            known.insert(pid as u32);
        }
    }
    for (pid, args) in strays(q, &known) {
        println!(
            "  줄에 없음: pid {} {} (대기표도 실행 기록도 없음, #250)",
            pid, args
        );
    }
    0
}

// ---------- 긴급 바이패스 및 저우선순위 선점 ----------

pub struct PreemptGuard {
    frozen: Vec<(u32, String)>,
}

impl PreemptGuard {
    pub fn none() -> Self {
        Self { frozen: Vec::new() }
    }

    pub fn thaw_all(&mut self) {
        for (pid, scope) in self.frozen.drain(..) {
            cgroup_set_freeze(pid, &scope, false);
        }
    }
}

impl Drop for PreemptGuard {
    fn drop(&mut self) {
        self.thaw_all();
    }
}

/// 바이패스 선점 대상 선정과 부족분 추적.
/// `cgroup.freeze` 만으로 익명 메모리가 회수되지 않으므로, 후보의 `used`/`res_mem` 을 가상 회수량으로 차감하지 않고
/// 선점·회수 시도 뒤 실제 가용 메모리(`read_avail`)를 다시 읽어 남은 부족분을 계산한다 (#690).
fn select_preempt_targets<M, F>(
    candidates: &[RunInfo],
    target_avail: u64,
    mut read_avail: M,
    mut freeze_and_reclaim: F,
) -> (Vec<(u32, String)>, u64)
where
    M: FnMut() -> u64,
    F: FnMut(&RunInfo, &str, u64) -> bool,
{
    let mut frozen = Vec::new();
    let mut avail = read_avail();
    if avail >= target_avail {
        return (frozen, 0);
    }
    let mut deficit = target_avail.saturating_sub(avail);
    for c in candidates {
        if deficit == 0 {
            break;
        }
        let scope = format!("klaw-queue-{}.scope", c.pid);
        if freeze_and_reclaim(c, &scope, deficit) {
            frozen.push((c.pid, scope));
            avail = read_avail();
            deficit = target_avail.saturating_sub(avail);
        }
    }
    (frozen, deficit)
}

fn preempt_for_bypass(q: &Queue, need_mem: u64) -> PreemptGuard {
    let mut guard = PreemptGuard::none();
    let target_avail = need_mem.saturating_add(KEEP_FREE);
    if meminfo("MemAvailable") >= target_avail {
        return guard;
    }
    let me_user = current_user();
    let mut candidates: Vec<RunInfo> = {
        let _g = q.mutex();
        q.running()
            .into_iter()
            .filter(|r| r.get("user").and_then(|x| x.as_str()) == Some(me_user.as_str()))
            .map(|v| val_to_runinfo(&v))
            .filter(|r| r.lane.preemptible() && r.pid != current_pid())
            .collect()
    };
    // Background 먼저, 그다음 prio가 낮은(숫자 큰) 순으로 선점
    candidates.sort_by(|a, b| b.lane.cmp(&a.lane).then_with(|| b.prio.cmp(&a.prio)));
    let (frozen, remaining_deficit) = select_preempt_targets(
        &candidates,
        target_avail,
        || meminfo("MemAvailable"),
        |c, scope, deficit| {
            if !cgroup_set_freeze(c.pid, scope, true) {
                return false;
            }
            // 커널 cgroup v2 memory.reclaim 이 가능하면 파일 캐시 등 회수 가능 메모리를 먼저 회수 시도한다.
            let _ = cgroup_try_reclaim(c.pid, scope, deficit);
            eprintln!(
                "klaw-queue: [BYPASS] 메모리 확보를 위해 저우선순위 작업(pid {}, 레인 {})을 일시 선점함",
                c.pid,
                c.lane.as_str()
            );
            true
        },
    );
    guard.frozen = frozen;
    if remaining_deficit > 0 {
        eprintln!(
            "klaw-queue: [BYPASS] 경고: 선점 후에도 가용 메모리가 약 {}M 부족함 (cgroup.freeze 는 익명 메모리를 회수하지 않음)",
            remaining_deficit.div_ceil(M)
        );
    }
    guard
}

pub enum BypassResult {
    Acquired(Option<File>, File, Value, PreemptGuard),
    DedupHit(Value),
    DedupJoin(String),
    NoRoom,
    Error(i32),
}

/// 호출자가 큐 mutex 를 잡은 상태에서 바이패스의 `--key` 캐시·실행 중 합류를 확인한다 (#658).
fn bypass_dedup_check(q: &Queue, dk: &str, wait: bool, key_ttl: f64) -> Option<BypassResult> {
    if let Some(cached) = q.read_cached_key(dk, key_ttl) {
        return Some(BypassResult::DedupHit(cached));
    }
    if let Some((state, existing_id)) = q.find_active_by_key(dk) {
        eprintln!(
            "klaw-queue: 같은 키 '{}' 가 이미 {} 상태({})여서 합류함",
            dk, state, existing_id
        );
        return Some(if wait {
            BypassResult::DedupJoin(dk.to_string())
        } else {
            BypassResult::NoRoom
        });
    }
    None
}

pub fn acquire_bypass(q: &Queue, me: &Value, wait: bool, key_ttl: f64) -> BypassResult {
    q.setup();
    let ns = now_nanos();
    let id = format!("bypass.{}.{}", ns, current_pid());
    let head = format!(
        "{} {}",
        me.get("user").and_then(|x| x.as_str()).unwrap_or(""),
        me.get("name").and_then(|x| x.as_str()).unwrap_or("")
    );
    let req_mem = me.get("mem").and_then(|x| x.as_u64()).unwrap_or(4 * G);
    let req_cpu = me.get("cpu").and_then(|x| x.as_f64()).unwrap_or(2.0);
    let dedup_key = me
        .get("dedup_key")
        .and_then(|x| x.as_str())
        .map(String::from);

    // --bypass 도 --key 캐시·실행 중 같은 키 합류 규칙을 따른다 (#658).
    if let Some(ref dk) = dedup_key {
        let _g = q.mutex();
        if let Some(r) = bypass_dedup_check(q, dk, wait, key_ttl) {
            return r;
        }
    }

    let preempt = preempt_for_bypass(q, req_mem);

    let _g = q.mutex();
    // 첫 검사와 선점 사이에 같은 키가 시작·완료됐을 수 있어 실행 기록 전에 다시 확인한다.
    if let Some(ref dk) = dedup_key {
        if let Some(r) = bypass_dedup_check(q, dk, wait, key_ttl) {
            return r;
        }
    }
    let lockf = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&q.lock)
        .ok()
        .filter(|f| try_flock(f, LOCK_SH));

    // 새 실행이 시작되므로 같은 키의 이전 완료 기록(실패 rc·TTL 지난 성공)을 지운다 (#915).
    // 남겨 두면 이 실행이 도는 동안 합류한 대기자가 낡은 rc 를 즉시 받는다.
    if let Some(ref dk) = dedup_key {
        q.invalidate_done_key(dk);
    }
    let mut info = me.clone();
    if let Some(m) = info.as_obj_mut() {
        m.insert("id".into(), Value::Str(id.clone()));
        m.insert("start".into(), Value::Num(now_secs()));
        m.insert("res_mem".into(), Value::Int(req_mem.min(q.cap_mem) as i64));
        m.insert("res_cpu".into(), Value::Num(req_cpu.min(q.cap_cpu)));
        m.insert("used".into(), Value::Int(0));
        m.insert("lane".into(), Value::Str("bypass".into()));
    }
    match write_locked(&q.rund.join(format!("{}.json", id)), &head, &info) {
        Ok(runf) => BypassResult::Acquired(lockf, runf, info, preempt),
        Err(_) => BypassResult::Error(1),
    }
}

// ---------- 결과 저장 · 키 합치기 · 끝 대기 · 알림 (#243) ----------

impl Queue {
    pub fn dedup_key_file(&self, key: &str) -> PathBuf {
        self.doned
            .join(format!("key-{}.json", fnv1a_hex(key.as_bytes())))
    }

    pub fn job_done_file(&self, id: &str) -> PathBuf {
        self.doned
            .join(format!("id-{}.json", fnv1a_hex(id.as_bytes())))
    }

    /// 새 실행이 같은 키로 시작될 때 이전 실행의 완료 기록을 지운다 (#915).
    /// 지울 수 없으면 조용히 넘기지 않고 알린다.
    pub fn invalidate_done_key(&self, key: &str) {
        let p = self.dedup_key_file(key);
        match fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!(
                "klaw-queue: 이전 실행의 완료 기록을 지우지 못함 ({}): {e}",
                p.display()
            ),
        }
    }

    /// 완료 기록에 알림 전달 결과를 남긴다("ok"·"failed"). 다음 재실행의 캐시 히트가
    /// 실패한 알림만 다시 보낼 수 있게 한다 (#915).
    pub fn record_notify_status(&self, info: &Value, status: &str) {
        let id = info.get("id").and_then(|x| x.as_str()).unwrap_or("");
        let key = info
            .get("dedup_key")
            .or_else(|| info.get("key"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let mut paths: Vec<PathBuf> = Vec::new();
        if !id.is_empty() {
            paths.push(self.job_done_file(id));
        }
        if !key.is_empty() {
            paths.push(self.dedup_key_file(key));
        }
        for p in paths {
            let Ok(text) = fs::read_to_string(&p) else { continue };
            let Ok(mut v) = json::parse(&text) else { continue };
            let Some(m) = v.as_obj_mut() else { continue };
            m.insert("notify".into(), Value::Str(status.into()));
            let body = v.to_json_string();
            let tmp = p.with_extension(format!("{}.tmp", current_pid()));
            match fs::write(&tmp, &body).and_then(|()| fs::rename(&tmp, &p)) {
                Ok(()) => {}
                Err(e) => {
                    let _ = fs::remove_file(&tmp);
                    eprintln!("klaw-queue: 알림 상태 기록 실패({}: {e})", p.display());
                }
            }
        }
    }

    pub fn read_cached_key(&self, key: &str, ttl: f64) -> Option<Value> {
        // ttl <= 0.0 은 캐시 비활성화를 뜻하며, 성공(rc == 0)한 결과만 재사용한다 (#540).
        if ttl <= 0.0 {
            return None;
        }
        let text = fs::read_to_string(self.dedup_key_file(key)).ok()?;
        let v = json::parse(&text).ok()?;
        if v.get("key").and_then(|x| x.as_str()) != Some(key) {
            return None;
        }
        if v.get("rc").and_then(|x| x.as_i64()) != Some(0) {
            return None;
        }
        let fin = v.get("finished").and_then(|x| x.as_f64()).unwrap_or(0.0);
        if now_secs() - fin <= ttl {
            Some(v)
        } else {
            None
        }
    }

    pub fn read_done_target(&self, target: &str) -> Option<Value> {
        for p in [self.dedup_key_file(target), self.job_done_file(target)] {
            if let Ok(text) = fs::read_to_string(&p) {
                if let Ok(v) = json::parse(&text) {
                    let k_match = v.get("key").and_then(|x| x.as_str()) == Some(target);
                    let id_match = v.get("id").and_then(|x| x.as_str()) == Some(target);
                    if k_match || id_match {
                        return Some(v);
                    }
                }
            }
        }
        None
    }

    pub fn find_active_by_key(&self, key: &str) -> Option<(String, String)> {
        for r in self.running() {
            if r.get("dedup_key").and_then(|x| x.as_str()) == Some(key) {
                let id = r.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                return Some(("running".into(), id));
            }
        }
        for t in self.tickets() {
            if t.get("dedup_key").and_then(|x| x.as_str()) == Some(key) {
                let id = t.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                return Some(("waiting".into(), id));
            }
        }
        None
    }

    pub fn find_active_by_target(&self, target: &str) -> bool {
        self.running().iter().any(|r| {
            r.get("dedup_key").and_then(|x| x.as_str()) == Some(target)
                || r.get("id").and_then(|x| x.as_str()) == Some(target)
        }) || self.tickets().iter().any(|t| {
            t.get("dedup_key").and_then(|x| x.as_str()) == Some(target)
                || t.get("id").and_then(|x| x.as_str()) == Some(target)
        })
    }

    pub fn write_done(&self, info: &Value, rc: i32, dur: f64, last_log: Option<&str>) {
        let id = info.get("id").and_then(|x| x.as_str()).unwrap_or("");
        let name = info.get("name").and_then(|x| x.as_str()).unwrap_or("");
        let user = info.get("user").and_then(|x| x.as_str()).unwrap_or("");
        let start = info.get("start").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let fin = now_secs();
        let pid = info.get("pid").and_then(|x| x.as_i64()).unwrap_or(0);
        let dedup_key = info.get("dedup_key").and_then(|x| x.as_str());
        let log_path = info
            .get("log")
            .and_then(|x| x.as_str())
            .map(String::from)
            .or_else(|| std::env::var("KLAW_QUEUE_LOG").ok().filter(|s| !s.is_empty()));

        let mut pairs = vec![
            ("id", Value::Str(id.into())),
            ("name", Value::Str(name.into())),
            ("user", Value::Str(user.into())),
            ("pid", Value::Int(pid)),
            ("rc", Value::Int(rc as i64)),
            ("dur", Value::Num((dur * 10.0).round() / 10.0)),
            ("started", Value::Num(start)),
            ("finished", Value::Num(fin)),
        ];
        if let Some(k) = dedup_key {
            pairs.push(("key", Value::Str(k.into())));
        }
        if let Some(lp) = log_path {
            pairs.push(("log", Value::Str(lp)));
        }
        if let Some(ll) = last_log.filter(|s| !s.is_empty()) {
            pairs.push(("last_log", Value::Str(ll.into())));
        }
        let body = obj(pairs).to_json_string();
        let write_atomic = |dst: PathBuf| {
            let tmp = dst.with_extension(format!("{}.tmp", current_pid()));
            if fs::write(&tmp, &body).is_ok() {
                let _ = fs::rename(&tmp, &dst);
            }
        };
        if !id.is_empty() {
            write_atomic(self.job_done_file(id));
        }
        if let Some(k) = dedup_key {
            write_atomic(self.dedup_key_file(k));
        }
    }
}

/// 웹훅 주소를 정한다(#903). 명령줄(`--notify-url`) → 프로세스 환경변수(`QUEUE_NOTIFY_WEBHOOK`·
/// `KLAW_NOTIFY_WEBHOOK`) → `queue.env` 의 두 이름 순서로 읽으며(#658: 환경변수가 설정 파일을 덮어씀),
/// 빈 값·공백뿐인 값은 다음 출처로 넘어간다.
fn resolve_notify_webhook(
    conf: &BTreeMap<String, String>,
    notify_url: Option<&str>,
    env_klaw: Option<&str>,
    env_queue: Option<&str>,
) -> Option<String> {
    let non_empty =
        |v: Option<&str>| v.map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    non_empty(notify_url)
        .or_else(|| non_empty(env_queue))
        .or_else(|| non_empty(env_klaw))
        .or_else(|| non_empty(conf.get("QUEUE_NOTIFY_WEBHOOK").map(String::as_str)))
        .or_else(|| non_empty(conf.get("KLAW_NOTIFY_WEBHOOK").map(String::as_str)))
}

/// 완료 알림을 보낸다. 반환값 Ok(true)=전달, Ok(false)=보낼 대상이 없어 표준 오류에만 출력,
/// Err=명령·HTTP 실패. 실패를 버리지 않고 완료 기록에 남겨 재실행이 다시 보내게 한다 (#915).
pub fn send_notify(q: &Queue, info: &Value, rc: i32, dur: f64, notify_url: Option<&str>) -> Result<bool, String> {
    let name = info.get("name").and_then(|x| x.as_str()).unwrap_or("job");
    let key = info
        .get("dedup_key")
        .or_else(|| info.get("key"))
        .and_then(|x| x.as_str())
        .unwrap_or("");
    let key_part = if key.is_empty() {
        String::new()
    } else {
        format!(" (key={})", key)
    };
    let msg = format!(
        "[klaw-queue] {} 종료: rc={}, 소요 {:.1}s{}",
        name, rc, dur, key_part
    );

    if let Some(cmd) = std::env::var("QUEUE_NOTIFY_CMD")
        .ok()
        .and_then(|s| (!s.trim().is_empty()).then(|| s.trim().to_string()))
        .or_else(|| {
            q.conf
                .get("QUEUE_NOTIFY_CMD")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(String::from)
        })
    {
        let status = Command::new("sh")
            .args(["-c", &cmd])
            .env("KLAW_NOTIFY_MSG", &msg)
            .env("KLAW_NOTIFY_NAME", name)
            .env("KLAW_NOTIFY_RC", rc.to_string())
            .env("KLAW_NOTIFY_DUR", format!("{:.1}", dur))
            .env("KLAW_NOTIFY_KEY", key)
            .status()
            .map_err(|e| format!("알림 명령 실행 실패: {e}"))?;
        if status.success() {
            return Ok(true);
        }
        return Err(format!(
            "알림 명령이 종료 코드 {} 로 끝났습니다",
            status.code().unwrap_or(-1)
        ));
    }

    let env_klaw = std::env::var("KLAW_NOTIFY_WEBHOOK").ok();
    let env_queue = std::env::var("QUEUE_NOTIFY_WEBHOOK").ok();
    let url = resolve_notify_webhook(
        &q.conf,
        notify_url,
        env_klaw.as_deref(),
        env_queue.as_deref(),
    );

    if let Some(u) = url {
        let payload = obj(vec![("content", Value::Str(msg.clone()))]).to_json_string();
        // --fail: HTTP 4xx·5xx 를 curl 종료 코드 0(성공)으로 취급하지 않는다 (#915).
        let out = Command::new("curl")
            .args([
                "-sS",
                "--fail",
                "--max-time",
                "10",
                "-X",
                "POST",
                "-H",
                "Content-Type: application/json",
                "-d",
                &payload,
                &u,
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .output()
            .map_err(|e| format!("curl 실행 실패: {e}"))?;
        if out.status.success() {
            Ok(true)
        } else {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(format!(
                "웹훅 전송 실패 (curl 종료 코드 {}{})",
                out.status.code().unwrap_or(-1),
                if err.is_empty() { String::new() } else { format!(": {err}") }
            ))
        }
    } else {
        eprintln!("{}", msg);
        Ok(false)
    }
}

pub fn wait_for_target(
    q: &Queue,
    target: &str,
    timeout_sec: Option<f64>,
    print_json: bool,
) -> i32 {
    q.setup();
    let start_wait = now_secs();
    // 결과 파일 생성을 놓치지 않도록 감시기를 먼저 등록한다
    let watcher = InotifyWatcher::new(&q.doned);

    loop {
        if let Some(sig) = received_signal() {
            return 128 + sig;
        }
        // 활성 작업 확인과 완료 기록 읽기를 같은 잠금 안에서 한다 (#915).
        // 완료 기록을 먼저 보면, 같은 키로 새 실행이 도는 중인데도 이전 실행이 남긴
        // 낡은 rc(실패 결과·TTL 지난 성공)를 즉시 반환해 버린다.
        let (done, active) = {
            let _g = q.mutex();
            let active = q.find_active_by_target(target);
            let done = if active { None } else { q.read_done_target(target) };
            (done, active)
        };
        if let Some(v) = done {
            let rc = v.get("rc").and_then(|x| x.as_i64()).unwrap_or(0) as i32;
            if print_json {
                println!("{}", v.to_json_string());
            } else {
                let log_part = v
                    .get("log")
                    .and_then(|x| x.as_str())
                    .map(|l| format!(", log={}", l))
                    .unwrap_or_default();
                eprintln!(
                    "klaw-queue: 대상 '{}' 완료 (rc={}{})",
                    target, rc, log_part
                );
            }
            return rc;
        }
        if let Some(limit) = timeout_sec {
            if now_secs() - start_wait >= limit {
                eprintln!("klaw-queue: 대상 '{}' 대기 시간 초과({:.0}s)", target, limit);
                return 124;
            }
        }
        if !active {
            // 방금 끝났거나 대기표→실행 전환 중일 수 있으므로 잠금 안에서 한 번 더 확인
            let _g = q.mutex();
            if let Some(v) = q.read_done_target(target) {
                let rc = v.get("rc").and_then(|x| x.as_i64()).unwrap_or(0) as i32;
                if print_json {
                    println!("{}", v.to_json_string());
                }
                return rc;
            }
            if q.find_active_by_target(target) {
                drop(_g);
            } else {
                eprintln!("klaw-queue: 대상 '{}' 을(를) 찾을 수 없음", target);
                return 2;
            }
        }
        if let Some(ref w) = watcher {
            w.wait_ms(500);
        } else {
            thread::sleep(Duration::from_millis(500));
        }
    }
}

// ---------- 일반 대기열 acquire ----------

pub enum AcquireResult {
    Acquired(File, File, Value),
    DedupHit(Value),
    DedupJoin(String),
    NoRoom,
    Signaled(i32),
}

pub fn acquire(q: &Queue, me: &Value, wait: bool, key_ttl: f64) -> AcquireResult {
    let mut said = false;
    let mut boosted = false;
    let head = format!(
        "{} {}",
        me.get("user").and_then(|x| x.as_str()).unwrap_or(""),
        me.get("name").and_then(|x| x.as_str()).unwrap_or("")
    );
    let prio = me.get("prio").and_then(|x| x.as_i64()).unwrap_or(5);
    q.setup();
    let ns = now_nanos();
    let tname = format!("{}.{}.{}", prio, ns, current_pid());
    let tpath = q.waitd.join(&tname);

    let dedup_key = me
        .get("dedup_key")
        .and_then(|x| x.as_str())
        .map(String::from);

    let mut ticket = {
        let _g = q.mutex();
        if let Some(ref dk) = dedup_key {
            if let Some(cached) = q.read_cached_key(dk, key_ttl) {
                return AcquireResult::DedupHit(cached);
            }
            if let Some((state, existing_id)) = q.find_active_by_key(dk) {
                eprintln!(
                    "klaw-queue: 같은 키 '{}' 가 이미 {} 상태({})여서 합류함",
                    dk, state, existing_id
                );
                return if wait {
                    AcquireResult::DedupJoin(dk.clone())
                } else {
                    AcquireResult::NoRoom
                };
            }
            // 새 실행(대기표)이 시작됐으므로 이전 실행의 완료 기록은 낡았다 (#915).
            q.invalidate_done_key(dk);
        }
        write_locked(&tpath, &head, me).expect("대기표 쓰기 실패")
    };

    let cleanup = |tp: &Path| {
        let _ = fs::remove_file(tp);
    };

    loop {
        if let Some(sig) = received_signal() {
            cleanup(&tpath);
            return AcquireResult::Signaled(sig);
        }

        // 대기표 유실 복구 (#250)
        {
            let _g = q.mutex();
            let lost = match (fs::metadata(&tpath), ticket.metadata()) {
                (Ok(m1), Ok(m2)) => m1.ino() != m2.ino(),
                _ => true,
            };
            if lost {
                drop(ticket);
                ticket = write_locked(&tpath, &head, me).expect("대기표 재작성 실패");
                eprintln!("klaw-queue: 대기표가 사라져 다시 씀");
            }
        }

        let paused = q.pause.exists();
        if !paused {
            let _g = q.mutex();
            let run = q.running();
            if let Ok(lockf) = OpenOptions::new().create(true).read(true).write(true).open(&q.lock) {
                if try_flock(&lockf, LOCK_SH) {
                    let waiting = q.tickets_with_self(&tname, me, ns);
                    if let Some(mine) = waiting
                        .iter()
                        .find(|t| t.get("id").and_then(|x| x.as_str()) == Some(tname.as_str()))
                    {
                        let starts = q.schedule(&run, &waiting);
                        let hist = q.history();
                        let name = me.get("name").and_then(|x| x.as_str()).unwrap_or("");
                        let req_mem = me.get("mem").and_then(|x| x.as_u64()).unwrap_or(q.cap_mem);
                        let req_cpu = me.get("cpu").and_then(|x| x.as_f64());
                        let heavy = me.get("heavy").and_then(|x| x.as_bool()).unwrap_or(false);
                        let build = me.get("build").and_then(|x| x.as_bool()).unwrap_or(false);
                        let min_mem = me.get("min_mem").and_then(|x| x.as_u64());
                        let exclusive = me.get("exclusive").and_then(|x| x.as_bool()).unwrap_or(false);
                        let key = job_key(name);
                        let h = hist.get(&key).map(|v| v.as_slice()).unwrap_or(&[]);

                        let mut claim = estimate(name, req_mem, req_cpu, heavy, build, min_mem, h)
                            .1
                            .min(q.cap_mem);
                        let (_, mut mem, mut cpu) = q.ask(mine, &hist);
                        if exclusive {
                            mem = q.cap_mem;
                            cpu = q.cap_cpu;
                            claim = q.cap_mem;
                        }
                        mem = mem.min(q.cap_mem);
                        cpu = cpu.min(q.cap_cpu);

                        let mut info = me.clone();
                        if let Some(m) = info.as_obj_mut() {
                            m.insert("id".into(), Value::Str(tname.clone()));
                            m.insert("start".into(), Value::Num(now_secs()));
                            m.insert("res_mem".into(), Value::Int(mem as i64));
                            m.insert("res_cpu".into(), Value::Num(cpu));
                            m.insert("used".into(), Value::Int(0));
                            if q.dynamic && min_mem.is_none() && !exclusive {
                                let ok_cnt = h.iter().filter(|x| x.rc == 0 && x.measured).count();
                                m.insert("claim".into(), Value::Int(claim as i64));
                                m.insert("start_mem".into(), Value::Int(mem as i64));
                                m.insert("start_cpu".into(), Value::Num(cpu));
                                m.insert("known".into(), Value::Bool(ok_cnt >= MIN_SAMPLES));
                            }
                        }

                        let mine_cls = mine.get("cls").and_then(|x| x.as_i64()).unwrap_or(prio);
                        let now = now_secs();
                        let ahead = waiting.iter().any(|t| {
                            let tid = t.get("id").and_then(|x| x.as_str()).unwrap_or("");
                            let t_old = t.get("old").and_then(|x| x.as_bool()).unwrap_or(false);
                            let t_cls = t.get("cls").and_then(|x| x.as_i64()).unwrap_or(5);
                            let t_ns = get_ns(t);
                            starts.get(tid).copied() == Some(0.0)
                                && !t_old
                                && (t_cls, t_ns) < (mine_cls, ns)
                                && (now - (t_ns as f64 / 1e9)) > BLOCK_SEC
                        });

                        let has_heavy = run
                            .iter()
                            .any(|r| r.get("heavy").and_then(|x| x.as_bool()).unwrap_or(false))
                            || waiting
                                .iter()
                                .any(|t| t.get("heavy").and_then(|x| x.as_bool()).unwrap_or(false));
                        let serial_on_heavy = me
                            .get("serial_on_heavy")
                            .and_then(|x| x.as_bool())
                            .unwrap_or(false);
                        let serial_blocked = serial_on_heavy
                            && has_heavy
                            && run.iter().any(|r| {
                                r.get("serial_on_heavy")
                                    .and_then(|x| x.as_bool())
                                    .unwrap_or(false)
                            });

                        let (slot_n, _, _) = q.slots(Some(run.len()), waiting.len());
                        let room = slot_n > 0 && (run.is_empty() || run.len() < slot_n);

                        let run_ri: Vec<RunInfo> = run.iter().map(val_to_runinfo).collect();
                        let mut sim_ri = run_ri.clone();
                        sim_ri.push(val_to_runinfo(&info));
                        let eff_psi = evaluate_psi(&read_psi(), &read_mem_telemetry(), 0.0);

                        if room
                            && starts.get(&tname).copied() == Some(0.0)
                            && !serial_blocked
                            && fits_budget(&run_ri, mem, cpu, q.cap_mem, q.cap_cpu)
                            && !( !run.is_empty() && ahead )
                            && (!q.dynamic
                                || run.is_empty()
                                || safe_or_soft_overcommit(&sim_ri, q.cap_mem, &eff_psi))
                            && q.fits_now(&run, mem)
                        {
                            let runf = write_locked(
                                &q.rund.join(format!("{}.json", tname)),
                                &head,
                                &info,
                            )
                            .expect("실행 파일 쓰기 실패");
                            cleanup(&tpath);
                            return AcquireResult::Acquired(lockf, runf, info);
                        }
                    }
                }
            }
            // 우선순위 상속
            if wait
                && !boosted
                && !run.is_empty()
                && run
                    .iter()
                    .all(|r| r.get("prio").and_then(|x| x.as_i64()).unwrap_or(5) > prio)
            {
                boosted = true;
                slice_props(q, Some(100));
            }
        }

        if !wait {
            cleanup(&tpath);
            return AcquireResult::NoRoom;
        }
        if !said {
            said = true;
            let why = if paused {
                "서버 자원 위험으로 새 일을 잠시 받지 않음"
            } else {
                "자리가 나길 기다림"
            };
            eprintln!(
                "klaw-queue: {}(우선순위 {}). 순서는 klaw-queue --status",
                why, prio
            );
        }
        // 시그널에 빠르게 반응하도록 100ms 단위로 3초 대기
        for _ in 0..30 {
            if let Some(sig) = received_signal() {
                cleanup(&tpath);
                return AcquireResult::Signaled(sig);
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

pub fn slice_props(q: &Queue, weight: Option<u32>) {
    let qmem = q
        .conf
        .get("QUEUE_MEM")
        .and_then(|s| parse_size(s).ok())
        .unwrap_or(36 * G);
    let cap = q.cap_mem.max(qmem);
    let cw = weight
        .or_else(|| q.conf.get("QUEUE_CPU_WEIGHT").and_then(|s| s.trim().parse().ok()))
        .unwrap_or(20);
    let iw = weight
        .or_else(|| q.conf.get("QUEUE_IO_WEIGHT").and_then(|s| s.trim().parse().ok()))
        .unwrap_or(20);
    systemctl_set_property(
        SLICE,
        &[
            format!("MemoryMax={}", cap),
            "MemorySwapMax=0".into(),
            "ManagedOOMMemoryPressure=auto".into(),
            format!("CPUWeight={}", cw),
            format!("IOWeight={}", iw),
        ],
    );
}

fn ensure_user_bus(xdg_runtime_dir: &str) -> Result<(), String> {
    if let Ok(addr) = std::env::var("DBUS_SESSION_BUS_ADDRESS") {
        if !addr.is_empty() && addr != format!("unix:path={}/bus", xdg_runtime_dir) {
            return Ok(());
        }
    }
    let default_xdg = format!("/run/user/{}", current_uid());
    if xdg_runtime_dir != default_xdg {
        return Ok(());
    }
    let bus = Path::new(xdg_runtime_dir).join("bus");
    for _ in 0..10 {
        if bus.exists() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(500));
    }
    Err(format!(
        "사용자 D-Bus 소켓({})이 없습니다 (user@{}.service 상태를 확인하세요)",
        bus.display(),
        current_uid()
    ))
}

fn load_running_log_tail(q: &Queue, id: &str, r: &Value, max_lines: usize) -> Vec<String> {
    if !id.is_empty() {
        let lines = read_tail_file(&q.rund.join(format!("{}.log", id)), max_lines);
        if !lines.is_empty() {
            return lines;
        }
    }
    if let Some(lp) = r.get("log").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
        return tail_file(Path::new(lp), max_lines, DEFAULT_MAX_LINE_CHARS);
    }
    Vec::new()
}

fn spawn_tee_reader<R: Read + Send + 'static>(
    mut reader: R,
    is_stderr: bool,
    ring: Arc<Mutex<TailRing>>,
    done_state: Arc<(Mutex<usize>, Condvar)>,
) {
    thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut forward = true;
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if let Ok(mut g) = ring.lock() {
                        g.push_bytes(is_stderr, &buf[..n]);
                    }
                    if forward {
                        let res = if is_stderr {
                            let mut err = io::stderr().lock();
                            err.write_all(&buf[..n]).and_then(|_| err.flush())
                        } else {
                            let mut out = io::stdout().lock();
                            out.write_all(&buf[..n]).and_then(|_| out.flush())
                        };
                        if let Err(e) = res {
                            if e.kind() != ErrorKind::Interrupted {
                                // 부모 스트림이 닫혀도(BrokenPipe 등) 자식 파이프는 끝까지 비워 블로킹/SIGPIPE를 막는다.
                                forward = false;
                            }
                        }
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let (lock, cvar) = &*done_state;
        if let Ok(mut rem) = lock.lock() {
            *rem = rem.saturating_sub(1);
            cvar.notify_all();
        }
    });
}

// ---------- 실행 루프 (cgroup v2 실시간 모니터링 + MLFQ + 동적 재분배) ----------

#[allow(clippy::too_many_arguments)]
pub fn execute(
    q: &Queue,
    lockf: Option<File>,
    mut runf: File,
    mut info: Value,
    cmd: &[String],
    mut preempt: PreemptGuard,
    notify: bool,
    notify_url: Option<&str>,
    capture_log: bool,
) -> i32 {
    if std::env::var("XDG_RUNTIME_DIR").map(|s| s.is_empty()).unwrap_or(true) {
        std::env::set_var("XDG_RUNTIME_DIR", format!("/run/user/{}", current_uid()));
    }
    let xdg = std::env::var("XDG_RUNTIME_DIR").unwrap();
    if std::env::var("DBUS_SESSION_BUS_ADDRESS")
        .map(|s| s.is_empty())
        .unwrap_or(true)
    {
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}/bus", xdg));
    }

    let id = info.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let grant_path = info
        .get("min_mem")
        .and_then(|x| x.as_u64())
        .map(|_| q.rund.join(format!("{}.grant", id)));
    let log_tail_path = q.rund.join(format!("{}.log", id));
    let ext_log_path = info
        .get("log")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("KLAW_QUEUE_LOG")
                .ok()
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        });

    let use_systemd = match ensure_user_bus(&xdg) {
        Ok(()) => user_systemd_available(),
        Err(msg) => {
            eprintln!("klaw-queue: 경고: {}", msg);
            false
        }
    };
    if use_systemd {
        slice_props(q, None);
    }
    let scope = format!("klaw-queue-{}.scope", current_pid());
    let name = info.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let user = info.get("user").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let mem_max = info.get("mem").and_then(|x| x.as_u64()).unwrap_or(q.cap_mem);
    let prio = info.get("prio").and_then(|x| x.as_i64()).unwrap_or(5);
    let lane = info
        .get("lane")
        .and_then(|x| x.as_str())
        .and_then(Lane::from_str)
        .unwrap_or_else(|| Lane::infer(false, false, prio));
    let base_cw = lane.base_cpu_weight();
    let base_iw = info
        .get("io_weight")
        .and_then(|x| x.as_u64())
        .map(|v| v as u32)
        .unwrap_or_else(|| lane.base_io_weight());

    // 탄력 작업 몫 파일
    let raise_sec = q
        .conf
        .get("QUEUE_RAISE_SEC")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(RAISE_SEC);
    let mut grant_state = grant_path.as_ref().map(|gp| {
        let rm = info.get("res_mem").and_then(|x| x.as_u64()).unwrap_or(0);
        let rc = info.get("res_cpu").and_then(|x| x.as_f64()).unwrap_or(1.0);
        write_grant(gp, rm, rc);
        GrantState::new(rm, rc, raise_sec)
    });

    // 자식 프로세스가 잠금 FD를 물려받도록 CLOEXEC 해제
    if let Some(ref lf) = lockf {
        clear_cloexec(lf);
    }
    clear_cloexec(&runf);

    let mut child_cmd = if use_systemd {
        let mut c = Command::new("systemd-run");
        c.args([
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            &format!("--unit={}", scope),
            &format!("--slice={}", SLICE),
            "-p",
            &format!("MemoryMax={}", mem_max),
            "-p",
            "MemorySwapMax=0",
            "-p",
            "ManagedOOMMemoryPressure=auto",
            "-p",
            &format!("CPUWeight={}", base_cw),
            "-p",
            &format!("IOWeight={}", base_iw),
            &format!("--description=klaw-queue: {}", name),
            "--",
        ]);
        c.args(cmd);
        c
    } else {
        let bus = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();
        eprintln!(
            "klaw-queue: 경고: user systemd bus({})에 연결할 수 없어 cgroup scope 없이 직접 실행합니다 (계정에 loginctl enable-linger 필요)",
            bus
        );
        let mut c = Command::new(cmd.first().map(|s| s.as_str()).unwrap_or(""));
        if cmd.len() > 1 {
            c.args(&cmd[1..]);
        }
        c
    };
    if let Some(ref gp) = grant_path {
        child_cmd.env("KLAW_GRANT", gp);
    }
    if capture_log {
        child_cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    }

    let mut child = match child_cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("klaw-queue: 실행 실패: {}", e);
            preempt.thaw_all();
            let _ = fs::remove_file(q.rund.join(format!("{}.json", id)));
            let _ = fs::remove_file(&log_tail_path);
            if let Some(ref gp) = grant_path {
                let _ = fs::remove_file(gp);
            }
            return 127;
        }
    };

    let ring = Arc::new(Mutex::new(TailRing::new(
        DEFAULT_TAIL_LINES,
        DEFAULT_MAX_LINE_CHARS,
    )));
    let readers_done = Arc::new((Mutex::new(0usize), Condvar::new()));
    if capture_log {
        let out_pipe = child.stdout.take();
        let err_pipe = child.stderr.take();
        let n_readers = usize::from(out_pipe.is_some()) + usize::from(err_pipe.is_some());
        if let Ok(mut rem) = readers_done.0.lock() {
            *rem = n_readers;
        }
        if let Some(out) = out_pipe {
            spawn_tee_reader(out, false, Arc::clone(&ring), Arc::clone(&readers_done));
        }
        if let Some(err) = err_pipe {
            spawn_tee_reader(err, true, Arc::clone(&ring), Arc::clone(&readers_done));
        }
    }

    let child_pid = child.id();
    let head = format!("{} {}", user, name);
    let start_ts = info.get("start").and_then(|x| x.as_f64()).unwrap_or_else(now_secs);
    let has_claim = info.get("claim").is_some();
    let every = if has_claim {
        0.9
    } else if grant_state.is_some() {
        GRANT_SEC
    } else {
        5.0
    };
    let quantum: f64 = q
        .conf
        .get("QUEUE_QUANTUM")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(900.0);

    let mut peak: u64 = 0;
    let mut cpu_total: f64 = 0.0;
    let mut mapped: u64 = 0;
    let mut file_cache: u64 = 0;
    let mut high: Option<u64> = None;
    let mut level: u32 = 0;
    let mut wrote = 0.0;
    let mut last_log_flush = 0.0;
    let mut last_ext_tail: Vec<String> = Vec::new();
    let mut marks: Vec<(f64, f64)> = vec![(start_ts, 0.0)];
    let mut prev_used: u64 = 0;
    let mut prev_sample_t = start_ts;
    let mut ewma_growth: f64 = 0.0;
    let mut prev_high_events: u64 = 0;

    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {}
            Err(_) => {
                if let Ok(st) = child.wait() {
                    break st;
                }
                break std::process::ExitStatus::from_raw(1 << 8);
            }
        }

        if let Some(sig) = received_signal() {
            if sig != sysfs::SIGINT {
                // 자식 프로세스가 상속한 flock FD 를 계속 점유하지 않도록 시그널 전달 후 종료를 회수한다 (#540).
                let _ = sysfs::send_signal(child_pid, sig);
                let deadline = Instant::now() + Duration::from_secs(2);
                let mut exited = false;
                while Instant::now() < deadline {
                    if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
                        exited = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                if !exited {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                if high.is_some() {
                    set_memory_high(&scope, None);
                }
                preempt.thaw_all();
                let _ = fs::remove_file(q.rund.join(format!("{}.json", id)));
                let _ = fs::remove_file(&log_tail_path);
                if let Some(ref gp) = grant_path {
                    let _ = fs::remove_file(gp);
                }
                drop(runf);
                drop(lockf);
                return 128 + sig;
            }
        }

        thread::sleep(Duration::from_millis(500));
        let now = now_secs();

        if now - last_log_flush >= 1.0 {
            last_log_flush = now;
            let (dirty_snap, saw_any) = match ring.lock() {
                Ok(mut g) => (g.take_dirty_snapshot(), g.saw_any()),
                Err(_) => (None, false),
            };
            if let Some(lines) = dirty_snap {
                if !lines.is_empty() {
                    write_tail_file(&log_tail_path, &lines, current_pid());
                }
            } else if !saw_any {
                if let Some(ref lp) = ext_log_path {
                    let lines = tail_file(lp, DEFAULT_TAIL_LINES, DEFAULT_MAX_LINE_CHARS);
                    if !lines.is_empty() && lines != last_ext_tail {
                        write_tail_file(&log_tail_path, &lines, current_pid());
                        last_ext_tail = lines;
                    }
                }
            }
        }

        // MLFQ: Bypass 레인은 CPU/IO 가중치 하향 면제
        if lane != Lane::Bypass {
            let lv = (((now - start_ts).max(0.0) / quantum) as u32).min(2);
            if lv != level {
                level = lv;
                set_cpu_io_weight(&scope, (base_cw >> lv).max(10), (base_iw >> lv).max(10));
            }
        }

        let mut high_throttled = false;
        if let Some(u) = cgroup_usage(child_pid, &scope) {
            peak = peak.max(u.anon_mem);
            cpu_total = u.cpu_sec;
            mapped = u.file_mapped;
            file_cache = u.file_cache;
            let dt = (now - prev_sample_t).max(0.5);
            let inst_growth = if u.anon_mem > prev_used {
                (u.anon_mem - prev_used) as f64 / dt
            } else {
                0.0
            };
            ewma_growth = 0.3 * inst_growth + 0.7 * ewma_growth;
            high_throttled = u.high_events > prev_high_events;
            prev_high_events = u.high_events;
            prev_used = u.anon_mem;
            prev_sample_t = now;

            if let Some(m) = info.as_obj_mut() {
                m.insert("used".into(), Value::Int(u.anon_mem as i64));
            }
            marks.retain(|m| now - m.0 < 20.0);
            if marks.is_empty() {
                marks.push((now, cpu_total));
            }
            if now - start_ts > 20.0 {
                let dt_c = (now - marks[0].0).max(1.0);
                let rate = ((cpu_total - marks[0].1) / dt_c * 100.0).round() / 100.0;
                if let Some(m) = info.as_obj_mut() {
                    m.insert("rate".into(), Value::Num(rate.max(0.0)));
                }
            }
            marks.push((now, cpu_total));
        }

        if now - wrote >= every {
            wrote = now;
            let alone = {
                let _g = q.mutex();
                if let (Some(ref mut gs), Some(ref gp)) = (&mut grant_state, &grant_path) {
                    let want = q.share_of(&info);
                    if let Some((nm, nc)) = gs.step(now, want) {
                        gs.res_mem = nm;
                        gs.res_cpu = nc;
                        if let Some(m) = info.as_obj_mut() {
                            m.insert("res_mem".into(), Value::Int(nm as i64));
                            m.insert("res_cpu".into(), Value::Num(nc));
                        }
                        write_grant(gp, nm, nc);
                    }
                }
                let is_alone = if has_claim {
                    q.lease_of(&mut info, ewma_growth, high_throttled)
                } else {
                    true
                };
                let _ = rewrite_file(&mut runf, &head, &info);
                is_alone
            };

            let res_mem = info.get("res_mem").and_then(|x| x.as_u64()).unwrap_or(mem_max);
            let eff_psi = evaluate_psi(&read_psi(), &read_mem_telemetry(), 0.0);
            let new_high = compute_memory_high(
                alone,
                lane,
                res_mem,
                mem_max,
                q.cap_mem,
                mapped,
                file_cache,
                eff_psi.mem_pressure_active,
            );
            if new_high != high {
                high = new_high;
                set_memory_high(&scope, high);
            }
        }
    };

    preempt.thaw_all();

    // 자식 종료 직후 남은 stdout/stderr 바이트가 모두 전달되도록 최대 500ms 대기
    // (백그라운드 손자 프로세스가 FD 를 붙잡고 있어도 영구 블로킹되지 않도록 상한을 둔다)
    if capture_log {
        let deadline = Instant::now() + Duration::from_millis(500);
        let (lock, cvar) = &*readers_done;
        if let Ok(mut rem) = lock.lock() {
            while *rem > 0 {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                match cvar.wait_timeout(rem, left) {
                    Ok((g, _)) => rem = g,
                    Err(_) => break,
                }
            }
        }
    }

    let final_tail = {
        let captured = ring.lock().map(|g| g.snapshot()).unwrap_or_default();
        if !captured.is_empty() {
            captured
        } else if let Some(ref lp) = ext_log_path {
            tail_file(lp, DEFAULT_TAIL_LINES, DEFAULT_MAX_LINE_CHARS)
        } else {
            Vec::new()
        }
    };
    let last_log = final_tail.last().cloned();

    let rc = status
        .code()
        .unwrap_or_else(|| status.signal().map(|s| 128 + s).unwrap_or(1));

    let dur_wall = ((now_secs() - start_ts).max(0.0) * 10.0).round() / 10.0;
    // cgroup 표본이 없어 cpu_total 이 0.0 인 성공 작업도 완료 이력(.hist)과
    // --status --json done 에 남긴다 (#658). 예측치는 measured 로 구분한다.
    let measured = cpu_total > 0.0;
    let mut hist_pairs = vec![
        ("key", Value::Str(job_key(&name))),
        ("name", Value::Str(name)),
        ("dur", Value::Num(dur_wall)),
        ("cpu", Value::Num((cpu_total * 10.0).round() / 10.0)),
        ("anon", Value::Int(peak as i64)),
        ("rc", Value::Int(rc as i64)),
        ("at", Value::Int(now_secs() as i64)),
        ("lane", Value::Str(lane.as_str().into())),
        ("measured", Value::Bool(measured)),
    ];
    if rc != 0 {
        if let Some(ref ll) = last_log {
            hist_pairs.push(("last_log", Value::Str(ll.clone())));
        }
    }
    let h = obj(hist_pairs);

    // 결과 파일 원자적 기록 (대기자·키 캐시 깨우기) 후 실행 파일 제거 (#243)
    {
        let _g = q.mutex();
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&q.histf) {
            let _ = writeln!(f, "{}", h.to_json_string());
        }
        q.write_done(&info, rc, dur_wall, last_log.as_deref());
        let _ = fs::remove_file(q.rund.join(format!("{}.json", id)));
    }
    let _ = fs::remove_file(&log_tail_path);
    if let Some(ref gp) = grant_path {
        let _ = fs::remove_file(gp);
    }
    drop(runf);
    drop(lockf);

    if notify {
        match send_notify(q, &info, rc, dur_wall, notify_url) {
            Ok(true) => q.record_notify_status(&info, "ok"),
            Ok(false) => {}
            Err(e) => {
                eprintln!("klaw-queue: 알림 전송 실패: {e}");
                q.record_notify_status(&info, "failed");
            }
        }
    }
    rc
}

fn write_grant(path: &Path, mem: u64, cpu: f64) {
    let tmp = path.with_extension(format!("{}.tmp", current_pid()));
    let body = obj(vec![("mem", Value::Int(mem as i64)), ("cpu", Value::Num(cpu))]);
    if fs::write(&tmp, body.to_json_string()).is_ok() {
        let _ = fs::rename(&tmp, path);
    }
}

pub fn build_job_spec(
    q: &Queue,
    name: String,
    mem: u64,
    cpu: Option<f64>,
    prio: i64,
    min_mem: Option<u64>,
    excl: bool,
    serial_on_heavy: bool,
    bypass: bool,
    explicit_lane: Option<Lane>,
    deadline_sec: Option<f64>,
    io_weight: Option<u32>,
    dedup_key: Option<String>,
    log_path: Option<String>,
    cmd: &[String],
) -> Value {
    let excl = min_mem.is_none() && !bypass && (excl || is_exclusive_name(&name));
    let heavy = !bypass && (excl || is_heavy_name(&name) || is_heavy_cmd(cmd));
    let lane = explicit_lane.unwrap_or_else(|| Lane::infer(bypass, heavy, prio));
    let mut pairs = vec![
        ("user", Value::Str(current_user())),
        ("name", Value::Str(name)),
        ("pid", Value::Int(current_pid() as i64)),
        ("prio", Value::Int(if bypass { 0 } else { prio })),
        ("mem", Value::Int(mem as i64)),
        ("cpu", cpu.map(Value::Num).unwrap_or(Value::Null)),
        ("exclusive", Value::Bool(excl)),
        ("serial_on_heavy", Value::Bool(serial_on_heavy)),
        ("heavy", Value::Bool(heavy)),
        ("build", Value::Bool(is_heavy_cmd(cmd))),
        ("lane", Value::Str(lane.as_str().into())),
    ];
    if let Some(low) = min_mem {
        pairs.push(("min_mem", Value::Int(low.min(q.cap_mem) as i64)));
    }
    if let Some(dl) = deadline_sec {
        pairs.push(("deadline", Value::Num(now_secs() + dl)));
    }
    if let Some(iw) = io_weight {
        pairs.push(("io_weight", Value::Int(iw as i64)));
    }
    if let Some(dk) = dedup_key {
        pairs.push(("dedup_key", Value::Str(dk)));
    }
    if let Some(lp) = log_path {
        pairs.push(("log", Value::Str(lp)));
    }
    obj(pairs)
}

pub fn run_rebalance(q: &Queue) -> i32 {
    q.setup();
    let _g = q.mutex();
    let run = q.running();
    let mut adjusted = 0usize;
    let me_user = current_user();
    for mut info in run {
        if info.get("claim").is_none() {
            continue;
        }
        let old_res = info.get("res_mem").and_then(|x| x.as_u64()).unwrap_or(0);
        let pid = info.get("pid").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
        let scope = format!("klaw-queue-{}.scope", pid);
        let (mut mapped, mut file_cache) = (0u64, 0u64);
        if let Some(u) = cgroup_usage(pid, &scope) {
            mapped = u.file_mapped;
            file_cache = u.file_cache;
            if let Some(m) = info.as_obj_mut() {
                m.insert("used".into(), Value::Int(u.anon_mem as i64));
            }
        }
        let alone = q.lease_of(&mut info, 0.0, false);
        let new_res = info.get("res_mem").and_then(|x| x.as_u64()).unwrap_or(0);
        if new_res != old_res {
            adjusted += 1;
            let id = info.get("id").and_then(|x| x.as_str()).unwrap_or("");
            let user = info.get("user").and_then(|x| x.as_str()).unwrap_or("");
            let name = info.get("name").and_then(|x| x.as_str()).unwrap_or("");
            if user == me_user {
                let p = q.rund.join(format!("{}.json", id));
                if let Ok(mut f) = OpenOptions::new().read(true).write(true).open(&p) {
                    let _ = rewrite_file(&mut f, &format!("{} {}", user, name), &info);
                }
                let mem_max = info.get("mem").and_then(|x| x.as_u64()).unwrap_or(q.cap_mem);
                let lane = info
                    .get("lane")
                    .and_then(|x| x.as_str())
                    .and_then(Lane::from_str)
                    .unwrap_or(Lane::Build);
                let eff_psi = evaluate_psi(&read_psi(), &read_mem_telemetry(), 0.0);
                let high = compute_memory_high(
                    alone,
                    lane,
                    new_res,
                    mem_max,
                    q.cap_mem,
                    mapped,
                    file_cache,
                    eff_psi.mem_pressure_active,
                );
                set_memory_high(&scope, high);
            }
        }
    }
    println!("동적 재조정 완료: {}개 작업 몫 갱신", adjusted);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_cached_key_rejects_zero_ttl_and_failed_rc() {
        let base = std::env::temp_dir().join(format!("klaw_q_cache_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mut conf = BTreeMap::new();
        conf.insert("QUEUE_DIR".into(), base.to_string_lossy().into_owned());
        conf.insert("QUEUE_LOCK".into(), base.join("queue.lock").to_string_lossy().into_owned());
        let q = Queue::new(conf).unwrap();
        q.setup();

        let info_ok = obj(vec![
            ("id", Value::Str("j-ok".into())),
            ("name", Value::Str("build".into())),
            ("user", Value::Str("u".into())),
            ("dedup_key", Value::Str("k-ok".into())),
            ("start", Value::Num(now_secs())),
        ]);
        q.write_done(&info_ok, 0, 1.0, None);
        assert!(q.read_cached_key("k-ok", 0.0).is_none(), "ttl=0 은 캐시 미스여야 함 (#540)");
        assert!(q.read_cached_key("k-ok", -1.0).is_none());
        assert!(q.read_cached_key("k-ok", 60.0).is_some());

        let info_fail = obj(vec![
            ("id", Value::Str("j-fail".into())),
            ("name", Value::Str("build".into())),
            ("user", Value::Str("u".into())),
            ("dedup_key", Value::Str("k-fail".into())),
            ("start", Value::Num(now_secs())),
        ]);
        q.write_done(&info_fail, 1, 1.0, None);
        assert!(q.read_cached_key("k-fail", 60.0).is_none(), "실패(rc!=0) 작업은 dedup 캐시 히트 금지 (#540)");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn load_conf_lets_env_override_files_and_preserves_hash_in_quotes() {
        let base = std::env::temp_dir().join(format!("klaw_q_conf_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let exe_env = base.join("exe.queue.env");
        let user_env = base.join("user.queue.env");
        fs::write(&exe_env, "QUEUE_LOCK=/exe/lock\nQUEUE_CPUS=1\n").unwrap();
        fs::write(
            &user_env,
            "# 전체 주석\nQUEUE_LOCK=/file/lock\nQUEUE_NOTIFY_CMD=\"printf '#a #b' # not comment\" # real comment\nQUEUE_NOTIFY_WEBHOOK='http://127.0.0.1/hook#frag'\nQUEUE_MEM=8G\n",
        )
        .unwrap();
        let env: Vec<(String, String)> = vec![
            ("QUEUE_LOCK".into(), "/env/lock".into()),
            ("QUEUE_CPUS".into(), "4".into()),
            ("HOME".into(), "/should-not-leak".into()),
        ];
        let conf = load_conf_with(&env, &[exe_env, user_env]);
        assert_eq!(
            conf.get("QUEUE_LOCK").map(String::as_str),
            Some("/env/lock"),
            "프로세스 환경변수가 queue.env 보다 우선해야 함 (#658)"
        );
        assert_eq!(conf.get("QUEUE_CPUS").map(String::as_str), Some("4"));
        assert_eq!(conf.get("QUEUE_MEM").map(String::as_str), Some("8G"));
        assert_eq!(
            conf.get("QUEUE_NOTIFY_CMD").map(String::as_str),
            Some("printf '#a #b' # not comment"),
            "따옴표 안 '#'은 주석이 아님 (#658)"
        );
        assert_eq!(
            conf.get("QUEUE_NOTIFY_WEBHOOK").map(String::as_str),
            Some("http://127.0.0.1/hook#frag"),
            "홑따옴표 안 '#'도 보존해야 함 (#658)"
        );
        assert!(!conf.contains_key("HOME"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn issue_903_bool_tokens_and_queue_env_expansion() {
        for t in ["1", "true", "YES", " on ", "y", "T"] {
            assert_eq!(parse_bool_token(t), Some(true), "{t}");
        }
        for t in ["0", "false", "Off", "no", "n", "f", "disabled", "disable"] {
            assert_eq!(parse_bool_token(t), Some(false), "{t}");
        }
        assert_eq!(parse_bool_token(""), None);
        assert_eq!(parse_bool_token("sometimes"), None);
        let mut conf = BTreeMap::new();
        conf.insert("QUEUE_DYNAMIC".into(), "false".into());
        assert!(!conf_bool(&conf, "QUEUE_DYNAMIC", true));
        conf.insert("QUEUE_DYNAMIC".into(), "off".into());
        assert!(!conf_bool(&conf, "QUEUE_DYNAMIC", true));
        conf.insert("QUEUE_DYNAMIC".into(), "".into());
        assert!(conf_bool(&conf, "QUEUE_DYNAMIC", true), "빈 값은 미설정으로 본다");
        conf.insert("QUEUE_DYNAMIC".into(), "flase".into());
        assert!(conf_bool(&conf, "QUEUE_DYNAMIC", true), "모르는 값은 경고 후 기본값");

        // queue.env 의 $HOME 확장·리터럴 $·중첩 따옴표는 klaw-ops env_contract 와 같다(#903).
        std::env::set_var("KLAW_QUEUE_903_HOME", "/home/queue-test");
        let mut conf = BTreeMap::new();
        apply_env_text(
            "QUEUE_LOCK=$KLAW_QUEUE_903_HOME/lock$\nQUEUE_CMD=\"'/my dir/cmd' $?\"\n",
            &mut conf,
        );
        std::env::remove_var("KLAW_QUEUE_903_HOME");
        assert_eq!(
            conf.get("QUEUE_LOCK").map(String::as_str),
            Some("/home/queue-test/lock$")
        );
        assert_eq!(
            conf.get("QUEUE_CMD").map(String::as_str),
            Some("'/my dir/cmd' $?")
        );
    }

    #[test]
    fn issue_903_invalid_numeric_conf_is_an_error() {
        let base = std::env::temp_dir().join(format!("klaw_q_num903_{}", std::process::id()));
        let lock = base.join("queue.lock").to_string_lossy().into_owned();
        let mk = |key: &str, val: &str| {
            let mut c = BTreeMap::new();
            c.insert("QUEUE_LOCK".to_string(), lock.clone());
            c.insert(key.to_string(), val.to_string());
            c
        };
        for (k, v) in [
            ("QUEUE_KEY_TTL", "abc"),
            ("QUEUE_KEY_TTL", "-1"),
            ("QUEUE_KEY_TTL", "NaN"),
            ("QUEUE_KEY_TTL", "inf"),
            ("QUEUE_RAISE_SEC", "0"),
            ("QUEUE_RAISE_SEC", "-3"),
            ("QUEUE_RAISE_SEC", "NaN"),
            ("QUEUE_QUANTUM", "x"),
            ("QUEUE_QUANTUM", "inf"),
            ("QUEUE_CPU_WEIGHT", "0"),
            ("QUEUE_CPU_WEIGHT", "10001"),
            ("QUEUE_IO_WEIGHT", "abc"),
        ] {
            assert!(
                Queue::new(mk(k, v)).is_err(),
                "{k}={v} 는 오류여야 함"
            );
        }
        assert!(Queue::new(mk("QUEUE_KEY_TTL", "0")).is_ok());
        assert!(Queue::new(mk("QUEUE_RAISE_SEC", "")).is_ok());
        assert!(Queue::new(mk("QUEUE_CPU_WEIGHT", "100")).is_ok());
    }

    #[test]
    fn issue_903_webhook_name_works_in_queue_env() {
        let mut conf = BTreeMap::new();
        conf.insert("KLAW_NOTIFY_WEBHOOK".into(), "http://hook/klaw".into());
        assert_eq!(
            resolve_notify_webhook(&conf, None, None, None).as_deref(),
            Some("http://hook/klaw")
        );
        let mut conf2 = BTreeMap::new();
        conf2.insert("QUEUE_NOTIFY_WEBHOOK".into(), "http://hook/queue".into());
        assert_eq!(
            resolve_notify_webhook(&conf2, None, None, None).as_deref(),
            Some("http://hook/queue")
        );
        // 빈 값·공백뿐인 값은 다른 출처로 넘어간다.
        let mut conf3 = BTreeMap::new();
        conf3.insert("QUEUE_NOTIFY_WEBHOOK".into(), "   ".into());
        assert_eq!(
            resolve_notify_webhook(&conf3, None, Some(" http://env/klaw "), None).as_deref(),
            Some("http://env/klaw")
        );
        // 프로세스 환경변수 KLAW_NOTIFY_WEBHOOK 이 queue.env 의 QUEUE_NOTIFY_WEBHOOK 을 덮어쓴다(#658/#903).
        assert_eq!(
            resolve_notify_webhook(&conf2, None, Some("http://env/override"), None).as_deref(),
            Some("http://env/override")
        );
        assert_eq!(resolve_notify_webhook(&BTreeMap::new(), None, None, None), None);
    }

    #[test]
    fn bypass_respects_cached_and_active_key() {
        let base = std::env::temp_dir().join(format!("klaw_q_bypass_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mut conf = BTreeMap::new();
        conf.insert(
            "QUEUE_LOCK".into(),
            base.join("queue.lock").to_string_lossy().into_owned(),
        );
        let q = Queue::new(conf).unwrap();
        q.setup();

        // 1) 유효 캐시가 있으면 --bypass 도 명령을 다시 실행하지 않고 캐시 결과를 돌려준다.
        let done_info = obj(vec![
            ("id", Value::Str("j-cached".into())),
            ("name", Value::Str("bypass-cache".into())),
            ("user", Value::Str("u".into())),
            ("dedup_key", Value::Str("k-cached".into())),
            ("start", Value::Num(now_secs())),
        ]);
        q.write_done(&done_info, 0, 1.0, None);
        let me_cached = obj(vec![
            ("user", Value::Str("u".into())),
            ("name", Value::Str("bypass-cache".into())),
            ("prio", Value::Int(0)),
            ("mem", Value::Int(64 * 1024 * 1024)),
            ("cpu", Value::Num(1.0)),
            ("dedup_key", Value::Str("k-cached".into())),
            ("lane", Value::Str("bypass".into())),
        ]);
        match acquire_bypass(&q, &me_cached, true, 300.0) {
            BypassResult::DedupHit(v) => assert_eq!(v.get("rc").and_then(|x| x.as_i64()), Some(0)),
            _ => panic!("--bypass 가 유효 캐시를 무시함 (#658)"),
        }

        // 2) 같은 키가 실행 중이면 합류하고 --no-wait 이면 75(NoRoom)로 끝난다.
        let me_running = obj(vec![
            ("id", Value::Str("running-id".into())),
            ("name", Value::Str("bypass-running".into())),
            ("user", Value::Str("u".into())),
            ("pid", Value::Int(current_pid() as i64)),
            ("prio", Value::Int(0)),
            ("mem", Value::Int(64 * 1024 * 1024)),
            ("cpu", Value::Num(1.0)),
            ("dedup_key", Value::Str("k-running".into())),
            ("lane", Value::Str("bypass".into())),
        ]);
        let _runf = write_locked(
            &q.rund.join("running-active.json"),
            "u bypass-running",
            &me_running,
        )
        .unwrap();
        let me_active = obj(vec![
            ("user", Value::Str("u".into())),
            ("name", Value::Str("bypass-join".into())),
            ("prio", Value::Int(0)),
            ("mem", Value::Int(64 * 1024 * 1024)),
            ("cpu", Value::Num(1.0)),
            ("dedup_key", Value::Str("k-running".into())),
            ("lane", Value::Str("bypass".into())),
        ]);
        match acquire_bypass(&q, &me_active, true, 300.0) {
            BypassResult::DedupJoin(k) => assert_eq!(k, "k-running"),
            _ => panic!("--bypass 가 실행 중인 같은 키에 합류하지 않음 (#658)"),
        }
        match acquire_bypass(&q, &me_active, false, 300.0) {
            BypassResult::NoRoom => {}
            _ => panic!("--bypass --no-wait 가 실행 중인 같은 키를 기다림 (#658)"),
        }
        drop(_runf);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn recent_done_shows_unmeasured_success_and_history_marks_it() {
        let base = std::env::temp_dir().join(format!("klaw_q_hist_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mut conf = BTreeMap::new();
        conf.insert(
            "QUEUE_LOCK".into(),
            base.join("queue.lock").to_string_lossy().into_owned(),
        );
        let q = Queue::new(conf).unwrap();
        q.setup();
        let line = obj(vec![
            ("key", Value::Str("true".into())),
            ("name", Value::Str("hist-succ".into())),
            ("dur", Value::Num(0.0)),
            ("cpu", Value::Num(0.0)),
            ("anon", Value::Int(0)),
            ("rc", Value::Int(0)),
            ("at", Value::Int(now_secs() as i64)),
            ("lane", Value::Str("build".into())),
            ("measured", Value::Bool(false)),
        ])
        .to_json_string();
        fs::write(&q.histf, format!("{}\n", line)).unwrap();
        let done = q.recent_done(6);
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].get("rc").and_then(|x| x.as_i64()), Some(0));
        let h = q.history();
        let entries = h.get("true").cloned().unwrap_or_default();
        assert_eq!(entries.len(), 1);
        assert!(!entries[0].measured, "measured=false 기록은 예측 표본과 구분되어야 함 (#658)");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn queue_new_rejects_invalid_age_budget_and_max_jobs() {
        let base = std::env::temp_dir().join(format!("klaw_q_cfg_{}", std::process::id()));
        let lock = base.join("queue.lock").to_string_lossy().into_owned();
        let make = |k: &str, v: &str| {
            let mut c = BTreeMap::new();
            c.insert("QUEUE_LOCK".into(), lock.clone());
            c.insert(k.into(), v.into());
            Queue::new(c)
        };
        assert!(make("QUEUE_AGE_SEC", "0").is_err());
        assert!(make("QUEUE_AGE_SEC", "-60").is_err());
        assert!(make("QUEUE_AGE_SEC", "99999999999").is_err());
        assert!(make("QUEUE_AGE_SEC", "abc").is_err());
        assert!(make("QUEUE_AGE_SEC", "3600").is_ok());

        assert!(make("QUEUE_BUDGET_MEM", "0").is_err());
        assert!(make("QUEUE_BUDGET_MEM", "1e30").is_err());
        assert!(make("QUEUE_BUDGET_MEM", "5i").is_err());
        assert!(make("QUEUE_BUDGET_MEM", "2G").is_ok());

        assert!(make("QUEUE_MAX_JOBS", "-1").is_err());
        assert!(make("QUEUE_MAX_JOBS", "abc").is_err());
        assert_eq!(make("QUEUE_MAX_JOBS", "0").unwrap().max_jobs, Some(0));
    }

    #[test]
    fn select_preempt_targets_tracks_actual_avail_not_frozen_res() {
        let make_cand = |pid: u32, used: u64, res: u64| RunInfo {
            id: format!("c{}", pid),
            pid,
            start: 0.0,
            mem: res,
            res_mem: res,
            res_cpu: 1.0,
            used,
            claim: Some(res),
            min_mem: None,
            start_mem: res,
            start_cpu: 1.0,
            known: true,
            ask: 0,
            cpu_limit: None,
            rate: None,
            growth_rate: 0.0,
            high_throttled: false,
            lane: Lane::Background,
            prio: 10,
            heavy: false,
            serial_on_heavy: false,
            exclusive: false,
        };
        let cands = vec![make_cand(101, 20 * G, 20 * G), make_cand(102, 20 * G, 20 * G)];

        // 1) freeze 후에도 실제 가용 메모리가 늘지 않으면(익명 메모리 미회수) 첫 후보에서 멈추지 않고 다음 후보까지 선점하며 부족분을 그대로 보고한다 (#690).
        let (frozen1, rem1) = select_preempt_targets(&cands, 12 * G, || 4 * G, |_, _, _| true);
        assert_eq!(frozen1.len(), 2);
        assert_eq!(rem1, 8 * G);

        // 2) 첫 후보의 회수로 실제 가용 메모리가 목표에 도달하면 두 번째 후보는 건드리지 않는다.
        let avail_now = std::cell::Cell::new(4 * G);
        let (frozen2, rem2) = select_preempt_targets(
            &cands,
            12 * G,
            || avail_now.get(),
            |c, _, _| {
                if c.pid == 101 {
                    avail_now.set(14 * G);
                }
                true
            },
        );
        assert_eq!(frozen2.len(), 1);
        assert_eq!(frozen2[0].0, 101);
        assert_eq!(rem2, 0);
    }

    #[test]
    fn slots_enforces_zero_top_and_recovers_from_future_at() {
        let base = std::env::temp_dir().join(format!("klaw_q_slots_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let lock = base.join("queue.lock").to_string_lossy().into_owned();

        // 1) QUEUE_MAX_JOBS=0 은 슬롯 상한 0 을 그대로 준수한다.
        let mut conf0 = BTreeMap::new();
        conf0.insert("QUEUE_LOCK".into(), lock.clone());
        conf0.insert("QUEUE_MAX_JOBS".into(), "0".into());
        let q0 = Queue::new(conf0).unwrap();
        q0.setup();
        assert_eq!(q0.slots(Some(0), 2), (0, true, 0));

        // 2) .slots 의 at 이 미래 시각으로 오염돼 있으면 즉시 재계산·갱신해 동결에서 복구한다 (#690).
        let mut conf = BTreeMap::new();
        conf.insert("QUEUE_LOCK".into(), lock.clone());
        conf.insert("QUEUE_MAX_JOBS".into(), "4".into());
        let q = Queue::new(conf).unwrap();
        q.setup();
        let future_at = now_secs() + 86_400.0;
        q.put_slots(&obj(vec![
            ("n", Value::Int(1)),
            ("at", Value::Num(future_at)),
            ("prev_psi", Value::Num(0.0)),
            ("prev_pswpin", Value::Int(0)),
        ]));
        let (n, _, top) = q.slots(Some(0), 0);
        assert_eq!(top, 4);
        assert!((1..=4).contains(&n));
        let updated = fs::read_to_string(format!("{}.slots", lock)).unwrap();
        let parsed = json::parse(&updated).unwrap();
        let new_at = parsed.get("at").and_then(|x| x.as_f64()).unwrap();
        assert!(
            new_at <= now_secs() + 1.0 && new_at < future_at,
            "미래 at 이 현재 시각으로 복구되지 않음: new_at={}, future_at={}",
            new_at,
            future_at
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn lease_of_releases_unknown_start_mem_after_warm_sec() {
        let base = std::env::temp_dir().join(format!("klaw_q_lease_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mut conf = BTreeMap::new();
        conf.insert(
            "QUEUE_LOCK".into(),
            base.join("queue.lock").to_string_lossy().into_owned(),
        );
        conf.insert("QUEUE_BUDGET_MEM".into(), "36G".into());
        let q = Queue::new(conf).unwrap();
        q.setup();
        // pause 파일로 contended=true 상황을 만들어 lease 회수가 발동되게 한다.
        fs::write(&q.pause, "test\n").unwrap();
        let mut info = obj(vec![
            ("id", Value::Str("j1".into())),
            ("pid", Value::Int(current_pid() as i64)),
            ("start", Value::Num(now_secs() - 120.0)),
            ("mem", Value::Int((16 * G) as i64)),
            ("res_mem", Value::Int((8 * G) as i64)),
            ("start_mem", Value::Int((8 * G) as i64)),
            ("claim", Value::Int((16 * G) as i64)),
            ("used", Value::Int((512 * M) as i64)),
            ("known", Value::Bool(false)),
            ("start_cpu", Value::Num(2.0)),
            ("res_cpu", Value::Num(2.0)),
        ]);
        q.lease_of(&mut info, 0.0, false);
        assert_eq!(info.get("floor").and_then(|x| x.as_u64()), Some(0));
        let new_res = info.get("res_mem").and_then(|x| x.as_u64()).unwrap();
        assert!(
            new_res < 4 * G,
            "WARM_SEC 경과 후 미지 작업의 res_mem({}) 이 start_mem(8G) 아래로 줄어야 함 (#690)",
            new_res
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn issue_915_wait_does_not_return_stale_done_while_new_run_is_active() {
        let base = std::env::temp_dir().join(format!("klaw_q_915_wait_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mut conf = BTreeMap::new();
        conf.insert(
            "QUEUE_LOCK".into(),
            base.join("queue.lock").to_string_lossy().into_owned(),
        );
        let q = Queue::new(conf).unwrap();
        q.setup();

        // 1) 실패한 이전 실행이 rc=1 완료 기록을 남겼다.
        let old = obj(vec![
            ("id", Value::Str("old-id".into())),
            ("name", Value::Str("job".into())),
            ("user", Value::Str("u".into())),
            ("dedup_key", Value::Str("k-stale".into())),
            ("start", Value::Num(now_secs() - 10.0)),
        ]);
        q.write_done(&old, 1, 1.0, None);
        assert!(q.dedup_key_file("k-stale").exists());
        // 2) 같은 키로 새 실행이 시작돼 도는 중이다.
        let running = obj(vec![
            ("id", Value::Str("new-id".into())),
            ("name", Value::Str("job".into())),
            ("user", Value::Str("u".into())),
            ("pid", Value::Int(current_pid() as i64)),
            ("dedup_key", Value::Str("k-stale".into())),
            ("start", Value::Num(now_secs())),
        ]);
        let _runf = write_locked(&q.rund.join("run-new-915.json"), "u job", &running).unwrap();
        // 3) 합류한 대기자는 새 실행이 도는 중인데 낡은 rc=1 을 즉시 받으면 안 된다(제한 시간 초과 124).
        let rc = wait_for_target(&q, "k-stale", Some(0.3), false);
        assert_eq!(rc, 124, "새 실행 중인데 낡은 완료 기록을 반환함: rc={rc}");
        drop(_runf);

        // 새 실행이 끝나 새 기록을 남기면 그 결과를 반환한다.
        let fresh = obj(vec![
            ("id", Value::Str("new-id".into())),
            ("name", Value::Str("job".into())),
            ("user", Value::Str("u".into())),
            ("dedup_key", Value::Str("k-stale".into())),
            ("start", Value::Num(now_secs())),
        ]);
        q.write_done(&fresh, 0, 2.0, None);
        assert_eq!(wait_for_target(&q, "k-stale", Some(1.0), false), 0);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn issue_915_new_run_invalidates_previous_done_for_key() {
        let base = std::env::temp_dir().join(format!("klaw_q_915_inv_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mut conf = BTreeMap::new();
        conf.insert(
            "QUEUE_LOCK".into(),
            base.join("queue.lock").to_string_lossy().into_owned(),
        );
        let q = Queue::new(conf).unwrap();
        q.setup();
        let old = obj(vec![
            ("id", Value::Str("old-id".into())),
            ("name", Value::Str("job".into())),
            ("user", Value::Str("u".into())),
            ("dedup_key", Value::Str("k-retry".into())),
            ("start", Value::Num(now_secs() - 10.0)),
        ]);
        q.write_done(&old, 1, 1.0, None);
        let me = obj(vec![
            ("user", Value::Str("u".into())),
            ("name", Value::Str("job".into())),
            ("prio", Value::Int(0)),
            ("mem", Value::Int(64 * 1024 * 1024)),
            ("cpu", Value::Num(1.0)),
            ("dedup_key", Value::Str("k-retry".into())),
            ("lane", Value::Str("bypass".into())),
        ]);
        match acquire_bypass(&q, &me, true, 300.0) {
            BypassResult::Acquired(_lockf, runf, info, _preempt) => {
                assert!(
                    !q.dedup_key_file("k-retry").exists(),
                    "새 실행이 시작되면 같은 키의 낡은 완료 기록을 지워야 한다 (#915)"
                );
                drop(runf);
                let id = info.get("id").and_then(|x| x.as_str()).unwrap_or("");
                let _ = fs::remove_file(q.rund.join(format!("{id}.json")));
            }
            _ => panic!("TTL 이 지난 실패 기록이 새 실행을 막았다"),
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn issue_915_notify_failure_is_recorded_and_can_be_retried() {
        let base = std::env::temp_dir().join(format!("klaw_q_915_notify_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mut conf = BTreeMap::new();
        conf.insert(
            "QUEUE_LOCK".into(),
            base.join("queue.lock").to_string_lossy().into_owned(),
        );
        conf.insert("QUEUE_NOTIFY_CMD".into(), "exit 1".into());
        let mut q = Queue::new(conf).unwrap();
        q.setup();
        let info = obj(vec![
            ("id", Value::Str("j-915".into())),
            ("name", Value::Str("job".into())),
            ("user", Value::Str("u".into())),
            ("dedup_key", Value::Str("k-915-notify".into())),
            ("start", Value::Num(now_secs())),
        ]);
        q.write_done(&info, 0, 1.0, None);
        assert!(
            send_notify(&q, &info, 0, 1.0, None).is_err(),
            "알림 명령의 실패 종료 코드를 성공으로 보면 안 된다 (#915)"
        );
        q.record_notify_status(&info, "failed");
        let done = q.read_done_target("k-915-notify").expect("done record");
        assert_eq!(done.get("notify").and_then(|x| x.as_str()), Some("failed"));

        // 웹훅/명령이 복구되면 같은 기록으로 다시 보내고 상태를 갱신한다.
        q.conf.insert("QUEUE_NOTIFY_CMD".into(), "true".into());
        assert_eq!(send_notify(&q, &done, 0, 1.0, None), Ok(true));
        q.record_notify_status(&done, "ok");
        let done = q.read_done_target("k-915-notify").expect("done record");
        assert_eq!(done.get("notify").and_then(|x| x.as_str()), Some("ok"));
        let _ = fs::remove_dir_all(&base);
    }
}
