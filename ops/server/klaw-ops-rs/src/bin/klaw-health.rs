//! 서버 자동 복구 점검: 상주 사용자 서비스(klaw-*)와 Remote Control 호스트를 점검·복구한다.
//! Python `ops/server/bin/klaw-health`의 Rust 포팅.
//!
//! 점검 대상을 하나도 보지 못한 상태와 전부 정상인 상태를 구분하고, 오래 시작 중인 유닛과
//! Remote Control 실행 실패를 기록하며, 미리보기(`--dry-run`) 종료 코드에 발견한 이상을 싣는다 (#733).

use klaw_ops::{
    discord_configured, env_contract, home_dir, notify_discord, one_line, parse_json,
    read_env_file_bounded, read_file_bounded, run_cmd, write_atomic, JVal, GREEN, YELLOW,
};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::Path;
use std::process;
use std::thread;
use std::time::Duration;

/// `activating`·`reloading` 에 이 시간(초)을 넘게 머물면 멈춘 것으로 보고 다시 시작한다.
const DEFAULT_STARTING_GRACE_SECS: f64 = 300.0;
/// 알림 본문에 이름을 나열하는 상한. 넘치면 "외 N개".
const LIST_NAMES: usize = 12;
const DETAIL_CHARS: usize = 200;
const CONFIG_MAX_BYTES: usize = 64 * 1024;
const STATE_MAX_BYTES: usize = 256 * 1024;

fn load_health_config(home: &Path) -> (BTreeMap<String, String>, Vec<String>) {
    let mut cfg = BTreeMap::new();
    let mut errors = Vec::new();
    let cfg_dir = home.join(".config/klaw");
    match read_env_file_bounded(&cfg_dir.join("health.env"), CONFIG_MAX_BYTES) {
        Ok(Some(m)) => cfg = m,
        Ok(None) => {}
        Err(e) => errors.push(format!(
            "health.env 를 읽지 못함: {}",
            one_line(&e.to_string(), DETAIL_CHARS)
        )),
    }
    for name in ["discord.env", "discord-bot.env", "dcard.env"] {
        if let Err(e) = read_env_file_bounded(&cfg_dir.join(name), CONFIG_MAX_BYTES) {
            errors.push(format!(
                "{name} 를 읽지 못함: {}",
                one_line(&e.to_string(), DETAIL_CHARS)
            ));
        }
    }
    (cfg, errors)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct HealthOpts {
    dry: bool,
    quiet: bool,
    help: bool,
}

const HEALTH_USAGE: &str = "사용법: klaw-health [--dry-run] [--quiet] [--help]";

fn parse_args(args: &[String]) -> Result<HealthOpts, String> {
    let mut opts = HealthOpts::default();
    for arg in args {
        match arg.as_str() {
            "--dry-run" => opts.dry = true,
            "--quiet" => opts.quiet = true,
            "-h" | "--help" => opts.help = true,
            _ => return Err(format!("klaw-health: 알 수 없는 인자: {arg}\n{HEALTH_USAGE}")),
        }
    }
    Ok(opts)
}

fn parse_skip_units(raw: &str) -> BTreeSet<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(|x| {
            if x.ends_with(".service") {
                x.to_string()
            } else {
                format!("{x}.service")
            }
        })
        .collect()
}

/// 점검 대상 목록과, 목록을 만들면서 만난 오류 (#733).
#[derive(Debug, Default)]
struct Scan {
    units: Vec<String>,
    errors: Vec<String>,
    read_failed: bool,
}

