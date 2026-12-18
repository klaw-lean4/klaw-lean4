//! 메모리 압력(PSI) 감시기 — OOM으로 서버가 먹통이 되기 전에 우리 계정의 빌드만 먼저 멈춘다 (#150).
//! Python `ops/server/bin/psi_guard.py`의 Rust 포팅.
//!
//! #735: 표본을 읽지 못한 것을 `ok` 로 바꾸지 않고, 동결·유닛 중지·알림이 실패하면 상태·알림·
//! 종료 코드에 남긴다. 알림 명령과 `systemctl` 에는 시간 상한을 걸고, 종료할 때는 동결을 풀고
//! 내려 둔 유닛을 다시 띄운다.

use klaw_ops::{
    install_stop_handlers, json_escape, now_unix, read_env_file, run_limited, stop_requested,
    tail_chars, watchdog_ping, write_atomic,
};
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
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

/// `/proc/pressure/memory` 의 `some`·`full` 두 줄에서 `avg10` 을 읽는다.
///
/// 읽지 못한 표본을 `(0.0, 0.0)` 으로 돌려주면, 가용 메모리가 게이트 아래여도 압력이 0 인
/// 것처럼 보여 동결·유닛 중지가 일어나지 않는다(#735). 그래서 다음을 모두 오류로 본다.
/// - 빈 파일·`some`/`full` 줄 누락·`avg10` 없는 줄
/// - `NaN`·`inf`·음수·100 초과 (Rust 는 `NaN` 파싱에 성공하고 모든 비교가 거짓이다)
/// - 같은 종류의 줄이 두 번 나오는 경우(어느 값이 참인지 알 수 없다)
pub fn parse_pressure(text: &str) -> Result<(f64, f64), String> {
    let (mut some, mut full) = (None, None);
    for (idx, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(kind) = parts.next() else { continue };
        if kind != "some" && kind != "full" {
            return Err(format!(
                "{}번째 줄의 종류를 알 수 없습니다: {}",
                idx + 1,
                tail_chars(line, 80)
            ));
        }
        let avg10 = parts
            .filter_map(|kv| kv.split_once('='))
            .find(|(k, _)| *k == "avg10")
            .map(|(_, v)| v);
        let Some(raw) = avg10 else {
            return Err(format!("{kind} 줄에 avg10 이 없습니다: {}", tail_chars(line, 80)));
        };
        let val = raw
            .parse::<f64>()
            .map_err(|_| format!("{kind} avg10 값이 숫자가 아닙니다: {raw}"))?;
        if !val.is_finite() {
            return Err(format!("{kind} avg10 값이 유한한 수가 아닙니다: {raw}"));
        }
        if !(0.0..=100.0).contains(&val) {
            return Err(format!("{kind} avg10 값이 0~100 밖입니다: {raw}"));
        }
        let slot = if kind == "some" { &mut some } else { &mut full };
        if slot.is_some() {
            return Err(format!("{kind} 줄이 두 번 나옵니다({}번째 줄)", idx + 1));
        }
        *slot = Some(val);
    }
    match (some, full) {
        (Some(s), Some(f)) => Ok((s, f)),
        (None, _) => Err("압력 표본에 some 줄이 없습니다".to_string()),
        (_, None) => Err("압력 표본에 full 줄이 없습니다".to_string()),
    }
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
    let text = fs::read_to_string(pressure)?;
    let (some, full) = parse_pressure(&text).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{}: {e}", pressure.display()),
        )
    })?;
    let mem = fs::read_to_string(meminfo)?;
    let avail = parse_meminfo(&mem).ok_or_else(|| {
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

/// 동결 상태를 쓴다. 파일이 없거나 쓰지 못하면 이유를 돌려준다(#735: 조용한 재시도 금지).
fn set_freeze(root: &Path, target: &str, value: bool, dry: bool) -> Result<(), String> {
    let f = freeze_file(root, target);
    if !f.exists() {
        return Err(format!("cgroup 파일이 없습니다: {}", f.display()));
    }
    if dry {
        return Ok(());
    }
    fs::write(&f, if value { "1" } else { "0" }).map_err(|e| format!("{}: {e}", f.display()))
}

fn user_unit(action: &str, unit: &str, dry: bool, timeout: Duration) -> Result<(), String> {
    if dry {
        return Ok(());
    }
    let mut cmd = Command::new("systemctl");
    cmd.args(["--user", action, unit]);
    let out = run_limited(cmd, timeout, None).map_err(|e| format!("systemctl 실행 실패: {e}"))?;
    if out.timed_out {
        return Err(format!(
            "systemctl --user {action} {unit}: {:.0}초 안에 끝나지 않아 중단했습니다",
            timeout.as_secs_f64()
        ));
    }
    match out.status {
        Some(st) if st.success() => Ok(()),
        Some(st) => Err(format!(
            "systemctl --user {action} {unit}: exit {:?}{}",
            st.code(),
            if out.stderr.trim().is_empty() {
                String::new()
            } else {
                format!(": {}", tail_chars(&out.stderr, 200))
            }
        )),
        None => Err(format!("systemctl --user {action} {unit}: 종료 상태를 알 수 없습니다")),
    }
}

/// 상태 JSON. 유한하지 않은 수는 `null` 로 적어 유효하지 않은 JSON(`NaN`)을 만들지 않는다(#735).
pub fn status_payload(
    level: &str,
    prev: &str,
    sample_kind: &str,
    s: Option<Sample>,
    actions: &[String],
    frozen: &[String],
    stopped: &[String],
    errors: &[String],
) -> String {
    let num = |v: f64| -> String {
        if v.is_finite() {
            format!("{v:.2}")
        } else {
            "null".to_string()
        }
    };
    let fmt_arr = |v: &[String]| -> String {
        let items: Vec<String> = v.iter().map(|x| json_escape(x)).collect();
        format!("[{}]", items.join(","))
    };
    format!(
        "{{\"level\":{},\"prev\":{},\"sample\":{},\"some_avg10\":{},\"full_avg10\":{},\"avail_mb\":{},\"actions\":{},\"frozen\":{},\"stopped\":{},\"errors\":{},\"ts\":{}}}",
        json_escape(level),
        json_escape(prev),
        json_escape(sample_kind),
        match s {
            Some(v) => num(v.some_avg10),
            None => "null".to_string(),
        },
        match s {
            Some(v) => num(v.full_avg10),
            None => "null".to_string(),
        },
        match s {
            Some(v) => v.avail_mb.to_string(),
            None => "null".to_string(),
        },
        fmt_arr(actions),
        fmt_arr(frozen),
        fmt_arr(stopped),
        fmt_arr(errors),
        now_unix() as i64
    )
}

/// `--notify-cmd` 문자열을 실행 파일과 인자로 나눈다. 셸을 거치지 않는다.
pub fn split_command(cmd: &str) -> Option<(String, Vec<String>)> {
    let mut parts = cmd.split_whitespace();
    let prog = parts.next()?;
    Some((prog.to_string(), parts.map(str::to_string).collect()))
}

/// 알림 명령에 상태를 넘긴다. 실패·시간 초과는 이유를 돌려준다(#735).
fn fire_notify(cmd: &str, payload: &str, dry: bool, timeout: Duration) -> Result<(), String> {
    if dry || cmd.trim().is_empty() {
        return Ok(());
    }
    let Some((prog, argv)) = split_command(cmd) else {
        return Ok(());
    };
    let mut c = Command::new(&prog);
    c.args(&argv);
    let out = run_limited(c, timeout, Some(payload.as_bytes().to_vec()))
        .map_err(|e| format!("알림 명령을 실행할 수 없습니다: {cmd}: {e}"))?;
    if out.timed_out {
        return Err(format!(
            "알림 명령이 {:.0}초 안에 끝나지 않아 중단했습니다: {cmd}",
            timeout.as_secs_f64()
        ));
    }
    match out.status {
        Some(st) if st.success() => Ok(()),
        Some(st) => Err(format!("알림 명령이 실패했습니다: {cmd} ({st})")),
        None => Err(format!("알림 명령의 종료 상태를 알 수 없습니다: {cmd}")),
    }
}

pub const USAGE: &str = "쓰기: klaw-psi-guard [--config <설정 파일>] [--freeze <cgroup>]... [--stop <unit>]... [--interval 초] [--calm-secs 초] [--action-timeout 초] [--status <경로>] [--notify-cmd <명령>] [--pressure <경로>] [--meminfo <경로>] [--allow-no-targets] [--once] [--release] [--dry-run] | --help";

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub freeze_targets: Vec<String>,
    pub stop_targets: Vec<String>,
    pub interval: f64,
    pub calm_secs: f64,
    pub action_timeout: f64,
    pub status_file: String,
    pub notify_cmd: String,
    pub pressure: PathBuf,
    pub meminfo: PathBuf,
    pub config_file: Option<PathBuf>,
    pub allow_no_targets: bool,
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
            action_timeout: 10.0,
            status_file: String::new(),
            notify_cmd: String::new(),
            pressure: PathBuf::from("/proc/pressure/memory"),
            meminfo: PathBuf::from("/proc/meminfo"),
            config_file: None,
            allow_no_targets: false,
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

/// 시간 인자 상한(초). `1e30` 같은 값은 `Duration::from_secs_f64` 패닉이나 `as u64` 포화로
/// 사실상 영원히 자는 감시기가 된다(#904).
const MAX_SECS: f64 = 86_400.0;

fn positive_secs(flag: &str, raw: &str) -> Result<f64, ArgError> {
    match raw.parse::<f64>() {
        Ok(v) if v.is_finite() && v > 0.0 && v <= MAX_SECS => Ok(v),
        _ => Err(ArgError::Invalid(format!(
            "{flag} 값이 잘못되었습니다(0보다 크고 {MAX_SECS} 이하인 초): {raw}"
        ))),
    }
}

/// 설정 값 하나를 셸 없이 인자 여러 개로 나눈다.
///
/// systemd 의 `$PSI_ARGS` 는 공백으로만 쪼개므로 `--freeze "app.slice/my build.service"` 의
/// 따옴표가 대상 이름에 섞여 들어갔다 (#805). 여기서는 따옴표·백슬래시를 해석한다.
pub fn tokenize_args(raw: &str) -> Result<Vec<String>, String> {
    let (out, err) = tokenize_args_partial(raw);
    match err {
        Some(e) => Err(e),
        None => Ok(out),
    }
}

/// 오류가 나도 그 앞까지 완성된 토큰은 돌려준다. `--release` 가 깨진 설정에서도
/// 읽힌 대상만큼은 풀 수 있게 하기 위해서다 (#805 리뷰).
fn tokenize_args_partial(raw: &str) -> (Vec<String>, Option<String>) {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut has_token = false;
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                has_token = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => cur.push(ch),
                        None => return (out, Some("PSI_ARGS 의 따옴표(')가 닫히지 않았습니다".to_string())),
                    }
                }
            }
            '"' => {
                has_token = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some('"') => cur.push('"'),
                            Some('\\') => cur.push('\\'),
                            Some(other) => {
                                cur.push('\\');
                                cur.push(other);
                            }
                            None => {
                                return (out, Some("PSI_ARGS 의 따옴표(\")가 닫히지 않았습니다".to_string()))
                            }
                        },
                        Some(ch) => cur.push(ch),
                        None => return (out, Some("PSI_ARGS 의 따옴표(\")가 닫히지 않았습니다".to_string())),
                    }
                }
            }
            '\\' => {
                has_token = true;
                match chars.next() {
                    Some(ch) => cur.push(ch),
                    None => return (out, Some("PSI_ARGS 가 백슬래시로 끝납니다".to_string())),
                }
            }
            c if c.is_whitespace() => {
                if has_token {
                    out.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            c => {
                has_token = true;
                cur.push(c);
            }
        }
    }
    if has_token {
        out.push(cur);
    }
    (out, None)
}

