//! #805 재현: `ops/server/systemd/` 유닛과 `ops/server/install.sh` 의 침묵 구간.
//!
//! 이 시험은 유닛 본문을 호출부(`install.sh`, 바이너리 인자)와 대조한다. 지금 서버에서 무엇이
//! 도는지를 보는 시험이 아니라, 저장소가 배포하는 정의 자체가 다음을 지키는지 본다.
//!
//! - `Type=oneshot` 인데 `TimeoutStartSec` 가 없으면 프로세스가 멈출 때 유닛이 영원히 `activating` 에 남는다.
//! - `Restart=always` 인데 `StartLimit*` 가 없거나 재시작 간격으로는 닿지 않으면 무한 재시작 루프가 된다.
//! - 폴링 루프가 살아 있는 채 멈추면 `WatchdogSec` 없이는 재시작되지 않는다.
//! - 타이머에 `AccuracySec` 가 없으면 기본 1분 오차가 설명의 주기를 흔든다.
//! - `ExecStart` 의 `$PSI_ARGS` 는 systemd 단어 분리라 따옴표가 통하지 않는다.
//! - 실패는 하루 요약까지 아무 데도 남지 않는다.
//!
//! 실행: `cargo test --manifest-path ops/server/klaw-ops-rs/Cargo.toml systemd_units_805`

use std::env;
use std::fs;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static SEQ: AtomicU64 = AtomicU64::new(1);

const NOTIFIER_UNIT: &str = "klaw-unit-failure@.service";
const NOTIFIER_WIRING: &str = "klaw-unit-failure@%n.service";

fn ops_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("ops/server/klaw-ops-rs 의 부모가 ops/server")
        .to_path_buf()
}

fn units_dir() -> PathBuf {
    ops_dir().join("systemd")
}

fn unit_text(name: &str) -> String {
    let p = units_dir().join(name);
    fs::read_to_string(&p).unwrap_or_else(|e| panic!("{} 를 읽지 못했다: {e}", p.display()))
}

fn unit_names(ext: &str) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(units_dir())
        .expect("systemd 폴더")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(ext))
        .collect();
    v.sort();
    assert!(!v.is_empty(), "systemd/{ext} 파일이 없다");
    v
}

fn service_names() -> Vec<String> {
    unit_names(".service")
}

fn timer_names() -> Vec<String> {
    unit_names(".timer")
}

/// `[절]` 안의 `키=값` 을 모두 돌려준다. 같은 키가 여러 번이면 모두 담는다(마지막 값이 이긴다).
fn entries(text: &str, section: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut current = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            current = line[1..line.len() - 1].to_string();
            continue;
        }
        if current != section {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            out.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    out
}

fn get(text: &str, section: &str, key: &str) -> Option<String> {
    entries(text, section)
        .into_iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v)
        .next_back()
}

fn has(text: &str, section: &str, key: &str) -> bool {
    get(text, section, key).is_some()
}

/// systemd 시간 표기(`90s`, `4min`, `1h 30min`, `0`)를 초로 푼다.
fn dur_secs(v: &str) -> f64 {
    let mut total = 0.0f64;
    let mut num = String::new();
    let mut unit = String::new();
    let push = |total: &mut f64, num: &str, unit: &str| -> Result<(), String> {
        if num.is_empty() {
            return Ok(());
        }
        let n: f64 = num
            .parse()
            .map_err(|_| format!("시간 값이 아니다: {num}{unit}"))?;
        let mult = match unit {
            "" | "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
            "ms" => 0.001,
            "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            "h" | "hr" | "hour" | "hours" => 3600.0,
            "d" | "day" | "days" => 86400.0,
            // 메모리 크기(systemd.resource-control). 같은 단위끼리만 견주므로 절대값은 상관없다.
            "K" => 1024.0,
            "M" => 1024.0 * 1024.0,
            "G" => 1024.0 * 1024.0 * 1024.0,
            "T" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
            other => return Err(format!("모르는 단위: {other}")),
        };
        *total += n * mult;
        Ok(())
    };
    for c in v.chars() {
        if c.is_ascii_digit() || c == '.' {
            if !unit.is_empty() {
                push(&mut total, &num, &unit).unwrap_or_else(|e| panic!("{e}"));
                num.clear();
                unit.clear();
            }
            num.push(c);
        } else if c.is_ascii_alphabetic() {
            unit.push(c);
        } else if c == ' ' {
            push(&mut total, &num, &unit).unwrap_or_else(|e| panic!("{e}"));
            num.clear();
            unit.clear();
        } else {
            panic!("시간 값에 낯선 글자 {c:?}: {v}");
        }
    }
    push(&mut total, &num, &unit).unwrap_or_else(|e| panic!("{e}"));
    total
}

fn dur(text: &str, section: &str, key: &str) -> Option<f64> {
    get(text, section, key).map(|v| dur_secs(&v))
}

/// `{service,timer}` 꼴 중괄호를 펼친다(중첩 없음).
fn expand_braces(text: &str) -> String {
    let mut from = 0;
    while let Some(rel) = text[from..].find('{') {
        let open = from + rel;
        let Some(rel_close) = text[open..].find('}') else {
            break;
        };
        let close = open + rel_close;
        let options = &text[open + 1..close];
        if options.contains(',') {
            let prefix = &text[..open];
            let tail = &text[close + 1..];
            let mut out = String::new();
            for o in options.split(',') {
                out.push_str(&expand_braces(&format!("{prefix}{o}{tail}")));
                out.push('\n');
            }
            return out;
        }
        from = close + 1;
    }
    text.to_string()
}

struct Installer {
    install_part: String,
    uninstall_part: String,
}

/// 줄 끝 `\` 로 이어진 문장을 한 줄로 붙인다(한 명령이 여러 줄에 걸쳐 있어도 찾을 수 있게).

fn flatten(script: &str) -> String {
    script.replace("\\\n", " ")
}

