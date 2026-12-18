//! 유닛이 실패했을 때 그 사실을 Discord 로 알린다 (#805, #887).
//!
//! `OnFailure=klaw-unit-failure@%n.service` 가 이 바이너리를 `%i`(실패한 유닛 이름)로 부른다.
//! 지금까지는 타이머 oneshot 이 실패해도 다음 성공이나 매일 09:00 하루 요약의 "실패한 klaw 유닛"
//! 목록까지 아무 알림이 없었다.
//!
//! #887 에서 드러난 경계를 함께 막는다.
//! - 유닛의 `TimeoutStartSec=2min` 안에 끝나도록 **전체 시간 예산**(기본 90초, `KLAW_UNIT_FAILURE_BUDGET_SEC`)을
//!   두고 조회·저널·잠금·Discord 전송이 그 예산을 나눠 쓴다. 조회 출력은 바이트 상한을 건 파이프로 읽고,
//!   상태 파일 잠금은 Discord 네트워크 호출 동안 쥐지 않아 동시 실패 유닛들이 서로 막지 않게 한다.
//! - 실패한 실행의 결과는 systemd 가 `OnFailure=` 유닛에 넘겨 주는 `MONITOR_SERVICE_RESULT`·
//!   `MONITOR_EXIT_CODE`·`MONITOR_EXIT_STATUS`·`MONITOR_INVOCATION_ID`(및 `SERVICE_RESULT`·`EXIT_CODE`·
//!   `EXIT_STATUS`)를 우선 쓰고, 조회 시점 `systemctl show` 값과 다르면 그 사실을 적는다.
//! - 손상되거나 비정상 값(미래 시각, 문자열·bool·null, 거대한 수)이 든 상태 기록은 경고하고 버린다.
//! - Discord 가 설정되지 않았거나 보내지 못했을 때는 알림 시각을 기록하지 않아, 나중에 설정을 켠 뒤
//!   첫 알림이 과거 기록 때문에 억제되지 않는다.
//! - 전송이 429·5xx·네트워크 오류로 실패하면 `Retry-After` 를 지켜 프로세스 안에서 다시 보낸다.

use klaw_ops::{
    env_contract, home_dir, is_invisible_char, notify_discord_until, now_unix_secs_checked,
    one_line, parse_json, read_env_file_bounded, read_file_bounded, run_cmd_capped,
    try_flock_exclusive, write_atomic, JVal, NotifyResult, RED,
};
use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const USAGE: &str = "사용법: klaw-unit-failure <유닛 이름> | --help";
const DEFAULT_GAP_SECS: i64 = 30 * 60;
/// 유닛의 `TimeoutStartSec=2min` 보다 짧은 전체 시간 예산(#887).
const DEFAULT_BUDGET_SECS: u64 = 90;
const MAX_BUDGET_SECS: u64 = 110;
const JOURNAL_LINES: usize = 6;
/// 빈 줄에 실제 기록이 밀려나지 않도록 넉넉히 읽고, 마지막 6줄(비어 있지 않은 줄)만 쓴다.
const JOURNAL_FETCH_LINES: usize = 60;
const LINE_CHARS: usize = 200;
/// 저널 한 줄에서 보관할 원시 바이트 상한. 200자(한글 약 600바이트)를 보존할 만큼만 둔다.
const JOURNAL_RAW_LINE_CAP: usize = 4096;
const JOURNAL_STDERR_CAP: usize = 8192;
const CONFIG_MAX_BYTES: usize = 64 * 1024;
const STATE_MAX_BYTES: usize = 256 * 1024;
const STATE_BACKUP_EXT: &str = "json.corrupt";
const NOTIFY_ATTEMPTS: u32 = 3;
/// `systemctl show` 출력 상한.
const SHOW_STDOUT_CAP: usize = 64 * 1024;
const SHOW_STDERR_CAP: usize = 16 * 1024;
const UNIT_NAME_MAX_CHARS: usize = 256;

const UNIT_SUFFIXES: &[&str] = &[
    ".service",
    ".socket",
    ".device",
    ".mount",
    ".automount",
    ".swap",
    ".target",
    ".path",
    ".timer",
    ".slice",
    ".scope",
];

fn state_path() -> PathBuf {
    home_dir().join(".local/state/klaw/unit-failure.json")
}

/// `KLAW_UNIT_FAILURE_MIN_GAP_SEC` 를 읽는다. 설정됐는데 해석할 수 없으면 경고하고 기본값을 쓴다(#887).
fn gap_secs(notes: &mut Vec<String>) -> i64 {
    match env::var("KLAW_UNIT_FAILURE_MIN_GAP_SEC") {
        Err(env::VarError::NotPresent) => DEFAULT_GAP_SECS,
        Err(env::VarError::NotUnicode(_)) => {
            notes.push(
                "KLAW_UNIT_FAILURE_MIN_GAP_SEC 값이 UTF-8 이 아닙니다 — 기본 30분을 씁니다"
                    .to_string(),
            );
            DEFAULT_GAP_SECS
        }
        Ok(raw) => {
            let s = raw.trim();
            if s.is_empty() {
                notes.push(
                    "KLAW_UNIT_FAILURE_MIN_GAP_SEC 가 비어 있습니다 — 기본 30분을 씁니다"
                        .to_string(),
                );
                return DEFAULT_GAP_SECS;
            }
            match s.parse::<i64>() {
                Ok(v) if v >= 0 => v,
                Ok(v) => {
                    notes.push(format!(
                        "KLAW_UNIT_FAILURE_MIN_GAP_SEC={v} 는 음수입니다 — 기본 30분을 씁니다"
                    ));
                    DEFAULT_GAP_SECS
                }
                Err(_) => {
                    notes.push(format!(
                        "KLAW_UNIT_FAILURE_MIN_GAP_SEC='{}' 를 정수 초로 해석할 수 없습니다 — 기본 30분을 씁니다",
                        one_line(s, 40)
                    ));
                    DEFAULT_GAP_SECS
                }
            }
        }
    }
}

/// 전체 시간 예산(초). 유닛 상한보다 길게 잡히면 경고하고 상한을 건다(#887).
fn budget_secs(notes: &mut Vec<String>) -> u64 {
    match env::var("KLAW_UNIT_FAILURE_BUDGET_SEC") {
        Err(env::VarError::NotPresent) => DEFAULT_BUDGET_SECS,
        Err(env::VarError::NotUnicode(_)) => {
            notes.push(
                "KLAW_UNIT_FAILURE_BUDGET_SEC 값이 UTF-8 이 아닙니다 — 기본 90초를 씁니다"
                    .to_string(),
            );
            DEFAULT_BUDGET_SECS
        }
        Ok(raw) => {
            let s = raw.trim();
            if s.is_empty() {
                notes.push(
                    "KLAW_UNIT_FAILURE_BUDGET_SEC 가 비어 있습니다 — 기본 90초를 씁니다"
                        .to_string(),
                );
                return DEFAULT_BUDGET_SECS;
            }
            match s.parse::<u64>() {
                Ok(0) => {
                    notes.push(
                        "KLAW_UNIT_FAILURE_BUDGET_SEC=0 은 쓸 수 없습니다 — 기본 90초를 씁니다"
                            .to_string(),
                    );
                    DEFAULT_BUDGET_SECS
                }
                Ok(v) if v > MAX_BUDGET_SECS => {
                    notes.push(format!(
                        "KLAW_UNIT_FAILURE_BUDGET_SEC={v} 가 너무 큽니다(유닛 상한 2분) — {MAX_BUDGET_SECS}초로 줄입니다"
                    ));
                    MAX_BUDGET_SECS
                }
                Ok(v) => v,
                Err(_) => {
                    notes.push(format!(
                        "KLAW_UNIT_FAILURE_BUDGET_SEC='{}' 를 정수 초로 해석할 수 없습니다 — 기본 90초를 씁니다",
                        one_line(s, 40)
                    ));
                    DEFAULT_BUDGET_SECS
                }
            }
        }
    }
}

fn cmd_timeout_cap() -> Duration {
    let secs = env_contract::env_u64_positive("KLAW_CMD_TIMEOUT_SEC", 120);
    Duration::from_secs(secs)
}

