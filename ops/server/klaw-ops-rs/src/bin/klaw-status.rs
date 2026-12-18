//! 서버 상태: 디스크·메모리·swap 경고(--check, 2분마다)와 하루 한 줄 요약(--daily).
//! Python `ops/server/bin/klaw-status`의 Rust 포팅.
//!
//! #735: 임계값·`HOLD_MIN` 이 `NaN` 이면 어떤 값도 넘지 못해 영원히 `ok` 가 되고, `df` 가 실패한
//! 디스크는 조용히 측정에서 빠지며, `thaw` 실패는 `녹임: N개` 로 보고되고, `--check` 가 겹쳐 돌면
//! 상태 파일을 서로 덮어쓴다. 여기서는 (1) 숫자가 아닌 설정은 종료 코드 2로 거부하고, (2) 읽지
//! 못한 디스크·유닛 목록·알림·상태 쓰기는 종료 코드 1과 보고로 드러내며, (3) `--check` 는 잠금을
//! 잡고, (4) 얼었는데 풀지 못한 유닛은 목록에 남겨 다음 실행이 다시 시도한다.

use klaw_ops::{
    discord_configured, env_contract, home_dir, notify_discord, now_unix, page_size, parse_json,
    read_env_file, run_cmd, run_cmd_env, run_cmd_stdout, tail_chars, try_flock_exclusive, write_atomic,
    JVal, GREEN, RED, YELLOW,
};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};

const ORDER: [&str; 4] = ["ok", "warn", "crit", "fatal"];

fn rank(lv: &str) -> usize {
    ORDER.iter().position(|&x| x == lv).unwrap_or(0)
}

fn meminfo() -> BTreeMap<String, u64> {
    let mut m = BTreeMap::new();
    if let Ok(text) = fs::read_to_string("/proc/meminfo") {
        for line in text.lines() {
            if let Some((k, v)) = line.split_once(':') {
                if let Some(tok) = v.split_whitespace().next() {
                    if let Ok(kb) = tok.parse::<u64>() {
                        m.insert(k.trim().to_string(), kb * 1024);
                    }
                }
            }
        }
    }
    m
}

fn watermark_min() -> u64 {
    let mut pages = 0u64;
    if let Ok(text) = fs::read_to_string("/proc/zoneinfo") {
        for line in text.lines() {
            let mut it = line.split_whitespace();
            if it.next() == Some("min") {
                if let Some(v) = it.next().and_then(|s| s.parse::<u64>().ok()) {
                    if it.next().is_none() {
                        pages += v;
                    }
                }
            }
        }
    }
    pages * page_size()
}

fn psi_avg60(kind: &str) -> f64 {
    if let Ok(text) = fs::read_to_string("/proc/pressure/memory") {
        for line in text.lines() {
            let mut it = line.split_whitespace();
            if it.next() == Some(kind) {
                for kv in it {
                    if let Some((k, v)) = kv.split_once('=') {
                        if k == "avg60" {
                            return v.parse().unwrap_or(0.0);
                        }
                    }
                }
            }
        }
    }
    0.0
}

fn cfg_f64(cfg: &BTreeMap<String, String>, k: &str, default: f64) -> f64 {
    // validate_cfg 는 앞뒤 공백을 다듬어 검사하므로(cfg_f64 는 #903 전까지 다듬지 않았다),
    // 따옴표 안 공백이 든 값이 검증을 통과한 뒤 조용히 기본값으로 돌아가지 않게 같은 규칙으로 읽는다.
    cfg.get(k)
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(default)
}

/// 숫자 설정 키의 허용 범위. `최소`·`최대` 는 포함이다.
const NUMERIC_KEYS: &[(&str, f64, f64)] = &[
    ("DISK_WARN", 0.0, 100.0),
    ("DISK_CRIT", 0.0, 100.0),
    ("MEM_WARN", 0.0, 100.0),
    ("MEM_CRIT", 0.0, 100.0),
    ("MEM_FATAL", 0.0, 100.0),
    ("PSI_WARN", 0.0, 100.0),
    ("PSI_CRIT", 0.0, 100.0),
    ("PSI_FATAL", 0.0, 100.0),
    ("PSI_GATE_PCT", 0.0, 100.0),
    ("PSI_GATE_AVAIL_GB", 0.000_001, f64::MAX),
    ("SWAPIN_WARN", 0.0, f64::MAX),
    ("SWAPIN_CRIT", 0.0, f64::MAX),
    ("HOLD_MIN", 0.0, f64::MAX),
    ("NOTIFY_MIN", 0.0, f64::MAX),
];