fn installer() -> Installer {
    let p = ops_dir().join("install.sh");
    let text = fs::read_to_string(&p).unwrap_or_else(|e| panic!("{} 를 읽지 못했다: {e}", p.display()));
    let marker = "if [ \"${1:-}\" = \"--uninstall\" ]; then";
    let start = text
        .find(marker)
        .unwrap_or_else(|| panic!("install.sh 에 --uninstall 갈래가 없다"));
    let rest = &text[start + marker.len()..];
    let end = rest
        .find("\nfi\n")
        .unwrap_or_else(|| panic!("--uninstall 갈래의 끝(fi)을 찾지 못했다"));
    let uninstall_part = expand_braces(&flatten(&rest[..end]));
    let install_part = format!(
        "{}\n{}",
        expand_braces(&flatten(&text[..start])),
        expand_braces(&flatten(&rest[end..]))
    );
    Installer {
        install_part,
        uninstall_part,
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "klaw_ops_805_{tag}_{}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 바이너리 경로. 없는 바이너리를 `env!` 로 부르면 새 바이너리를 내기 전에 시험 파일 전체가
/// 컴파일되지 않으므로, 실행 시점에 찾는다.
fn bin_path(name: &str) -> PathBuf {
    let var = format!("CARGO_BIN_EXE_{name}");
    if let Some(p) = std::env::var_os(&var) {
        return PathBuf::from(p);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let cand = dir.join(name);
            if cand.is_file() {
                return cand;
            }
        }
    }
    panic!("{var} 가 없다 — {name} 바이너리가 이 패키지에 아직 없다")
}

fn psi_guard() -> Command {
    let mut c = Command::new(bin_path("klaw-psi-guard"));
    c.env_remove("NOTIFY_SOCKET");
    c
}

/// 압력 표본·메모리 표본·설정 파일·가짜 cgroup 나무를 한 벌 만든다.
struct Fixture {
    td: TempDir,
}

impl Fixture {
    fn new(tag: &str, psi_args: &str) -> Self {
        let td = TempDir::new(tag);
        let cg = td.path().join("cg");
        let target = cg.join("app.slice").join("my build.service");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("cgroup.freeze"), "0\n").unwrap();
        // 두 번째 대상(따옴표 없이도 되는 이름)
        let plain = cg.join("app.slice").join("build2.service");
        fs::create_dir_all(&plain).unwrap();
        fs::write(plain.join("cgroup.freeze"), "0\n").unwrap();
        fs::write(
            td.path().join("pressure"),
            "some avg10=30.00 avg60=0.00 avg300=0.00 total=1\nfull avg10=20.00 avg60=0.00 avg300=0.00 total=0\n",
        )
        .unwrap();
        fs::write(td.path().join("meminfo"), "MemAvailable: 102400 kB\n").unwrap();
        let cfg = td.path().join("psi-guard.env");
        fs::write(&cfg, format!("{psi_args}\n")).unwrap();
        Self { td }
    }

    fn cfg(&self) -> PathBuf {
        self.td.path().join("psi-guard.env")
    }

    fn freeze_of(&self, dir: &str) -> String {
        fs::read_to_string(
            self.td
                .path()
                .join("cg/app.slice")
                .join(dir)
                .join("cgroup.freeze"),
        )
        .unwrap_or_default()
        .trim()
        .to_string()
    }

    fn base_args(&self) -> Vec<String> {
        vec![
            "--config".to_string(),
            self.cfg().to_string_lossy().to_string(),
            "--pressure".to_string(),
            self.td.path().join("pressure").to_string_lossy().to_string(),
            "--meminfo".to_string(),
            self.td.path().join("meminfo").to_string_lossy().to_string(),
        ]
    }

    fn command(&self) -> Command {
        let mut c = psi_guard();
        c.args(self.base_args())
            .env("KLAW_PSI_CGROUP_ROOT", self.td.path().join("cg"))
            .env("HOME", self.td.path());
        c
    }
}

/// 자식이 정해진 시간 안에 끝나지 않으면 죽이고 `None` 을 돌려준다(시험이 매달리지 않게).
fn wait_bounded(child: &mut std::process::Child, limit: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return Some(st),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return None,
        }
    }
}

// ─────────────────────────── 유닛 본문 ───────────────────────────

#[test]
fn oneshot_units_have_a_start_timeout() {
    let mut bad = Vec::new();
    for n in service_names() {
        let t = unit_text(&n);
        if get(&t, "Service", "Type").as_deref() != Some("oneshot") {
            continue;
        }
        match dur(&t, "Service", "TimeoutStartSec") {
            Some(v) if v > 0.0 => {}
            Some(v) => bad.push(format!("{n}: TimeoutStartSec={v} (0 이면 상한 없음)")),
            None => bad.push(format!("{n}: TimeoutStartSec 없음")),
        }
    }
    assert!(
        bad.is_empty(),
        "oneshot 유닛은 한 번 멈추면 영원히 activating 에 남는다 — 상한을 둬야 한다 (#805-1):\n{}",
        bad.join("\n")
    );
}

#[test]
fn boot_report_retries_within_a_bounded_budget() {
    let t = unit_text("klaw-boot-report.service");
    assert_eq!(get(&t, "Service", "Type").as_deref(), Some("oneshot"));
    // oneshot 도 on-failure 재시작은 된다(always·on-success 만 거부된다).
    assert_eq!(
        get(&t, "Service", "Restart").as_deref(),
        Some("on-failure"),
        "부팅 보고가 한 번 실패하면 그 부팅의 보고가 사라진다 (#805-1)"
    );
    let sec = dur(&t, "Service", "RestartSec")
        .unwrap_or_else(|| panic!("klaw-boot-report.service 에 RestartSec 가 없다"));
    let burst = get(&t, "Unit", "StartLimitBurst")
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or_else(|| panic!("klaw-boot-report.service 에 StartLimitBurst 가 없다"));
    let interval = dur(&t, "Unit", "StartLimitIntervalSec")
        .unwrap_or_else(|| panic!("klaw-boot-report.service 에 StartLimitIntervalSec 가 없다"));
    assert!(burst >= 2, "재시도가 한 번뿐이다: burst={burst}");
    assert!(
        burst as f64 * sec <= interval,
        "재시도 간격({sec}s)으로는 {interval}s 안에 {burst}회에 닿지 않아 상한이 의미 없다"
    );
}