fn remaining_until(deadline: Instant) -> Option<Duration> {
    deadline.checked_duration_since(Instant::now())
}

fn query_timeout(query_deadline: Instant) -> Option<Duration> {
    let rem = remaining_until(query_deadline)?;
    if rem.is_zero() {
        return None;
    }
    Some(cmd_timeout_cap().min(rem))
}

/// `systemctl show`(D-Bus)가 매달려도 `journalctl`(저널 파일 직접 조회) 몫을 절반 남겨 둔다(#887).
fn unit_state_timeout(query_deadline: Instant) -> Option<Duration> {
    let rem = remaining_until(query_deadline)?;
    if rem.is_zero() {
        return None;
    }
    let slice = if rem > Duration::from_millis(1200) {
        rem / 2
    } else {
        rem
    };
    Some(cmd_timeout_cap().min(slice))
}

/// 간격을 사람이 읽는 말로 적는다. 30초를 `0분`, 90초를 `1분`으로 쓰던 것을 고친다(#887).
fn format_gap(secs: i64) -> String {
    if secs <= 0 {
        return "0초".to_string();
    }
    if secs % 60 == 0 {
        return format!("{}분", secs / 60);
    }
    if secs < 60 {
        return format!("{secs}초");
    }
    format!("{}분 {}초", secs / 60, secs % 60)
}

fn has_unit_suffix(name: &str) -> bool {
    UNIT_SUFFIXES
        .iter()
        .any(|s| name.len() > s.len() && name.ends_with(s))
}

fn is_valid_unit_token(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.starts_with('.')
        && !s.contains('/')
        && !s
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || is_invisible_char(c))
}

/// `klaw-health` 처럼 접미사 없는 이름은 `.service` 를 붙여 `%n` 이 주는 이름과 맞춘다(#887).
fn normalize_unit_name(name: &str) -> String {
    if has_unit_suffix(name) {
        name.to_string()
    } else {
        format!("{name}.service")
    }
}

/// 명령행 유닛 이름을 검사·정규화한다. 제어문자·공백·경로·과도한 길이는 표시를 어지럽히므로 2 로 거부한다.
fn parse_unit_arg(args: &[OsString]) -> Result<String, String> {
    match args {
        [] => Err(format!("유닛 이름이 필요합니다\n{USAGE}")),
        [a] => {
            let s = a
                .to_str()
                .ok_or_else(|| format!("유닛 이름이 UTF-8 이 아닙니다\n{USAGE}"))?;
            if s == "--help" || s == "-h" {
                return Err(USAGE.to_string());
            }
            if s.is_empty() || s.starts_with('-') || s.starts_with('.') || s.contains('/') {
                return Err(format!(
                    "유닛 이름이 아닙니다: {}\n{USAGE}",
                    one_line(s, 80)
                ));
            }
            if s
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || is_invisible_char(c))
            {
                return Err(format!(
                    "유닛 이름에 공백·제어문자가 있습니다: {}\n{USAGE}",
                    one_line(s, 80)
                ));
            }
            let norm = normalize_unit_name(s);
            if norm.chars().count() > UNIT_NAME_MAX_CHARS {
                return Err(format!(
                    "유닛 이름이 너무 깁니다({UNIT_NAME_MAX_CHARS}자 초과)\n{USAGE}"
                ));
            }
            Ok(norm)
        }
        _ => Err(format!("인자는 하나만 받습니다(실패한 유닛 이름)\n{USAGE}")),
    }
}

fn stderr_snippet(s: &str, max_chars: usize) -> String {
    let t = s.trim();
    if t.is_empty() {
        return String::new();
    }
    let flat: Vec<&str> = t.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    one_line(&flat.join(" "), max_chars)
}

/// 상태 파일에 담긴 시각 값이 실제 시각으로 쓸 수 있는지 검사한다(#887).
///
/// 숫자가 아니거나, 유한하지 않거나, 정수가 아니거나, 0 이하이거나, 지금보다 미래이면 버린다.
fn valid_state_timestamp(v: &JVal, now: i64) -> Result<i64, String> {
    let n = match v {
        JVal::Num(n) => *n,
        JVal::Str(_) => return Err("값이 숫자가 아닙니다(문자열)".to_string()),
        JVal::Bool(_) => return Err("값이 숫자가 아닙니다(bool)".to_string()),
        JVal::Null => return Err("값이 숫자가 아닙니다(null)".to_string()),
        JVal::Arr(_) | JVal::Obj(_) => return Err("값이 숫자가 아닙니다(배열·객체)".to_string()),
    };
    if !n.is_finite() {
        return Err("값이 유한한 숫자가 아닙니다".to_string());
    }
    if n <= 0.0 {
        return Err(format!("값 {n} 이 0 이하입니다"));
    }
    if n.fract() != 0.0 {
        return Err(format!("값 {n} 이 정수가 아닙니다"));
    }
    // i64::MAX 를 f64 로 바꾸면 2^63(9223372036854775808.0)으로 반올림되므로 `>=` 로 막는다.
    if n >= 9_223_372_036_854_775_808.0 {
        return Err(format!("값 {n} 이 너무 큽니다"));
    }
    let ts = n as i64;
    if ts > now {
        return Err(format!("시각 {ts} 이 미래입니다(지금 {now})"));
    }
    Ok(ts)
}

/// 공용 상태 파일에서 다른 유닛 기록을 만료 정리할 최소 보존 기간.
///
/// 한 번의 실행이 `KLAW_UNIT_FAILURE_MIN_GAP_SEC=0`(또는 30분 미만)으로 불리더라도
/// 공용 `unit-failure.json` 에 적힌 다른 유닛들의 기본 30분 억제 기록을 지우지 않는다(#887).
fn state_retention_secs(gap: i64) -> i64 {
    gap.max(DEFAULT_GAP_SECS)
}

fn is_unit_recent(state: &BTreeMap<String, JVal>, unit: &str, now: i64, gap: i64) -> bool {
    gap > 0
        && state
            .get(unit)
            .and_then(JVal::as_i64)
            .is_some_and(|ts| now >= ts && now.saturating_sub(ts) < gap)
}

fn monotonic_wall_now(prev: Option<i64>) -> Option<i64> {
    match (now_unix_secs_checked(), prev) {
        (Some(cur), Some(p)) => Some(cur.max(p)),
        (Some(cur), None) => Some(cur),
        (None, p) => p,
    }
}

/// 상태 맵에서 만료된 항목·비정상 항목을 정리한다. 반환: (정리된 맵, 경고 목록).
fn sanitize_state(
    raw: BTreeMap<String, JVal>,
    now: i64,
    retention_gap: i64,
) -> (BTreeMap<String, JVal>, Vec<String>) {
    let mut out: BTreeMap<String, JVal> = BTreeMap::new();
    let mut warnings: Vec<String> = Vec::new();
    for (key, val) in raw {
        let key_for_msg = one_line(&key, 60);
        let canon = normalize_unit_name(&key);
        if !is_valid_unit_token(&key) || canon.chars().count() > UNIT_NAME_MAX_CHARS {
            warnings.push(format!(
                "상태 항목 이름 '{key_for_msg}' 이 올바르지 않아 버렸습니다"
            ));
            continue;
        }
        let ts = match valid_state_timestamp(&val, now) {
            Ok(ts) => ts,
            Err(e) => {
                warnings.push(format!(
                    "'{}' 상태 기록을 무시했습니다: {e}",
                    one_line(&canon, 60)
                ));
                continue;
            }
        };
        if retention_gap <= 0 || now.saturating_sub(ts) >= retention_gap {
            continue; // 만료된 기록은 지운다(#887).
        }
        match out.get(&canon).and_then(JVal::as_i64) {
            Some(prev) if prev >= ts => {}
            _ => {
                out.insert(canon, JVal::Num(ts as f64));
            }
        }
    }
    (out, warnings)
}

