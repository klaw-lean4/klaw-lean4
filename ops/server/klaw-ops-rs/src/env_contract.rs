//! 환경 변수·`queue.env` 해석 계약 (#903).
//!
//! 불리언·빈 값·숫자·`queue.env` 파싱 규칙을 운영 도구와 큐가 같은 규칙으로 쓰게 한다.
//! - 참·거짓: 대소문자와 앞뒤 공백을 무시하고 `1/true/yes/on/y/t` 와
//!   `0/false/no/off/n/f/disabled/disable` 을 읽는다. 값이 없거나 비면 기본값이다.
//!   해석할 수 없는 값은 경고한 뒤 기본값을 쓴다.
//! - 숫자: 값이 없거나 비면 기본값이다. 적어 둔 값이 숫자가 아니거나 범위 밖이면
//!   경고한 뒤 기본값을 쓴다.
//! - `queue.env`: `klaw-queue` 의 `apply_env_text` 와 같은 규칙(인용부호 밖 `#`부터 주석,
//!   공백으로 여러 대입 분리, 따옴표 제거, `$VAR`·`${VAR}` 환경변수 확장, 뒤 줄 덮어쓰기)으로 읽는다.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::PathBuf;

/// 참·거짓 문자열을 읽는다. 빈 문자열이거나 모르는 값이면 `None`.
pub fn parse_bool_token(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" | "y" | "t" => Some(true),
        "0" | "false" | "no" | "off" | "n" | "f" | "disabled" | "disable" => Some(false),
        _ => None,
    }
}

/// 환경 변수 불리언. 없거나 비면 `default`, 해석할 수 없으면 경고하고 `default`.
pub fn env_bool(key: &str, default: bool) -> bool {
    let Some(raw) = env::var_os(key) else {
        return default;
    };
    let raw = raw.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return default;
    }
    match parse_bool_token(trimmed) {
        Some(v) => v,
        None => {
            eprintln!(
                "klaw-ops: {key}={trimmed:?} 를 참·거짓으로 해석할 수 없어 기본값({default})을 씁니다"
            );
            default
        }
    }
}

/// 비어 있지 않은 환경 변수 값. 없거나 공백뿐이면 `None`.
pub fn env_nonempty(key: &str) -> Option<String> {
    let v = env::var_os(key)?;
    let s = v.to_string_lossy();
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(s.into_owned())
    }
}

fn warn_num(key: &str, raw: &str, default: impl std::fmt::Display, why: &str) {
    eprintln!(
        "klaw-ops: {key}={raw:?} 가 {why} — 기본값 {default} 를 씁니다"
    );
}

/// 양의 정수 환경 변수(초·밀리초 등). 없거나 비면 기본값, 잘못된 값은 경고 후 기본값.
pub fn env_u64_positive(key: &str, default: u64) -> u64 {
    let Some(v) = env::var_os(key) else {
        return default;
    };
    let raw = v.to_string_lossy();
    let s = raw.trim();
    if s.is_empty() {
        return default;
    }
    match s.parse::<u64>() {
        Ok(n) if n > 0 => n,
        Ok(_) => {
            warn_num(key, s, default, "0보다 커야 함");
            default
        }
        Err(_) => {
            warn_num(key, s, default, "숫자가 아님");
            default
        }
    }
}

/// 0 이상 정수 환경 변수. 없거나 비면 기본값, 잘못된 값은 경고 후 기본값.
pub fn env_i64_nonneg(key: &str, default: i64) -> i64 {
    let Some(v) = env::var_os(key) else {
        return default;
    };
    let raw = v.to_string_lossy();
    let s = raw.trim();
    if s.is_empty() {
        return default;
    }
    match s.parse::<i64>() {
        Ok(n) if n >= 0 => n,
        Ok(_) => {
            warn_num(key, s, default, "0 이상이어야 함");
            default
        }
        Err(_) => {
            warn_num(key, s, default, "숫자가 아님");
            default
        }
    }
}