/// `default.target.wants` 를 읽어 상주 유닛(oneshot 이 아닌 `klaw-*`)을 고른다.
/// 읽지 못한 사실을 빈 목록으로 감추지 않고 `read_failed`·`errors` 에 남긴다 (#733).
fn resident_units(skip: &BTreeSet<String>) -> Scan {
    let wants = home_dir().join(".config/systemd/user/default.target.wants");
    let mut scan = Scan::default();
    let entries = match fs::read_dir(&wants) {
        Ok(e) => e,
        Err(e) => {
            scan.read_failed = true;
            scan.errors
                .push(format!("{} 를 읽지 못함: {e}", wants.display()));
            return scan;
        }
    };
    let mut names = Vec::new();
    for entry in entries {
        match entry {
            Ok(e) => {
                let n = e.file_name().to_string_lossy().to_string();
                if n.starts_with("klaw-") && n.ends_with(".service") {
                    names.push(n);
                }
            }
            Err(e) => scan.errors.push(format!("목록 항목 읽기 실패: {e}")),
        }
    }
    names.sort();
    for n in names {
        if skip.contains(&n) || n == "klaw-health.service" || n == "klaw-rc.service" {
            continue;
        }
        match run_cmd("systemctl", &["--user", "show", &n, "-p", "Type", "--value"]) {
            Ok(o) if o.status.success() => {
                if String::from_utf8_lossy(&o.stdout).trim() == "oneshot" {
                    continue;
                }
            }
            Ok(o) => {
                scan.errors.push(format!(
                    "{n}: Type 을 읽지 못함(exit {})",
                    o.status.code().unwrap_or(-1)
                ));
                continue;
            }
            Err(e) => {
                scan.errors.push(format!(
                    "{n}: systemctl 실행 실패: {}",
                    one_line(&e.to_string(), DETAIL_CHARS)
                ));
                continue;
            }
        }
        scan.units.push(n);
    }
    scan
}

fn state_of(unit: &str) -> Result<String, String> {
    let out = run_cmd("systemctl", &["--user", "is-active", unit])
        .map_err(|e| format!("systemctl 실행 실패: {}", one_line(&e.to_string(), DETAIL_CHARS)))?;
    let state = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if state.is_empty() {
        return Err(format!("상태를 읽지 못함(exit {})", out.status.code().unwrap_or(-1)));
    }
    Ok(state)
}

/// 유닛이 지금 상태에 들어온 시각(부팅 뒤 마이크로초). 확인하지 못하면 `None`.
fn enter_timestamp(unit: &str) -> Option<u64> {
    let out = run_cmd(
        "systemctl",
        &[
            "--user",
            "show",
            unit,
            "-p",
            "ActiveEnterTimestampMonotonic",
            "--value",
        ],
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|&v| v > 0)
}

/// 유닛이 지금 상태에 들어온 뒤 흐른 시간(초). 확인하지 못하면 `None`.
fn start_age_secs(unit: &str) -> Option<f64> {
    let entered_us = enter_timestamp(unit)?;
    let uptime: f64 = fs::read_to_string("/proc/uptime")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let age = uptime - entered_us as f64 / 1_000_000.0;
    if age.is_finite() && age >= 0.0 {
        Some(age)
    } else {
        None
    }
}

fn is_starting_state(state: &str) -> bool {
    matches!(state, "activating" | "reloading")
}

/// 시작 중 유예 시간(초). `KLAW_HEALTH_STARTING_GRACE_SEC` 는 시험·디버깅용이며,
/// 값이 없거나 숫자가 아니면 기본 5분을 쓴다.
fn starting_grace_secs() -> f64 {
    env_contract::env_f64_nonneg("KLAW_HEALTH_STARTING_GRACE_SEC", DEFAULT_STARTING_GRACE_SECS)
}

/// 내려갔거나 멈춘 유닛을 다시 띄우고, 결과를 고침/실패로 나눈다.
fn first_stderr_line(out: &std::process::Output) -> Option<String> {
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| one_line(l, DETAIL_CHARS))
}