/// `systemctl show` 의 `키=값` 줄을 읽는다. 실패하면 원인(표준 오류 포함)을 돌려준다.
fn unit_state(unit: &str, query_deadline: Instant) -> Result<BTreeMap<String, String>, String> {
    let Some(timeout) = unit_state_timeout(query_deadline) else {
        return Err("상태 조회 시간 예산을 넘었습니다".to_string());
    };
    let show = |with_timestamp: bool, timeout: Duration| {
        let mut args: Vec<&str> = vec!["--user"];
        if with_timestamp {
            args.push("--timestamp=unix");
        }
        args.extend([
            "show",
            unit,
            "-p",
            "LoadState",
            "-p",
            "Result",
            "-p",
            "ExecMainCode",
            "-p",
            "ExecMainStatus",
            "-p",
            "NRestarts",
            "-p",
            "ActiveState",
            "-p",
            "InvocationID",
            "-p",
            "ExecMainStartTimestamp",
            "-p",
            "ExecMainExitTimestamp",
        ]);
        run_cmd_capped(
            "systemctl",
            &args,
            timeout,
            SHOW_STDOUT_CAP,
            SHOW_STDERR_CAP,
        )
    };
    let mut out = show(true, timeout).map_err(|e| format!("systemctl 실행 실패: {e}"))?;
    // systemd 251 이전에는 `--timestamp=unix` 가 없다. 그 경우에만 없이 한 번 더 부른다.
    if !out.timed_out && out.status.map(|s| !s.success()).unwrap_or(false) && {
        let e = out.stderr.to_ascii_lowercase();
        e.contains("unrecognized option")
            || e.contains("unknown option")
            || e.contains("invalid option")
            || e.contains("--timestamp")
    } {
        let Some(timeout2) = unit_state_timeout(query_deadline) else {
            return Err("상태 조회 시간 예산을 넘었습니다".to_string());
        };
        out = show(false, timeout2).map_err(|e| format!("systemctl 실행 실패: {e}"))?;
    }
    if out.timed_out {
        let secs = ((timeout.as_millis() + 500) / 1000).max(1);
        return Err(format!("systemctl show 시간 초과 ({secs}초)"));
    }
    let status = out
        .status
        .ok_or_else(|| "systemctl show 상태를 얻지 못했습니다".to_string())?;
    if !status.success() {
        let err = stderr_snippet(&out.stderr, LINE_CHARS);
        let code = status.code().unwrap_or(-1);
        return Err(if err.is_empty() {
            format!("systemctl show 실패(종료 코드 {code})")
        } else {
            format!("systemctl show 실패(종료 코드 {code}): {err}")
        });
    }
    let mut map = BTreeMap::new();
    for line in out.stdout.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            if !k.is_empty() {
                map.insert(k.to_string(), v.trim().to_string());
            }
        }
    }
    if map.is_empty() {
        let note = if out.stdout_truncated {
            " (출력이 상한에서 잘렸습니다)"
        } else {
            ""
        };
        return Err(format!(
            "systemctl show 가 아무 상태도 내지 않았습니다{note}"
        ));
    }
    Ok(map)
}

fn env_nonempty(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn valid_invocation_id(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.len() == 32 && t.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(t.to_ascii_lowercase())
    } else {
        None
    }
}

/// 실패한 실행의 결과. systemd `OnFailure=` 가 넘긴 `MONITOR_*`(및 `SERVICE_RESULT` 등)를 우선한다(#887).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Observed {
    result: String,
    exit_desc: String,
    status_raw: Option<String>,
    /// `exited`·`killed`·`dumped` (환경 변수 또는 ExecMainCode 에서 해석).
    kind: Option<String>,
    /// systemd 251+ `MONITOR_INVOCATION_ID` (32자리 16진수).
    invocation_id: Option<String>,
    from_env: bool,
}

fn signal_name(n: i64) -> Option<&'static str> {
    Some(match n {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        4 => "SIGILL",
        5 => "SIGTRAP",
        6 => "SIGABRT",
        7 => "SIGBUS",
        8 => "SIGFPE",
        9 => "SIGKILL",
        10 => "SIGUSR1",
        11 => "SIGSEGV",
        12 => "SIGUSR2",
        13 => "SIGPIPE",
        14 => "SIGALRM",
        15 => "SIGTERM",
        16 => "SIGSTKFLT",
        17 => "SIGCHLD",
        18 => "SIGCONT",
        19 => "SIGSTOP",
        20 => "SIGTSTP",
        21 => "SIGTTIN",
        22 => "SIGTTOU",
        23 => "SIGURG",
        24 => "SIGXCPU",
        25 => "SIGXFSZ",
        26 => "SIGVTALRM",
        27 => "SIGPROF",
        28 => "SIGWINCH",
        29 => "SIGIO",
        30 => "SIGPWR",
        31 => "SIGSYS",
        _ => return None,
    })
}

/// 숫자(`15`)와 systemd 환경 변수 신호 이름(`TERM`·`SIGTERM`)을 모두 `(번호, 표준 이름)` 으로 해석한다(#887).
fn parse_signal(status: &str) -> Option<(i64, &'static str)> {
    let s = status.trim();
    if let Ok(n) = s.parse::<i64>() {
        return signal_name(n).map(|name| (n, name));
    }
    let up = s.to_ascii_uppercase();
    let bare = up.strip_prefix("SIG").unwrap_or(&up);
    let n = match bare {
        "HUP" => 1,
        "INT" => 2,
        "QUIT" => 3,
        "ILL" => 4,
        "TRAP" => 5,
        "ABRT" | "IOT" => 6,
        "BUS" => 7,
        "FPE" => 8,
        "KILL" => 9,
        "USR1" => 10,
        "SEGV" => 11,
        "USR2" => 12,
        "PIPE" => 13,
        "ALRM" => 14,
        "TERM" => 15,
        "STKFLT" => 16,
        "CHLD" | "CLD" => 17,
        "CONT" => 18,
        "STOP" => 19,
        "TSTP" => 20,
        "TTIN" => 21,
        "TTOU" => 22,
        "URG" => 23,
        "XCPU" => 24,
        "XFSZ" => 25,
        "VTALRM" => 26,
        "PROF" => 27,
        "WINCH" => 28,
        "IO" | "POLL" => 29,
        "PWR" => 30,
        "SYS" | "UNUSED" => 31,
        _ => return None,
    };
    signal_name(n).map(|name| (n, name))
}

fn format_signal(status: &str, core: bool) -> String {
    let s = status.trim();
    if let Some((n, name)) = parse_signal(s) {
        if core {
            return format!("신호 {n} ({name}, 코어 덤프)");
        }
        return format!("신호 {n} ({name})");
    }
    match s.parse::<i64>() {
        Ok(n) if core => format!("신호 {n} (코어 덤프)"),
        Ok(n) => format!("신호 {n}"),
        Err(_) if core => format!("신호 {s} (코어 덤프)"),
        Err(_) => format!("신호 {s}"),
    }
}

/// `ExecMainCode`(1=exit, 2=killed, 3=dumped)와 `ExecMainStatus` 를 읽어 표시한다(#887).
fn describe_exec_code(code: Option<&str>, status: Option<&str>) -> String {
    let status = status.unwrap_or("?").trim();
    match code.map(str::trim) {
        Some("1") => format!("종료 코드 {status}"),
        Some("2") => format_signal(status, false),
        Some("3") => format_signal(status, true),
        Some("0") | None => format!("종료 코드 {status}"),
        Some(other) => format!("종료 코드/신호 {status} (ExecMainCode={other})"),
    }
}

fn kind_from_exec_code(code: Option<&str>) -> Option<String> {
    match code.map(str::trim) {
        Some("1") => Some("exited".to_string()),
        Some("2") => Some("killed".to_string()),
        Some("3") => Some("dumped".to_string()),
        _ => None,
    }
}

fn describe_env_exit(code: Option<&str>, status: Option<&str>) -> String {
    let st = status.unwrap_or("?");
    match code.map(str::trim) {
        Some("exited") => format!("종료 코드 {st}"),
        Some("killed") => format_signal(st, false),
        Some("dumped") => format_signal(st, true),
        Some(other) => format!("{other} {st}"),
        None => format!("종료 코드/신호 {st}"),
    }
}