/// 0 이상 유한한 실수 환경 변수. 없거나 비면 기본값, 잘못된 값은 경고 후 기본값.
pub fn env_f64_nonneg(key: &str, default: f64) -> f64 {
    let Some(v) = env::var_os(key) else {
        return default;
    };
    let raw = v.to_string_lossy();
    let s = raw.trim();
    if s.is_empty() {
        return default;
    }
    match s.parse::<f64>() {
        Ok(n) if n.is_finite() && n >= 0.0 => n,
        Ok(_) => {
            warn_num(key, s, default, "0 이상의 유한한 수여야 함");
            default
        }
        Err(_) => {
            warn_num(key, s, default, "숫자가 아님");
            default
        }
    }
}

// ───────────────────────── queue.env (klaw-queue 와 같은 파서) ─────────────────────────

/// 인용부호(`'`/`"`) 밖의 `#`부터 주석으로 본다 (`klaw-queue` 와 같은 규칙).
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

/// `queue.env` 본문을 `klaw-queue` 와 같은 규칙으로 읽어 `conf` 에 덮어쓴다.
pub fn apply_queue_env_text(text: &str, conf: &mut BTreeMap<String, String>) {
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

/// 파일 하나를 `klaw-queue` 규칙으로 읽는다. 읽지 못하면 빈 맵.
pub fn read_queue_env_file(path: &std::path::Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(text) = fs::read_to_string(path) else {
        return out;
    };
    apply_queue_env_text(&text, &mut out);
    out
}

fn find_prog_in_path(prog: &str) -> Option<PathBuf> {
    if prog.contains('/') {
        let p = PathBuf::from(prog);
        return p.exists().then_some(p);
    }
    let path_os = env::var_os("PATH")?;
    for dir in env::split_paths(&path_os) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let cand = dir.join(prog);
        if cand.exists() {
            return Some(cand);
        }
    }
    None
}

fn resolve_queue_bin_for_env() -> Option<PathBuf> {
    if let Some(q) = env_nonempty("KLAW_QUEUE") {
        let q = q.trim();
        if let Some(p) = find_prog_in_path(q) {
            return Some(p);
        }
    }
    if let Some(p) = find_prog_in_path("klaw-queue") {
        return Some(p);
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("klaw-queue");
            if sibling.exists() {
                return Some(sibling);
            }
        }
    }
    let local = crate::home_dir().join(".local/bin/klaw-queue");
    if local.exists() {
        return Some(local);
    }
    None
}

fn push_unique_path(paths: &mut Vec<PathBuf>, p: PathBuf) {
    if !paths.contains(&p) {
        paths.push(p);
    }
}