#[test]
fn always_restart_daemons_have_a_reachable_start_limit() {
    let mut checked = 0;
    let mut bad = Vec::new();
    for n in service_names() {
        // copilot 러너 유닛은 이 저장소의 install.sh 가 아니라 러너 쪽에서 세우고(#292),
        // #805 가 지목한 두 데몬이 아니다. 같은 부류의 문제는 그 유닛을 다룰 때 함께 본다.
        if n == "klaw-copilot-runner.service" {
            continue;
        }
        let t = unit_text(&n);
        if get(&t, "Service", "Restart").as_deref() != Some("always") {
            continue;
        }
        checked += 1;
        let Some(burst) = get(&t, "Unit", "StartLimitBurst").and_then(|v| v.parse::<u32>().ok())
        else {
            bad.push(format!("{n}: StartLimitBurst 없음 (무한 재시작 루프)"));
            continue;
        };
        let Some(interval) = dur(&t, "Unit", "StartLimitIntervalSec") else {
            bad.push(format!("{n}: StartLimitIntervalSec 없음"));
            continue;
        };
        let sec = dur(&t, "Service", "RestartSec").unwrap_or(0.0);
        if burst < 2 {
            bad.push(format!("{n}: StartLimitBurst={burst}"));
        }
        if burst as f64 * sec > interval {
            bad.push(format!(
                "{n}: RestartSec={sec}s × burst={burst} > {interval}s 라 상한에 닿지 않는다(기본 10초 창의 옛 상한과 같은 침묵)"
            ));
        }
    }
    assert!(checked >= 2, "Restart=always 유닛을 찾지 못했다");
    assert!(
        bad.is_empty(),
        "상주 데몬이 즉시 죽는 상태에서 영원히 재시작하면 저널만 채운다 (#805-2):\n{}",
        bad.join("\n")
    );
}

#[test]
fn polling_daemons_report_a_watchdog() {
    for n in ["klaw-psi-guard.service", "klaw-queue-board.service"] {
        let t = unit_text(n);
        let wd = dur(&t, "Service", "WatchdogSec")
            .unwrap_or_else(|| panic!("{n} 에 WatchdogSec 가 없다 — 살아 있는 채 멈춰도 재시작되지 않는다 (#805-2)"));
        assert!(wd >= 30.0, "{n}: WatchdogSec={wd}s 는 폴링 간격에 비해 너무 짧다");
        assert_eq!(
            get(&t, "Service", "NotifyAccess").as_deref(),
            Some("main"),
            "{n}: NotifyAccess=main 이 없으면 watchdog 신호가 systemd 에 닿지 않는다"
        );
        let restart = get(&t, "Service", "Restart").unwrap_or_default();
        assert!(
            restart == "always" || restart == "on-watchdog" || restart == "on-failure",
            "{n}: watchdog 이 울려도 Restart={restart} 라 다시 뜨지 않는다"
        );
    }
}

#[test]
fn cadence_timers_declare_accuracy_and_fit_their_start_timeout() {
    // 주기가 분 단위인 타이머는 기본 1분 정확도에 흔들리면 설명("2분마다")이 틀어진다.
    let plan = [
        ("klaw-health.timer", "klaw-health.service", 300.0, "5분"),
        ("klaw-status-check.timer", "klaw-status-check.service", 120.0, "2분"),
    ];
    for (timer, service, period, word) in plan {
        let tt = unit_text(timer);
        let acc = dur(&tt, "Timer", "AccuracySec")
            .unwrap_or_else(|| panic!("{timer} 에 AccuracySec 가 없다 (#805-3)"));
        assert!(
            acc <= period / 4.0,
            "{timer}: AccuracySec={acc}s 는 주기 {period}s 의 1/4 을 넘는다"
        );
        let active = dur(&tt, "Timer", "OnUnitActiveSec")
            .unwrap_or_else(|| panic!("{timer} 에 OnUnitActiveSec 가 없다"));
        assert_eq!(active, period, "{timer}: 주기가 {active}s 다");
        let desc = get(&tt, "Unit", "Description").unwrap_or_default();
        assert!(
            desc.contains(word),
            "{timer}: 설명({desc:?})이 실제 주기({word})와 다르다"
        );
        let st = unit_text(service);
        let ts = dur(&st, "Service", "TimeoutStartSec")
            .unwrap_or_else(|| panic!("{service} 에 TimeoutStartSec 가 없다"));
        assert!(
            ts < active,
            "{service}: TimeoutStartSec={ts}s 가 주기({active}s)보다 길어 실행이 끝나자마자 다시 돌 수 있다 (#805-3)"
        );
    }

    // 실행 시간에 끌려가던 IR 보고서 타이머는 벽시계 주기로 고정한다(10분마다).
    let ir = unit_text("klaw-ir-report.timer");
    assert!(
        !has(&ir, "Timer", "OnUnitInactiveSec"),
        "klaw-ir-report.timer: OnUnitInactiveSec 는 주기를 '실행 시간 + 10분'으로 만든다 (#805-3)"
    );
    let cal = get(&ir, "Timer", "OnCalendar").unwrap_or_default();
    assert_eq!(cal, "*:0/10", "klaw-ir-report.timer: 10분 벽시계 주기가 아니다");
    assert!(dur(&ir, "Timer", "AccuracySec").is_some(), "klaw-ir-report.timer: AccuracySec 없음 (#805-3)");
    let irs = unit_text("klaw-ir-report.service");
    let ts = dur(&irs, "Service", "TimeoutStartSec")
        .unwrap_or_else(|| panic!("klaw-ir-report.service 에 TimeoutStartSec 가 없다"));
    assert!(ts > 0.0, "klaw-ir-report.service: TimeoutStartSec={ts}");

    for t in timer_names() {
        let text = unit_text(&t);
        assert!(
            has(&text, "Timer", "AccuracySec"),
            "{t} 에 AccuracySec 가 없다 — 기본 1분 오차를 그대로 쓴다 (#805-3)"
        );
    }
}

#[test]
fn status_units_can_find_klaw_queue() {
    for n in ["klaw-status-check.service", "klaw-status-daily.service"] {
        let t = unit_text(n);
        let env = entries(&t, "Service")
            .into_iter()
            .filter(|(k, _)| k == "Environment")
            .map(|(_, v)| v)
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            env.contains("%h/.local/bin"),
            "{n}: PATH 에 %h/.local/bin 이 없으면 빌드 줄이 조용히 '?' 가 된다 (#805-5)"
        );
    }
}

