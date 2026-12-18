//! klaw-psi-guard가 수준이 바뀔 때 stdin JSON을 받아 Discord에 알린다 (#150).
//! Python `ops/server/bin/klaw-psi-notify`의 Rust 포팅.
//!
//! 알 수 없는 수준·빈 입력·깨진 JSON을 "정상 복귀"나 침묵으로 흘리지 않고,
//! 넘어온 값을 한 줄로 정리해 넣는다 (#733).

use klaw_ops::{home_dir, notify_discord, one_line, parse_json, read_env_file, JVal, GREEN, RED, YELLOW};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::process;

const USAGE: &str = "쓰기: klaw-psi-notify [--help]  (표준 입력으로 수준 전이 JSON을 받는다)";

#[derive(Debug, PartialEq, Eq)]
enum ArgError {
    Help,
    Invalid(String),
}

/// 인자를 엄격하게 읽는다(#904). 예전에는 인자를 아예 보지 않아 `--help`·오타 플래그도
/// 표준 입력을 읽어 Discord 로 실제 발송하고 종료 코드 0 이었다.
fn parse_args(args: &[String]) -> Result<(), ArgError> {
    let mut want_help = false;
    for a in args {
        match a.as_str() {
            "--help" | "-h" => want_help = true,
            other => return Err(ArgError::Invalid(format!("알 수 없는 인자: {other}"))),
        }
    }
    if want_help {
        return Err(ArgError::Help);
    }
    Ok(())
}

/// argv 를 UTF-8 로 읽는다. 비UTF-8 인자는 패닉(101)이 아니라 사용법 오류(2)다.
fn args_utf8() -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for a in std::env::args_os().skip(1) {
        match a.into_string() {
            Ok(s) => out.push(s),
            Err(os) => return Err(format!("인자가 UTF-8 이 아닙니다: {}", os.to_string_lossy())),
        }
    }
    Ok(out)
}

/// 표준 출력에 쓴다. 닫힌 파이프(EPIPE)로 패닉해 알림 전송을 망치지 않는다.
fn print_safe(title: &str, lines: &[String]) {
    let stdout = io::stdout();
    let mut w = stdout.lock();
    let _ = writeln!(w, "{title}");
    let _ = writeln!(w, "{}", lines.join("\n"));
    let _ = w.flush();
}

/// 한 번에 보이는 조치 수와 한 조치의 길이 상한 (embed 설명 상한을 넘기지 않게).
const MAX_ACTIONS: usize = 5;
const ACTION_CHARS: usize = 120;
const LEVEL_CHARS: usize = 40;
const PREV_CHARS: usize = 40;
const SNIPPET_CHARS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    Ok,
    Warn,
    Crit,
}

impl Level {
    fn key(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Crit => "crit",
        }
    }

    fn label(self) -> (&'static str, u32) {
        match self {
            Level::Crit => ("🔴 메모리 압력 위험 (PSI crit)", RED),
            Level::Warn => ("🟡 메모리 압력 주의 (PSI warn)", YELLOW),
            Level::Ok => ("🟢 메모리 압력 정상 복귀 (PSI ok)", GREEN),
        }
    }
}

/// `level` 문자열을 읽는다. 표기 차이(`critical`, `warning`)는 같은 수준으로 보고,
/// 모르는 값은 `None` 으로 돌려 정상 복귀로 해석하지 않는다 (#733).
fn normalize_level(raw: &str) -> Option<Level> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ok" => Some(Level::Ok),
        "warn" | "warning" => Some(Level::Warn),
        "crit" | "critical" => Some(Level::Crit),
        _ => None,
    }
}

fn load_config() -> BTreeMap<String, String> {
    let mut cfg = read_env_file(&home_dir().join(".config/klaw/health.env"));
    cfg.extend(read_env_file(&home_dir().join(".config/klaw/psi-guard.env")));
    cfg
}

/// 알림을 먼저 보내고 그 뒤에 표준 출력에 적는다(#904). 보내지 못하면 `false` 를 돌려준다.
fn emit(cfg: &BTreeMap<String, String>, title: &str, color: u32, lines: &[String]) -> bool {
    let sent = notify_discord(cfg, title, color, lines);
    print_safe(title, lines);
    sent
}

/// 값이 문자열이면 그대로, 아니면 JSON 표기로 보여 준다.
fn raw_text(v: Option<&JVal>) -> String {
    match v {
        Some(JVal::Str(s)) => s.clone(),
        Some(other) => other.to_json(),
        None => String::new(),
    }
}

