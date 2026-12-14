//! 메모리 압력(PSI) 감시기 — OOM으로 서버가 먹통이 되기 전에 우리 계정의 빌드만 먼저 멈춘다 (#150).
//! Python `ops/server/bin/psi_guard.py`의 Rust 포팅.

use klaw_ops::{install_stop_handlers, json_escape, now_unix, stop_requested};
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub some_avg10: f64,
    pub full_avg10: f64,
    pub avail_mb: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct Thresholds {
    pub warn_some: f64,
    pub warn_avail_mb: i64,
    pub crit_full: f64,
    pub crit_avail_mb: i64,
    pub ok_some: f64,
    pub ok_full: f64,
    pub ok_avail_mb: i64,
    pub psi_gate_avail_mb: i64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            warn_some: 10.0,
            warn_avail_mb: 6144,
            crit_full: 5.0,
            crit_avail_mb: 2560,
            ok_some: 3.0,
            ok_full: 1.0,
            ok_avail_mb: 8192,
            psi_gate_avail_mb: 16384,
        }
    }
}

pub fn parse_pressure(text: &str) -> (f64, f64) {
    let (mut some, mut full) = (0.0, 0.0);
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(kind) = parts.next() else { continue };
        for kv in parts {
            if let Some((k, v)) = kv.split_once('=') {
                if k == "avg10" {
                    if let Ok(val) = v.parse::<f64>() {
                        if kind == "some" {
                            some = val;
                        } else if kind == "full" {
                            full = val;
                        }
                    }
                }
            }
        }
    }
    (some, full)
}

pub fn parse_meminfo(text: &str) -> i64 {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemAvailable:") {
            if let Some(tok) = rest.split_whitespace().next() {
                if let Ok(kb) = tok.parse::<i64>() {
                    return kb / 1024;
                }
            }
        }
    }
    0
}

pub fn read_sample(pressure: &Path, meminfo: &Path) -> std::io::Result<Sample> {
    let (some, full) = parse_pressure(&fs::read_to_string(pressure)?);
    let avail = parse_meminfo(&fs::read_to_string(meminfo)?);
    Ok(Sample {
        some_avg10: some,
        full_avg10: full,
        avail_mb: avail,
    })
}

pub fn raw_level(s: Sample, t: &Thresholds) -> &'static str {
    let use_psi = s.avail_mb < t.psi_gate_avail_mb;
    if s.avail_mb <= t.crit_avail_mb || (use_psi && s.full_avg10 >= t.crit_full) {
        "crit"
    } else if s.avail_mb <= t.warn_avail_mb || (use_psi && s.some_avg10 >= t.warn_some) {
        "warn"
    } else {
        "ok"
    }
}

fn rank(lv: &str) -> u8 {
    match lv {
        "ok" => 0,
        "warn" => 1,
        "crit" => 2,
        _ => 0,
    }
}

pub fn next_level(
    current: &str,
    s: Sample,
    t: &Thresholds,
    calm_since: Option<f64>,
    now: f64,
    calm_secs: f64,
) -> (&'static str, Option<f64>) {
    let cur: &'static str = match current {
        "warn" => "warn",
        "crit" => "crit",
        _ => "ok",
    };
    let raw = raw_level(s, t);
    if rank(raw) > rank(cur) {
        return (raw, None);
    }
    let use_psi = s.avail_mb < t.psi_gate_avail_mb;
    let calm = s.avail_mb >= t.ok_avail_mb
        && (!use_psi || (s.some_avg10 <= t.ok_some && s.full_avg10 <= t.ok_full));
    if cur == "ok" {
        return ("ok", None);
    }
    if calm {
        let since = calm_since.unwrap_or(now);
        if now - since >= calm_secs {
            return ("ok", None);
        }
        return (cur, Some(since));
    }
    (cur, None)
}

fn cgroup_root() -> PathBuf {
    if let Ok(over) = env::var("KLAW_PSI_CGROUP_ROOT") {
        if !over.is_empty() {
            return PathBuf::from(over);
        }
    }
    if let Ok(text) = fs::read_to_string("/proc/self/cgroup") {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("0::") {
                if let Some(pos) = rest.find(".service/") {
                    return Path::new("/sys/fs/cgroup").join(rest[..pos + 8].trim_start_matches('/'));
                }
                if let Some(parent) = Path::new(rest).parent() {
                    return Path::new("/sys/fs/cgroup")
                        .join(parent.to_string_lossy().trim_start_matches('/'));
                }
            }
        }
    }
    PathBuf::from("/sys/fs/cgroup")
}

fn freeze_file(root: &Path, target: &str) -> PathBuf {
    let p = Path::new(target);
    if p.is_absolute() {
        p.join("cgroup.freeze")
    } else {
        root.join(target).join("cgroup.freeze")
    }
}

fn set_freeze(root: &Path, target: &str, value: bool, dry: bool) -> bool {
    let f = freeze_file(root, target);
    if !f.exists() {
        return false;
    }
    if dry {
        return true;
    }
    fs::write(f, if value { "1" } else { "0" }).is_ok()
}