#[test]
fn psi_guard_unit_stops_relying_on_word_split_psi_args() {
    let t = unit_text("klaw-psi-guard.service");
    let start = get(&t, "Service", "ExecStart").unwrap_or_default();
    let stop = get(&t, "Service", "ExecStopPost").unwrap_or_default();
    assert!(
        !start.contains("$PSI_ARGS") && !stop.contains("$PSI_ARGS"),
        "ExecStart/ExecStopPost 의 $PSI_ARGS 는 따옴표가 통하지 않는 systemd 단어 분리다 (#805-4): {start} | {stop}"
    );
    for (what, line) in [("ExecStart", &start), ("ExecStopPost", &stop)] {
        assert!(
            line.contains("--config") && line.contains("psi-guard.env"),
            "{what} 가 psi-guard.env 를 직접 읽지 않는다: {line}"
        );
    }
    assert!(
        !has(&t, "Service", "EnvironmentFile"),
        "EnvironmentFile 로 PSI_ARGS 를 넘기면 다시 단어 분리를 거친다 (#805-4)"
    );
}

#[test]
fn memory_limits_declare_swap_and_high() {
    for n in service_names() {
        let t = unit_text(&n);
        if !has(&t, "Service", "MemoryMax") {
            continue;
        }
        assert!(
            has(&t, "Service", "MemorySwapMax"),
            "{n}: MemoryMax 만 있으면 상한에 닿은 프로세스가 swap 으로 밀려 계속 돈다 (#805-6)"
        );
    }
    for n in ["klaw-psi-guard.service", "klaw-queue-board.service"] {
        let t = unit_text(n);
        let high = dur(&t, "Service", "MemoryHigh")
            .unwrap_or_else(|| panic!("{n} 에 MemoryHigh 가 없다 (#805-6)"));
        let max = dur(&t, "Service", "MemoryMax")
            .unwrap_or_else(|| panic!("{n} 에 MemoryMax 가 없다"));
        assert!(high > 0.0 && high < max, "{n}: MemoryHigh={high} 가 (0, {max}) 밖이다");
    }
    // klaw-rc 는 tmux 와 Node.js(claude)를 cgroup 안에 남기고(KillMode=none) 돌리므로,
    // 메모리 상한을 걸면 OOM killer 가 Remote Control 호스트를 사살한다 (#805).
    let rc = unit_text("klaw-rc.service");
    assert!(
        !has(&rc, "Service", "MemoryMax"),
        "klaw-rc.service: tmux·claude 를 품은 유닛에 MemoryMax 를 걸면 cgroup OOM 이 원격 제어를 죽인다"
    );
}

#[test]
fn every_service_notifies_on_failure() {
    assert!(
        units_dir().join(NOTIFIER_UNIT).is_file(),
        "{NOTIFIER_UNIT} 가 없다 — 실패는 하루 요약 전까지 어디에도 남지 않는다 (#805-7)"
    );
    let nt = unit_text(NOTIFIER_UNIT);
    assert_eq!(get(&nt, "Service", "Type").as_deref(), Some("oneshot"));
    let exec = get(&nt, "Service", "ExecStart").unwrap_or_default();
    assert!(exec.contains("klaw-unit-failure") && exec.contains("%i"), "{NOTIFIER_UNIT}: ExecStart={exec}");
    assert!(dur(&nt, "Service", "TimeoutStartSec").is_some(), "{NOTIFIER_UNIT}: 상한이 없다");
    assert!(!has(&nt, "Unit", "OnFailure"), "{NOTIFIER_UNIT} 자신이 실패하면 알림이 무한히 이어진다");

    let mut bad = Vec::new();
    for n in service_names() {
        if n == NOTIFIER_UNIT || n == "klaw-copilot-runner.service" {
            continue;
        }
        let t = unit_text(&n);
        match get(&t, "Unit", "OnFailure") {
            Some(v) if v.split_whitespace().any(|x| x == NOTIFIER_WIRING) => {}
            Some(v) => bad.push(format!("{n}: OnFailure={v}")),
            None => bad.push(format!("{n}: OnFailure 없음")),
        }
    }
    assert!(bad.is_empty(), "유닛 실패가 알림 없이 지나간다 (#805-7):\n{}", bad.join("\n"));
}

#[test]
fn daemons_are_ordered_after_network_online() {
    for n in ["klaw-psi-guard.service", "klaw-queue-board.service"] {
        let t = unit_text(n);
        let after = get(&t, "Unit", "After").unwrap_or_default();
        assert!(
            after.split_whitespace().any(|x| x == "network-online.target"),
            "{n}: After=network-online.target 이 없어 부팅 직후 게시·알림이 실패할 수 있다 (#805 함께 확인): {after:?}"
        );
    }
}

// ─────────────────────────── install.sh ───────────────────────────

#[test]
fn installable_units_keep_their_install_section() {
    // `[Install]` 이 없으면 `systemctl --user enable` 이 실패해 타이머가 영원히 돌지 않는다.
    // 유닛을 다시 쓸 때 가장 잘 빠뜨리는 줄이라 본문 시험으로 고정한다(#805).
    for n in timer_names() {
        let t = unit_text(&n);
        assert_eq!(
            get(&t, "Install", "WantedBy").as_deref(),
            Some("timers.target"),
            "{n}: [Install] WantedBy=timers.target 이 없으면 enable 이 실패한다"
        );
    }
    for n in [
        "klaw-psi-guard.service",
        "klaw-queue-board.service",
        "klaw-boot-report.service",
        "klaw-rc.service",
    ] {
        let t = unit_text(&n);
        assert_eq!(
            get(&t, "Install", "WantedBy").as_deref(),
            Some("default.target"),
            "{n}: [Install] WantedBy=default.target 이 없으면 enable 이 실패한다"
        );
    }
}