/// 설정 파일에서 멈출 대상을 읽는다. 값은 `PSI_ARGS=--freeze "<cgroup>" --stop <unit>` 꼴이다.
///
/// 이 파일의 다른 키(`CHANNEL`)는 알림기가 직접 읽으므로 건드리지 않는다.
pub fn config_targets(path: &Path) -> Result<(Vec<String>, Vec<String>), String> {
    let (freeze, stop, err) = config_targets_partial(path);
    match err {
        Some(e) => Err(e),
        None => Ok((freeze, stop)),
    }
}

/// 설정이 깨져도 오류 앞까지 읽힌 대상은 돌려준다(`--release` 전용, #805 리뷰).
/// 평소 실행은 [`config_targets`] 로 엄격하게 거부한다 — 일부만 멈추는 방어는
/// 전부 멈추는 것처럼 보이기 때문이다. 반대로 해제는 읽힌 만큼 푸는 편이 낫다:
/// 설정이 깨졌다고 얼려 둔 cgroup 을 그대로 두면 빌드가 영원히 멈춘다.
pub fn config_targets_partial(path: &Path) -> (Vec<String>, Vec<String>, Option<String>) {
    if let Err(e) = fs::read_to_string(path) {
        return (
            Vec::new(),
            Vec::new(),
            Some(format!("설정 파일 {} 를 읽지 못했습니다: {e}", path.display())),
        );
    }
    let map = read_env_file(path);
    let raw = map.get("PSI_ARGS").cloned().unwrap_or_default();
    let (tokens, tok_err) = tokenize_args_partial(&raw);
    let mut freeze = Vec::new();
    let mut stop = Vec::new();
    let mut first_err: Option<String> = None;
    let mut it = tokens.into_iter();
    while let Some(tok) = it.next() {
        let (flag, inline) = match tok.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (tok.clone(), None),
        };
        match flag.as_str() {
            "--freeze" | "--stop" => {
                let value = match inline {
                    Some(v) => v,
                    None => match it.next() {
                        Some(v) => v,
                        None => {
                            if first_err.is_none() {
                                first_err = Some(format!("PSI_ARGS 의 {flag} 다음에 값이 없습니다"));
                            }
                            break;
                        }
                    },
                };
                if value.is_empty() {
                    if first_err.is_none() {
                        first_err = Some(format!("PSI_ARGS 의 {flag} 값이 비어 있습니다"));
                    }
                    continue;
                }
                if flag == "--freeze" {
                    freeze.push(value);
                } else {
                    stop.push(value);
                }
            }
            other => {
                if first_err.is_none() {
                    first_err = Some(format!(
                        "PSI_ARGS 에 쓸 수 없는 항목입니다: {other} (--freeze·--stop 만 읽습니다; 다른 옵션은 유닛의 ExecStart 에 적으세요)"
                    ));
                }
            }
        }
    }
    (freeze, stop, first_err.or(tok_err))
}