fn observed_failure_for(unit: &str, props: Option<&BTreeMap<String, String>>) -> Observed {
    // systemd 251+ 는 OnFailure= 유닛에 MONITOR_* 를 넘기고, ExecStop* 에는 SERVICE_RESULT 등을 넘긴다.
    // MONITOR_UNIT 이 다른 유닛을 가리키면 수동 재호출 등으로 섞인 환경 변수이므로 무시하고,
    // MONITOR_* 가 하나라도 있으면 SERVICE_RESULT 계열과 섞지 않는다.
    let monitor_unit_matches = env_nonempty("MONITOR_UNIT")
        .map(|u| normalize_unit_name(&u) == unit)
        .unwrap_or(true);
    let mon_result = env_nonempty("MONITOR_SERVICE_RESULT").filter(|_| monitor_unit_matches);
    let mon_code = env_nonempty("MONITOR_EXIT_CODE").filter(|_| monitor_unit_matches);
    let mon_status = env_nonempty("MONITOR_EXIT_STATUS").filter(|_| monitor_unit_matches);
    let mon_inv = env_nonempty("MONITOR_INVOCATION_ID")
        .filter(|_| monitor_unit_matches)
        .and_then(|s| valid_invocation_id(&s));
    let has_mon =
        mon_result.is_some() || mon_code.is_some() || mon_status.is_some() || mon_inv.is_some();
    let (env_result, env_code, env_status, env_inv) = if has_mon {
        (mon_result, mon_code, mon_status, mon_inv)
    } else {
        (
            env_nonempty("SERVICE_RESULT"),
            env_nonempty("EXIT_CODE"),
            env_nonempty("EXIT_STATUS"),
            None,
        )
    };
    let props_same_inv = match (&env_inv, props) {
        (Some(inv), Some(p)) => {
            p.get("InvocationID")
                .and_then(|s| valid_invocation_id(s))
                .as_deref()
                == Some(inv.as_str())
        }
        _ => false,
    };
    if env_result.is_some() || env_code.is_some() || env_status.is_some() {
        let result = env_result
            .or_else(|| {
                props
                    .and_then(|p| p.get("Result").cloned())
                    .filter(|r| r != "success" || props_same_inv)
            })
            .unwrap_or_else(|| "?".to_string());
        let status_raw = env_status.clone().or_else(|| {
            if props_same_inv {
                props.and_then(|p| p.get("ExecMainStatus").cloned())
            } else {
                None
            }
        });
        let kind = match env_code.as_deref() {
            Some("exited") => Some("exited".to_string()),
            Some("killed") => Some("killed".to_string()),
            Some("dumped") => Some("dumped".to_string()),
            Some(_) => env_code.clone(),
            None if props_same_inv => {
                props.and_then(|p| kind_from_exec_code(p.get("ExecMainCode").map(String::as_str)))
            }
            None => None,
        };
        let exit_desc = if env_code.is_some() || env_status.is_some() {
            describe_env_exit(env_code.as_deref(), env_status.as_deref())
        } else if props_same_inv {
            if let Some(p) = props {
                describe_exec_code(
                    p.get("ExecMainCode").map(String::as_str),
                    p.get("ExecMainStatus").map(String::as_str),
                )
            } else {
                "종료 상태 없음".to_string()
            }
        } else {
            "종료 상태 없음".to_string()
        };
        Observed {
            result,
            exit_desc,
            status_raw,
            kind,
            invocation_id: env_inv,
            from_env: true,
        }
    } else if let Some(p) = props {
        Observed {
            result: p.get("Result").cloned().unwrap_or_else(|| "?".to_string()),
            exit_desc: describe_exec_code(
                p.get("ExecMainCode").map(String::as_str),
                p.get("ExecMainStatus").map(String::as_str),
            ),
            status_raw: p.get("ExecMainStatus").cloned(),
            kind: kind_from_exec_code(p.get("ExecMainCode").map(String::as_str)),
            invocation_id: env_inv,
            from_env: false,
        }
    } else {
        Observed {
            result: "?".to_string(),
            exit_desc: "?".to_string(),
            status_raw: None,
            kind: None,
            invocation_id: env_inv,
            from_env: false,
        }
    }
}

#[cfg(test)]
fn observed_failure(props: Option<&BTreeMap<String, String>>) -> Observed {
    observed_failure_for("klaw-health.service", props)
}

/// `klaw-health` 가 이상을 찾아 스스로 알리고 종료 코드 1 로 끝난 경우인가.
///
/// `klaw-health` 의 1 은 이제 '실제로 Discord 로 알렸다'만 뜻하고, 상태 저장 실패는 3 이다(#887).
/// 환경 변수(`MONITOR_SERVICE_RESULT`·`SERVICE_RESULT` 등)가 있으면 실패한 실행의 값을 쓴다.
fn self_reported_health_failure(unit: &str, obs: &Observed) -> bool {
    unit == "klaw-health.service"
        && obs.result == "exit-code"
        && obs.status_raw.as_deref() == Some("1")
        && obs.kind.as_deref().is_none_or(|k| k == "exited")
}

fn props_match_observed(props: &BTreeMap<String, String>, obs: &Observed) -> bool {
    if let Some(inv) = obs.invocation_id.as_deref() {
        if let Some(p_inv) = props
            .get("InvocationID")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            if !p_inv.eq_ignore_ascii_case(inv) {
                return false;
            }
        }
    }
    let result_ok = props
        .get("Result")
        .map(|r| r == &obs.result)
        .unwrap_or(false);
    if !result_ok {
        return false;
    }
    if let (Some(k), Some(pk)) = (
        obs.kind.as_deref(),
        kind_from_exec_code(props.get("ExecMainCode").map(String::as_str)),
    ) {
        if k != pk {
            return false;
        }
    }
    match obs.status_raw.as_deref() {
        Some(s) => {
            let Some(p_st) = props.get("ExecMainStatus").map(|x| x.trim()) else {
                return false;
            };
            let s = s.trim();
            if p_st == s {
                return true;
            }
            if matches!(obs.kind.as_deref(), Some("killed" | "dumped")) {
                if let (Some((sn, _)), Some((pn, _))) = (parse_signal(s), parse_signal(p_st)) {
                    return sn == pn;
                }
            }
            false
        }
        None => true,
    }
}

/// 상태 설정 파일을 읽는다. 읽기 실패는 '설정 없음'과 구분해 경고로 돌려준다(#887).
///
/// 우선순위는 `unit-failure.env` > `health.env` > `status.env` 다. 뒤에 얹은 파일이 앞 파일을
/// 덮고, 빈 값은 기존 값을 지우지 않는다. 전용 파일(`unit-failure.env`)에만 설정을 둬도
/// 경고 없이 무시되지 않도록 반드시 읽는다.
fn load_config(home: &Path) -> (BTreeMap<String, String>, Vec<String>, bool) {
    let mut cfg: BTreeMap<String, String> = BTreeMap::new();
    let mut warnings = Vec::new();
    let mut read_error = false;
    let cfg_dir = home.join(".config/klaw");
    for name in ["status.env", "health.env", "unit-failure.env"] {
        let path = cfg_dir.join(name);
        match read_env_file_bounded(&path, CONFIG_MAX_BYTES) {
            Ok(Some(m)) => {
                for (k, v) in m {
                    if v.trim().is_empty() {
                        cfg.entry(k).or_insert(v);
                    } else {
                        cfg.insert(k, v);
                    }
                }
            }
            Ok(None) => {}
            Err(e) => {
                warnings.push(format!("{name} 를 읽지 못했습니다: {e}"));
                read_error = true;
            }
        }
    }
    for name in ["discord.env", "discord-bot.env", "dcard.env"] {
        let path = cfg_dir.join(name);
        if let Err(e) = read_env_file_bounded(&path, CONFIG_MAX_BYTES) {
            warnings.push(format!("{name} 를 읽지 못했습니다: {e}"));
            read_error = true;
        }
    }
    (cfg, warnings, read_error)
}

fn parse_unix_ts(v: &str) -> Option<i64> {
    let s = v.trim();
    let s = s.strip_prefix('@').unwrap_or(s);
    s.parse::<i64>().ok().filter(|&x| x > 0)
}