/// 숫자 설정을 검사한다. 비어 있는 값은 '설정하지 않음'이지만, 적어 둔 값이 숫자가 아니거나
/// `NaN`·`inf`·범위 밖이면 기본값으로 바꾸지 않고 설정 오류로 돌려준다(#735).
pub fn validate_cfg(cfg: &BTreeMap<String, String>) -> Result<(), String> {
    let mut problems: Vec<String> = Vec::new();
    for (k, lo, hi) in NUMERIC_KEYS {
        let Some(raw) = cfg.get(*k) else { continue };
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        match raw.parse::<f64>() {
            Ok(v) if !v.is_finite() => {
                problems.push(format!("{k} 값이 유한한 수가 아닙니다: {raw}"))
            }
            Ok(v) if v < *lo || v > *hi => {
                problems.push(format!("{k} 값이 허용 범위({lo}~{hi}) 밖입니다: {raw}"))
            }
            Ok(_) => {}
            Err(_) => problems.push(format!("{k} 값이 숫자가 아닙니다: {raw}")),
        }
    }
    if let Err(e) = parse_flag(cfg.get("RELIEF").map(String::as_str)) {
        problems.push(e);
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

/// `RELIEF` 같은 켜고 끄는 값을 읽는다. 키가 없으면 기본 켜짐이고, 알아볼 수 없는 값은
/// 조용히 끄지 않고 설정 오류다(#735: `RELIEF=true` 가 완화 기능을 꺼 버리던 문제).
pub fn parse_flag(raw: Option<&str>) -> Result<bool, String> {
    let Some(raw) = raw.map(str::trim) else {
        return Ok(true);
    };
    match raw.to_ascii_lowercase().as_str() {
        "" | "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        other => Err(format!("RELIEF 는 1 또는 0 이어야 합니다(받은 값: {other})")),
    }
}

fn mem_level(cfg: &BTreeMap<String, String>, m: &BTreeMap<String, u64>, relax: bool) -> &'static str {
    let total = *m.get("MemTotal").unwrap_or(&1).max(&1) as f64;
    let avail = *m.get("MemAvailable").unwrap_or(&0) as f64;
    let pct = 100.0 * avail / total - if relax { 3.0 } else { 0.0 };
    let some = psi_avg60("some") / if relax { 0.6 } else { 1.0 };
    let full = psi_avg60("full") / if relax { 0.6 } else { 1.0 };
    let gate_gb = cfg_f64(cfg, "PSI_GATE_AVAIL_GB", 16.0) * 1024.0_f64.powi(3);
    let gate_pct = total * cfg_f64(cfg, "PSI_GATE_PCT", 35.0) / 100.0;
    let use_psi = avail < gate_gb.min(gate_pct);
    if pct <= cfg_f64(cfg, "MEM_FATAL", 3.0)
        || avail <= (4 * watermark_min()) as f64
        || (use_psi && full >= cfg_f64(cfg, "PSI_FATAL", 40.0))
    {
        "fatal"
    } else if pct <= cfg_f64(cfg, "MEM_CRIT", 7.0)
        || (use_psi && full >= cfg_f64(cfg, "PSI_CRIT", 15.0))
    {
        "crit"
    } else if pct <= cfg_f64(cfg, "MEM_WARN", 15.0)
        || (use_psi && some >= cfg_f64(cfg, "PSI_WARN", 25.0))
    {
        "warn"
    } else {
        "ok"
    }
}

fn level(v: f64, warn: f64, crit: f64) -> &'static str {
    if v >= crit {
        "crit"
    } else if v >= warn {
        "warn"
    } else {
        "ok"
    }
}

fn last_pct(text: &str) -> Option<f64> {
    text.lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .and_then(|l| l.trim().trim_end_matches('%').parse::<f64>().ok())
}

/// `df --output=pcent` 출력에서 마지막 줄의 사용률(%)을 읽는다.
pub fn parse_df_pcent(text: &str) -> Option<f64> {
    last_pct(text)
}

/// `df -P` 출력의 다섯째 칸(`Capacity`)을 읽는다.
pub fn parse_df_p(text: &str) -> Option<f64> {
    text.lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .last()
        .and_then(|l| l.split_whitespace().nth(4))
        .and_then(|c| c.trim_end_matches('%').parse::<f64>().ok())
}

/// 디스크 사용률. `df` 가 실패하거나 출력을 읽지 못하면 이유를 돌려준다(#735: 조용히 빠지던 문제).
///
/// GNU `df` 는 `-P` 와 `--output` 을 함께 받지 않으므로 `--output=pcent` 로 부르고, 그 옵션을
/// 모르는 `df`(busybox 등)면 `-P` 로 다시 부른다.
pub fn disk_used_pct(path: &str) -> Result<f64, String> {
    // 폴백 판정이 영어 오류 문구에 기대므로 로케일을 고정한다(리뷰 지적).
    let out = run_cmd_env("df", &["--output=pcent", path], &[("LC_ALL", "C")])
        .map_err(|e| format!("df 를 실행하지 못했습니다: {e}"))?;
    if out.status.success() {
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        return last_pct(&text).ok_or_else(|| {
            format!("df 출력에서 사용률을 읽지 못했습니다: {}", tail_chars(&text, 120))
        });
    }
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let unknown_option = err.contains("unrecognized option")
        || err.contains("invalid option")
        || err.contains("illegal option")
        || err.contains("unknown option")
        || err.contains("not supported");
    if unknown_option {
        let out2 = run_cmd_env("df", &["-P", path], &[("LC_ALL", "C")])
            .map_err(|e| format!("df -P 를 실행하지 못했습니다: {e}"))?;
        if !out2.status.success() {
            let e2 = String::from_utf8_lossy(&out2.stderr).trim().to_string();
            return Err(format!("df -P 실패: {}", tail_chars(&e2, 160)));
        }
        let text = String::from_utf8_lossy(&out2.stdout).to_string();
        return parse_df_p(&text).ok_or_else(|| {
            format!("df -P 출력에서 사용률을 읽지 못했습니다: {}", tail_chars(&text, 120))
        });
    }
    Err(format!("df 실패: {}", tail_chars(&err, 160)))
}

fn vmstat_pswpin() -> u64 {
    if let Ok(text) = fs::read_to_string("/proc/vmstat") {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("pswpin ") {
                return rest.trim().parse().unwrap_or(0);
            }
        }
    }
    0
}