/// 인자를 해석한다. 모르는 플래그·값 없는 플래그·잘못된 숫자를 침묵 속에 넘기지 않는다(#657).
pub fn parse_args(args: &[String]) -> Result<Config, ArgError> {
    let mut cfg = Config::default();
    let mut want_help = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => want_help = true,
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
            "--action-timeout" => {
                let raw = take_value(args, &mut i, "--action-timeout")?;
                cfg.action_timeout = positive_secs("--action-timeout", &raw)?;
            }
            "--status" => cfg.status_file = take_value(args, &mut i, "--status")?,
            "--notify-cmd" => cfg.notify_cmd = take_value(args, &mut i, "--notify-cmd")?,
            "--pressure" => cfg.pressure = PathBuf::from(take_value(args, &mut i, "--pressure")?),
            "--meminfo" => cfg.meminfo = PathBuf::from(take_value(args, &mut i, "--meminfo")?),
            "--config" => {
                cfg.config_file = Some(PathBuf::from(take_value(args, &mut i, "--config")?))
            }
            "--allow-no-targets" => cfg.allow_no_targets = true,
            "--once" => cfg.once = true,
            "--release" => cfg.release = true,
            "--dry-run" => cfg.dry_run = true,
            other => return Err(ArgError::Invalid(format!("알 수 없는 인자: {other}"))),
        }
        i += 1;
    }
    if want_help {
        return Err(ArgError::Help);
    }
    Ok(cfg)
}