/// 퍼센트 값. 범위(0~100)를 벗어나거나 숫자가 아니면 그대로 쓰지 않고 밝힌다 (#733).
fn pct_text(v: Option<&JVal>) -> String {
    match v.and_then(JVal::as_f64) {
        Some(n) if n.is_finite() && (0.0..=100.0).contains(&n) => format!("{n:.1}%"),
        Some(n) if n.is_finite() => format!("범위 밖({n:.1})"),
        Some(_) => "범위 밖(NaN)".to_string(),
        None => "없음".to_string(),
    }
}

fn mb_text(v: Option<&JVal>) -> String {
    match v.and_then(JVal::as_i64) {
        Some(n) if n >= 0 => format!("{n} MB"),
        Some(n) => format!("범위 밖({n})"),
        None => "없음".to_string(),
    }
}

fn metrics_line(v: &JVal) -> String {
    format!(
        "PSI(10s) some {} / full {} · 가용 {}",
        pct_text(v.get("some_avg10")),
        pct_text(v.get("full_avg10")),
        mb_text(v.get("avail_mb"))
    )
}

fn capped_line(label: &str, v: &JVal, key: &str) -> Option<String> {
    let arr = v.get(key).and_then(JVal::as_arr)?;
    let items: Vec<String> = arr
        .iter()
        .map(|a| one_line(&raw_text(Some(a)), ACTION_CHARS))
        .filter(|a| !a.is_empty())
        .collect();
    if items.is_empty() {
        return None;
    }
    let shown = items.len().min(MAX_ACTIONS);
    let mut line = format!("{label}: {}", items[..shown].join(", "));
    if items.len() > shown {
        line.push_str(&format!(" 외 {}건", items.len() - shown));
    }
    Some(line)
}

fn action_lines(v: &JVal) -> Vec<String> {
    capped_line("조치", v, "actions").into_iter().collect()
}

/// 동결·중지 실패 이유. 성공한 조치만 보이고 실패가 사라지지 않게 한다 (#912).
fn error_lines(v: &JVal) -> Vec<String> {
    capped_line("오류", v, "errors").into_iter().collect()
}

/// 지금 동결·중지된 대상. 실패가 섞여도 현재 상태를 읽을 수 있게 한다 (#912).
fn state_lines(v: &JVal) -> Vec<String> {
    let mut out = Vec::new();
    for (key, label) in [("frozen", "동결 중"), ("stopped", "중지 중")] {
        if let Some(l) = capped_line(label, v, key) {
            out.push(l);
        }
    }
    out
}

/// 표본 상태가 정상(`ok`)이 아니면 그 사실을 밝힌다 (#912).
fn sample_note(v: &JVal) -> Option<String> {
    let raw = raw_text(v.get("sample"));
    let t = raw.trim();
    if t.is_empty() || t == "ok" {
        None
    } else {
        Some(one_line(t, LEVEL_CHARS))
    }
}

fn payload_failure(cfg: &BTreeMap<String, String>, title: &str, line: String) -> ! {
    eprintln!("klaw-psi-notify: {line}");
    emit(cfg, title, YELLOW, &[line]);
    process::exit(2);
}