/// 측정값과 '읽지 못한 것' 목록.
pub struct Measurement {
    /// `디스크 /`, `메모리` 처럼 상태 저장 파일의 키가 되는 이름 → (값, 수준)
    pub vals: BTreeMap<String, (f64, &'static str)>,
    /// 설정에 있지만 값이 있어야 하는 키(측정에 실패해도 상태를 지우지 않기 위해).
    pub expected: BTreeSet<String>,
    pub errors: Vec<String>,
    pub mem: BTreeMap<String, u64>,
}

fn measure(
    cfg: &BTreeMap<String, String>,
    st: &mut BTreeMap<String, JVal>,
    relax: &BTreeSet<&str>,
) -> Measurement {
    let mut out = Measurement {
        vals: BTreeMap::new(),
        expected: BTreeSet::new(),
        errors: Vec::new(),
        mem: BTreeMap::new(),
    };
    let disks = cfg.get("DISKS").map(String::as_str).unwrap_or("/,/data");
    let mut any_disk = false;
    for d in disks.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        any_disk = true;
        let key = format!("disk {d}");
        out.expected.insert(key.clone());
        match disk_used_pct(d) {
            Ok(pct) => {
                let lv = level(pct, cfg_f64(cfg, "DISK_WARN", 85.0), cfg_f64(cfg, "DISK_CRIT", 95.0));
                out.vals.insert(key, (pct.round(), lv));
            }
            Err(e) => out.errors.push(format!("{key}: {e}")),
        }
    }
    if !any_disk {
        out.errors
            .push("DISKS 가 비어 있어 디스크를 하나도 재지 못했습니다".to_string());
    }
    let m = meminfo();
    let total = *m.get("MemTotal").unwrap_or(&1).max(&1) as f64;
    let avail = 100.0 * (*m.get("MemAvailable").unwrap_or(&0) as f64) / total;
    out.expected.insert("mem avail".to_string());
    out.vals.insert(
        "mem avail".to_string(),
        (avail.round(), mem_level(cfg, &m, relax.contains("mem avail"))),
    );
    let now = now_unix();
    let pswpin = vmstat_pswpin();
    let prev_t = st.get("_vm").and_then(|v| v.get("t")).and_then(JVal::as_f64).unwrap_or(0.0);
    let prev_in = st
        .get("_vm")
        .and_then(|v| v.get("pswpin"))
        .and_then(JVal::as_u64)
        .unwrap_or(pswpin);
    if m.get("SwapTotal").copied().unwrap_or(0) > 0 && prev_t > 0.0 && now > prev_t {
        out.expected.insert("swap in".to_string());
        let rate = (pswpin.saturating_sub(prev_in) as f64) * (page_size() as f64)
            / (1024.0 * 1024.0)
            / (now - prev_t);
        let k = if relax.contains("swap in") { 0.5 } else { 1.0 };
        let lv = level(
            rate,
            k * cfg_f64(cfg, "SWAPIN_WARN", 2.0),
            k * cfg_f64(cfg, "SWAPIN_CRIT", 20.0),
        );
        out.vals.insert("swap in".to_string(), ((rate * 10.0).round() / 10.0, lv));
    }
    let mut vm = BTreeMap::new();
    vm.insert("pswpin".to_string(), JVal::Num(pswpin as f64));
    vm.insert("t".to_string(), JVal::Num(now));
    st.insert("_vm".to_string(), JVal::Obj(vm));
    out.mem = m;
    out
}

fn settle(
    cfg: &BTreeMap<String, String>,
    raw: &BTreeMap<String, (f64, &'static str)>,
    relaxed: &BTreeMap<String, (f64, &'static str)>,
    st: &mut BTreeMap<String, JVal>,
    now: f64,
) -> BTreeMap<String, (f64, &'static str)> {
    let hold = 60.0 * cfg_f64(cfg, "HOLD_MIN", 10.0);
    let mut out = BTreeMap::new();
    for (k, &(v, lv)) in raw {
        let cur: &'static str = match st.get(k).and_then(JVal::as_str).unwrap_or("ok") {
            "warn" => "warn",
            "crit" => "crit",
            "fatal" => "fatal",
            _ => "ok",
        };
        let since = st.get(&format!("{k}@")).and_then(JVal::as_f64).unwrap_or(now);
        let up = rank(lv) > rank(cur);
        let qk = format!("{k}?");
        let chosen = if up && (lv != "warn" || st.get(&qk).and_then(JVal::as_str) == Some(lv)) {
            lv
        } else if !up && lv != cur && now - since >= hold {
            let rlv = relaxed.get(k).map(|x| x.1).unwrap_or(cur);
            if rank(rlv) < rank(cur) { rlv } else { cur }
        } else {
            cur
        };
        out.insert(k.clone(), (v, chosen));
        if up {
            st.insert(qk, JVal::Str(lv.to_string()));
        } else {
            st.insert(qk, JVal::Null);
        }
    }
    out
}

fn label(k: &str, v: f64) -> String {
    if k == "swap in" {
        format!("swap 다시 읽기 {v:.1}MB/s")
    } else if k == "mem avail" {
        format!("남은 메모리 {v:.0}%")
    } else {
        format!("{} {v:.0}%", k.replace("disk ", "디스크 "))
    }
}

/// 빌드 줄 상태. `klaw-queue` 를 찾지 못하거나 실패하면 `?` 만 남겨 왔다 (#805).
/// 실패 사유를 함께 돌려주어 하루 요약과 상태 변화 알림에 쓰게 한다.
fn queue_status() -> (String, Option<String>) {
    match run_cmd("klaw-queue", &["--status"]) {
        Ok(o) if o.status.success() => {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if s.is_empty() {
                ("?".to_string(), Some("klaw-queue --status 가 아무것도 내지 않음".to_string()))
            } else {
                (s, None)
            }
        }
        Ok(o) => (
            "?".to_string(),
            Some(format!(
                "klaw-queue --status 실패(종료 코드 {})",
                o.status.code().unwrap_or(-1)
            )),
        ),
        Err(e) => (
            "?".to_string(),
            Some(format!("klaw-queue 실행 실패: {e}")),
        ),
    }
}

/// 실패한 `klaw-*` 유닛 목록 줄을 이름으로 바꾼다.
pub fn parse_failed_units(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .map(String::from)
        .collect()
}

/// 실패한 `klaw-*` 유닛. `systemctl` 조회 자체가 실패하면 '없음'이 아니라 오류다(#735).
fn failed_units() -> Result<Vec<String>, String> {
    let out = run_cmd(
        "systemctl",
        &["--user", "list-units", "--failed", "--plain", "--no-legend", "klaw-*"],
    )
    .map_err(|e| format!("systemctl 을 실행하지 못했습니다: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let msg = if err.is_empty() {
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        } else {
            err
        };
        return Err(format!("systemctl 조회 실패: {}", tail_chars(&msg, 200)));
    }
    Ok(parse_failed_units(&String::from_utf8_lossy(&out.stdout)))
}

fn uid_to_name_map() -> BTreeMap<u32, String> {
    let mut map = BTreeMap::new();
    if let Ok(text) = fs::read_to_string("/etc/passwd") {
        for line in text.lines() {
            let mut parts = line.split(':');
            let Some(name) = parts.next() else { continue };
            let _ = parts.next(); // password
            if let Some(uid) = parts.next().and_then(|s| s.parse::<u32>().ok()) {
                map.insert(uid, name.to_string());
            }
        }
    }
    map
}

/// 계정별 메모리(RSS)·swap 상위. 다른 계정 것은 알리기만 한다.
fn top_users(n: usize) -> Vec<String> {
    let mut rss: BTreeMap<u32, u64> = BTreeMap::new();
    let mut swp: BTreeMap<u32, u64> = BTreeMap::new();
    let mut top: BTreeMap<u32, (u64, String)> = BTreeMap::new();

    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let pid = fname.to_string_lossy();
            if !pid.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(text) = fs::read_to_string(format!("/proc/{pid}/status")) else {
                continue;
            };
            let (mut uid, mut vm_rss, mut vm_swap) = (None, 0u64, 0u64);
            let mut proc_name = String::from("?");
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("Uid:") {
                    uid = rest.split_whitespace().next().and_then(|s| s.parse::<u32>().ok());
                } else if let Some(rest) = line.strip_prefix("VmRSS:") {
                    vm_rss = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                } else if let Some(rest) = line.strip_prefix("VmSwap:") {
                    vm_swap = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                } else if let Some(rest) = line.strip_prefix("Name:") {
                    proc_name = rest.trim().to_string();
                }
            }
            let Some(uid) = uid else { continue };
            *rss.entry(uid).or_insert(0) += vm_rss;
            *swp.entry(uid).or_insert(0) += vm_swap;
            let cur_top = top.get(&uid).map(|x| x.0).unwrap_or(0);
            if vm_rss > cur_top {
                top.insert(uid, (vm_rss, proc_name));
            }
        }
    }

    let mut sl: BTreeMap<u32, u64> = BTreeMap::new();
    if let Ok(entries) = fs::read_dir("/sys/fs/cgroup/user.slice") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if let Some(uid_str) = name.strip_prefix("user-").and_then(|s| s.strip_suffix(".slice")) {
                if let Ok(uid) = uid_str.parse::<u32>() {
                    if let Ok(val) = fs::read_to_string(entry.path().join("memory.swap.current")) {
                        if let Ok(bytes) = val.trim().parse::<u64>() {
                            sl.insert(uid, bytes / 1024);
                        }
                    }
                }
            }
        }
    }

    let mut uids: Vec<u32> = rss.keys().chain(sl.keys()).copied().collect::<BTreeSet<_>>().into_iter().collect();
    uids.sort_by_key(|&u| {
        let r = rss.get(&u).copied().unwrap_or(0);
        let s = swp.get(&u).copied().unwrap_or(0).max(sl.get(&u).copied().unwrap_or(0));
        std::cmp::Reverse(r + s)
    });
    let names = uid_to_name_map();
    let fmt_g = |kb: u64| format!("{:.1}G", kb as f64 / 1048576.0);
    uids.into_iter()
        .take(n)
        .map(|uid| {
            let uname = names.get(&uid).cloned().unwrap_or_else(|| uid.to_string());
            let r = rss.get(&uid).copied().unwrap_or(0);
            let s_proc = swp.get(&uid).copied().unwrap_or(0);
            let s_sl = sl.get(&uid).copied().unwrap_or(0);
            let extra = s_sl.saturating_sub(s_proc);
            let mut line = format!("{uname}: 메모리 {}, swap {}", fmt_g(r), fmt_g(s_proc.max(s_sl)));
            if extra > 1048576 {
                line.push_str(&format!("(프로세스 밖 {}: tmpfs 등)", fmt_g(extra)));
            }
            if let Some((tr, tn)) = top.get(&uid) {
                line.push_str(&format!(", 가장 큰 프로세스 {tn} {}", fmt_g(*tr)));
            }
            line
        })
        .collect()
}