fn user_unit(action: &str, unit: &str, dry: bool) -> bool {
    if dry {
        return true;
    }
    Command::new("systemctl")
        .args(["--user", action, unit])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn status_payload(
    level: &str,
    prev: &str,
    s: Sample,
    actions: &[String],
    frozen: &[String],
    stopped: &[String],
) -> String {
    let fmt_arr = |v: &[String]| -> String {
        let items: Vec<String> = v.iter().map(|x| json_escape(x)).collect();
        format!("[{}]", items.join(","))
    };
    format!(
        "{{\"level\":{},\"prev\":{},\"some_avg10\":{:.2},\"full_avg10\":{:.2},\"avail_mb\":{},\"actions\":{},\"frozen\":{},\"stopped\":{},\"ts\":{}}}",
        json_escape(level),
        json_escape(prev),
        s.some_avg10,
        s.full_avg10,
        s.avail_mb,
        fmt_arr(actions),
        fmt_arr(frozen),
        fmt_arr(stopped),
        now_unix() as i64
    )
}

fn fire_notify(cmd: &str, payload: &str, dry: bool) {
    if cmd.is_empty() || dry {
        return;
    }
    if let Ok(mut child) = Command::new(cmd)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(payload.as_bytes());
        }
        let _ = child.wait();
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut freeze_targets: Vec<String> = Vec::new();
    let mut stop_targets: Vec<String> = Vec::new();
    let mut interval = 2.0f64;
    let mut calm_secs = 60.0f64;
    let mut status_file = String::new();
    let mut notify_cmd = String::new();
    let mut pressure = PathBuf::from("/proc/pressure/memory");
    let mut meminfo = PathBuf::from("/proc/meminfo");
    let mut once = false;
    let mut release = false;
    let mut dry_run = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--freeze" => {
                i += 1;
                if i < args.len() {
                    freeze_targets.push(args[i].clone());
                }
            }
            "--stop" => {
                i += 1;
                if i < args.len() {
                    stop_targets.push(args[i].clone());
                }
            }
            "--interval" => {
                i += 1;
                if i < args.len() {
                    interval = args[i].parse().unwrap_or(2.0);
                }
            }
            "--calm-secs" => {
                i += 1;
                if i < args.len() {
                    calm_secs = args[i].parse().unwrap_or(60.0);
                }
            }
            "--status" => {
                i += 1;
                if i < args.len() {
                    status_file = args[i].clone();
                }
            }
            "--notify-cmd" => {
                i += 1;
                if i < args.len() {
                    notify_cmd = args[i].clone();
                }
            }
            "--pressure" => {
                i += 1;
                if i < args.len() {
                    pressure = PathBuf::from(&args[i]);
                }
            }
            "--meminfo" => {
                i += 1;
                if i < args.len() {
                    meminfo = PathBuf::from(&args[i]);
                }
            }
            "--once" => once = true,
            "--release" => release = true,
            "--dry-run" => dry_run = true,
            _ => {}
        }
        i += 1;
    }

    let root = cgroup_root();
    if release {
        for t in &freeze_targets {
            if set_freeze(&root, t, false, dry_run) {
                println!("psi_guard: {t} 풀림 (--release)");
            }
        }
        return;
    }

    install_stop_handlers();
    let thresholds = Thresholds::default();
    let mut level: &'static str = "ok";
    let mut calm_since: Option<f64> = None;
    let mut frozen: BTreeSet<String> = BTreeSet::new();
    let mut stopped: BTreeSet<String> = BTreeSet::new();
    let start = Instant::now();

    // 시작 때 이전 실행이 남긴 멈춤을 먼저 푼다
    for t in &freeze_targets {
        set_freeze(&root, t, false, dry_run);
    }

    while !stop_requested() {
        let now = start.elapsed().as_secs_f64();
        match read_sample(&pressure, &meminfo) {
            Ok(s) => {
                let (nxt, new_calm) = next_level(level, s, &thresholds, calm_since, now, calm_secs);
                calm_since = new_calm;
                let mut actions: Vec<String> = Vec::new();
                if nxt == "crit" {
                    for t in &freeze_targets {
                        if !frozen.contains(t) && set_freeze(&root, t, true, dry_run) {
                            frozen.insert(t.clone());
                            actions.push(format!("{t} 멈춤"));
                        }
                    }
                    for u in &stop_targets {
                        if !stopped.contains(u) && user_unit("stop", u, dry_run) {
                            stopped.insert(u.clone());
                            actions.push(format!("{u} 내림"));
                        }
                    }
                } else if nxt == "ok" && (!frozen.is_empty() || !stopped.is_empty()) {
                    for t in frozen.iter().cloned().collect::<Vec<_>>() {
                        if set_freeze(&root, &t, false, dry_run) {
                            frozen.remove(&t);
                            actions.push(format!("{t} 풀림"));
                        }
                    }
                    for u in stopped.iter().cloned().collect::<Vec<_>>() {
                        if user_unit("start", &u, dry_run) {
                            stopped.remove(&u);
                            actions.push(format!("{u} 다시 띄움"));
                        }
                    }
                }
                if nxt != level || !actions.is_empty() || once {
                    let fv: Vec<String> = frozen.iter().cloned().collect();
                    let sv: Vec<String> = stopped.iter().cloned().collect();
                    let payload = status_payload(nxt, level, s, &actions, &fv, &sv);
                    println!("{payload}");
                    if !status_file.is_empty() && !dry_run {
                        let _ = fs::write(&status_file, &payload);
                    }
                    if nxt != level {
                        fire_notify(&notify_cmd, &payload, dry_run);
                    }
                    level = nxt;
                }
            }
            Err(e) => {
                eprintln!("psi_guard: 표본 읽기 실패: {e}");
            }
        }
        if once {
            break;
        }
        // 시그널에 빠르게 반응하도록 50ms 단위로 분할 대기
        let sleep_ms = (interval * 1000.0).max(50.0) as u64;
        let mut waited = 0u64;
        while waited < sleep_ms && !stop_requested() {
            let chunk = (sleep_ms - waited).min(50);
            thread::sleep(Duration::from_millis(chunk));
            waited += chunk;
        }
    }

    // 종료 시 멈춘 cgroup을 모두 푼다
    for t in &freeze_targets {
        set_freeze(&root, t, false, dry_run);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use klaw_ops::parse_json;

    #[test]
    fn test_parse_pressure_and_meminfo() {
        let p = "some avg10=12.50 avg60=3.00 avg300=1.00 total=22\nfull avg10=0.40 avg60=0.00 avg300=0.00 total=19\n";
        assert_eq!(parse_pressure(p), (12.5, 0.4));
        assert_eq!(
            parse_meminfo("MemTotal: 48000000 kB\nMemAvailable: 4194304 kB\n"),
            4096
        );
    }

    #[test]
    fn test_levels_and_hysteresis() {
        let t = Thresholds::default();
        let calm = Sample { some_avg10: 0.0, full_avg10: 0.0, avail_mb: 40000 };
        let warn = Sample { some_avg10: 12.0, full_avg10: 0.0, avail_mb: 12000 };
        let low = Sample { some_avg10: 0.0, full_avg10: 0.0, avail_mb: 5000 };
        let crit = Sample { some_avg10: 30.0, full_avg10: 8.0, avail_mb: 12000 };

        assert_eq!(raw_level(calm, &t), "ok");
        assert_eq!(raw_level(warn, &t), "warn");
        assert_eq!(raw_level(low, &t), "warn");
        assert_eq!(raw_level(crit, &t), "crit");
        assert_eq!(raw_level(Sample { some_avg10: 0.0, full_avg10: 0.0, avail_mb: 2000 }, &t), "crit");
        assert_eq!(raw_level(Sample { some_avg10: 30.0, full_avg10: 8.0, avail_mb: 40000 }, &t), "ok");

        assert_eq!(next_level("ok", crit, &t, None, 0.0, 60.0), ("crit", None));
        assert_eq!(
            next_level("crit", Sample { some_avg10: 8.0, full_avg10: 0.0, avail_mb: 12000 }, &t, None, 0.0, 60.0),
            ("crit", None)
        );
        let (lvl, since) = next_level("crit", calm, &t, None, 100.0, 60.0);
        assert_eq!((lvl, since), ("crit", Some(100.0)));
        assert_eq!(next_level("crit", calm, &t, since, 130.0, 60.0), ("crit", Some(100.0)));
        assert_eq!(next_level("crit", calm, &t, since, 160.0, 60.0), ("ok", None));

        // 가용 메모리가 넉넉하면 PSI가 남아 있어도 calm 초 뒤 ok (#295)
        let rich_psi = Sample { some_avg10: 1.0, full_avg10: 7.0, avail_mb: 40000 };
        let (lvl, since) = next_level("crit", rich_psi, &t, None, 100.0, 60.0);
        assert_eq!((lvl, since), ("crit", Some(100.0)));
        assert_eq!(next_level("crit", rich_psi, &t, since, 160.0, 60.0), ("ok", None));
        assert_eq!(
            next_level("crit", Sample { some_avg10: 1.0, full_avg10: 7.0, avail_mb: 12000 }, &t, None, 100.0, 60.0),
            ("crit", None)
        );
        assert_eq!(next_level("warn", warn, &t, Some(100.0), 130.0, 60.0), ("warn", None));
    }

    #[test]
    fn test_status_payload_json() {
        let warn = Sample { some_avg10: 12.0, full_avg10: 0.0, avail_mb: 12000 };
        let s = status_payload("warn", "ok", warn, &["x 멈춤".into()], &["x".into()], &[]);
        let v = parse_json(&s).expect("valid json");
        assert_eq!(v.get("level").and_then(|x| x.as_str()), Some("warn"));
        assert_eq!(v.get("prev").and_then(|x| x.as_str()), Some("ok"));
        assert_eq!(v.get("some_avg10").and_then(|x| x.as_f64()), Some(12.0));
    }
}