/// `systemctl --user <action>` 의 실패 이유를 한 줄로 만든다 (종료 코드·stderr를 버리지 않는다, #912).
/// `start`·`restart` 양쪽에서 쓰므로 실제 동작 이름을 받아 적는다.
fn restart_failure_note(action: &str, res: &std::io::Result<std::process::Output>) -> Option<String> {
    match res {
        Err(e) => Some(format!(
            "systemctl {action} 실행 실패: {}",
            one_line(&e.to_string(), DETAIL_CHARS)
        )),
        Ok(o) if !o.status.success() => {
            let code = o.status.code().unwrap_or(-1);
            Some(match first_stderr_line(o) {
                Some(s) => format!("systemctl {action} 종료 코드 {code}: {s}"),
                None => format!("systemctl {action} 종료 코드 {code} (stderr 없음)"),
            })
        }
        Ok(_) => None,
    }
}

fn restart_and_classify(
    unit: &str,
    before: &str,
    fixed: &mut Vec<String>,
    broken: &mut Vec<String>,
) {
    let ts_before = enter_timestamp(unit);
    let _ = run_cmd("systemctl", &["--user", "reset-failed", unit]);
    let start_res = run_cmd("systemctl", &["--user", "start", unit]);
    let note = restart_failure_note("start", &start_res);
    let describe = |state: &str| match &note {
        Some(n) => format!("{unit}: {before} → {state} ({n})"),
        None => format!("{unit}: {before} → {state}"),
    };
    let after = match state_of(unit) {
        Ok(s) => s,
        Err(e) => {
            broken.push(match &note {
                Some(n) => format!("{unit}: {before} → {e} ({n})"),
                None => format!("{unit}: {before} → {e}"),
            });
            return;
        }
    };
    if after == "active" {
        fixed.push(format!("{unit}: {before} → active"));
        return;
    }
    if is_starting_state(&after) {
        // 다시 시작이 먹혔는지는 상태 진입 시각이 바뀌었는지로 가른다.
        let ts_after = enter_timestamp(unit);
        if ts_after.is_some() && ts_after != ts_before {
            fixed.push(format!("{unit}: {before} → {after}(다시 시작함)"));
        } else {
            broken.push(describe(&format!("{after} 에 머묾")));
        }
        return;
    }
    broken.push(describe(&after));
}

/// `klaw-rc-start` 자리의 상태.
#[derive(Debug, PartialEq, Eq)]
enum RcEntry {
    /// 점검 스크립트가 설치되어 있지 않다.
    Missing,
    Present,
    /// 심볼릭 링크가 가리키는 대상이 없다.
    Dangling(String),
}

fn rc_entry(path: &Path) -> RcEntry {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            if path.exists() {
                RcEntry::Present
            } else {
                let target = fs::read_link(path)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| "알 수 없음".to_string());
                RcEntry::Dangling(one_line(&target, DETAIL_CHARS))
            }
        }
        Ok(_) => {
            if path.exists() {
                RcEntry::Present
            } else {
                RcEntry::Missing
            }
        }
        Err(_) => RcEntry::Missing,
    }
}

/// Remote Control 점검. `rc_start` 는 `klaw-rc-start --dry-run` 을 부른다.
/// 점검 대상으로 셌으면 `true` 를 돌려준다.
fn check_remote_control(
    rc_start: &Path,
    dry: bool,
    fine: &mut Vec<String>,
    fixed: &mut Vec<String>,
    broken: &mut Vec<String>,
) -> bool {
    match rc_entry(rc_start) {
        RcEntry::Missing => false,
        RcEntry::Dangling(target) => {
            broken.push(format!(
                "Remote Control: klaw-rc-start 링크가 깨짐 → {target}"
            ));
            true
        }
        RcEntry::Present => {
            let rc_str = rc_start.to_string_lossy().to_string();
            let run = match run_cmd(&rc_str, &["--dry-run"]) {
                Ok(r) => r,
                Err(e) => {
                    broken.push(format!(
                        "Remote Control: klaw-rc-start 실행 실패: {}",
                        one_line(&e.to_string(), DETAIL_CHARS)
                    ));
                    return true;
                }
            };
            let code = run.status.code().unwrap_or(1);
            if code == 0 {
                fine.push("Remote Control".to_string());
            } else if code == 10 && dry {
                fixed.push("Remote Control: 내려가 있음 → (dry-run) klaw-rc.service 다시 시작".to_string());
            } else if code == 10 {
                let _ = run_cmd("systemctl", &["--user", "reset-failed", "klaw-rc.service"]);
                let restart_res = run_cmd("systemctl", &["--user", "restart", "klaw-rc.service"]);
                thread::sleep(Duration::from_secs(5));
                if run_cmd(&rc_str, &["--dry-run"]).map(|o| o.status.success()).unwrap_or(false) {
                    fixed.push("Remote Control: 내려가 있어 tmux 에 다시 띄움".to_string());
                } else {
                    let note = restart_failure_note("restart", &restart_res);
                    broken.push(match note {
                        Some(n) => format!(
                            "Remote Control: klaw-rc.service 를 다시 시작했지만 아직 안 보임 ({n})"
                        ),
                        None => "Remote Control: klaw-rc.service 를 다시 시작했지만 아직 안 보임".to_string(),
                    });
                }
            } else {
                let reason = first_stderr_line(&run);
                broken.push(match reason {
                    Some(s) => format!("Remote Control: 종료 코드 {code}: {s}"),
                    None => format!("Remote Control: 종료 코드 {code}"),
                });
            }
            true
        }
    }
}

