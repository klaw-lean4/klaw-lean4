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

/// `MemAvailable:` 를 MB 로 읽는다. 항목이 없거나 값을 읽지 못하면 `None`(#657).
///
/// 누락을 `0` 으로 돌려주면 `raw_level` 이 곧바로 `crit` 로 전이해, 압력이 `0.00` 이어도
/// 대상 cgroup 을 얼리고 유닛을 내린다. 읽지 못한 표본은 판정하지 않는 것이 맞다.
pub fn parse_meminfo(text: &str) -> Option<i64> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemAvailable:") {
            let kb = rest.split_whitespace().next()?.parse::<i64>().ok()?;
            if kb < 0 {
                return None;
            }
            return Some(kb / 1024);
        }
    }
    None
}

pub fn read_sample(pressure: &Path, meminfo: &Path) -> std::io::Result<Sample> {
    let (some, full) = parse_pressure(&fs::read_to_string(pressure)?);
    let text = fs::read_to_string(meminfo)?;
    let avail = parse_meminfo(&text).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "{} 에서 MemAvailable 항목을 읽지 못했습니다(단계 판정을 건너뜁니다)",
                meminfo.display()
            ),
        )
    })?;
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

/// `--notify-cmd` 문자열을 실행 파일과 인자로 나눈다. 셸을 거치지 않는다.
pub fn split_command(cmd: &str) -> Option<(String, Vec<String>)> {
    let mut parts = cmd.split_whitespace();
    let prog = parts.next()?;
    Some((prog.to_string(), parts.map(str::to_string).collect()))
}

fn fire_notify(cmd: &str, payload: &str, dry: bool) {
    if dry || cmd.trim().is_empty() {
        return;
    }
    // 인자가 붙은 `--notify-cmd` 도 실행하고, 실패는 조용히 삼키지 않고 표준 오류에 남긴다(#657).
    let Some((prog, argv)) = split_command(cmd) else {
        return;
    };
    match Command::new(&prog)
        .args(&argv)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            if let Some(mut stdin) = child.stdin.take() {
                if let Err(e) = stdin.write_all(payload.as_bytes()) {
                    eprintln!("psi_guard: 알림 명령에 상태를 전달하지 못했습니다: {cmd}: {e}");
                }
            }
            match child.wait() {
                Ok(st) if !st.success() => {
                    eprintln!("psi_guard: 알림 명령이 실패했습니다: {cmd} ({st})")
                }
                Ok(_) => {}
                Err(e) => eprintln!("psi_guard: 알림 명령 종료를 기다리지 못했습니다: {cmd}: {e}"),
            }
        }
        Err(e) => eprintln!("psi_guard: 알림 명령을 실행할 수 없습니다: {cmd}: {e}"),
    }
}

pub const USAGE: &str = "쓰기: klaw-psi-guard [--freeze <cgroup>]... [--stop <unit>]... [--interval 초] [--calm-secs 초] [--status <경로>] [--notify-cmd <명령>] [--pressure <경로>] [--meminfo <경로>] [--once] [--release] [--dry-run] | --help";

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub freeze_targets: Vec<String>,
    pub stop_targets: Vec<String>,
    pub interval: f64,
    pub calm_secs: f64,
    pub status_file: String,
    pub notify_cmd: String,
    pub pressure: PathBuf,
    pub meminfo: PathBuf,
    pub once: bool,
    pub release: bool,
    pub dry_run: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            freeze_targets: Vec::new(),
            stop_targets: Vec::new(),
            interval: 2.0,
            calm_secs: 60.0,
            status_file: String::new(),
            notify_cmd: String::new(),
            pressure: PathBuf::from("/proc/pressure/memory"),
            meminfo: PathBuf::from("/proc/meminfo"),
            once: false,
            release: false,
            dry_run: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgError {
    /// `--help`/`-h`: 사용법을 보여 주고 부작용 없이 끝난다.
    Help,
    /// 그 밖의 잘못된 인자: 동결·유닛 중지 같은 부작용 전에 종료 코드 2로 거부한다.
    Invalid(String),
}

fn take_value(args: &[String], i: &mut usize, flag: &str) -> Result<String, ArgError> {
    match args.get(*i + 1) {
        Some(v) if !v.is_empty() && !v.starts_with('-') => {
            *i += 1;
            Ok(v.clone())
        }
        _ => Err(ArgError::Invalid(format!("{flag} 다음에 값이 필요합니다"))),
    }
}

fn positive_secs(flag: &str, raw: &str) -> Result<f64, ArgError> {
    match raw.parse::<f64>() {
        Ok(v) if v.is_finite() && v > 0.0 => Ok(v),
        _ => Err(ArgError::Invalid(format!(
            "{flag} 값이 잘못되었습니다(0보다 큰 초): {raw}"
        ))),
    }
}