#[test]
fn installer_installs_and_removes_every_unit() {
    let ins = installer();
    let mut bad = Vec::new();
    for ext in [".service", ".timer"] {
        for n in unit_names(ext) {
            // copilot 러너 유닛은 이 설치 스크립트가 아니라 러너 쪽에서 따로 세운다(#292).
            if n == "klaw-copilot-runner.service" {
                continue;
            }
            if !ins.install_part.contains(&n) {
                bad.push(format!("설치하지 않음: {n}"));
            }
            if !ins.uninstall_part.contains(&n) {
                bad.push(format!("제거하지 않음: {n}"));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "유닛과 설치 스크립트가 짝을 이루지 않는다 (#805-8):\n{}",
        bad.join("\n")
    );
    assert!(
        ins.install_part.contains("klaw-unit-failure"),
        "설치 스크립트가 실패 알림 바이너리를 설치하지 않는다 (#805-7)"
    );
    assert!(
        ins.uninstall_part.contains("klaw-unit-failure"),
        "제거 스크립트가 실패 알림 바이너리를 남긴다 (#805-7)"
    );
}

#[test]
fn installer_restarts_daemons_and_stops_oneshots() {
    let ins = installer();
    // 새 바이너리를 설치하고 "설치 끝"을 봐도 옛 프로세스가 계속 돌면 안 된다.
    for n in ["klaw-psi-guard.service", "klaw-queue-board.service"] {
        // 유닛 목록을 도는 for 문 + try-restart "$unit" 형태도 인정한다(#805 리뷰).
        let restarted = ins
            .install_part
            .lines()
            .any(|l| (l.contains("try-restart") || l.contains("restart")) && l.contains(n))
            || (ins.install_part.contains("try-restart \"$unit\"")
                && ins
                    .install_part
                    .lines()
                    .any(|l| l.contains("for unit in") && l.contains(n)));
        assert!(
            restarted,
            "install.sh 가 {n} 를 다시 띄우지 않는다 — 옛 프로세스가 계속 돈다 (#805-8)"
        );
    }
    assert!(
        ins.install_part.contains("reset-failed"),
        "install.sh 가 시작 상한에 걸려 failed 로 남은 유닛을 풀지 않는다 (#805-2)"
    );
    // 정리·게시 도중인 oneshot 을 멈추지 않고 바이너리를 지우면 부분 완료로 끝난다.
    for n in [
        "klaw-ir-report.service",
        "klaw-janitor.service",
        "klaw-status-check.service",
        "klaw-status-daily.service",
        "klaw-boot-report.service",
        "klaw-health.service",
    ] {
        let stopped = ins
            .uninstall_part
            .lines()
            .any(|l| l.contains("stop") && l.contains(n));
        assert!(
            stopped,
            "--uninstall 이 실행 중인 {n} 를 멈추지 않고 바이너리를 지운다 (#805-8)"
        );
    }
    // enable 만 하고 --now 가 없는 유닛은 설치한 세션에서 뜨지 않는다 — 그 사실을 말해야 한다.
    assert!(
        ins.install_part.contains("다음 부팅") || ins.install_part.contains("지금은 켜지 않"),
        "install.sh 가 설치 직후 뜨지 않는 유닛(boot-report)을 말하지 않는다 (#805-8)"
    );
    assert!(
        ins.install_part.contains("klaw-rc.service"),
        "install.sh 가 Remote Control 호스트의 설치 직후 상태를 말하지 않는다 (#805-8)"
    );
    // 글롭은 따옴표로 감싸 현재 디렉터리 파일에 풀리지 않아야 한다(#805 리뷰).
    assert!(
        ins.uninstall_part.contains("'klaw-unit-failure@*.service'"),
        "--uninstall 의 글롭이 따옴표 없이 현재 디렉터리에 풀린다"
    );
    // Type=simple 데몬은 enable --now 성공 뒤 곧바로 죽을 수 있어 살아 있는지 확인해야 한다.
    assert!(
        ins.install_part.contains("is-active"),
        "install.sh 가 데몬이 실제로 떠 있는지 확인하지 않아 안내 분기가 닿지 않는다"
    );
    // try-restart 실패를 삼키지 않고 말한다.
    assert!(
        ins.install_part.contains("다시 띄우지 못했습니다"),
        "install.sh 가 try-restart 실패와 미기동을 구분하지 않는다"
    );
    // 막 띄운 데몬은 이미 새 바이너리라 try-restart 로 또 재시작하면 안 된다.
    // 시작 전 활성 여부를 기록(WAS_ACTIVE)하고 새로 띄운 유닛은 건너뛴다(#809 리뷰).
    assert!(
        ins.install_part.contains("WAS_ACTIVE"),
        "install.sh 가 시작 전 활성 여부를 기록하지 않아 신규 설치 시 데몬을 이중 재시작한다"
    );
    assert!(
        ins.install_part.contains("이미 새 바이너리라 다시 띄우지 않음"),
        "install.sh 가 새로 띄운 데몬의 try-restart 를 건너뛰지 않는다"
    );
}

#[test]
fn installer_refuses_home_that_units_cannot_see() {
    let ins = installer();
    assert!(
        ins.install_part.contains("getent") || ins.install_part.contains("eval echo ~"),
        "install.sh 가 $HOME 만 보고 설치하면 %h 를 쓰는 유닛이 죽은 경로를 가리킨다 (#805-8)"
    );
    assert!(
        ins.install_part.contains("exit 1"),
        "계정 홈과 $HOME 이 다를 때 설치를 계속하면 '설치 끝'만 남는다 (#805-8)"
    );
}

// ───────────────────── psi-guard 설정·watchdog ─────────────────────

#[test]
fn psi_guard_config_honours_quoted_targets() {
    let fx = Fixture::new("quoted", "PSI_ARGS=--freeze \"app.slice/my build.service\" --freeze app.slice/build2.service");
    let out = fx
        .command()
        .arg("--once")
        .output()
        .expect("run klaw-psi-guard --config");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "따옴표가 든 대상을 읽지 못했다(종료 코드 {:?}): {stderr}",
        out.status.code()
    );
    // `--once` 는 끝나면서 멈췄던 cgroup 을 푸므로, 동결했다는 사실은 상태 JSON 으로 확인한다.
    // `actions`·`frozen` 에 공백이 든 이름이 한 덩어리로 들어 있어야 따옴표가 살아남은 것이다.
    let stdout = String::from_utf8_lossy(&out.stdout);
    for want in [
        "app.slice/my build.service 멈춤",
        "app.slice/build2.service 멈춤",
    ] {
        assert!(
            stdout.contains(want),
            "{want:?} 를 동결하지 못했다(따옴표가 쪼개졌는지 보세요, #805-4): {stdout}"
        );
    }
    assert!(
        !stdout.contains("app.slice/my\"") && !stdout.contains("\"build.service"),
        "대상 이름이 따옴표째로 남았다: {stdout}"
    );
    // 잘못 쪼갠 경로(`app.slice/my`)를 건드리지 않았는지도 본다.
    assert!(
        !fx.td.path().join("cg/app.slice/my").exists(),
        "쪼갠 이름으로 새 경로를 만들었다"
    );
}

#[test]
fn psi_guard_refuses_to_run_without_targets() {
    let fx = Fixture::new("notarget", "PSI_ARGS=");
    let mut child = fx
        .command()
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn klaw-psi-guard");
    let st = wait_bounded(&mut child, Duration::from_secs(5));
    let Some(st) = st else {
        panic!("멈출 대상이 없는데 유닛처럼 계속 돈다 — 꺼진 방어가 켜진 방어로 보인다 (#805-4)");
    };
    assert_eq!(
        st.code(),
        Some(2),
        "대상 없는 설정은 2 로 거부되어야 한다(active 로 떠 있으면 안 된다)"
    );
    let mut err = String::new();
    use std::io::Read;
    child.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    assert!(
        err.contains("PSI_ARGS") || err.contains("대상"),
        "왜 뜨지 않는지 표준 오류에 남겨야 한다: {err}"
    );
}

#[test]
fn psi_guard_rejects_unknown_flags_in_config() {
    let fx = Fixture::new("badtoken", "PSI_ARGS=--freeze app.slice/build2.service --frezze app.slice/my\\ build.service");
    let out = fx.command().arg("--once").output().expect("run klaw-psi-guard");
    assert_eq!(
        out.status.code(),
        Some(2),
        "설정 파일의 모르는 플래그가 조용히 무시되었다: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--frezze"),
        "어느 토큰이 문제인지 남겨야 한다(다른 이유로 거부되면 고쳐도 모른다): {stderr}"
    );
    assert_eq!(
        fx.freeze_of("build2.service"),
        "0",
        "잘못된 설정인데 동결을 시작했다"
    );
}