fn join_capped(items: &[String], max: usize) -> String {
    if items.is_empty() {
        return "없음".to_string();
    }
    let shown = items.len().min(max);
    let mut out = items[..shown].join(", ");
    if items.len() > shown {
        out.push_str(&format!(" 외 {}개", items.len() - shown));
    }
    out
}

/// 점검 결과 요약. `(제목, 색, 정상인가)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Watch {
    Ok,
    ReadFailed,
    NoTargets,
}

impl Watch {
    fn as_str(self) -> &'static str {
        match self {
            Watch::Ok => "ok",
            Watch::ReadFailed => "read_failed",
            Watch::NoTargets => "no_targets",
        }
    }

    fn from_str(s: &str) -> Watch {
        match s {
            "read_failed" => Watch::ReadFailed,
            "no_targets" => Watch::NoTargets,
            _ => Watch::Ok,
        }
    }
}

/// 종료 코드 계약 (#809 리뷰, #887):
///
/// - 0: 이상 없음(상태 저장 정상)
/// - 1: 이상을 찾아 **실제로** 스스로 알렸다. `klaw-unit-failure` 는 이 경우만 중복이라 건너뛴다.
/// - 2: 이상이 있는데 알림이 나가지 못했다 → 핸들러가 대신 알린다.
/// - 3: 상태 저장 실패 → 알렸다고 볼 수 없으므로 핸들러가 알린다.
///
/// 예전에는 상태 저장 실패도 1 이라, 알린 내용이 없는데도 핸들러가 자체 보고로 오인해
/// 억제했다(#887).
fn exit_code(problems: bool, state_failed: bool, notify_failed: bool) -> i32 {
    if problems && notify_failed {
        2
    } else if state_failed {
        3
    } else if problems {
        1
    } else {
        0
    }
}