fn main() {
    let args = match args_utf8() {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("klaw-psi-notify: {msg}");
            eprintln!("{USAGE}");
            process::exit(2);
        }
    };
    match parse_args(&args) {
        Ok(()) => {}
        Err(ArgError::Help) => {
            eprintln!("{USAGE}");
            return;
        }
        Err(ArgError::Invalid(msg)) => {
            eprintln!("klaw-psi-notify: {msg}");
            eprintln!("{USAGE}");
            process::exit(2);
        }
    }
    let cfg = load_config();
    let mut input = String::new();
    let read = io::stdin().read_to_string(&mut input);
    if read.is_err() || input.trim().is_empty() {
        payload_failure(
            &cfg,
            "⚠️ PSI 알림 페이로드 없음",
            "klaw-psi-notify: 표준 입력이 비어 있어 수준 전이를 알릴 수 없습니다.".to_string(),
        );
    }
    let snippet = one_line(&input, SNIPPET_CHARS);
    let Some(v) = parse_json(&input) else {
        payload_failure(
            &cfg,
            "⚠️ PSI 알림 페이로드 해석 실패",
            format!("klaw-psi-notify: 표준 입력이 JSON 이 아닙니다: {snippet}"),
        );
    };
    if v.as_obj().is_none() {
        payload_failure(
            &cfg,
            "⚠️ PSI 알림 페이로드 형식 오류",
            format!("klaw-psi-notify: 페이로드가 JSON 객체가 아닙니다: {snippet}"),
        );
    }

    let raw_level = raw_text(v.get("level"));
    let sample = sample_note(&v);
    let Some(level) = normalize_level(&raw_level) else {
        let shown = if raw_level.trim().is_empty() {
            "없음".to_string()
        } else {
            one_line(&raw_level, LEVEL_CHARS)
        };
        let title = format!("❔ 메모리 압력 알 수 없는 수준: {shown}");
        let mut lines = vec![
            format!("klaw-psi-notify: level 값을 해석하지 못했습니다: {shown}"),
        ];
        if let Some(s) = &sample {
            lines.push(format!("표본: `{s}`"));
        }
        lines.push(metrics_line(&v));
        lines.extend(action_lines(&v));
        lines.extend(error_lines(&v));
        lines.extend(state_lines(&v));
        eprintln!("klaw-psi-notify: 알 수 없는 level: {shown}");
        emit(&cfg, &title, YELLOW, &lines);
        process::exit(2);
    };

    // 표본을 읽지 못했거나(sample != ok) 복귀 중 동결 해제·재시작 실패(errors)가 남은 경우를
    // 녹색 "정상 복귀"로 보내지 않는다 (#912).
    let errs = error_lines(&v);
    let (title, color) = match sample.as_deref() {
        Some("unreadable") => match level {
            Level::Ok => (
                "⚠️ 메모리 압력 표본 읽기 실패 (판정 불가)".to_string(),
                YELLOW,
            ),
            _ => (format!("{} · 표본 읽기 실패", level.label().0), level.label().1),
        },
        Some(s) => match level {
            Level::Ok => (format!("⚠️ 메모리 압력 비정상 표본 ({s})"), YELLOW),
            _ => (format!("{} · 표본 {s}", level.label().0), level.label().1),
        },
        None if level == Level::Ok && !errs.is_empty() => (
            "⚠️ 메모리 압력 정상 복귀 중 조치 실패 (PSI ok)".to_string(),
            YELLOW,
        ),
        None => (level.label().0.to_string(), level.label().1),
    };
    let prev = match v.get("prev").and_then(JVal::as_str) {
        Some(p) => match normalize_level(p) {
            Some(l) => l.key().to_string(),
            None => format!("{}?", one_line(p, PREV_CHARS)),
        },
        None => "?".to_string(),
    };
    let mut lines = vec![format!(
        "단계: `{prev}` → `{}` · {}",
        level.key(),
        metrics_line(&v)
    )];
    if let Some(s) = &sample {
        lines.push(format!("표본: `{s}`"));
    }
    lines.extend(action_lines(&v));
    lines.extend(errs);
    lines.extend(state_lines(&v));
    if !emit(&cfg, &title, color, &lines) {
        // psi-guard 는 자식 종료 코드로 알림 성공을 판정한다. 전송 실패를 0 으로 숨기면
        // 전이 알림이 사라져도 성공으로 기록되고 다시 보내지 않는다(#904).
        eprintln!("klaw-psi-notify: Discord 알림을 보내지 못했습니다");
        process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_level_aliases_and_unknown_733() {
        assert_eq!(normalize_level("crit"), Some(Level::Crit));
        assert_eq!(normalize_level(" CRITICAL "), Some(Level::Crit));
        assert_eq!(normalize_level("warning"), Some(Level::Warn));
        assert_eq!(normalize_level("ok"), Some(Level::Ok));
        assert_eq!(normalize_level("broken"), None);
        assert_eq!(normalize_level(""), None);
    }

    #[test]
    fn test_number_text_rejects_out_of_range_733() {
        assert_eq!(pct_text(Some(&JVal::Num(12.34))), "12.3%");
        assert_eq!(pct_text(Some(&JVal::Num(-1.0))), "범위 밖(-1.0)");
        assert_eq!(pct_text(Some(&JVal::Num(101.0))), "범위 밖(101.0)");
        assert_eq!(pct_text(Some(&JVal::Str("x".into()))), "없음");
        assert_eq!(mb_text(Some(&JVal::Num(512.0))), "512 MB");
        assert_eq!(mb_text(Some(&JVal::Num(-1.0))), "범위 밖(-1)");
    }
}