/// `klaw-queue` 가 보는 `queue.env` 들(심링크를 따라간 `klaw-queue` 실행 파일 옆 공용 파일 →
/// 사용자 파일)을 같은 규칙으로 읽고 프로세스 환경변수(`QUEUE_*`, `KLAW_BUILD_LOCK`,
/// `KLAW_NOTIFY_WEBHOOK`)를 덮어쓴다 (#903).
pub fn load_queue_env() -> BTreeMap<String, String> {
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Some(qbin) = resolve_queue_bin_for_env() {
        let real = fs::canonicalize(&qbin).unwrap_or(qbin);
        if let Some(dir) = real.parent() {
            push_unique_path(&mut paths, dir.join("queue.env"));
        }
    } else if let Ok(exe) = env::current_exe().and_then(fs::canonicalize) {
        if let Some(dir) = exe.parent() {
            push_unique_path(&mut paths, dir.join("queue.env"));
        }
    }
    let user_env = env::var_os("KLAW_QUEUE_ENV")
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::home_dir().join(".config/klaw/queue.env"));
    push_unique_path(&mut paths, user_env);
    let mut conf = BTreeMap::new();
    for p in paths {
        let Ok(text) = fs::read_to_string(&p) else {
            continue;
        };
        apply_queue_env_text(&text, &mut conf);
    }
    for (k, v) in env::vars() {
        if k.starts_with("QUEUE_") || k == "KLAW_BUILD_LOCK" || k == "KLAW_NOTIFY_WEBHOOK" {
            conf.insert(k, v);
        }
    }
    conf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bool_tokens_follow_common_rule_903() {
        for t in ["1", "true", "TRUE", " Yes ", "on", "y", "T"] {
            assert_eq!(parse_bool_token(t), Some(true), "{t}");
        }
        for t in ["0", "false", "False", " off ", "no", "n", "F", "disabled", "disable"] {
            assert_eq!(parse_bool_token(t), Some(false), "{t}");
        }
        assert_eq!(parse_bool_token(""), None);
        assert_eq!(parse_bool_token("sometimes"), None);
        assert_eq!(parse_bool_token("2"), None);
    }

    #[test]
    fn env_helpers_warn_and_default_on_bad_values_903() {
        let k = "KLAW_OPS_903_NUM";
        std::env::remove_var(k);
        assert_eq!(env_u64_positive(k, 120), 120);
        for bad in ["0", "-1", "abc", ""] {
            std::env::set_var(k, bad);
            assert_eq!(env_u64_positive(k, 120), 120, "{bad:?}");
        }
        std::env::set_var(k, " 7 ");
        assert_eq!(env_u64_positive(k, 120), 7);
        std::env::set_var(k, "0");
        assert_eq!(env_i64_nonneg(k, 30), 0, "0 은 0 이상 정수로 유효하다");
        std::env::set_var(k, "-1");
        assert_eq!(env_i64_nonneg(k, 30), 30);
        std::env::set_var(k, "NaN");
        assert_eq!(env_f64_nonneg(k, 300.0), 300.0);
        std::env::set_var(k, " 1.5 ");
        assert_eq!(env_f64_nonneg(k, 300.0), 1.5);
        std::env::set_var(k, "off");
        assert_eq!(env_bool(k, true), false);
        std::env::set_var(k, "   ");
        assert_eq!(env_bool(k, true), true);
        assert_eq!(env_nonempty(k), None);
        std::env::set_var(k, " /x ");
        assert_eq!(env_nonempty(k).as_deref(), Some(" /x "));
        std::env::remove_var(k);
    }

    #[test]
    fn queue_env_parser_matches_queue_crate_semantics_903() {
        let mut conf = BTreeMap::new();
        let text = "# 전체 주석\n\
                    QUEUE_LOCK=/a/b#frag # 주석\n\
                    QUEUE_NOTIFY_CMD=\"printf '#a #b' # not comment\" # real comment\n\
                    QUEUE_NOTIFY_WEBHOOK='http://127.0.0.1/hook#frag'\n\
                    QUEUE_A=1 QUEUE_B='two words'\n\
                    QUEUE_LOCK=/later/lock\n";
        apply_queue_env_text(text, &mut conf);
        assert_eq!(conf.get("QUEUE_LOCK").map(String::as_str), Some("/later/lock"));
        assert_eq!(
            conf.get("QUEUE_NOTIFY_CMD").map(String::as_str),
            Some("printf '#a #b' # not comment")
        );
        assert_eq!(
            conf.get("QUEUE_NOTIFY_WEBHOOK").map(String::as_str),
            Some("http://127.0.0.1/hook#frag")
        );
        assert_eq!(conf.get("QUEUE_A").map(String::as_str), Some("1"));
        assert_eq!(conf.get("QUEUE_B").map(String::as_str), Some("two words"));
    }

    #[test]
    fn queue_env_expands_environment_variables_903() {
        std::env::set_var("KLAW_OPS_903_HOME", "/home/tester");
        let mut conf = BTreeMap::new();
        apply_queue_env_text(
            "QUEUE_LOCK=$KLAW_OPS_903_HOME/lock\n\
             QUEUE_OTHER=${KLAW_OPS_903_HOME}/x\n\
             QUEUE_DOLLAR='end$' # 끝에 붙은 리터럴 $\n\
             QUEUE_SPECIAL='echo $? $1 ${} ${KLAW_OPS_903_HOME'\n\
             QUEUE_NESTED=\"'/my dir/cmd' 'arg'\"\n",
            &mut conf,
        );
        std::env::remove_var("KLAW_OPS_903_HOME");
        assert_eq!(
            conf.get("QUEUE_LOCK").map(String::as_str),
            Some("/home/tester/lock")
        );
        assert_eq!(
            conf.get("QUEUE_OTHER").map(String::as_str),
            Some("/home/tester/x")
        );
        assert_eq!(conf.get("QUEUE_DOLLAR").map(String::as_str), Some("end$"));
        assert_eq!(
            conf.get("QUEUE_SPECIAL").map(String::as_str),
            Some("echo $? $1 ${} ${KLAW_OPS_903_HOME")
        );
        assert_eq!(
            conf.get("QUEUE_NESTED").map(String::as_str),
            Some("'/my dir/cmd' 'arg'")
        );
    }
}