fn report_title(first: bool, watch: Watch, ok: bool, fixed_empty: bool, starting_empty: bool) -> String {
    let phase = if first { "🩺 부팅 뒤 점검" } else { "🩺 자동 복구" };
    let tail = match watch {
        Watch::ReadFailed => "점검 목록을 읽지 못함",
        Watch::NoTargets => "점검 대상 0건",
        Watch::Ok => {
            if !ok {
                "다시 못 띄운 것 있음"
            } else if first {
                if !fixed_empty {
                    "고친 것 있음"
                } else if !starting_empty {
                    "시작 중"
                } else {
                    "모두 떠 있음"
                }
            } else if !fixed_empty {
                "다시 띄웠음"
            } else {
                "이상 없음"
            }
        }
    };
    format!("{phase}: {tail}")
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let opts = match parse_args(&args) {
        Ok(o) if o.help => {
            println!("{HEALTH_USAGE}");
            return;
        }
        Ok(o) => o,
        Err(msg) => {
            eprintln!("{msg}");
            process::exit(2);
        }
    };
    let dry = opts.dry;
    let quiet = opts.quiet;
    let home = home_dir();
    let (cfg, cfg_errors) = load_health_config(&home);
    let state_path = home.join(".local/state/klaw/health.json");
    let rc_start = home.join(".local/bin/klaw-rc-start");

    let skip: BTreeSet<String> = cfg
        .get("SKIP")
        .map(|s| parse_skip_units(s))
        .unwrap_or_default();

    let grace = starting_grace_secs();
    let mut scan = resident_units(&skip);
    let cfg_read_failed = !cfg_errors.is_empty();
    scan.errors.extend(cfg_errors);
    let (mut fixed, mut broken, mut fine, mut starting) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());

    for u in &scan.units {
        let state = match state_of(u) {
            Ok(s) => s,
            Err(e) => {
                broken.push(format!("{u}: {e}"));
                continue;
            }
        };
        if state == "active" {
            fine.push(u.clone());
            continue;
        }
        if is_starting_state(&state) {
            let age = start_age_secs(u);
            if let Some(a) = age {
                if a < grace {
                    starting.push(format!("{u}: {state} ({}초)", a.round() as i64));
                    continue;
                }
            }
            // 오래 시작 중이거나 경과를 알 수 없으면 멈춘 것으로 보고 다시 시작한다.
            let why = match age {
                Some(a) => format!("{}분 넘게 {state}", (a / 60.0).round() as i64),
                None => format!("{state}(경과 미상)"),
            };
            if dry {
                fixed.push(format!("{u}: {why} → (dry-run) 다시 시작"));
            } else {
                restart_and_classify(u, &why, &mut fixed, &mut broken);
            }
            continue;
        }
        if dry {
            fixed.push(format!("{u}: {state} → (dry-run) 다시 시작"));
            continue;
        }
        restart_and_classify(u, &state, &mut fixed, &mut broken);
    }

    let rc_checked = check_remote_control(&rc_start, dry, &mut fine, &mut fixed, &mut broken);
    // 점검 대상 수와 정상·시작 중·고침·실패 집계가 같은 대상을 기준으로 하도록 Remote Control 을 포함한다 (#912).
    let target_total = scan.units.len() + usize::from(rc_checked);

    let watch = if scan.read_failed {
        Watch::ReadFailed
    } else if target_total == 0 {
        Watch::NoTargets
    } else {
        Watch::Ok
    };
    let scan_failed = !scan.errors.is_empty();
    let problems = !broken.is_empty() || scan_failed || watch != Watch::Ok;

    let mut st: BTreeMap<String, JVal> = read_file_bounded(&state_path, STATE_MAX_BYTES)
        .ok()
        .and_then(|s| parse_json(&s))
        .and_then(|v| v.as_obj().cloned())
        .unwrap_or_default();
    let bid = fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .unwrap_or_default()
        .trim()
        .to_string();
    let discord_on = discord_configured(&cfg);
    let first_local = st.get("boot").and_then(JVal::as_str) != Some(bid.as_str());
    let first_discord =
        discord_on && st.get("discord_boot").and_then(JVal::as_str) != Some(bid.as_str());
    let first = first_local || first_discord;
    let watch_before = st
        .get("watch")
        .and_then(JVal::as_str)
        .map(Watch::from_str)
        .unwrap_or(Watch::Ok);
    let discord_watch_matches = st.get("discord_boot").and_then(JVal::as_str)
        == Some(bid.as_str())
        && st
            .get("discord_watch")
            .and_then(JVal::as_str)
            .map(Watch::from_str)
            == Some(watch);

    for e in &scan.errors {
        println!("klaw-health: {e}");
    }
    for l in fixed.iter().chain(broken.iter()) {
        println!("klaw-health: {l}");
    }
    if !quiet {
        match watch {
            Watch::ReadFailed => {
                println!("klaw-health: 점검 목록을 읽지 못했습니다 — 대상을 확인하지 못했습니다")
            }
            Watch::NoTargets => {
                println!("klaw-health: 점검 대상 0건 — 상주 klaw-* 유닛을 확인하지 못했습니다")
            }
            Watch::Ok => {}
        }
        if rc_checked {
            println!(
                "klaw-health: 점검 {}건 (상주 유닛 {}, Remote Control 1), 정상 {}, 시작 중 {}, 고침 {}, 실패 {}",
                target_total,
                scan.units.len(),
                fine.len(),
                starting.len(),
                fixed.len(),
                broken.len()
            );
        } else {
            println!(
                "klaw-health: 점검 {}건, 정상 {}, 시작 중 {}, 고침 {}, 실패 {}",
                target_total,
                fine.len(),
                starting.len(),
                fixed.len(),
                broken.len()
            );
        }
    }
    if dry {
        // 미리보기도 발견한 이상을 종료 코드로 알린다 (#733).
        let found = problems || !fixed.is_empty();
        process::exit(if found { 1 } else { 0 });
    }

    let notify_needed = first
        || watch != watch_before
        || (discord_on && !discord_watch_matches)
        || !fixed.is_empty()
        || !broken.is_empty()
        || scan_failed;
    let mut state_failed = false;
    // Discord 가 꺼져 있거나 이전 실행에서 보내지 못한 이상 상태가 이어지면
    // 스스로 Discord 로 알린 적이 없으므로 종료 코드 1(자체 보고 완료)로 끝내지 않는다(#887).
    let mut notify_failed = problems && !discord_watch_matches;
    if notify_needed {
        let ok = !problems;
        let title = report_title(first, watch, ok, fixed.is_empty(), starting.is_empty());
        // 실패·점검 오류를 앞에 둔다. 정상 목록이 길어 본문 상한에 걸려도 진단 핵심이 먼저 남는다 (#912).
        let mut lines = vec![if rc_checked {
            format!("점검 대상 {}건 (상주 유닛 {}, Remote Control 1)", target_total, scan.units.len())
        } else {
            format!("점검 대상 {}건", target_total)
        }];
        for l in &broken {
            lines.push(format!("실패: {l}"));
        }
        for e in &scan.errors {
            lines.push(format!("점검 오류: {e}"));
        }
        for l in &fixed {
            lines.push(format!("고침: {l}"));
        }
        if !starting.is_empty() {
            lines.push(format!("시작 중: {}", join_capped(&starting, LIST_NAMES)));
        }
        lines.push(format!("정상: {}", join_capped(&fine, LIST_NAMES)));
        let posted = notify_discord(&cfg, &title, if ok { GREEN } else { YELLOW }, &lines);
        // 알림이 실제로 나가지 못하면(전송 실패든 이 설정에 Discord 가 없든)
        // 스스로 알린 것이 아니므로 종료 코드 2 로 갈라 핸들러가 대신 알린다.
        // 상태 저장 실패는 exit_code 가 3 으로 갈라 자체 보고(1)와 구분한다(#887).
        notify_failed = !posted;
        if posted || (!discord_on && !cfg_read_failed) {
            st.insert("boot".to_string(), JVal::Str(bid.clone()));
            st.insert("watch".to_string(), JVal::Str(watch.as_str().to_string()));
            if posted {
                st.insert("discord_boot".to_string(), JVal::Str(bid));
                st.insert(
                    "discord_watch".to_string(),
                    JVal::Str(watch.as_str().to_string()),
                );
            }
            if let Err(e) = write_atomic(&state_path, &JVal::Obj(st).to_json()) {
                eprintln!(
                    "klaw-health: 상태 저장 실패: {} — 다음 실행이 같은 점검을 되풀이합니다",
                    one_line(&e.to_string(), DETAIL_CHARS)
                );
                state_failed = true;
            }
        } else {
            eprintln!("klaw-health: Discord 알림을 보내지 못했습니다");
        }
    }
    process::exit(exit_code(problems, state_failed, notify_failed));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_args_and_skip_units() {
        assert_eq!(parse_args(&[]), Ok(HealthOpts::default()));
        assert_eq!(
            parse_args(&["--dry-run".into(), "--quiet".into()]),
            Ok(HealthOpts { dry: true, quiet: true, help: false })
        );
        assert_eq!(
            parse_args(&["--help".into()]),
            Ok(HealthOpts { dry: false, quiet: false, help: true })
        );
        assert!(parse_args(&["--dryrun".into()]).is_err());

        let skip = parse_skip_units("klaw-demo, klaw-keep.service , ");
        assert!(skip.contains("klaw-demo.service"));
        assert!(skip.contains("klaw-keep.service"));
        assert_eq!(skip.len(), 2);
    }

    #[test]
    fn test_report_title_tells_zero_targets_and_read_failure_733() {
        assert_eq!(
            report_title(true, Watch::Ok, true, true, true),
            "🩺 부팅 뒤 점검: 모두 떠 있음"
        );
        assert_eq!(
            report_title(true, Watch::Ok, true, true, false),
            "🩺 부팅 뒤 점검: 시작 중"
        );
        assert_eq!(
            report_title(false, Watch::NoTargets, false, true, true),
            "🩺 자동 복구: 점검 대상 0건"
        );
        assert_eq!(
            report_title(true, Watch::ReadFailed, false, true, true),
            "🩺 부팅 뒤 점검: 점검 목록을 읽지 못함"
        );
        assert_eq!(
            report_title(false, Watch::Ok, false, false, true),
            "🩺 자동 복구: 다시 못 띄운 것 있음"
        );
        assert_eq!(
            report_title(false, Watch::Ok, true, false, true),
            "🩺 자동 복구: 다시 띄웠음"
        );
        assert_eq!(
            report_title(false, Watch::Ok, true, true, true),
            "🩺 자동 복구: 이상 없음"
        );
    }

    #[test]
    fn test_exit_code_distinguishes_unnotified_problems_809() {
        // 이상 + 알림 성공(또는 알림 불필요) = 1: 핸들러가 중복이라 건너뛴다.
        assert_eq!(exit_code(true, false, false), 1);
        // 이상 + 알림 실패 = 2: 핸들러가 대신 알린다.
        assert_eq!(exit_code(true, false, true), 2);
        assert_eq!(exit_code(true, true, true), 2);
        // 이상 없음: 알림(부팅 보고 등) 실패만으로는 실패로 치지 않는다.
        assert_eq!(exit_code(false, false, true), 0);
        assert_eq!(exit_code(false, false, false), 0);
        // 상태 저장 실패는 자체 보고(1)와 구분되는 3 이다 (#887).
        assert_eq!(exit_code(false, true, false), 3);
        assert_eq!(exit_code(false, true, true), 3);
        assert_eq!(exit_code(true, true, false), 3);
        assert_eq!(exit_code(true, true, true), 2);
    }

    #[test]
    fn test_join_capped_733() {
        let items: Vec<String> = (1..=20).map(|i| format!("u{i}")).collect();
        let s = join_capped(&items, 12);
        assert!(s.contains("u12"));
        assert!(s.contains("외 8개"));
        assert_eq!(join_capped(&[], 3), "없음");
    }

    #[test]
    fn test_restart_failure_note_preserves_action_and_stderr_912() {
        use std::os::unix::process::ExitStatusExt;
        let out = std::process::Output {
            status: std::process::ExitStatus::from_raw(3 << 8),
            stdout: Vec::new(),
            stderr: b"Job for klaw-rc.service failed\n".to_vec(),
        };
        assert_eq!(
            restart_failure_note("restart", &Ok(out)).as_deref(),
            Some("systemctl restart 종료 코드 3: Job for klaw-rc.service failed")
        );
        let err = std::io::Error::new(std::io::ErrorKind::NotFound, "no systemctl");
        assert_eq!(
            restart_failure_note("start", &Err(err)).as_deref(),
            Some("systemctl start 실행 실패: no systemctl")
        );
    }
}