/// 저널 조회에 시간 경계(`--since`·`--until`)를 줄지 정한다(#887).
/// `MONITOR_INVOCATION_ID` 가 있으면 그 실행만 직접 고르므로 시간 창 추정이나 1시간 경고가 필요 없다.
fn journal_window(
    props: Option<&BTreeMap<String, String>>,
    obs: &Observed,
    matches: bool,
    now: Option<i64>,
) -> (Vec<String>, Option<String>) {
    if obs.invocation_id.is_some() {
        return (Vec::new(), None);
    }
    let mut args: Vec<String> = Vec::new();
    let use_props = if obs.from_env { matches } else { true };
    let mut has_start = false;
    let mut valid_exit: Option<i64> = None;
    if use_props {
        if let Some(p) = props {
            let start = p
                .get("ExecMainStartTimestamp")
                .and_then(|v| parse_unix_ts(v))
                .filter(|&s| now.is_none_or(|n| s <= n + 60));
            let exit = p
                .get("ExecMainExitTimestamp")
                .and_then(|v| parse_unix_ts(v))
                .filter(|&e| now.is_none_or(|n| e <= n + 60));
            if let Some(s) = start {
                args.push("--since".to_string());
                args.push(format!("@{s}"));
                has_start = true;
            }
            if let Some(e) = exit {
                if start.is_none_or(|s| e >= s) {
                    valid_exit = Some(e);
                }
            }
        }
    }
    if has_start {
        if let Some(e) = valid_exit {
            args.push("--until".to_string());
            args.push(format!("@{}", e.saturating_add(1)));
        }
        return (args, None);
    }
    if let Some(anchor) = valid_exit.or(now) {
        let from = anchor.saturating_sub(3600).max(1);
        args.push("--since".to_string());
        args.push(format!("@{from}"));
        if let Some(e) = valid_exit {
            args.push("--until".to_string());
            args.push(format!("@{}", e.saturating_add(1)));
        }
        return (
            args,
            Some("(실패한 실행 경계를 확인하지 못해 최근 1시간 저널만 읽습니다)".to_string()),
        );
    }
    (args, None)
}

#[derive(Default)]
struct JournalStream {
    lines: Vec<Vec<u8>>,
    stderr: String,
}

fn push_journal_line(lines: &mut Vec<Vec<u8>>, cur: &[u8], overflow: bool, keep: usize) {
    if !overflow && cur.iter().all(u8::is_ascii_whitespace) {
        return;
    }
    if lines.len() >= keep {
        lines.remove(0);
    }
    lines.push(cur.to_vec());
}

