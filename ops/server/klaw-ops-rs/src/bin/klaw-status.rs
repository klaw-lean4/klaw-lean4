//! 서버 상태: 디스크·메모리·swap 경고(--check, 2분마다)와 하루 한 줄 요약(--daily).
//! Python `ops/server/bin/klaw-status`의 Rust 포팅.

use klaw_ops::{
    home_dir, notify_discord, now_unix, page_size, parse_json, read_env_file, run_cmd,
    run_cmd_stdout, write_atomic, JVal, GREEN, RED, YELLOW,
};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::PathBuf;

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
    cfg.get(k).and_then(|s| s.parse().ok()).unwrap_or(default)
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

fn disk_used_pct(path: &str) -> Option<f64> {
    let out = run_cmd_stdout("df", &["-P", "--output=pcent", path]);
    out.lines()
        .last()
        .and_then(|s| s.trim().trim_end_matches('%').parse::<f64>().ok())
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

fn measure(
    cfg: &BTreeMap<String, String>,
    st: &mut BTreeMap<String, JVal>,
    relax: &BTreeSet<&str>,
) -> (BTreeMap<String, (f64, &'static str)>, BTreeMap<String, u64>) {
    let mut out = BTreeMap::new();
    let disks = cfg.get("DISKS").map(String::as_str).unwrap_or("/,/data");
    for d in disks.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(pct) = disk_used_pct(d) {
            let lv = level(pct, cfg_f64(cfg, "DISK_WARN", 85.0), cfg_f64(cfg, "DISK_CRIT", 95.0));
            out.insert(format!("disk {d}"), (pct.round(), lv));
        }
    }
    let m = meminfo();
    let total = *m.get("MemTotal").unwrap_or(&1).max(&1) as f64;
    let avail = 100.0 * (*m.get("MemAvailable").unwrap_or(&0) as f64) / total;
    out.insert(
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
        let rate = (pswpin.saturating_sub(prev_in) as f64) * (page_size() as f64)
            / (1024.0 * 1024.0)
            / (now - prev_t);
        let k = if relax.contains("swap in") { 0.5 } else { 1.0 };
        let lv = level(
            rate,
            k * cfg_f64(cfg, "SWAPIN_WARN", 2.0),
            k * cfg_f64(cfg, "SWAPIN_CRIT", 20.0),
        );
        out.insert("swap in".to_string(), ((rate * 10.0).round() / 10.0, lv));
    }
    let mut vm = BTreeMap::new();
    vm.insert("pswpin".to_string(), JVal::Num(pswpin as f64));
    vm.insert("t".to_string(), JVal::Num(now));
    st.insert("_vm".to_string(), JVal::Obj(vm));
    (out, m)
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

fn failed_units() -> Vec<String> {
    let out = run_cmd_stdout(
        "systemctl",
        &["--user", "list-units", "--failed", "--plain", "--no-legend", "klaw-*"],
    );
    out.lines()
        .filter_map(|l| l.split_whitespace().next())
        .map(String::from)
        .collect()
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

fn prune_stale_keys(st: &mut BTreeMap<String, JVal>, vals: &BTreeMap<String, (f64, &'static str)>) {
    let stale: Vec<String> = st
        .keys()
        .filter(|k| {
            k.as_str() != "_vm"
                && (k.starts_with("disk ") || k.starts_with("mem ") || k.starts_with("swap"))
                && !vals.contains_key(k.trim_end_matches(|c| c == '@' || c == '?'))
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

fn relieve(
    cfg: &BTreeMap<String, String>,
    vals: &BTreeMap<String, (f64, &'static str)>,
    st: &mut BTreeMap<String, JVal>,
) -> Vec<String> {
    let mut did = Vec::new();
    if cfg.get("RELIEF").map(String::as_str).unwrap_or("1") != "1" {
        return did;
    }
    let mem_lv = rank(vals.get("mem avail").map(|x| x.1).unwrap_or("ok"));
    let mem_warn = mem_lv >= 1;
    let mem_crit = mem_lv >= 2;
    let swap_crit = matches!(vals.get("swap in").map(|x| x.1).unwrap_or("ok"), "crit" | "fatal");

    let lock = cfg.get("QUEUE_LOCK").cloned().unwrap_or_else(|| {
        read_env_file(&home_dir().join(".config/klaw/queue.env"))
            .get("QUEUE_LOCK")
            .cloned()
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
            }
        } else if !(mem_warn || swap_crit)
            && pause.exists()
            && fs::read_to_string(&pause).unwrap_or_default().starts_with("klaw-status")
        {
            let _ = fs::remove_file(&pause);
            did.push("빌드 줄: 다시 받음".to_string());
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
                frozen.push(u);
            }
        }
    } else if !frozen.is_empty() {
        let n = frozen.len();
        for u in &frozen {
            let _ = run_cmd("systemctl", &["--user", "thaw", u]);
        }
        did.push(format!("녹임: {n}개"));
        frozen.clear();
    }
    st.insert("frozen".to_string(), JVal::Arr(frozen.into_iter().map(JVal::Str).collect()));
    did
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

fn main() {
    let cli_args: Vec<String> = env::args().skip(1).collect();
    let mode = match parse_mode(&cli_args) {
        Ok(StatusMode::Help) => {
            println!("{STATUS_USAGE}");
            return;
        }
        Ok(m) => m,
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    };
    let home = home_dir();
    let mut cfg = read_env_file(&home.join(".config/klaw/health.env"));
    cfg.extend(read_env_file(&home.join(".config/klaw/status.env")));
    let state_path = home.join(".local/state/klaw/status.json");
    let mut st: BTreeMap<String, JVal> = fs::read_to_string(&state_path)
        .ok()
        .and_then(|s| parse_json(&s))
        .and_then(|v| v.as_obj().cloned())
        .unwrap_or_default();

    let now = now_unix();
    let relax_set: BTreeSet<&str> = ["mem avail", "swap in"].into_iter().collect();
    let mut st_clone = st.clone();
    let (relaxed, _) = measure(&cfg, &mut st_clone, &relax_set);
    let (raw, _) = measure(&cfg, &mut st, &BTreeSet::new());
    let vals = if mode == StatusMode::Check {
        settle(&cfg, &raw, &relaxed, &mut st, now)
    } else {
        raw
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
        let did = relieve(&cfg, &vals, &mut st);
        if !did.is_empty() && changed.is_empty() {
            notify_discord(&cfg, "🛠️ 서버 자원 덜어 냄", YELLOW, &did);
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
            if notify_discord(&cfg, title, color, &lines) || !cfg.contains_key("DCARD_DIR") {
                for (k, _, lv, _) in &changed {
                    st.insert(k.clone(), JVal::Str((*lv).to_string()));
                    st.insert(format!("{k}@"), JVal::Num(now));
                }
            }
        }
        prune_stale_keys(&mut st, &vals);
    }

    let (head, queue_err) = queue_status();
    let fails = failed_units();
    // 빌드 줄을 읽지 못한 사실이 하루 요약까지 숨는 것을 막는다 (#805). 유닛을 매번 failed 로
    // 만들면 타이머 주기(2분)마다 실패 알림이 오므로, 상태가 바뀔 때 한 번만 알린다.
    if mode == StatusMode::Check {
        let prev_q = st.get("queue").and_then(JVal::as_str).unwrap_or("ok").to_string();
        let q_state = if queue_err.is_some() { "fail" } else { "ok" };
        if q_state != prev_q {
            let (title, color, line_q) = match (&queue_err, q_state) {
                (Some(e), _) => (
                    "🟡 빌드 줄 상태를 읽지 못함",
                    YELLOW,
                    format!("빌드 줄: {e} (PATH 에 ~/.local/bin 이 있는지 보세요)"),
                ),
                _ => ("🟢 빌드 줄 상태 복구됨", GREEN, format!("빌드 줄: {head}")),
            };
            if notify_discord(&cfg, title, color, &[line_q]) || !cfg.contains_key("DCARD_DIR") {
                st.insert("queue".to_string(), JVal::Str(q_state.to_string()));
            }
        }
    }
    let metrics: Vec<String> = vals.iter().map(|(k, (v, _))| label(k, *v)).collect();
    let line = format!(
        "{} · 빌드 줄: {}{} · 실패한 klaw 유닛: {}",
        metrics.join(" · "),
        head,
        match &queue_err {
            Some(e) => format!(" ({e})"),
            None => String::new(),
        },
        if fails.is_empty() { "없음".to_string() } else { fails.join(", ") }
    );
    if mode == StatusMode::Daily {
        let bad = vals.values().any(|(_, lv)| *lv != "ok") || !fails.is_empty() || queue_err.is_some();
        notify_discord(&cfg, "📋 서버 하루 요약", if bad { YELLOW } else { GREEN }, &[line.clone()]);
    }
    println!("{line}");
    if mode == StatusMode::Check {
        let _ = write_atomic(&state_path, &JVal::Obj(st).to_json());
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

        prune_stale_keys(&mut st, &vals);
        assert!(st.contains_key("disk /"));
        assert!(st.contains_key("_vm"));
        assert!(st.contains_key("frozen"));
        assert!(!st.contains_key("disk /old"));
        assert!(!st.contains_key("disk /old@"));
        assert!(!st.contains_key("disk /old?"));
        assert!(!st.contains_key("swap in"));
    }
}