#[test]
fn psi_guard_release_from_config_releases_targets() {
    let fx = Fixture::new("release", "PSI_ARGS=--freeze \"app.slice/my build.service\"");
    fs::write(
        fx.td.path().join("cg/app.slice/my build.service/cgroup.freeze"),
        "1\n",
    )
    .unwrap();
    let out = fx
        .command()
        .arg("--release")
        .output()
        .expect("run klaw-psi-guard --release --config");
    assert!(
        out.status.success(),
        "ExecStopPost 의 --release 가 실패했다: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fx.freeze_of("my build.service"),
        "0",
        "--release 가 설정 파일의 대상을 풀지 못했다 (#805-4)"
    );
}

#[test]
fn psi_guard_release_with_broken_config_releases_read_targets() {
    // 설정이 실행 중 깨져도 ExecStopPost 의 --release 는 읽힌 대상을 풀어야 한다.
    // 다 읽지 못했으므로 종료 코드는 1 로 남긴다(#805 리뷰).
    let fx = Fixture::new(
        "release_broken",
        "PSI_ARGS=--freeze \"app.slice/my build.service\" --frezze app.slice/build2.service",
    );
    fs::write(
        fx.td.path().join("cg/app.slice/my build.service/cgroup.freeze"),
        "1\n",
    )
    .unwrap();
    let out = fx
        .command()
        .arg("--release")
        .output()
        .expect("run klaw-psi-guard --release with broken config");
    assert_eq!(
        fx.freeze_of("my build.service"),
        "0",
        "깨진 설정 때문에 읽힌 대상까지 풀지 못했다: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "설정을 다 읽지 못한 해제는 성공으로 끝나면 안 된다"
    );

    // 설정 파일이 지워졌어도 명령행 대상은 푼다.
    let fx = Fixture::new("release_missing", "PSI_ARGS=");
    fs::remove_file(fx.cfg()).unwrap();
    fs::write(
        fx.td.path().join("cg/app.slice/build2.service/cgroup.freeze"),
        "1\n",
    )
    .unwrap();
    let out = fx
        .command()
        .args(["--release", "--freeze", "app.slice/build2.service"])
        .output()
        .expect("run klaw-psi-guard --release with missing config");
    assert_eq!(fx.freeze_of("build2.service"), "0");
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn psi_guard_pings_the_notify_socket() {
    let fx = Fixture::new("watchdog", "PSI_ARGS=--freeze app.slice/build2.service");
    let sock_path = fx.td.path().join("notify.sock");
    let sock = UnixDatagram::bind(&sock_path).expect("bind notify socket");
    sock.set_read_timeout(Some(Duration::from_secs(10)))
        .expect("set timeout");

    let mut out = fx
        .command()
        .env("NOTIFY_SOCKET", &sock_path)
        .arg("--once")
        .arg("--dry-run")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn klaw-psi-guard");
    let _ = wait_bounded(&mut out, Duration::from_secs(20));

    let mut buf = [0u8; 128];
    match sock.recv(&mut buf) {
        Ok(n) => {
            let msg = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(
                msg.contains("WATCHDOG=1"),
                "watchdog 신호가 아니다: {msg:?}"
            );
        }
        Err(e) => panic!(
            "WatchdogSec 를 켜도 프로세스가 살아 있다는 신호를 보내지 않는다 — systemd 는 멈춘 것으로 보고 죽인다 (#805-2): {e}"
        ),
    }
}

// ───────────────────── 클라우드 쪽 침묵 ─────────────────────

#[test]
fn status_reports_build_line_lookup_failure() {
    let td = TempDir::new("status");
    let bin = td.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    for (name, body) in [
        ("df", "#!/bin/sh\nprintf 'Use%%\\n 42%%\\n'\n"),
        ("systemctl", "#!/bin/sh\nexit 0\n"),
    ] {
        let p = bin.join(name);
        fs::write(&p, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let home = td.path().join("home");
    fs::create_dir_all(home.join(".config/klaw")).unwrap();

    let out = Command::new(bin_path("klaw-status"))
        .args(["--print"])
        .env("HOME", &home)
        .env("PATH", &bin)
        .output()
        .expect("run klaw-status --print");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("klaw-queue"),
        "빌드 줄 조회가 실패했는데 '?' 만 남고 이유가 없다 (#805-5): {stdout}"
    );
}

#[test]
fn unit_failure_notifier_reports_what_it_knows() {
    let td = TempDir::new("notify");
    let home = td.path().join("home");
    fs::create_dir_all(home.join(".config/klaw")).unwrap();
    let bin = bin_path("klaw-unit-failure");

    let mut c = Command::new(&bin);
    c.arg("klaw-health.service")
        .env("HOME", &home)
        .env_remove("DISCORD_BOT_TOKEN")
        // systemctl·journalctl 이 느린 환경에서도 시험이 매딜리지 않게 상한을 짧게 준다.
        .env("KLAW_CMD_TIMEOUT_SEC", "4");
    let mut child = c
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn klaw-unit-failure");
    let st = wait_bounded(&mut child, Duration::from_secs(20));
    use std::io::Read;
    let mut text = String::new();
    if let Some(mut o) = child.stdout.take() {
        let _ = o.read_to_string(&mut text);
    }
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut text);
    }
    assert!(
        st.map(|s| s.success()).unwrap_or(false),
        "Discord 가 없어도 로그로 남기고 0 으로 끝나야 한다: {text}"
    );
    assert!(
        text.contains("klaw-health.service"),
        "어느 유닛이 실패했는지 남기지 않았다: {text}"
    );

    let out = Command::new(&bin)
        .env("HOME", &home)
        .env_remove("DISCORD_BOT_TOKEN")
        .output()
        .expect("run klaw-unit-failure without args");
    assert_eq!(out.status.code(), Some(2), "유닛 이름이 없으면 2 로 거부해야 한다");
}