/// 인자를 해석한다. 모르는 플래그·값 없는 플래그·잘못된 숫자를 침묵 속에 넘기지 않는다(#657).
pub fn parse_args(args: &[String]) -> Result<Config, ArgError> {
    let mut cfg = Config::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => return Err(ArgError::Help),
            "--freeze" => {
                let v = take_value(args, &mut i, "--freeze")?;
                cfg.freeze_targets.push(v);
            }
            "--stop" => {
                let v = take_value(args, &mut i, "--stop")?;
                cfg.stop_targets.push(v);
            }
            "--interval" => {
                let raw = take_value(args, &mut i, "--interval")?;
                cfg.interval = positive_secs("--interval", &raw)?;
            }
            "--calm-secs" => {
                let raw = take_value(args, &mut i, "--calm-secs")?;
                cfg.calm_secs = positive_secs("--calm-secs", &raw)?;
            }
            "--status" => cfg.status_file = take_value(args, &mut i, "--status")?,
            "--notify-cmd" => cfg.notify_cmd = take_value(args, &mut i, "--notify-cmd")?,
            "--pressure" => cfg.pressure = PathBuf::from(take_value(args, &mut i, "--pressure")?),
            "--meminfo" => cfg.meminfo = PathBuf::from(take_value(args, &mut i, "--meminfo")?),
            "--once" => cfg.once = true,
            "--release" => cfg.release = true,
            "--dry-run" => cfg.dry_run = true,
            other => return Err(ArgError::Invalid(format!("알 수 없는 인자: {other}"))),
        }
        i += 1;
    }
    Ok(cfg)
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let cfg = match parse_args(&args) {
        Ok(c) => c,
        Err(ArgError::Help) => {
            eprintln!("{USAGE}");
            return;
        }
        Err(ArgError::Invalid(msg)) => {
            eprintln!("klaw-psi-guard: {msg}");
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    let Config {
        freeze_targets,
        stop_targets,
        interval,
        calm_secs,
        status_file,
        notify_cmd,
        pressure,
        meminfo,
        once,
        release,
        dry_run,
    } = cfg;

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
            Some(4096)
        );
        // MemAvailable 이 없거나 값이 깨지면 0 MB 가 아니라 '읽지 못한 표본'이다(#657)
        assert_eq!(parse_meminfo("MemTotal: 48000000 kB\nMemFree: 1000 kB\n"), None);
        assert_eq!(parse_meminfo("MemAvailable: abc kB\n"), None);
        assert_eq!(parse_meminfo(""), None);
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

    fn write_sample_file(tag: &str, name: &str, body: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("klaw_psi_guard_{tag}_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let p = dir.join(name);
        fs::write(&p, body).unwrap();
        p
    }

    #[test]
    fn test_issue_657_missing_memavailable_is_not_zero_mb() {
        let pressure = write_sample_file(
            "657p",
            "pressure",
            "some avg10=0.00 avg60=0.00 avg300=0.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n",
        );
        let meminfo = write_sample_file("657m", "meminfo", "MemTotal: 48000000 kB\nMemFree: 40000000 kB\n");

        // `MemAvailable:` 가 없는 표본은 '가용 0 MB'가 아니라 '읽을 수 없는 표본'이어야 한다(#657).
        match read_sample(&pressure, &meminfo) {
            Ok(s) => panic!(
                "MemAvailable 누락 표본이 avail_mb={} 로 통과했고 단계는 {:?} 가 된다",
                s.avail_mb,
                raw_level(s, &Thresholds::default())
            ),
            Err(e) => assert!(
                !e.to_string().is_empty(),
                "표본 오류에 이유가 있어야 한다"
            ),
        }
    }

    #[test]
    fn test_issue_657_arg_parser_rejects_unknown_and_bad_values() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        assert_eq!(parse_args(&a(&["--help"])), Err(ArgError::Help));
        assert_eq!(parse_args(&a(&["-h"])), Err(ArgError::Help));
        // 오타 플래그는 동결·유닛 중지보다 앞에서 거부된다
        assert!(matches!(parse_args(&a(&["--dryrun"])), Err(ArgError::Invalid(_))));
        assert!(matches!(parse_args(&a(&["--interval", "abc"])), Err(ArgError::Invalid(_))));
        assert!(matches!(parse_args(&a(&["--interval", "0"])), Err(ArgError::Invalid(_))));
        assert!(matches!(parse_args(&a(&["--calm-secs", "-5"])), Err(ArgError::Invalid(_))));
        assert!(matches!(parse_args(&a(&["--freeze"])), Err(ArgError::Invalid(_))));
        assert!(matches!(parse_args(&a(&["--freeze", "--stop", "u"])), Err(ArgError::Invalid(_))));
        assert!(matches!(parse_args(&a(&["once"])), Err(ArgError::Invalid(_))));

        let ok = parse_args(&a(&[
            "--freeze",
            "app.slice/build.service",
            "--freeze",
            "app.slice/db.service",
            "--stop",
            "search.service",
            "--interval",
            "2.5",
            "--calm-secs",
            "30",
            "--once",
            "--dry-run",
            "--notify-cmd",
            "/opt/bin/notify --tag x",
        ]))
        .expect("정상 인자");
        assert_eq!(ok.freeze_targets, vec!["app.slice/build.service", "app.slice/db.service"]);
        assert_eq!(ok.stop_targets, vec!["search.service"]);
        assert_eq!(ok.interval, 2.5);
        assert_eq!(ok.calm_secs, 30.0);
        assert!(ok.once && ok.dry_run && !ok.release);
        assert_eq!(ok.notify_cmd, "/opt/bin/notify --tag x");
    }

    #[test]
    fn test_issue_657_split_command_keeps_arguments() {
        assert_eq!(
            split_command("/opt/bin/notify"),
            Some(("/opt/bin/notify".to_string(), vec![]))
        );
        assert_eq!(
            split_command("  /opt/bin/notify   --tag value  "),
            Some(("/opt/bin/notify".to_string(), vec!["--tag".to_string(), "value".to_string()]))
        );
        assert_eq!(split_command("   "), None);
        assert_eq!(split_command(""), None);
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