/// 실패한 유닛의 저널 마지막 줄. 출력은 줄당 상한을 두고 흘려 읽어 거대한 한 줄에도 죽지 않는다(#887).
fn journal_tail(
    unit: &str,
    query_deadline: Instant,
    invocation_id: Option<&str>,
    extra_args: &[String],
) -> Vec<String> {
    let Some(timeout) = query_timeout(query_deadline) else {
        return vec!["저널 조회 시간 예산을 넘었습니다".to_string()];
    };
    let mut cmd = Command::new("journalctl");
    if let Some(inv) = invocation_id {
        // 사용자 매니저 자체 실패 줄(USER_INVOCATION_ID — OOM·시간 초과·실행 실패),
        // 시스템 매니저 줄(INVOCATION_ID), 프로세스 출력(_SYSTEMD_INVOCATION_ID),
        // 코어덤프·oomd 대상 줄(OBJECT_SYSTEMD_INVOCATION_ID)을 함께 고른다.
        cmd.args([
            "--user",
            "-n",
            &JOURNAL_FETCH_LINES.to_string(),
            "--no-pager",
            "-o",
            "cat",
        ]);
        cmd.arg(format!("USER_INVOCATION_ID={inv}"));
        cmd.arg("+");
        cmd.arg(format!("INVOCATION_ID={inv}"));
        cmd.arg("+");
        cmd.arg(format!("_SYSTEMD_INVOCATION_ID={inv}"));
        cmd.arg("+");
        cmd.arg(format!("OBJECT_SYSTEMD_INVOCATION_ID={inv}"));
    } else {
        cmd.args([
            "--user",
            "-u",
            unit,
            "-n",
            &JOURNAL_FETCH_LINES.to_string(),
            "--no-pager",
            "-o",
            "cat",
        ]);
        cmd.args(extra_args);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return vec![format!("저널을 읽지 못했습니다: {e}")],
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (out_tx, out_rx) = mpsc::channel::<Vec<Vec<u8>>>();
    thread::spawn(move || {
        let mut lines: Vec<Vec<u8>> = Vec::new();
        let mut cur: Vec<u8> = Vec::new();
        let mut overflow = false;
        if let Some(mut out) = stdout {
            let mut buf = [0u8; 8192];
            loop {
                match out.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        for &b in &buf[..n] {
                            if b == b'\n' {
                                push_journal_line(&mut lines, &cur, overflow, JOURNAL_FETCH_LINES);
                                cur.clear();
                                overflow = false;
                            } else if cur.len() < JOURNAL_RAW_LINE_CAP {
                                cur.push(b);
                            } else {
                                overflow = true;
                            }
                        }
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            if !cur.is_empty() || overflow {
                push_journal_line(&mut lines, &cur, overflow, JOURNAL_FETCH_LINES);
            }
        }
        let _ = out_tx.send(lines);
    });
    // stdout 과 stderr 를 별도 스레드에서 동시에 비워, stderr 경고가 파이프 버퍼(64KiB)를 넘겨도 교착되지 않게 한다.
    let (err_tx, err_rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        let mut err_bytes: Vec<u8> = Vec::new();
        if let Some(mut e) = stderr {
            let mut buf = [0u8; 1024];
            loop {
                match e.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if err_bytes.len() < JOURNAL_STDERR_CAP {
                            let take = (JOURNAL_STDERR_CAP - err_bytes.len()).min(n);
                            err_bytes.extend_from_slice(&buf[..take]);
                        }
                    }
                    Err(ref err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        }
        let _ = err_tx.send(String::from_utf8_lossy(&err_bytes).into_owned());
    });

    let local_deadline = Instant::now() + timeout;
    let mut status = None;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                status = Some(st);
                break;
            }
            Ok(None) => {
                if Instant::now() >= local_deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    if timed_out {
        let secs = ((timeout.as_millis() + 500) / 1000).max(1);
        return vec![format!("저널 조회 시간 초과 ({secs}초)")];
    }
    let stream = JournalStream {
        lines: out_rx
            .recv_timeout(Duration::from_millis(300))
            .unwrap_or_default(),
        stderr: err_rx
            .recv_timeout(Duration::from_millis(200))
            .unwrap_or_default(),
    };
    if let Some(st) = status {
        if !st.success() {
            let err = stderr_snippet(&stream.stderr, LINE_CHARS);
            let code = st.code().unwrap_or(-1);
            return vec![if err.is_empty() {
                format!("저널을 읽지 못했습니다(journalctl 종료 코드 {code})")
            } else {
                format!("저널을 읽지 못했습니다(journalctl 종료 코드 {code}): {err}")
            }];
        }
    }
    let rendered: Vec<String> = stream
        .lines
        .iter()
        .map(|b| one_line(&String::from_utf8_lossy(b), LINE_CHARS))
        .filter(|l| !l.is_empty())
        .collect();
    if rendered.is_empty() {
        vec!["저널에 남은 줄이 없습니다".to_string()]
    } else {
        rendered[rendered.len().saturating_sub(JOURNAL_LINES)..].to_vec()
    }
}

/// 상태 파일을 읽는다. 없으면 빈 맵, 손상·읽기 실패는 이유를 돌려준다(#887).
fn load_state(path: &Path) -> Result<BTreeMap<String, JVal>, String> {
    match read_file_bounded(path, STATE_MAX_BYTES) {
        Ok(text) => match parse_json(&text) {
            Some(v) => match v.as_obj() {
                Some(m) => Ok(m.clone()),
                None => Err("상태 JSON 이 객체가 아닙니다".to_string()),
            },
            None => Err("상태 JSON 을 해석하지 못했습니다".to_string()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(format!("상태 파일을 읽지 못했습니다: {e}")),
    }
}

fn backup_corrupt_state(path: &Path) -> Result<PathBuf, String> {
    let is_file = fs::symlink_metadata(path)
        .map(|m| m.is_file())
        .unwrap_or(false);
    if !is_file {
        return Err("손상 상태 파일이 보통 파일이 아니라 옮기지 않았습니다".to_string());
    }
    let mut backup = path.with_extension(STATE_BACKUP_EXT);
    if fs::symlink_metadata(&backup)
        .map(|m| m.is_dir())
        .unwrap_or(false)
    {
        backup = path.with_extension(format!("{STATE_BACKUP_EXT}.{}", std::process::id()));
    }
    fs::rename(path, &backup).map_err(|e| format!("백업을 남기지 못했습니다: {e}"))?;
    Ok(backup)
}

/// 상태 파일 잠금을 `deadline` 안에서 얻는다. 잠금은 파일을 닫을 때 풀린다(#887).
fn lock_state_until(path: &Path, deadline: Instant) -> Result<fs::File, String> {
    let lock_path = path.with_extension("lock");
    if let Some(parent) = lock_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("상태 폴더를 만들지 못했습니다: {e}"))?;
    }
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(|e| format!("상태 잠금 파일을 열지 못했습니다: {e}"))?;
    loop {
        if try_flock_exclusive(&file) {
            return Ok(file);
        }
        let Some(rem) = remaining_until(deadline) else {
            return Err("상태 잠금을 시간 예산 안에 얻지 못했습니다".to_string());
        };
        if rem.is_zero() {
            return Err("상태 잠금을 시간 예산 안에 얻지 못했습니다".to_string());
        }
        thread::sleep(rem.min(Duration::from_millis(20)));
    }
}

fn main() {
    let raw_args: Vec<OsString> = env::args_os().skip(1).collect();
    if matches!(raw_args.as_slice(), [a] if a.to_str() == Some("--help") || a.to_str() == Some("-h"))
    {
        eprintln!("{USAGE}");
        return;
    }
    let unit = match parse_unit_arg(&raw_args) {
        Ok(u) => u,
        Err(msg) => {
            eprintln!("klaw-unit-failure: {msg}");
            std::process::exit(2);
        }
    };

    let start = Instant::now();
    let mut notes: Vec<String> = Vec::new();
    let gap = gap_secs(&mut notes);
    let budget = budget_secs(&mut notes);
    let budget_dur = Duration::from_secs(budget);
    let deadline = start + budget_dur;
    // Discord 전송을 위해 예산의 절반(최대 45초)을 남긴다. budget=1 초여도 500ms 를 남긴다.
    let reserve = (budget_dur / 2).min(Duration::from_secs(45));
    let query_deadline = start + budget_dur.saturating_sub(reserve);

    let state_path = state_path();
    let mut degraded = false;

    let state_res = unit_state(&unit, query_deadline);
    let props = state_res.as_ref().ok().cloned();
    let obs = observed_failure_for(&unit, props.as_ref());
    let not_found = props
        .as_ref()
        .and_then(|p| p.get("LoadState"))
        .map(|v| v == "not-found")
        .unwrap_or(false);
    let matches = props
        .as_ref()
        .map(|p| props_match_observed(p, &obs))
        .unwrap_or(false);
    let self_reported = self_reported_health_failure(&unit, &obs);

    let mut lines: Vec<String> = vec![format!("유닛: {}", one_line(&unit, 120))];
    if not_found {
        if obs.from_env {
            lines.push(format!(
                "실패 결과(OnFailure 전달): {} ({})",
                one_line(&obs.result, 60),
                one_line(&obs.exit_desc, 80)
            ));
        }
        lines.push(
            "유닛을 찾지 못했습니다 (LoadState=not-found — 이름이 틀렸거나 지워진 유닛일 수 있습니다)"
                .to_string(),
        );
    } else {
        match &state_res {
            Ok(p) => {
                let get = |k: &str| p.get(k).cloned().unwrap_or_else(|| "?".to_string());
                let nrestarts = one_line(&get("NRestarts"), 20);
                let active = one_line(&get("ActiveState"), 30);
                let load = p.get("LoadState").map(|s| s.as_str()).unwrap_or("?");
                if obs.from_env {
                    lines.push(format!(
                        "실패 결과(OnFailure 전달): {} ({})",
                        one_line(&obs.result, 60),
                        one_line(&obs.exit_desc, 80)
                    ));
                    if matches {
                        lines.push(format!(
                            "  재시작 {nrestarts}회, 상태 {active}, LoadState={}",
                            one_line(load, 30)
                        ));
                    } else {
                        lines.push(format!(
                            "조회 시점 유닛 값: Result={}, ExecMainCode={}, ExecMainStatus={}, ActiveState={}, 재시작 {}회, LoadState={} (실패한 실행과 다른 값)",
                            one_line(&get("Result"), 60),
                            one_line(&get("ExecMainCode"), 20),
                            one_line(&get("ExecMainStatus"), 20),
                            active,
                            nrestarts,
                            one_line(load, 30),
                        ));
                    }
                } else {
                    lines.push(format!(
                        "결과: {} ({}, 재시작 {}회, 상태 {}, LoadState={})",
                        one_line(&obs.result, 60),
                        one_line(&obs.exit_desc, 80),
                        nrestarts,
                        active,
                        one_line(load, 30),
                    ));
                }
            }
            Err(e) => {
                if obs.from_env {
                    lines.push(format!(
                        "실패 결과(OnFailure 전달): {} ({})",
                        one_line(&obs.result, 60),
                        one_line(&obs.exit_desc, 80)
                    ));
                }
                lines.push(format!(
                    "상태를 읽지 못했습니다: {}",
                    one_line(e, LINE_CHARS)
                ));
            }
        }
    }

    // 설정은 알림 여부를 가르므로 self-reported 가 아닐 때 읽는다. 읽기 실패를 '설정 없음'과 구분한다.
    let mut cfg = BTreeMap::new();
    let mut cfg_read_error = false;
    if !self_reported {
        let (c, w, r) = load_config(&home_dir());
        cfg = c;
        cfg_read_error = r;
        if r {
            degraded = true;
        }
        notes.extend(w);
    }

    let (window_args, window_note) =
        journal_window(props.as_ref(), &obs, matches, now_unix_secs_checked());
    lines.push("최근 기록:".to_string());
    if let Some(n) = window_note {
        lines.push(format!("  {n}"));
    }
    for l in journal_tail(
        &unit,
        query_deadline,
        obs.invocation_id.as_deref(),
        &window_args,
    ) {
        lines.push(format!("  {l}"));
    }
    if !notes.is_empty() {
        for n in notes.iter().take(4) {
            lines.push(format!("※ {}", one_line(n, LINE_CHARS)));
        }
        if notes.len() > 4 {
            lines.push(format!("※ 외 {}건 경고", notes.len() - 4));
        }
        for n in &notes {
            eprintln!("klaw-unit-failure: 경고: {n}");
        }
    }

    let title = format!("🔴 klaw 유닛 실패: {}", one_line(&unit, 120));
    println!("{title}\n{}", lines.join("\n"));

    if gap == 0 {
        println!("(KLAW_UNIT_FAILURE_MIN_GAP_SEC=0: 반복 알림 억제를 끕니다 — 매 실패를 알립니다)");
    }
    if self_reported {
        println!("(klaw-health 가 이미 스스로 알린 이상입니다 — Discord 알림은 건너뜁니다)");
        return;
    }

    let client = klaw_ops::DiscordClient::from_cfg(&cfg);
    if cfg_read_error {
        // 설정 파일을 읽지 못해 토큰·채널을 찾지 못했을 수 있다. 조용히 기록만 남기지 않는다.
        eprintln!("klaw-unit-failure: 설정 파일 오류로 Discord 설정을 확인하지 못했습니다");
    }
    if client.is_none() {
        if degraded {
            println!(
                "(설정 파일을 읽지 못해 Discord 알림을 보내지 못했습니다 — 알림 시각을 기록하지 않습니다)"
            );
            std::process::exit(1);
        }
        println!("(Discord 가 설정되지 않아 표준 출력만 남깁니다 — 알림 시각을 기록하지 않습니다)");
        return;
    }

    let mut now_opt = now_unix_secs_checked();
    if now_opt.is_none() {
        eprintln!(
            "klaw-unit-failure: 시계가 epoch 이전으로 읽혀 간격 판정과 기록을 할 수 없습니다"
        );
        degraded = true;
    }
    let retention = state_retention_secs(gap);

    // 1단계: 로컬 상태 파일 확인만 잠금 안에서 마치고, Discord 네트워크 호출 전에 잠금을 푼다(#887).
    // 잠금을 쥔 채 HTTP 요청·재시도를 기다리면 동시에 실패한 다른 유닛들이 잠금 대기 중 예산을 소진한다.
    let check_lock_deadline = query_deadline
        .max(Instant::now() + Duration::from_millis(250))
        .min(deadline);
    let mut lock_timed_out = false;
    let mut state_corrupt_handled = false;
    let mut recent = false;
    match lock_state_until(&state_path, check_lock_deadline) {
        Ok(lock_file) => {
            now_opt = monotonic_wall_now(now_opt);
            let raw_state = match load_state(&state_path) {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("klaw-unit-failure: 상태 파일이 손상되었습니다: {e}");
                    degraded = true;
                    state_corrupt_handled = true;
                    match backup_corrupt_state(&state_path) {
                        Ok(b) => eprintln!(
                            "klaw-unit-failure: 손상 상태 파일을 {} 로 옮겼습니다",
                            b.display()
                        ),
                        Err(be) => eprintln!("klaw-unit-failure: {be}"),
                    }
                    BTreeMap::new()
                }
            };
            let (state, state_warnings) = match now_opt {
                Some(now) => sanitize_state(raw_state, now, retention),
                None => (raw_state, Vec::new()),
            };
            for w in &state_warnings {
                eprintln!("klaw-unit-failure: 경고: {w}");
            }
            recent = now_opt.is_some_and(|now| is_unit_recent(&state, &unit, now, gap));
            if recent && now_opt.is_some() {
                if let Err(e) = write_atomic(&state_path, &JVal::Obj(state).to_json()) {
                    eprintln!("klaw-unit-failure: 상태 파일을 저장하지 못했습니다: {e}");
                    degraded = true;
                }
            }
            drop(lock_file);
        }
        Err(e) => {
            eprintln!("klaw-unit-failure: {e} — 잠금 없이 상태 확인을 계속합니다");
            degraded = true;
            lock_timed_out = true;
            now_opt = monotonic_wall_now(now_opt);
            if let (Some(now), Ok(raw_state)) = (now_opt, load_state(&state_path)) {
                let (state, state_warnings) = sanitize_state(raw_state, now, retention);
                for w in &state_warnings {
                    eprintln!("klaw-unit-failure: 경고: {w}");
                }
                recent = is_unit_recent(&state, &unit, now, gap);
            }
        }
    }

    if recent {
        println!(
            "({} 안에 이미 알렸습니다 — Discord 알림은 건너뜁니다)",
            format_gap(gap)
        );
    } else {
        // 전송 뒤 상태 저장 잠금 대기가 전체 deadline 에 묶여 여유가 0 이 되지 않게
        // 저장 몫을 전송 예산에서 떼어 둔다 (#887).
        let save_reserve = if budget_dur > Duration::from_secs(2) {
            Duration::from_secs(1)
        } else {
            Duration::from_millis(200)
        };
        let notify_deadline = deadline.checked_sub(save_reserve).unwrap_or(deadline);
        let outcome = notify_discord_until(&cfg, &title, RED, &lines, notify_deadline, NOTIFY_ATTEMPTS);
        match outcome {
            NotifyResult::Posted { attempts } => {
                if attempts > 1 {
                    println!("(Discord 알림을 {attempts}번째 시도에 보냈습니다)");
                }
                // 전송·재시도 동안 시간이 흐르므로 잠금 획득 뒤 최신 시각을 다시 읽는다.
                // 전송 전의 낡은 시각으로 sanitize_state 를 부르면 그사이에 끝난 다른 유닛 기록을
                // 미래 시각으로 오판해 지워 버린다.
                let save_wait = if lock_timed_out {
                    Duration::from_millis(200)
                } else {
                    Duration::from_secs(5)
                };
                let save_deadline = (Instant::now() + save_wait).min(deadline);
                match lock_state_until(&state_path, save_deadline) {
                    Ok(_save_lock) => match monotonic_wall_now(now_opt) {
                        Some(save_now) => {
                            let latest_raw = match load_state(&state_path) {
                                Ok(m) => m,
                                Err(e) => {
                                    if !state_corrupt_handled {
                                        eprintln!(
                                            "klaw-unit-failure: 상태 파일이 손상되었습니다: {e}"
                                        );
                                        degraded = true;
                                        match backup_corrupt_state(&state_path) {
                                            Ok(b) => eprintln!(
                                                "klaw-unit-failure: 손상 상태 파일을 {} 로 옮겼습니다",
                                                b.display()
                                            ),
                                            Err(be) => eprintln!("klaw-unit-failure: {be}"),
                                        }
                                    }
                                    BTreeMap::new()
                                }
                            };
                            let (mut latest_state, save_warnings) =
                                sanitize_state(latest_raw, save_now, retention);
                            for w in &save_warnings {
                                eprintln!("klaw-unit-failure: 경고: {w}");
                            }
                            latest_state.insert(unit.clone(), JVal::Num(save_now as f64));
                            if let Err(e) =
                                write_atomic(&state_path, &JVal::Obj(latest_state).to_json())
                            {
                                eprintln!(
                                    "klaw-unit-failure: 알림 시각을 저장하지 못했습니다: {e}"
                                );
                                degraded = true;
                            }
                        }
                        None => {
                            eprintln!(
                                "klaw-unit-failure: 시계가 유효하지 않아 알림 시각을 기록하지 못했습니다"
                            );
                            degraded = true;
                        }
                    },
                    Err(e) => {
                        eprintln!(
                            "klaw-unit-failure: 알림 시각을 저장하지 못했습니다: {e}"
                        );
                        degraded = true;
                    }
                }
            }
            NotifyResult::Unconfigured => {
                println!("(Discord 가 설정되지 않아 표준 출력만 남깁니다 — 알림 시각을 기록하지 않습니다)");
            }
            NotifyResult::Misconfigured(msg) => {
                eprintln!("klaw-unit-failure: Discord 설정이 모자랍니다: {msg}");
                degraded = true;
            }
            NotifyResult::Failed { message, attempts } => {
                eprintln!(
                    "klaw-unit-failure: Discord 로 알리지 못했습니다({attempts}회 시도): {message}"
                );
                degraded = true;
            }
        }
    }

    if degraded {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    const TEST_ENV_KEYS: &[&str] = &[
        "MONITOR_SERVICE_RESULT",
        "MONITOR_EXIT_CODE",
        "MONITOR_EXIT_STATUS",
        "MONITOR_INVOCATION_ID",
        "MONITOR_UNIT",
        "SERVICE_RESULT",
        "EXIT_CODE",
        "EXIT_STATUS",
        "KLAW_UNIT_FAILURE_MIN_GAP_SEC",
        "KLAW_UNIT_FAILURE_BUDGET_SEC",
    ];

    struct EnvGuard {
        _lock: MutexGuard<'static, ()>,
        saved: Vec<(&'static str, Option<OsString>)>,
    }

    impl EnvGuard {
        fn lock_clean() -> Self {
            let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut saved = Vec::with_capacity(TEST_ENV_KEYS.len());
            for &k in TEST_ENV_KEYS {
                saved.push((k, env::var_os(k)));
                env::remove_var(k);
            }
            Self { _lock: lock, saved }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (k, prev) in self.saved.drain(..) {
                match prev {
                    Some(v) => env::set_var(k, v),
                    None => env::remove_var(k),
                }
            }
        }
    }

    fn props(result: &str, code: Option<&str>, status: &str) -> BTreeMap<String, String> {
        let mut m = BTreeMap::new();
        m.insert("Result".to_string(), result.to_string());
        m.insert("ExecMainStatus".to_string(), status.to_string());
        if let Some(c) = code {
            m.insert("ExecMainCode".to_string(), c.to_string());
        }
        m
    }

    #[test]
    fn health_self_reported_failure_is_not_notified_twice() {
        let _env = EnvGuard::lock_clean();
        let obs = observed_failure(Some(&props("exit-code", Some("1"), "1")));
        assert!(self_reported_health_failure("klaw-health.service", &obs));
        for p in [
            props("timeout", Some("1"), "1"),
            props("oom-kill", Some("1"), "1"),
            props("exit-code", Some("1"), "2"),
            props("exit-code", Some("1"), "3"),
            props("signal", Some("2"), "1"),
            BTreeMap::new(),
        ] {
            let obs = observed_failure(Some(&p));
            assert!(
                !self_reported_health_failure("klaw-health.service", &obs),
                "p={p:?}"
            );
        }
        let obs = observed_failure(Some(&props("exit-code", Some("1"), "1")));
        assert!(!self_reported_health_failure("klaw-janitor.service", &obs));
    }

    #[test]
    fn gap_env_warns_instead_of_silently_defaulting() {
        let _env = EnvGuard::lock_clean();
        let mut empty_notes = Vec::new();
        assert_eq!(gap_secs(&mut empty_notes), DEFAULT_GAP_SECS);
        assert!(empty_notes.is_empty());
        let cases = [
            ("30m", true),
            ("-1", true),
            ("99999999999999999999999", true),
            ("90", false),
            ("0", false),
        ];
        for (raw, expect_warn) in cases {
            let mut notes = Vec::new();
            env::set_var("KLAW_UNIT_FAILURE_MIN_GAP_SEC", raw);
            let got = gap_secs(&mut notes);
            env::remove_var("KLAW_UNIT_FAILURE_MIN_GAP_SEC");
            assert_eq!(
                got,
                if raw == "90" {
                    90
                } else if raw == "0" {
                    0
                } else {
                    DEFAULT_GAP_SECS
                },
                "raw={raw}"
            );
            assert_eq!(!notes.is_empty(), expect_warn, "raw={raw} notes={notes:?}");
        }
    }

    #[test]
    fn format_gap_reads_seconds_and_minutes() {
        assert_eq!(format_gap(0), "0초");
        assert_eq!(format_gap(30), "30초");
        assert_eq!(format_gap(60), "1분");
        assert_eq!(format_gap(90), "1분 30초");
        assert_eq!(format_gap(1800), "30분");
    }

    #[test]
    fn unit_names_are_normalized_and_control_chars_rejected() {
        assert_eq!(normalize_unit_name("klaw-health"), "klaw-health.service");
        assert_eq!(
            normalize_unit_name("klaw-health.service"),
            "klaw-health.service"
        );
        assert_eq!(
            normalize_unit_name("klaw-health.timer"),
            "klaw-health.timer"
        );
        let ok = vec![OsString::from("klaw-health")];
        assert_eq!(parse_unit_arg(&ok).unwrap(), "klaw-health.service");
        for bad in [
            "a\nb",
            "a b",
            "a\tb",
            "-x",
            "",
            ".service",
            "sub/unit.service",
        ] {
            let v = vec![OsString::from(bad)];
            assert!(parse_unit_arg(&v).is_err(), "bad={bad:?}");
        }
        // 접미사 정규화 뒤 256자를 넘기는 이름은 sanitize_state 에서 버려지지 않게 입력에서 막는다.
        let near_cap = vec![OsString::from("a".repeat(250))];
        assert!(parse_unit_arg(&near_cap).is_err());
        let exact_cap = vec![OsString::from(format!("{}.service", "a".repeat(248)))];
        assert!(parse_unit_arg(&exact_cap).is_ok());
        use std::os::unix::ffi::OsStringExt;
        let non_utf8 = vec![OsString::from_vec(vec![0xff, 0xfe])];
        assert!(parse_unit_arg(&non_utf8).is_err());
    }

    #[test]
    fn state_sanitizer_drops_future_huge_and_non_numeric_values() {
        let now = 1_000_000i64;
        let gap = 1800i64;
        let mut raw = BTreeMap::new();
        raw.insert("recent.service".to_string(), JVal::Num((now - 10) as f64));
        raw.insert(
            "expired.service".to_string(),
            JVal::Num((now - 5000) as f64),
        );
        raw.insert("future.service".to_string(), JVal::Num((now + 9999) as f64));
        raw.insert("huge.service".to_string(), JVal::Num(1e30));
        raw.insert(
            "pow63.service".to_string(),
            JVal::Num(9_223_372_036_854_775_808.0),
        );
        raw.insert("str.service".to_string(), JVal::Str("x".to_string()));
        raw.insert("bool.service".to_string(), JVal::Bool(true));
        raw.insert("null.service".to_string(), JVal::Null);
        raw.insert("klaw-health".to_string(), JVal::Num((now - 20) as f64));
        let (out, warnings) = sanitize_state(raw, now, gap);
        assert!(out.contains_key("recent.service"));
        assert!(out.contains_key("klaw-health.service"));
        assert!(!out.contains_key("klaw-health"));
        assert!(!out.contains_key("expired.service"));
        assert!(!out.contains_key("future.service"));
        assert!(!out.contains_key("huge.service"));
        assert!(!out.contains_key("pow63.service"));
        assert!(!out.contains_key("str.service"));
        assert_eq!(warnings.len(), 6, "warnings={warnings:?}");
    }

    #[test]
    fn signal_and_exit_codes_are_distinguished() {
        assert_eq!(describe_exec_code(Some("1"), Some("9")), "종료 코드 9");
        assert_eq!(describe_exec_code(Some("2"), Some("9")), "신호 9 (SIGKILL)");
        assert_eq!(
            describe_exec_code(Some("3"), Some("11")),
            "신호 11 (SIGSEGV, 코어 덤프)"
        );
        assert_eq!(describe_env_exit(Some("exited"), Some("1")), "종료 코드 1");
        assert_eq!(
            describe_env_exit(Some("killed"), Some("15")),
            "신호 15 (SIGTERM)"
        );
        assert_eq!(
            describe_env_exit(Some("killed"), Some("TERM")),
            "신호 15 (SIGTERM)"
        );
        assert_eq!(
            describe_env_exit(Some("dumped"), Some("SEGV")),
            "신호 11 (SIGSEGV, 코어 덤프)"
        );
    }

    #[test]
    fn env_failure_facts_override_query_time_state() {
        let _env = EnvGuard::lock_clean();
        env::set_var("SERVICE_RESULT", "timeout");
        env::set_var("EXIT_CODE", "killed");
        env::set_var("EXIT_STATUS", "15");
        let obs = observed_failure(Some(&props("exit-code", Some("1"), "1")));
        env::remove_var("SERVICE_RESULT");
        env::remove_var("EXIT_CODE");
        env::remove_var("EXIT_STATUS");
        assert!(obs.from_env);
        assert_eq!(obs.result, "timeout");
        assert_eq!(obs.exit_desc, "신호 15 (SIGTERM)");
        assert!(!self_reported_health_failure("klaw-health.service", &obs));

        // systemd OnFailure= 표준 MONITOR_* 와 신호 이름("TERM")이 SERVICE_RESULT 보다 우선한다.
        env::set_var("MONITOR_SERVICE_RESULT", "watchdog");
        env::set_var("MONITOR_EXIT_CODE", "killed");
        env::set_var("MONITOR_EXIT_STATUS", "TERM");
        env::set_var("SERVICE_RESULT", "exit-code");
        let mon_obs = observed_failure(Some(&props("success", Some("1"), "0")));
        assert!(mon_obs.from_env);
        assert_eq!(mon_obs.result, "watchdog");
        assert_eq!(mon_obs.exit_desc, "신호 15 (SIGTERM)");
        assert!(!self_reported_health_failure(
            "klaw-health.service",
            &mon_obs
        ));
    }
}