#[test]
fn unit_failure_concurrent_units_keep_all_state() {
    // 두 유닛이 동시에 실패해도 알림 시각이 서로를 덮어쓰지 않아야 한다(#805 리뷰).
    let td = TempDir::new("notify_concurrent");
    let home = td.path().join("home");
    fs::create_dir_all(home.join(".config/klaw")).unwrap();
    fs::write(home.join(".config/klaw/health.env"), "CHANNEL=123\n").unwrap();
    // #887: Discord 가 설정되지 않은 실행은 알림 시각을 기록하지 않는다. 동시 기록 시험은
    // 실제 전송이 성공하는 상황을 만든다.
    let fake_curl = td.path().join("curl");
    fs::write(&fake_curl, "#!/usr/bin/env bash\ncat > /dev/null\nprintf '%s\\n' '{\"id\":\"1\"}'\nprintf '%s\\n' '200'\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake_curl, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let bin = bin_path("klaw-unit-failure");
    let units: Vec<String> = (0..8).map(|i| format!("klaw-test-{i}.service")).collect();
    let mut children = Vec::new();
    for u in &units {
        let child = Command::new(&bin)
            .arg(u)
            .env("HOME", &home)
            .env("DISCORD_BOT_TOKEN", "test-token")
            .env("DISCORD_GUILD_ID", "1")
            .env("KLAW_CURL_BIN", &fake_curl)
            .env("KLAW_CMD_TIMEOUT_SEC", "4")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn klaw-unit-failure");
        children.push(child);
    }
    for mut c in children {
        let st = wait_bounded(&mut c, Duration::from_secs(20));
        assert!(st.map(|s| s.success()).unwrap_or(false), "알림기가 실패했다");
    }
    let state = fs::read_to_string(home.join(".local/state/klaw/unit-failure.json"))
        .expect("상태 파일이 없다");
    for u in &units {
        assert!(state.contains(u), "{u} 의 알림 시각이 유실됐다: {state}");
    }
}

#[test]
fn health_notify_failure_is_not_suppressed_as_self_reported() {
    // klaw-health 가 이상을 찾았더라도 자체 Discord 전송이 실패하면 종료 코드 2 로 끝나
    // klaw-unit-failure 가 중복 억제로 건너뛰지 않고 실패 알림을 이어받아야 한다(#809 리뷰).
    let td = TempDir::new("health_notify_fail");
    let home = td.path().join("home");
    let mock_bin = td.path().join("mockbin");
    fs::create_dir_all(home.join(".config/klaw")).unwrap();
    fs::create_dir_all(&mock_bin).unwrap();
    fs::write(home.join(".config/klaw/health.env"), "CHANNEL=123\n").unwrap();

    let bad_curl = mock_bin.join("curl");
    let good_curl = mock_bin.join("curl-ok");
    let curl_log = td.path().join("curl.log");
    let mock_sc = mock_bin.join("systemctl");
    let mock_jc = mock_bin.join("journalctl");

    fs::write(
        &bad_curl,
        "#!/usr/bin/env bash\ncat > /dev/null\nprintf '%s\\n' '{\"message\":\"boom\"}'\nprintf '%s\\n' '500'\n",
    )
    .unwrap();
    fs::write(
        &good_curl,
        format!(
            "#!/usr/bin/env bash\nprev=\"\"; body=\"\"\nfor a in \"$@\"; do if [ \"$prev\" = \"-d\" ]; then body=\"$a\"; fi; prev=\"$a\"; done\ncat > /dev/null\nprintf '%s\\n' \"$body\" >> '{}'\nprintf '%s\\n' '{{\"id\":\"1\"}}'\nprintf '%s\\n' '200'\n",
            curl_log.display()
        ),
    )
    .unwrap();
    let health_bin = bin_path("klaw-health");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&bad_curl, &good_curl] {
            fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    let orig_path = env::var("PATH").unwrap_or_default();
    let health_out = Command::new(&health_bin)
        .env("HOME", &home)
        .env("PATH", format!("{}:{orig_path}", mock_bin.display()))
        .env("KLAW_CURL_BIN", &bad_curl)
        .env("DISCORD_BOT_TOKEN", "test-token")
        .env("DISCORD_GUILD_ID", "1")
        .output()
        .expect("run klaw-health with failing curl");
    let code = health_out.status.code().unwrap_or(-1);
    assert_eq!(
        code, 2,
        "Discord 전송 실패 시 종료 코드 1 과 구분되는 2 여야 한다: {}",
        String::from_utf8_lossy(&health_out.stderr)
    );

    fs::write(
        &mock_sc,
        format!(
            "#!/usr/bin/env bash\nif [ \"${{2:-}}\" = \"show\" ]; then\n  printf 'Result=exit-code\\nExecMainStatus={code}\\nNRestarts=0\\nActiveState=failed\\n'\n  exit 0\nfi\nexit 0\n"
        ),
    )
    .unwrap();
    fs::write(&mock_jc, "#!/usr/bin/env bash\necho 'health failed'\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&mock_sc, &mock_jc] {
            fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    // 1) 알림기 자신도 Discord 전송에 실패하면 시각을 저장하지 않고 종료 코드 1 을 돌려준다.
    let fail_out = Command::new(bin_path("klaw-unit-failure"))
        .arg("klaw-health.service")
        .env("HOME", &home)
        .env("PATH", format!("{}:{orig_path}", mock_bin.display()))
        .env("KLAW_CURL_BIN", &bad_curl)
        .env("DISCORD_BOT_TOKEN", "test-token")
        .env("DISCORD_GUILD_ID", "1")
        .output()
        .expect("run klaw-unit-failure with failing curl");
    assert_eq!(fail_out.status.code(), Some(1));
    assert!(
        !home.join(".local/state/klaw/unit-failure.json").exists(),
        "전송 실패 시 알림 시각을 기록하면 30분 동안 재시도가 막힌다"
    );

    // 2) 일시 장애가 풀리면 klaw-unit-failure 가 정상 전송하고 시각을 기록한다.
    let ok_out = Command::new(bin_path("klaw-unit-failure"))
        .arg("klaw-health.service")
        .env("HOME", &home)
        .env("PATH", format!("{}:{orig_path}", mock_bin.display()))
        .env("KLAW_CURL_BIN", &good_curl)
        .env("DISCORD_BOT_TOKEN", "test-token")
        .env("DISCORD_GUILD_ID", "1")
        .output()
        .expect("run klaw-unit-failure with working curl");
    assert!(
        ok_out.status.success(),
        "klaw-unit-failure failed: {}",
        String::from_utf8_lossy(&ok_out.stderr)
    );
    let posted = fs::read_to_string(&curl_log).unwrap_or_default();
    assert!(
        posted.contains("klaw-health.service"),
        "klaw-health 알림 실패를 klaw-unit-failure 가 이어받지 못했다: {posted}"
    );
}

#[test]
fn installer_avoids_double_restart_on_fresh_install_and_catches_upgrade_crash() {
    // 신규 설치(미기동)에서는 enable --now 한 번만 띄우고 try-restart 로 이중 기동하지 않으며,
    // 재설치(기동 중)에서는 try-restart 뒤 곧바로 죽는 새 바이너리를 감지해 안내한다(#809 리뷰).
    let td = TempDir::new("install_flow");
    let home = td.path().join("home");
    let mock_bin = td.path().join("mockbin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&mock_bin).unwrap();

    let full = fs::read_to_string(ops_dir().join("install.sh")).unwrap();
    let start_idx = full.find("WAS_ACTIVE=\"\"").expect("WAS_ACTIVE in install.sh");
    let after_start = &full[start_idx..];
    let end_rel = after_start
        .find("\nif ! loginctl ")
        .expect("loginctl check after daemon loop");
    let snippet = &after_start[..end_rel];
    let runner = td.path().join("run_snippet.sh");
    fs::write(
        &runner,
        format!("set -eu\nCFG=\"$HOME/.config/klaw\"\n{snippet}\n"),
    )
    .unwrap();

    let sc_log = td.path().join("sc.log");
    let state_dir = td.path().join("state");
    fs::create_dir_all(&state_dir).unwrap();
    let mock_sc = mock_bin.join("systemctl");
    fs::write(
        &mock_sc,
        format!(
            r#"#!/usr/bin/env bash
echo "$*" >> '{log}'
cmd="${{2:-}}"
unit="${{3:-}}"
if [ "$cmd" = "is-active" ]; then
  unit="${{4:-}}"
  [ -f '{st}/'"$unit" ] && exit 0 || exit 1
fi
if [ "$cmd" = "enable" ] && [ "${{3:-}}" = "--now" ]; then
  unit="${{4:-}}"
  if [ "$unit" != "klaw-health.timer" ]; then
    touch '{st}/'"$unit"
  fi
  exit 0
fi
if [ "$cmd" = "try-restart" ]; then
  if [ "$unit" = "klaw-psi-guard.service" ]; then
    rm -f '{st}/'"$unit"
  fi
  exit 0
fi
exit 0
"#,
            log = sc_log.display(),
            st = state_dir.display(),
        ),
    )
    .unwrap();
    let mock_sleep = mock_bin.join("sleep");
    fs::write(&mock_sleep, "#!/usr/bin/env bash\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&mock_sc, &mock_sleep] {
            fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    let orig_path = env::var("PATH").unwrap_or_default();
    let fresh = Command::new("bash")
        .arg(&runner)
        .env("HOME", &home)
        .env("PATH", format!("{}:{orig_path}", mock_bin.display()))
        .output()
        .expect("run fresh install snippet");
    assert!(fresh.status.success());
    let log1 = fs::read_to_string(&sc_log).unwrap_or_default();
    assert!(
        !log1.contains("try-restart"),
        "신규 설치에서 막 띄운 데몬을 try-restart 로 두 번 띄웠다:\n{log1}"
    );
    let out1 = String::from_utf8_lossy(&fresh.stdout);
    assert!(
        out1.contains("새로 띄움: klaw-psi-guard.service (이미 새 바이너리라 다시 띄우지 않음)"),
        "{out1}"
    );

    fs::write(&sc_log, "").unwrap();
    let upgrade = Command::new("bash")
        .arg(&runner)
        .env("HOME", &home)
        .env("PATH", format!("{}:{orig_path}", mock_bin.display()))
        .output()
        .expect("run upgrade install snippet");
    assert!(upgrade.status.success());
    let log2 = fs::read_to_string(&sc_log).unwrap_or_default();
    assert!(log2.contains("try-restart klaw-psi-guard.service"), "{log2}");
    assert!(log2.contains("try-restart klaw-queue-board.service"), "{log2}");
    let out2 = String::from_utf8_lossy(&upgrade.stdout);
    assert!(
        out2.contains("다시 띄웠다가 곧바로 끝났습니다") && out2.contains("PSI_ARGS"),
        "업그레이드 직후 죽은 데몬 안내가 빠졌다: {out2}"
    );
    assert!(
        out2.contains("다시 띄움: klaw-queue-board.service"),
        "살아 있는 데몬 재기동 안내가 빠졌다: {out2}"
    );
}