/// argv 를 UTF-8 로 읽는다. 비UTF-8 인자는 패닉(101)이 아니라 사용법 오류(2)다 (#904).
fn args_utf8() -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for a in env::args_os().skip(1) {
        match a.into_string() {
            Ok(s) => out.push(s),
            Err(os) => return Err(format!("klaw-psi-guard: 인자가 UTF-8 이 아닙니다: {}", os.to_string_lossy())),
        }
    }
    Ok(out)
}

/// 표준 출력에 쓴다. 닫힌 파이프(EPIPE)로 패닉해 상태 저장·알림·동결 해제를 해치지 않는다(#904).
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
    let args = match args_utf8() {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("{msg}");
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    let mut cfg = match parse_args(&args) {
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
    // 설정 파일의 대상은 여기서 직접 읽는다. systemd 의 `$PSI_ARGS` 단어 분리는 공백이 든
    // cgroup·유닛 이름의 따옴표를 살리지 못한다 (#805).
    // `--release`(ExecStopPost)는 설정이 실행 중 깨지거나 지워져도 읽힌 대상만큼은
    // 풀어야 한다. 설정 오류로 대상을 읽기 전에 끝나면 얼려 둔 cgroup 이 남는다
    // (#805 리뷰). 평소 실행은 그대로 엄격하게 거부한다.
    let mut config_error: Option<String> = None;
    if let Some(path) = cfg.config_file.clone() {
        if cfg.release {
            let (freeze, stop, err) = config_targets_partial(&path);
            cfg.freeze_targets.extend(freeze);
            cfg.stop_targets.extend(stop);
            if let Some(e) = err {
                eprintln!("klaw-psi-guard: {e} — 읽힌 대상만 풉니다");
                config_error = Some(e);
            }
        } else {
            match config_targets(&path) {
                Ok((freeze, stop)) => {
                    cfg.freeze_targets.extend(freeze);
                    cfg.stop_targets.extend(stop);
                }
                Err(e) => {
                    eprintln!("klaw-psi-guard: {e}");
                    std::process::exit(2);
                }
            }
        }
    }
    // 멈출 대상이 없으면 메모리 압력 방어는 꺼져 있는데 유닛만 active 로 뜬다 (#805).
    if !cfg.release && !cfg.allow_no_targets && cfg.freeze_targets.is_empty() && cfg.stop_targets.is_empty() {
        eprintln!(
            "klaw-psi-guard: 멈출 대상이 없습니다 — {} 의 PSI_ARGS(또는 --freeze·--stop)를 채우거나, \
             알림만 원하면 --allow-no-targets 를 주세요",
            cfg.config_file
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "설정 파일".to_string())
        );
        std::process::exit(2);
    }
    let Config {
        freeze_targets,
        stop_targets,
        interval,
        calm_secs,
        action_timeout,
        status_file,
        notify_cmd,
        pressure,
        meminfo,
        config_file: _,
        allow_no_targets: _,
        once,
        release,
        dry_run,
    } = cfg;
    let timeout = Duration::from_secs_f64(action_timeout.max(0.05));

    let root = cgroup_root();
    if release {
        if freeze_targets.is_empty() {
            eprintln!("klaw-psi-guard: 풀 대상이 없습니다(--config 의 PSI_ARGS 를 확인하세요) — 아무것도 풀지 않고 끝납니다");
        }
        let mut failed = 0;
        let mut released: Vec<String> = Vec::new();
        for t in &freeze_targets {
            match set_freeze(&root, t, false, dry_run) {
                // 인쇄는 모든 대상을 푼 뒤로 미룬다. 첫 대상에서 EPIPE 로 패닉하면
                // 나머지 대상의 동결이 풀리지 않는다(#904).
                Ok(()) => released.push(format!("psi_guard: {t} 풀림 (--release)")),
                Err(e) => {
                    eprintln!("psi_guard: {t} 동결을 풀지 못했습니다: {e}");
                    failed += 1;
                }
            }
        }
        if config_error.is_some() {
            // 설정을 다 읽지 못했으므로 풀지 못한 대상이 남았을 수 있다.
            eprintln!("klaw-psi-guard: 설정을 다 읽지 못해 풀지 못한 대상이 남았을 수 있습니다");
            failed += 1;
        }
        print_lines_safe(&released);
        if failed > 0 {
            std::process::exit(1);
        }
        return;
    }

    install_stop_handlers();
    let thresholds = Thresholds::default();
    let mut level: &'static str = "ok";
    let mut calm_since: Option<f64> = None;
    let mut frozen: BTreeSet<String> = BTreeSet::new();
    let mut stopped: BTreeSet<String> = BTreeSet::new();
    let mut last_errors: Vec<String> = Vec::new();
    // 종료 코드는 종료 시점의 미해소 오류 기준이다(#904). 한때 실패했다가 다음 시도에서
    // 성공하면 다시 0/성공으로 본다.
    let mut state_failed = false;
    let mut cleanup_failed = false;
    // 알림을 확정하지 못한 상태. 다음 반복에서 같은 전이와 조치를 다시 보낸다.
    let mut notify_pending = false;
    let mut pending_actions: Vec<String> = Vec::new();
    // 마지막으로 알림을 실제로 보낸 데까지의 수준.
    let mut notified_level: &'static str = "ok";
    let start = Instant::now();

    // 시작 때 이전 실행이 남긴 멈춤을 먼저 푼다. 풀지 못한 대상은 `pending_thaw` 에 넣어
    // 정상 수준 판정마다 다시 시도하고, 오류는 첫 판정의 오류 집합에 합쳐 알림이
    // 나가게 한다(리뷰 지적: 상태 파일에만 남고 알림이 없던 문제).
    let mut startup_errors: Vec<String> = Vec::new();
    let mut pending_thaw: BTreeSet<String> = BTreeSet::new();
    for t in &freeze_targets {
        if let Err(e) = set_freeze(&root, t, false, dry_run) {
            eprintln!("psi_guard: 시작하며 {t} 동결을 풀지 못했습니다: {e}");
            startup_errors.push(format!("{t} 동결 해제 실패: {e}"));
            pending_thaw.insert(t.clone());
        }
    }
    // 이전 실행이 남긴 `crit` 상태 파일이 그대로 남지 않게, 시작 상태를 먼저 적는다.
    if !status_file.is_empty() && !dry_run {
        let payload = status_payload("ok", "", "start", None, &[], &[], &[], &startup_errors);
        match write_atomic(Path::new(&status_file), &payload) {
            Ok(()) => state_failed = false,
            Err(e) => {
                eprintln!("psi_guard: 상태 파일을 쓰지 못했습니다: {status_file}: {e}");
                state_failed = true;
            }
        }
    }
    let mut first = true;

    while !stop_requested() {
        // 유닛이 WatchdogSec 을 켜 두었으면 '루프가 살아 있다'를 알린다 (#805).
        watchdog_ping();
        let now = start.elapsed().as_secs_f64();
        match read_sample(&pressure, &meminfo) {
            Ok(s) => {
                let (nxt, new_calm) = next_level(level, s, &thresholds, calm_since, now, calm_secs);
                calm_since = new_calm;
                let mut actions: Vec<String> = Vec::new();
                let mut errors: Vec<String> = Vec::new();
                if nxt == "crit" {
                    for t in &freeze_targets {
                        if frozen.contains(t) {
                            continue;
                        }
                        match set_freeze(&root, t, true, dry_run) {
                            Ok(()) => {
                                frozen.insert(t.clone());
                                pending_thaw.remove(t);
                                actions.push(format!("{t} 멈춤"));
                            }
                            Err(e) => errors.push(format!("{t} 동결 실패: {e}")),
                        }
                    }
                    for u in &stop_targets {
                        if stopped.contains(u) {
                            continue;
                        }
                        match user_unit("stop", u, dry_run, timeout) {
                            Ok(()) => {
                                stopped.insert(u.clone());
                                actions.push(format!("{u} 내림"));
                            }
                            Err(e) => errors.push(format!("{u} 중지 실패: {e}")),
                        }
                    }
                } else if nxt == "ok" {
                    if !frozen.is_empty() {
                        for t in frozen.iter().cloned().collect::<Vec<_>>() {
                            match set_freeze(&root, &t, false, dry_run) {
                                Ok(()) => {
                                    frozen.remove(&t);
                                    actions.push(format!("{t} 풀림"));
                                }
                                Err(e) => errors.push(format!("{t} 동결 해제 실패: {e}")),
                            }
                        }
                    }
                    if !stopped.is_empty() {
                        for u in stopped.iter().cloned().collect::<Vec<_>>() {
                            match user_unit("start", &u, dry_run, timeout) {
                                Ok(()) => {
                                    stopped.remove(&u);
                                    actions.push(format!("{u} 다시 띄움"));
                                }
                                Err(e) => errors.push(format!("{u} 다시 띄우기 실패: {e}")),
                            }
                        }
                    }
                }
                if nxt == "ok" {
                    for t in pending_thaw.iter().cloned().collect::<Vec<_>>() {
                        if frozen.contains(&t) {
                            continue;
                        }
                        match set_freeze(&root, &t, false, dry_run) {
                            Ok(()) => {
                                pending_thaw.remove(&t);
                                actions.push(format!("{t} 풀림"));
                            }
                            Err(e) => {
                                let msg = format!("{t} 동결 해제 실패: {e}");
                                if !errors.contains(&msg) {
                                    errors.push(msg);
                                }
                            }
                        }
                    }
                }
                for e in startup_errors.drain(..) {
                    if !errors.contains(&e) {
                        errors.push(e);
                    }
                }
                let errors_changed = errors != last_errors;
                let transition = nxt != level;
                for a in &actions {
                    if !pending_actions.contains(a) {
                        pending_actions.push(a.clone());
                    }
                }
                let should_notify =
                    transition || errors_changed || notify_pending || notified_level != nxt;
                if first
                    || transition
                    || !actions.is_empty()
                    || errors_changed
                    || notify_pending
                    || state_failed
                    || once
                {
                    let fv: Vec<String> = frozen.iter().cloned().collect();
                    let sv: Vec<String> = stopped.iter().cloned().collect();
                    let prev = if notified_level != nxt { notified_level } else { level };
                    let shown_actions: &[String] = if should_notify {
                        &pending_actions
                    } else {
                        &actions
                    };
                    let payload =
                        status_payload(nxt, prev, "ok", Some(s), shown_actions, &fv, &sv, &errors);
                    // 상태 파일을 먼저 저장하고 알림을 보낸 뒤에 인쇄한다(#904).
                    // stdout 이 닫혀 있어도 쓰기·알림은 끝나 있다.
                    if !status_file.is_empty() && !dry_run {
                        match write_atomic(Path::new(&status_file), &payload) {
                            Ok(()) => state_failed = false,
                            Err(e) => {
                                eprintln!("psi_guard: 상태 파일을 쓰지 못했습니다: {status_file}: {e}");
                                state_failed = true;
                            }
                        }
                    }
                    if should_notify {
                        match fire_notify(&notify_cmd, &payload, dry_run, timeout) {
                            Ok(()) => {
                                notify_pending = false;
                                pending_actions.clear();
                                notified_level = nxt;
                            }
                            Err(e) => {
                                // 전이를 확정하지 않는다: 다음 반복에서 같은 알림과 조치를 다시 보낸다.
                                eprintln!("psi_guard: {e}");
                                notify_pending = true;
                            }
                        }
                    } else {
                        pending_actions.clear();
                    }
                    print_lines_safe(&[payload]);
                    level = nxt;
                    first = false;
                }
                for e in &errors {
                    eprintln!("psi_guard: {e}");
                }
                last_errors = errors;
            }
            Err(e) => {
                eprintln!("psi_guard: 표본 읽기 실패: {e}");
                let msg = format!("표본 읽기 실패: {e}");
                let mut cur_errors: Vec<String> = startup_errors.drain(..).collect();
                if !cur_errors.contains(&msg) {
                    cur_errors.push(msg.clone());
                }
                let errors_changed = cur_errors != last_errors;
                if once || errors_changed || notify_pending || state_failed {
                    let fv: Vec<String> = frozen.iter().cloned().collect();
                    let sv: Vec<String> = stopped.iter().cloned().collect();
                    // prev 는 마지막으로 알린 수준 기준이다. 계측치 없는 오류 페이로드로
                    // 미알림 전이를 확정하지 않는다 (#904).
                    let payload = status_payload(
                        level,
                        notified_level,
                        "unreadable",
                        None,
                        &pending_actions,
                        &fv,
                        &sv,
                        &cur_errors,
                    );
                    if !status_file.is_empty() && !dry_run {
                        match write_atomic(Path::new(&status_file), &payload) {
                            Ok(()) => state_failed = false,
                            Err(e) => {
                                eprintln!("psi_guard: 상태 파일을 쓰지 못했습니다: {status_file}: {e}");
                                state_failed = true;
                            }
                        }
                    }
                    if errors_changed || notify_pending {
                        match fire_notify(&notify_cmd, &payload, dry_run, timeout) {
                            Ok(()) => {
                                // 오류 알림 자체는 확정해 unreadable 지속 중 매 주기
                                // 중복 발송하지 않는다. 미알림 전이는 정상 표본 주기의
                                // notified_level != nxt 조건으로 계측치와 함께 다시 보낸다.
                                notify_pending = false;
                                if notified_level == level {
                                    pending_actions.clear();
                                }
                            }
                            Err(e) => {
                                eprintln!("psi_guard: {e}");
                                notify_pending = true;
                            }
                        }
                    }
                    print_lines_safe(&[payload]);
                }
                last_errors = cur_errors;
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

    // 종료할 때 멈춘 cgroup 을 모두 풀고, 내려 둔 유닛을 다시 띄운다(#735).
    // 모두 끝낸 뒤에 인쇄한다(#904).
    let mut exit_lines: Vec<String> = Vec::new();
    for t in &freeze_targets {
        if let Err(e) = set_freeze(&root, t, false, dry_run) {
            eprintln!("psi_guard: 종료하며 {t} 동결을 풀지 못했습니다: {e}");
            cleanup_failed = true;
        }
    }
    for u in stopped.iter() {
        match user_unit("start", u, dry_run, timeout) {
            Ok(()) => exit_lines.push(format!("psi_guard: {u} 다시 띄움 (종료)")),
            Err(e) => {
                eprintln!("psi_guard: 종료하며 {u} 를 다시 띄우지 못했습니다: {e}");
                cleanup_failed = true;
            }
        }
    }
    print_lines_safe(&exit_lines);
    // 종료 코드는 종료 시점의 미해소 오류 기준이다: 한때 오류였다가 복구됐으면 0이다.
    if state_failed || notify_pending || cleanup_failed || !last_errors.is_empty() {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use klaw_ops::{parse_json, JVal};

    #[test]
    fn test_parse_pressure_and_meminfo() {
        let p = "some avg10=12.50 avg60=3.00 avg300=1.00 total=22\nfull avg10=0.40 avg60=0.00 avg300=0.00 total=19\n";
        assert_eq!(parse_pressure(p), Ok((12.5, 0.4)));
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
    fn test_issue_735_parse_pressure_rejects_unreadable_samples() {
        // 빈 파일·쓰레기·한 줄 누락은 (0.0, 0.0) 이 아니라 오류다.
        for bad in [
            "",
            "\n\n",
            "garbage\n",
            "some avg10=0.00 avg60=0.00 avg300=0.00 total=1\n",
            "full avg10=0.00 avg60=0.00 avg300=0.00 total=1\n",
            "some avg10=0.00 avg60=0.00 avg300=0.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\ncpu avg10=1.00\n",
            "some avg60=0.00 avg300=0.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n",
            "some avg10=abc\nfull avg10=0.00\n",
        ] {
            assert!(parse_pressure(bad).is_err(), "읽지 못한 표본: {bad:?}");
        }
        // NaN·inf·음수·100 초과·중복 줄도 오류다.
        for bad in [
            "some avg10=NaN avg60=0 avg300=0\nfull avg10=0.00 avg60=0 avg300=0\n",
            "some avg10=inf avg60=0 avg300=0\nfull avg10=0.00 avg60=0 avg300=0\n",
            "some avg10=0.00 avg60=0 avg300=0\nfull avg10=-0.01 avg60=0 avg300=0\n",
            "some avg10=100.01 avg60=0 avg300=0\nfull avg10=0.00 avg60=0 avg300=0\n",
            "some avg10=1.00 avg60=0 avg300=0\nsome avg10=2.00 avg60=0 avg300=0\nfull avg10=0.00 avg60=0 avg300=0\n",
        ] {
            assert!(parse_pressure(bad).is_err(), "잘못된 값: {bad:?}");
        }
        assert_eq!(
            parse_pressure("some avg10=0.00 avg60=0 avg300=0\nfull avg10=0.00 avg60=0 avg300=0\n"),
            Ok((0.0, 0.0))
        );
    }

    #[test]
    fn test_issue_735_status_payload_keeps_json_valid_for_nan_and_unknown_sample() {
        let nan = Sample { some_avg10: f64::NAN, full_avg10: f64::INFINITY, avail_mb: 10 };
        let s = status_payload("warn", "ok", "ok", Some(nan), &[], &[], &[], &[]);
        let v = parse_json(&s).expect("NaN 이 든 상태도 유효한 JSON 이어야 한다");
        assert_eq!(v.get("some_avg10"), Some(&JVal::Null));
        assert_eq!(v.get("full_avg10"), Some(&JVal::Null));

        let u = status_payload(
            "ok",
            "ok",
            "unreadable",
            None,
            &[],
            &[],
            &[],
            &["표본 읽기 실패: x".to_string()],
        );
        let v = parse_json(&u).expect("valid json");
        assert_eq!(v.get("sample").and_then(JVal::as_str), Some("unreadable"));
        assert_eq!(v.get("avail_mb"), Some(&JVal::Null));
        assert_eq!(
            v.get("errors").and_then(JVal::as_arr).map(|a| a.len()),
            Some(1)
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
            Err(e) => assert!(!e.to_string().is_empty(), "표본 오류에 이유가 있어야 한다"),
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
        assert!(matches!(parse_args(&a(&["--action-timeout", "0"])), Err(ArgError::Invalid(_))));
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
            "--action-timeout",
            "1.5",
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
        assert_eq!(ok.action_timeout, 1.5);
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
    fn test_issue_805_tokenize_env_value_keeps_quoted_spaces() {
        // systemd 의 `$PSI_ARGS` 단어 분리는 `--freeze "app.slice/my build.service"` 를 쪼갠다.
        // 설정 파일은 여기서 직접 읽으므로 따옴표 안의 공백이 대상 이름의 일부로 남는다.
        assert_eq!(
            tokenize_args("--freeze \"app.slice/my build.service\" --stop x.service").unwrap(),
            vec![
                "--freeze".to_string(),
                "app.slice/my build.service".to_string(),
                "--stop".to_string(),
                "x.service".to_string(),
            ]
        );
        assert_eq!(
            tokenize_args("  --freeze   a.slice/b.service  ").unwrap(),
            vec!["--freeze".to_string(), "a.slice/b.service".to_string()]
        );
        // 백슬시·단일 따옴표·빈 값도 해석한다.
        assert_eq!(
            tokenize_args("--freeze 'a slice/b.service'").unwrap(),
            vec!["--freeze".to_string(), "a slice/b.service".to_string()]
        );
        assert_eq!(
            tokenize_args("--freeze a\\ b.service").unwrap(),
            vec!["--freeze".to_string(), "a b.service".to_string()]
        );
        assert!(tokenize_args("--freeze \"closed").is_err());
        assert!(tokenize_args("--freeze 'closed").is_err());
        assert_eq!(tokenize_args("").unwrap(), Vec::<String>::new());
    }

    fn write_cfg(tag: &str, body: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("klaw_psi_cfg_{tag}_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let p = dir.join("psi-guard.env");
        fs::write(&p, body).unwrap();
        p
    }

    #[test]
    fn test_issue_805_config_targets_reads_psi_args_only() {
        let p = write_cfg(
            "ok",
            "CHANNEL=builds\nPSI_ARGS=--freeze \"app.slice/my build.service\" --stop search.service\n",
        );
        assert_eq!(
            config_targets(&p).unwrap(),
            (
                vec!["app.slice/my build.service".to_string()],
                vec!["search.service".to_string()]
            )
        );
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn test_issue_805_config_targets_rejects_unknown_and_broken_values() {
        let cases = [
            ("bad", "PSI_ARGS=--frezze a.slice/b.service\n"),
            ("noval", "PSI_ARGS=--freeze\n"),
            ("empty", "PSI_ARGS=--freeze \"\"\n"),
        ];
        for (tag, body) in cases {
            let p = write_cfg(tag, body);
            assert!(
                config_targets(&p).is_err(),
                "{tag}: {body:?} 를 조용히 받아들였다"
            );
            let _ = fs::remove_dir_all(p.parent().unwrap());
        }
        let missing = env::temp_dir().join("klaw_psi_cfg_missing/psi-guard.env");
        assert!(config_targets(&missing).is_err(), "없는 설정 파일은 오류여야 한다");
    }

    #[test]
    fn test_issue_805_release_partial_targets_survive_broken_config() {
        // --release 는 설정이 깨져도 오류 앞까지 읽힌 대상을 돌려받아야 한다.
        let p = write_cfg(
            "partial",
            "PSI_ARGS=--freeze app.slice/a.service --frezze app.slice/b.service\n",
        );
        let (freeze, stop, err) = config_targets_partial(&p);
        assert_eq!(freeze, vec!["app.slice/a.service".to_string()]);
        assert!(stop.is_empty());
        assert!(err.is_some(), "깨진 항목은 오류로 남아야 한다");
        assert!(config_targets(&p).is_err(), "평소 실행은 엄격하게 거부한다");

        // 깨진 토큰 뒤에 오는 정상 --freeze 대상도 함께 회수한다.
        let p = write_cfg(
            "partial_after_typo",
            "PSI_ARGS=--frezze app.slice/a.service --freeze app.slice/b.service\n",
        );
        let (freeze, stop, err) = config_targets_partial(&p);
        assert_eq!(freeze, vec!["app.slice/b.service".to_string()]);
        assert!(stop.is_empty());
        assert!(err.is_some());
        assert!(config_targets(&p).is_err());

        // 닫히지 않은 따옴표 뒤 대상은 버리되 앞 대상은 남는다.
        let p = write_cfg(
            "partial_quote",
            "PSI_ARGS=--freeze app.slice/a.service --freeze \"app.slice/b.service\n",
        );
        let (freeze, _, err) = config_targets_partial(&p);
        assert_eq!(freeze, vec!["app.slice/a.service".to_string()]);
        assert!(err.is_some());

        // 설정 파일 자체가 없으면 대상 없이 오류만 돌려준다(호출부가 CLI 대상은 푼다).
        let missing = env::temp_dir().join("klaw_psi_cfg_missing_partial_805.env");
        let _ = fs::remove_file(&missing);
        let (freeze, stop, err) = config_targets_partial(&missing);
        assert!(freeze.is_empty() && stop.is_empty() && err.is_some());
    }

    #[test]
    fn test_status_payload_json() {
        let warn = Sample { some_avg10: 12.0, full_avg10: 0.0, avail_mb: 12000 };
        let s = status_payload("warn", "ok", "ok", Some(warn), &["x 멈춤".into()], &["x".into()], &[], &[]);
        let v = parse_json(&s).expect("valid json");
        assert_eq!(v.get("level").and_then(|x| x.as_str()), Some("warn"));
        assert_eq!(v.get("prev").and_then(|x| x.as_str()), Some("ok"));
        assert_eq!(v.get("some_avg10").and_then(|x| x.as_f64()), Some(12.0));
    }
}