/// 설정에서 빠졌거나 이번에 재지 못한 키의 상태를 지운다.
///
/// 지금 설정에 있는데 측정에 실패한 키(디스크 조회 실패)는 지우지 않는다. 지우면 이전 `crit`
/// 기록이 흔적 없이 사라진다(#735).
fn prune_stale_keys(
    st: &mut BTreeMap<String, JVal>,
    vals: &BTreeMap<String, (f64, &'static str)>,
    expected: &BTreeSet<String>,
) {
    let stale: Vec<String> = st
        .keys()
        .filter(|k| {
            k.as_str() != "_vm"
                && (k.starts_with("disk ") || k.starts_with("mem ") || k.starts_with("swap"))
                && !vals.contains_key(k.trim_end_matches(|c| c == '@' || c == '?'))
                && !expected.contains(k.trim_end_matches(|c| c == '@' || c == '?'))
        })
        .cloned()
        .collect();
    for k in stale {
        st.remove(&k);
    }
}

fn our_queue_scopes() -> Vec<String> {
    let out = run_cmd_stdout(
        "systemctl",
        &["--user", "list-units", "--type=scope", "--state=running", "--plain", "--no-legend"],
    );
    out.lines()
        .filter(|l| l.contains("klaw-queue:"))
        .filter_map(|l| l.split_whitespace().next())
        .map(String::from)
        .collect()
}

/// 얼린 유닛 목록을 상태 파일에 바로 저장한다 (#915).
/// freeze 뒤 메인 끝의 한 번만 저장하면, 그 사이 종료·쓰기 실패 시 목록을 잃어
/// 메모리가 회복된 뒤 그 scope 를 다시 녹일 수 없다.
fn save_frozen_state(
    state_path: &Path,
    st: &mut BTreeMap<String, JVal>,
    frozen: &[String],
) -> Result<(), String> {
    st.insert(
        "frozen".to_string(),
        JVal::Arr(frozen.iter().cloned().map(JVal::Str).collect()),
    );
    write_atomic(state_path, &JVal::Obj(st.clone()).to_json())
        .map_err(|e| format!("상태 파일에 얼린 목록을 저장하지 못했습니다: {e}"))
}

/// 얼린 유닛을 녹인다. 녹이지 못한 유닛은 목록에 남겨 다음 실행이 다시 시도한다(#735).
fn relieve(
    cfg: &BTreeMap<String, String>,
    relief_enabled: bool,
    vals: &BTreeMap<String, (f64, &'static str)>,
    st: &mut BTreeMap<String, JVal>,
    state_path: &Path,
) -> (Vec<String>, bool) {
    let mut did = Vec::new();
    let mut failed = false;
    if !relief_enabled {
        return (did, failed);
    }
    let mem_lv = rank(vals.get("mem avail").map(|x| x.1).unwrap_or("ok"));
    let mem_warn = mem_lv >= 1;
    let mem_crit = mem_lv >= 2;
    let swap_crit = matches!(vals.get("swap in").map(|x| x.1).unwrap_or("ok"), "crit" | "fatal");

    let lock = cfg
        .get("QUEUE_LOCK")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| {
            // klaw-queue 와 같은 파서·같은 파일 목록(심링크된 klaw-queue 옆 공용 파일 포함)으로 읽는다(#903).
            let q = env_contract::load_queue_env();
            q.get("QUEUE_LOCK")
                .or_else(|| q.get("KLAW_BUILD_LOCK"))
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_default()
        });
    if !lock.is_empty() {
        let pause = PathBuf::from(format!("{lock}.pause"));
        if (mem_warn || swap_crit) && !pause.exists() {
            let reason: Vec<String> = vals
                .iter()
                .filter(|(_, (_, lv))| *lv != "ok")
                .map(|(k, (_, lv))| format!("{k} {lv}"))
                .collect();
            if fs::write(&pause, format!("klaw-status: {}\n", reason.join(", "))).is_ok() {
                did.push("빌드 줄: 새 일 받지 않음".to_string());
            } else {
                did.push("빌드 줄: 일시정지 파일을 쓰지 못함".to_string());
                failed = true;
            }
        } else if !(mem_warn || swap_crit)
            && pause.exists()
            && fs::read_to_string(&pause).unwrap_or_default().starts_with("klaw-status")
        {
            if fs::remove_file(&pause).is_ok() {
                did.push("빌드 줄: 다시 받음".to_string());
            } else {
                did.push("빌드 줄: 일시정지 파일을 지우지 못함".to_string());
                failed = true;
            }
        }
    }

    let mut frozen: Vec<String> = st
        .get("frozen")
        .and_then(JVal::as_arr)
        .map(|a| a.iter().filter_map(JVal::as_str).map(String::from).collect())
        .unwrap_or_default();
    if mem_crit {
        for u in our_queue_scopes() {
            if !frozen.contains(&u)
                && run_cmd("systemctl", &["--user", "freeze", &u])
                    .map(|o| o.status.success())
                    .unwrap_or(false)
            {
                did.push(format!("얼림: {u}"));
                frozen.push(u.clone());
                // 얼린 직후 상태 파일에 기록한다 (#915). 저장 전에 죽거나 저장이 실패하면
                // 목록 없는 얼림이 남아 메모리 회복 뒤에도 영원히 안 녹는다.
                if let Err(e) = save_frozen_state(state_path, st, &frozen) {
                    eprintln!("klaw-status: {e}");
                    did.pop();
                    match run_cmd("systemctl", &["--user", "thaw", &u])
                        .map(|o| o.status.success())
                        .unwrap_or(false)
                    {
                        true => {
                            frozen.pop();
                            did.push(format!("얼리지 못함(상태 저장 실패, 바로 녹임): {u}"));
                        }
                        false => {
                            // 녹이지도 못했으면 목록에 남겨 메인 끝의 저장이 다시 시도하게 한다.
                            did.push(format!("얼었으나 상태 저장·되돌리기 실패: {u}"));
                        }
                    }
                    failed = true;
                }
            }
        }
    } else if !frozen.is_empty() {
        let mut still: Vec<String> = Vec::new();
        let mut thawed = 0usize;
        for u in frozen {
            match run_cmd("systemctl", &["--user", "thaw", &u]) {
                Ok(o) if o.status.success() => {
                    thawed += 1;
                    did.push(format!("녹임: {u}"));
                }
                Ok(o) => {
                    let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                    did.push(format!(
                        "녹이지 못함: {u}{}",
                        if err.is_empty() {
                            String::new()
                        } else {
                            format!(": {}", tail_chars(&err, 160))
                        }
                    ));
                    failed = true;
                    still.push(u);
                }
                Err(e) => {
                    did.push(format!("녹이지 못함: {u}: {e}"));
                    failed = true;
                    still.push(u);
                }
            }
        }
        if thawed > 0 {
            did.push(format!("녹임: {thawed}개"));
        }
        frozen = still;
    }
    if let Err(e) = save_frozen_state(state_path, st, &frozen) {
        eprintln!("klaw-status: {e}");
        failed = true;
    }
    (did, failed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StatusMode {
    Print,
    Check,
    Daily,
    Help,
}

const STATUS_USAGE: &str = "사용법: klaw-status [--print|--check|--daily|--help]";

fn parse_mode(args: &[String]) -> Result<StatusMode, String> {
    match args {
        [] => Ok(StatusMode::Print),
        [a] => match a.as_str() {
            "--print" => Ok(StatusMode::Print),
            "--check" => Ok(StatusMode::Check),
            "--daily" => Ok(StatusMode::Daily),
            "-h" | "--help" => Ok(StatusMode::Help),
            _ => Err(format!("klaw-status: 알 수 없는 인자: {a}\n{STATUS_USAGE}")),
        },
        _ => Err(format!(
            "klaw-status: 지원하지 않는 인자 조합: {}\n{STATUS_USAGE}",
            args.join(" ")
        )),
    }
}

/// 상태 파일을 읽는다. 파일이 없으면 빈 상태, 있는데 읽지 못하면 오류다(#735).
fn load_state(path: &Path) -> Result<BTreeMap<String, JVal>, String> {
    match fs::read_to_string(path) {
        Ok(text) => parse_json(&text)
            .and_then(|v| v.as_obj().cloned())
            .ok_or_else(|| format!("상태 파일을 읽지 못했습니다(JSON 아님): {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(format!("상태 파일을 읽지 못했습니다: {}: {e}", path.display())),
    }
}

/// Discord 알림. 설정이 없으면 알림을 보내지 않은 것이지 실패가 아니다.
fn notify(cfg: &BTreeMap<String, String>, title: &str, color: u32, lines: &[String]) -> bool {
    if notify_discord(cfg, title, color, lines) {
        return true;
    }
    !discord_configured(cfg)
}

/// argv 를 UTF-8 로 읽는다. 비UTF-8 인자는 패닉(101)이 아니라 사용법 오류(2)다 (#904).
fn args_utf8() -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for a in env::args_os().skip(1) {
        match a.into_string() {
            Ok(s) => out.push(s),
            Err(os) => return Err(format!("klaw-status: 인자가 UTF-8 이 아닙니다: {}", os.to_string_lossy())),
        }
    }
    Ok(out)
}

/// 표준 출력에 쓴다. 닫힌 파이프(EPIPE)로 패닉해 알림·상태 저장을 해치지 않는다(#904).
fn print_lines_safe(lines: &[String]) {
    use std::io::Write;
    let stdout = std::io::stdout();
    let mut w = stdout.lock();
    for l in lines {
        let _ = writeln!(w, "{l}");
    }
    let _ = w.flush();
}

fn main() {
    let cli_args = match args_utf8() {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("{msg}");
            eprintln!("{STATUS_USAGE}");
            std::process::exit(2);
        }
    };
    let mode = match parse_mode(&cli_args) {
        Ok(StatusMode::Help) => {
            print_lines_safe(&[STATUS_USAGE.to_string()]);
            return;
        }
        Ok(m) => m,
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    };
    let mut out_lines: Vec<String> = Vec::new();
    let home = home_dir();
    let mut cfg = read_env_file(&home.join(".config/klaw/health.env"));
    cfg.extend(read_env_file(&home.join(".config/klaw/status.env")));
    if let Err(msg) = validate_cfg(&cfg) {
        eprintln!("klaw-status: 설정 오류: {msg} — 상태를 판정하지 않습니다");
        std::process::exit(2);
    }
    let relief_enabled = parse_flag(cfg.get("RELIEF").map(String::as_str)).unwrap_or(true);
    let state_path = home.join(".local/state/klaw/status.json");
    let mut exit_code = 0;

    // `--check` 가 겹쳐 돌면 상태 파일을 서로 덮어쓰고 알림이 중복된다(#735).
    // 상태 읽기는 반드시 잠금 뒤에 해야 한다: 잠금 전에 읽은 낡은 사본으로 판정·덮어쓰면
    // 전이·알림 시각과 얼린 유닛 목록이 유실된다 (#911).
    let _lock = if mode == StatusMode::Check {
        let lock_path = home.join(".local/state/klaw/status.lock");
        if let Some(dir) = lock_path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        match OpenOptions::new().create(true).read(true).write(true).open(&lock_path) {
            Ok(f) => {
                if !try_flock_exclusive(&f) {
                    print_lines_safe(&["klaw-status: 다른 상태 점검이 돌고 있음".to_string()]);
                    return;
                }
                Some(f)
            }
            Err(e) => {
                eprintln!("klaw-status: 잠금 파일을 열지 못했습니다: {}: {e}", lock_path.display());
                std::process::exit(1);
            }
        }
    } else {
        None
    };

    let mut st: BTreeMap<String, JVal> = match load_state(&state_path) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("klaw-status: {e}");
            if mode == StatusMode::Check {
                // 얼린 유닛 목록을 잃은 채로 덮어쓰면 다시는 녹일 수 없다.
                eprintln!("klaw-status: 상태 파일을 고치기 전에는 --check 를 돌리지 않습니다");
                std::process::exit(1);
            }
            BTreeMap::new()
        }
    };

    let now = now_unix();
    let relax_set: BTreeSet<&str> = ["mem avail", "swap in"].into_iter().collect();
    let mut st_clone = st.clone();
    let relaxed_m = measure(&cfg, &mut st_clone, &relax_set);
    let measured = measure(&cfg, &mut st, &BTreeSet::new());
    if !measured.errors.is_empty() {
        for e in &measured.errors {
            eprintln!("klaw-status: 측정 실패: {e}");
        }
        exit_code = 1;
    }
    let vals = if mode == StatusMode::Check {
        settle(&cfg, &measured.vals, &relaxed_m.vals, &mut st, now)
    } else {
        measured.vals.clone()
    };

    if mode == StatusMode::Check {
        let notify_min = 60.0 * cfg_f64(&cfg, "NOTIFY_MIN", 15.0);
        let mut changed = Vec::new();
        for (k, &(v, lv)) in &vals {
            let prev = st.get(k).and_then(JVal::as_str).unwrap_or("ok").to_string();
            if lv != prev {
                let since = st.get(&format!("{k}@")).and_then(JVal::as_f64).unwrap_or(now);
                if lv == "ok" && now - since < notify_min {
                    st.insert(k.clone(), JVal::Str(lv.to_string()));
                    st.insert(format!("{k}@"), JVal::Num(now));
                } else {
                    changed.push((k.clone(), v, lv, prev));
                }
            }
        }
        let (did, relief_failed) = relieve(&cfg, relief_enabled, &vals, &mut st, &state_path);
        if relief_failed {
            exit_code = 1;
        }
        // Discord 를 쓰지 않는 곳에서도 무엇을 했고 무엇을 못 했는지 보이게 한다.
        // 인쇄는 알림·상태 저장 뒤로 모은다(#904).
        if !did.is_empty() {
            out_lines.push(format!("한 일: {}", did.join("; ")));
        }
        if !did.is_empty() && changed.is_empty() {
            if !notify(&cfg, "🛠️ 서버 자원 덜어 냄", YELLOW, &did) {
                exit_code = 1;
            }
        }
        if !changed.is_empty() {
            let worst = changed.iter().map(|c| c.2).max_by_key(|&lv| rank(lv)).unwrap_or("ok");
            let (title, color) = match worst {
                "ok" => ("🟢 서버 자원 정상으로 돌아옴", GREEN),
                "warn" => ("🟡 서버 자원 주의", YELLOW),
                "crit" => ("🔴 서버 자원 위험", RED),
                _ => ("🚨 서버 메모리 치명: #human-task 확인 필요", RED),
            };
            let mut lines: Vec<String> = changed
                .iter()
                .map(|(k, v, lv, prev)| format!("{}: {prev} → {lv}", label(k, *v)))
                .collect();
            if !did.is_empty() {
                lines.push(format!("한 일: {}", did.join("; ")));
            }
            if worst != "ok" {
                lines.push("메모리·swap 상위(다른 계정 것은 알리기만 함):".to_string());
                lines.extend(top_users(5));
            }
            if notify(&cfg, title, color, &lines) {
                for (k, _, lv, _) in &changed {
                    st.insert(k.clone(), JVal::Str((*lv).to_string()));
                    st.insert(format!("{k}@"), JVal::Num(now));
                }
            } else {
                exit_code = 1;
            }
        }
        prune_stale_keys(&mut st, &vals, &measured.expected);
    }

    let (head, queue_err) = queue_status();
    let (fails, _fails_ok) = match failed_units() {
        Ok(v) => (v, true),
        Err(e) => {
            eprintln!("klaw-status: {e}");
            exit_code = 1;
            (vec![format!("조회 실패({e})")], false)
        }
    };
    // 빌드 줄을 읽지 못한 사실이 하루 요약까지 숨는 것을 막는다 (#805). 타이머 주기(2분)마다
    // 유닛을 failed 로 만들면 실패 알림이 쏟아지므로, 상태가 바뀔 때 한 번만 알린다.
    if mode == StatusMode::Check {
        let prev_q = st
            .get("queue")
            .and_then(JVal::as_str)
            .unwrap_or("ok")
            .to_string();
        match (&queue_err, prev_q.as_str()) {
            (Some(_), "fail") => {}
            (Some(e), _) => {
                let lines = [format!("빌드 줄: {e} (PATH 에 ~/.local/bin 이 있는지 보세요)")];
                if notify(&cfg, "🟡 빌드 줄 상태를 읽지 못함", YELLOW, &lines) {
                    st.insert("queue".to_string(), JVal::Str("fail".to_string()));
                } else {
                    exit_code = 1;
                }
            }
            (None, "fail") => {
                let lines = [format!("빌드 줄: {head}")];
                if notify(&cfg, "🟢 빌드 줄 상태 복구됨", GREEN, &lines) {
                    st.insert("queue".to_string(), JVal::Str("ok".to_string()));
                } else {
                    exit_code = 1;
                }
            }
            (None, _) => {}
        }
    }
    let mut metrics: Vec<String> = vals.iter().map(|(k, (v, _))| label(k, *v)).collect();
    for e in &measured.errors {
        metrics.push(format!("측정 실패({e})"));
    }
    // 조회 실패면 `fails` 에 실패 항목이 들어 있어 빈 목록과 겹치지 않는다.
    let fails_text = if fails.is_empty() {
        "없음".to_string()
    } else {
        fails.join(", ")
    };
    let queue_text = match &queue_err {
        Some(e) => format!("{head} ({e})"),
        None => head.clone(),
    };
    let line = format!(
        "{} · 빌드 줄: {queue_text} · 실패한 klaw 유닛: {fails_text}",
        metrics.join(" · ")
    );
    if mode == StatusMode::Daily {
        let bad = vals.values().any(|(_, lv)| *lv != "ok")
            || !fails.is_empty()
            || !measured.errors.is_empty()
            || queue_err.is_some();
        if !notify(
            &cfg,
            "📋 서버 하루 요약",
            if bad { YELLOW } else { GREEN },
            &[line.clone()],
        ) {
            eprintln!("klaw-status: 하루 요약을 Discord 에 보내지 못했습니다");
            exit_code = 1;
        }
    }
    // 상태 저장을 먼저 끝낸 뒤 인쇄한다. stdout 이 닫혀 인쇄가 패닉해도
    // 녹일 유닛 목록이 상태 파일에 남는다(#904).
    if mode == StatusMode::Check {
        if let Err(e) = write_atomic(&state_path, &JVal::Obj(st).to_json()) {
            eprintln!("klaw-status: 상태 파일을 쓰지 못했습니다: {}: {e}", state_path.display());
            exit_code = 1;
        }
    }
    out_lines.push(line);
    print_lines_safe(&out_lines);
    if exit_code != 0 {
        std::process::exit(exit_code);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_mode() {
        assert_eq!(parse_mode(&[]), Ok(StatusMode::Print));
        assert_eq!(parse_mode(&["--print".into()]), Ok(StatusMode::Print));
        assert_eq!(parse_mode(&["--check".into()]), Ok(StatusMode::Check));
        assert_eq!(parse_mode(&["--daily".into()]), Ok(StatusMode::Daily));
        assert_eq!(parse_mode(&["--help".into()]), Ok(StatusMode::Help));
        assert_eq!(parse_mode(&["-h".into()]), Ok(StatusMode::Help));
        assert!(parse_mode(&["--chek".into()]).is_err());
        assert!(parse_mode(&["--check".into(), "--print".into()]).is_err());
    }

    #[test]
    fn test_prune_stale_keys() {
        let mut st = BTreeMap::new();
        st.insert("disk /".to_string(), JVal::Str("ok".to_string()));
        st.insert("disk /old".to_string(), JVal::Str("warn".to_string()));
        st.insert("disk /old@".to_string(), JVal::Num(100.0));
        st.insert("disk /old?".to_string(), JVal::Null);
        st.insert("swap in".to_string(), JVal::Str("ok".to_string()));
        st.insert("_vm".to_string(), JVal::Obj(BTreeMap::new()));
        st.insert("frozen".to_string(), JVal::Arr(vec![]));

        let mut vals = BTreeMap::new();
        vals.insert("disk /".to_string(), (50.0, "ok"));
        let expected: BTreeSet<String> = ["disk /".to_string()].into_iter().collect();

        prune_stale_keys(&mut st, &vals, &expected);
        assert!(st.contains_key("disk /"));
        assert!(st.contains_key("_vm"));
        assert!(st.contains_key("frozen"));
        assert!(!st.contains_key("disk /old"));
        assert!(!st.contains_key("disk /old@"));
        assert!(!st.contains_key("disk /old?"));
        assert!(!st.contains_key("swap in"));
    }

    #[test]
    fn test_issue_735_prune_keeps_disk_that_failed_to_measure() {
        // 설정에 있는데 이번에 재지 못한 디스크의 이전 기록은 지우지 않는다.
        let mut st = BTreeMap::new();
        st.insert("disk /data".to_string(), JVal::Str("crit".to_string()));
        st.insert("disk /data@".to_string(), JVal::Num(10.0));
        let vals = BTreeMap::new();
        let expected: BTreeSet<String> = ["disk /data".to_string()].into_iter().collect();
        prune_stale_keys(&mut st, &vals, &expected);
        assert_eq!(
            st.get("disk /data").and_then(JVal::as_str),
            Some("crit"),
            "측정 실패로 이전 crit 기록이 사라지면 경고가 흔적 없이 없어진다"
        );
    }

    #[test]
    fn test_issue_735_numeric_config_validation() {
        let mut cfg = BTreeMap::new();
        assert_eq!(validate_cfg(&cfg), Ok(()));
        // 키가 없거나 비면 기본값을 쓴다.
        cfg.insert("DISK_WARN".into(), "".into());
        assert_eq!(validate_cfg(&cfg), Ok(()));
        cfg.insert("DISK_WARN".into(), "80".into());
        assert_eq!(validate_cfg(&cfg), Ok(()));
        // NaN·inf·숫자 아님·범위 밖은 설정 오류다.
        for bad in ["NaN", "inf", "-inf", "abc", "101", "-1"] {
            cfg.insert("DISK_WARN".into(), bad.into());
            assert!(validate_cfg(&cfg).is_err(), "DISK_WARN={bad} 는 거부해야 한다");
        }
        cfg.remove("DISK_WARN");
        for key in ["MEM_FATAL", "HOLD_MIN", "PSI_GATE_AVAIL_GB", "SWAPIN_CRIT", "NOTIFY_MIN"] {
            let mut c = BTreeMap::new();
            c.insert(key.to_string(), "NaN".to_string());
            assert!(validate_cfg(&c).is_err(), "{key}=NaN 은 거부해야 한다");
        }
        let mut c = BTreeMap::new();
        c.insert("HOLD_MIN".to_string(), "0".to_string());
        assert_eq!(validate_cfg(&c), Ok(()));
    }

    #[test]
    fn test_issue_903_numeric_config_trim_matches_validation() {
        // 따옴표 안 공백은 설정 파일 읽기가 보존한다. 검증은 다듬어 통과시키므로 읽기도 다듬어야 한다.
        let mut cfg = BTreeMap::new();
        cfg.insert("DISK_WARN".into(), " 90".into());
        assert_eq!(validate_cfg(&cfg), Ok(()));
        assert_eq!(cfg_f64(&cfg, "DISK_WARN", 85.0), 90.0);
        cfg.insert("DISK_WARN".into(), "90 ".into());
        assert_eq!(cfg_f64(&cfg, "DISK_WARN", 85.0), 90.0);
        cfg.insert("DISK_WARN".into(), "   ".into());
        assert_eq!(cfg_f64(&cfg, "DISK_WARN", 85.0), 85.0);
    }

    #[test]
    fn test_issue_735_relief_flag_parsing() {
        assert_eq!(parse_flag(None), Ok(true));
        assert_eq!(parse_flag(Some("")), Ok(true));
        assert_eq!(parse_flag(Some("1")), Ok(true));
        assert_eq!(parse_flag(Some("true")), Ok(true));
        assert_eq!(parse_flag(Some("OFF")), Ok(false));
        assert!(parse_flag(Some("sometimes")).is_err());
        let mut cfg = BTreeMap::new();
        cfg.insert("RELIEF".into(), "true".into());
        assert_eq!(validate_cfg(&cfg), Ok(()), "RELIEF=true 는 완화를 켠다");
        cfg.insert("RELIEF".into(), "sometimes".into());
        assert!(validate_cfg(&cfg).is_err());
    }

    #[test]
    fn test_issue_735_df_parsing() {
        assert_eq!(parse_df_pcent("Use%\n  1%\n"), Some(1.0));
        assert_eq!(parse_df_pcent("Use%\n 83%\n\n"), Some(83.0));
        assert_eq!(parse_df_pcent("Use%\n"), None);
        assert_eq!(
            parse_df_p("Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 100 80 20 80% /data\n"),
            Some(80.0)
        );
        assert_eq!(parse_df_p("Filesystem 1024-blocks Used Available Capacity Mounted on\n"), None);
    }

    #[test]
    fn test_issue_735_unmeasurable_disk_is_an_error_not_silence() {
        let mut cfg = BTreeMap::new();
        cfg.insert("DISKS".into(), "/definitely-not-here-735".into());
        let mut st = BTreeMap::new();
        let m = measure(&cfg, &mut st, &BTreeSet::new());
        assert!(
            !m.errors.is_empty(),
            "없는 경로의 디스크는 조용히 빠지지 않고 오류로 남아야 한다"
        );
        assert!(m.vals.keys().all(|k| !k.starts_with("disk ")));
        assert!(m.expected.contains("disk /definitely-not-here-735"));
    }

    #[test]
    fn test_issue_735_empty_disks_is_an_error() {
        let mut cfg = BTreeMap::new();
        cfg.insert("DISKS".into(), " , ".into());
        let mut st = BTreeMap::new();
        let m = measure(&cfg, &mut st, &BTreeSet::new());
        assert!(m.errors.iter().any(|e| e.contains("DISKS 가 비어")));
    }

    #[test]
    fn test_issue_735_failed_units_parsing() {
        assert_eq!(parse_failed_units(""), Vec::<String>::new());
        assert_eq!(
            parse_failed_units("klaw-a.service loaded failed failed\nklaw-b.service loaded failed failed\n"),
            vec!["klaw-a.service".to_string(), "klaw-b.service".to_string()]
        );
    }
}
