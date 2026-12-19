//! PreToolUse 민감 정보 훅 (`.claude/hooks/sensitive_guard.py` 포팅).
//!
//! #719: 공개 명령 판정을 옵션 형태와 무관하게 하고, 본문 파일은 명령이 실제로 읽을
//! 경로(`cd`·`git -C` 반영, `~`·`$HOME` 펼침)로 해석하며, 해석·읽기·패턴 실패는
//! 통과가 아니라 차단 쪽으로 닫는다(fail-closed).

use regex::Regex;
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const GENERIC_REGEX: &[(&str, &str)] = &[
    (
        "서버 절대 경로",
        r"/srv/workspace\b|/home/[A-Za-z0-9_][\w.-]*|/Users/[\w.-]+|/Volumes/[\w.-]+|/root(?:/|\b)",
    ),
    ("sudo·sudoers", r"\bsudo\b|\bsudoers\b|NOPASSWD"),
    (
        "접속 방법(ssh·tmux attach)",
        r"\bssh\s+(?:-[A-Za-z]+\s+(?:\S+\s+)?)*(?:[A-Za-z0-9_.-]+@)?[A-Za-z0-9][A-Za-z0-9_.-]*|\btmux\s+(attach|a)\b",
    ),
    ("포트 표기", r"(?i)\bport\b\s*[:=]?\s*\d{2,5}\b"),
    ("GitHub 토큰", r"\bgh[pousr]_[A-Za-z0-9]{20,}|\bgithub_pat_[A-Za-z0-9_]{20,}"),
    ("API 키", r"\bsk-(ant-)?[A-Za-z0-9_-]{20,}|\bAKIA[0-9A-Z]{16}\b|\bxox[abprs]-[A-Za-z0-9-]{10,}"),
    (
        "Discord 토큰·웹훅",
        r"discord(app)?\.com/api/webhooks/|\b[MN][A-Za-z\d_-]{23,25}\.[A-Za-z\d_-]{6}\.[A-Za-z\d_-]{27,}",
    ),
    (
        "개인 키",
        r"-----BEGIN (?:PGP )?[A-Z ]*PRIVATE KEY(?: BLOCK)?-----",
    ),
    (
        "법령 API 인증키",
        r"[?&]OC=[A-Za-z0-9]{3,}|\bOC\s*[:=]\s*[A-Za-z0-9]{3,}|--oc(?:=|\s+)[A-Za-z0-9]{3,}",
    ),
];

const FILE_FLAGS: &[&str] = &["--body-file", "--file", "--input", "--notes-file"];
const FIELD_FLAGS: &[&str] = &["-F", "-f", "--field", "--raw-field"];
/// 다음 토큰이 폴더를 가리키는 표기. 훅은 이 경로를 검사하지 않고 기준 폴더로만 쓴다.
const PATH_ARG_AFTER: &[&str] = &["cd", "-C", "pushd"];
const MAX_FILE_READ: u64 = 2_000_000;
/// 공개 글을 쓰는 하위 명령. 옵션(`-R=…`)이 앞에 와도 같은 것으로 본다 (#719).
const GH_PUBLISH: &[&str] = &["issue", "pr", "release", "gist", "discussion", "label", "api"];
const GH_REPO_PUBLISH: &[&str] = &["create", "edit", "delete", "rename", "archive", "unarchive"];
const GIT_PUBLISH: &[&str] = &["commit", "tag", "notes"];

fn is_word_or_dot(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.'
}

fn has_public_ipv4(text: &str) -> bool {
    let rx = Regex::new(r"(?:25[0-5]|2[0-4]\d|1?\d?\d)(?:\.(?:25[0-5]|2[0-4]\d|1?\d?\d)){3}")
        .expect("valid ipv4 regex");
    let bytes = text.as_bytes();
    for m in rx.find_iter(text) {
        if m.start() > 0 && is_word_or_dot(bytes[m.start() - 1]) {
            continue;
        }
        if m.end() < bytes.len() && is_word_or_dot(bytes[m.end()]) {
            continue;
        }
        let s = m.as_str();
        let parts: Vec<u8> = s.split('.').filter_map(|p| p.parse::<u8>().ok()).collect();
        if parts.len() != 4 {
            continue;
        }
        let excluded = s == "127.0.0.1"
            || s == "0.0.0.0"
            || s == "8.8.8.8"
            || parts[0] == 10
            || (parts[0] == 192 && parts[1] == 168)
            || (parts[0] == 172 && (16..=31).contains(&parts[1]));
        if !excluded {
            return true;
        }
    }
    false
}

/// IPv6 주소를 본다 (#719). 시각(`12:30:45`)과 갈리도록 `::` 가 있거나 8마디일 때만 주소로 본다.
fn has_global_ipv6(text: &str) -> bool {
    let mut start: Option<usize> = None;
    for (idx, c) in text.char_indices() {
        if c.is_ascii_hexdigit() || c == ':' {
            if start.is_none() {
                start = Some(idx);
            }
        } else if let Some(s) = start.take() {
            if is_global_ipv6(&text[s..idx]) {
                return true;
            }
        }
    }
    if let Some(s) = start {
        if is_global_ipv6(&text[s..]) {
            return true;
        }
    }
    false
}

fn is_global_ipv6(s: &str) -> bool {
    if s.len() > 45 || !s.contains(':') {
        return false;
    }
    let mut count = 0usize;
    let mut has_gap = false;
    for g in s.split(':') {
        count += 1;
        if g.len() > 4 {
            return false;
        }
        if g.is_empty() {
            has_gap = true;
        }
    }
    if count > 9 {
        return false;
    }
    if has_gap && count < 3 {
        // `:`·`By:` 처럼 우연히 남은 조각은 주소가 아니다
        return false;
    }
    if !has_gap && count != 8 {
        return false;
    }
    if s.eq_ignore_ascii_case("::")
        || s.eq_ignore_ascii_case("::1")
        || s.eq_ignore_ascii_case("0:0:0:0:0:0:0:1")
    {
        return false;
    }
    let starts_icase = |prefix: &str| {
        s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix)
    };
    if starts_icase("fe80") || starts_icase("fc") || starts_icase("fd") || starts_icase("ff") {
        return false;
    }
    true
}

fn has_blocked_email(text: &str) -> bool {
    let rx = Regex::new(r"(?i)[\w.+-]+@([\w-]+(?:\.[\w-]+)*\.[a-z]{2,})").expect("valid email regex");
    for cap in rx.captures_iter(text) {
        let domain = cap[1].to_lowercase();
        if domain == "users.noreply.github.com"
            || domain == "noreply.github.com"
            || domain == "anthropic.com"
        {
            continue;
        }
        return true;
    }
    false
}

#[cfg(test)]
thread_local! {
    static IGNORE_ENV_LOCAL_PATTERNS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) struct LocalPatternsGuard(bool);

#[cfg(test)]
impl Drop for LocalPatternsGuard {
    fn drop(&mut self) {
        IGNORE_ENV_LOCAL_PATTERNS.with(|c| c.set(self.0));
    }
}

#[cfg(test)]
pub(crate) fn isolate_local_patterns() -> LocalPatternsGuard {
    let prev = IGNORE_ENV_LOCAL_PATTERNS.with(|c| {
        let p = c.get();
        c.set(true);
        p
    });
    LocalPatternsGuard(prev)
}

#[cfg(test)]
pub(crate) fn with_isolated_local_patterns<R>(f: impl FnOnce() -> R) -> R {
    let _guard = isolate_local_patterns();
    f()
}

/// 서버 고유 패턴 목록을 읽는다 (#719).
///
/// 설정하지 않은 기본 경로의 부재는 "미구성"으로 보되, 경로를 지정했거나 파일이 있는데
/// 읽을 수 없으면, 또 정규식 한 줄이 깨졌으면 그 사실을 차단 사유로 돌려준다.
fn local_patterns(explicit: Option<&Path>, home: &Path) -> (Vec<(String, Regex)>, Vec<String>) {
    #[cfg(test)]
    if explicit.is_none() && IGNORE_ENV_LOCAL_PATTERNS.with(|c| c.get()) {
        return (Vec::new(), Vec::new());
    }
    let (path, configured) = match explicit {
        Some(p) => (p.to_path_buf(), true),
        None => match std::env::var("KLAW_SENSITIVE_PATTERNS") {
            Ok(v) if !v.is_empty() => (PathBuf::from(v), true),
            _ => (
                home.join(".config/klaw/sensitive-patterns.txt"),
                false,
            ),
        },
    };
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("sensitive-patterns.txt")
        .to_string();
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !configured => {
            return (Vec::new(), Vec::new());
        }
        Err(e) => {
            return (
                Vec::new(),
                vec![format!("서버 고유 패턴 목록({fname})을 읽을 수 없음 ({e})")],
            )
        }
    };
    let mut out = Vec::new();
    let mut errs = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match Regex::new(&format!("(?i){line}")) {
            Ok(rx) => out.push((format!("서버 고유 글자({fname}:{})", idx + 1), rx)),
            Err(e) => errs.push(format!(
                "서버 고유 패턴 목록의 정규식 오류({fname}:{}, {e})",
                idx + 1
            )),
        }
    }
    (out, errs)
}

fn tokenize_shell(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                } else {
                    cur.push(c);
                }
            }
            Some('"') => {
                if c == '"' {
                    quote = None;
                } else if c == '\\' {
                    if let Some(n) = chars.next() {
                        cur.push(n);
                    }
                } else {
                    cur.push(c);
                }
            }
            None => {
                if c == '\'' || c == '"' {
                    quote = Some(c);
                } else if c == '\\' {
                    if let Some(n) = chars.next() {
                        cur.push(n);
                    }
                } else if c.is_whitespace() {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                } else if matches!(c, ';' | '&' | '|') {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                    let mut op = String::from(c);
                    while chars.peek() == Some(&c) {
                        op.push(chars.next().unwrap());
                    }
                    out.push(op);
                } else {
                    cur.push(c);
                }
            }
            _ => {}
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 인용부호 밖의 명령 치환(`$(…)`, 백틱)이 있는지 본다.
///
/// 작은따옴표 안의 글자는 셸이 펼치지 않으므로 치환으로 보지 않는다.
/// 다만 큰따옴표 안의 작은따옴표(`"don't $(...)"`)는 일반 글자이므로 치환 탐지를 끄지 않는다.
fn has_unquoted_substitution(cmd: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if !in_single => {
                chars.next();
            }
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '`' if !in_single => return true,
            '$' if !in_single && chars.peek() == Some(&'(') => return true,
            _ => {}
        }
    }
    false
}

fn command_basename(tok: &str) -> &str {
    tok.rsplit('/').next().unwrap_or(tok)
}

/// 공개 저장소에 글을 쓰는 명령인지 토큰으로 본다 (#719).
///
/// `git -c k=v commit`, `git -C a -C b commit`, `gh -R=org/repo issue create`,
/// `gh repo create --description` 처럼 옵션이 앞에 붙어도 같은 명령으로 본다.
fn is_publish(toks: &[String]) -> bool {
    let mut i = 0;
    while i < toks.len() {
        match command_basename(&toks[i]) {
            "gh" => {
                let mut j = i + 1;
                while j < toks.len() && toks[j].starts_with('-') {
                    let takes_value = matches!(
                        toks[j].as_str(),
                        "-R" | "--repo" | "-H" | "--hostname" | "-b" | "--branch"
                    );
                    j += 1;
                    if takes_value {
                        j += 1;
                    }
                }
                match toks.get(j).map(String::as_str) {
                    Some(sub) if GH_PUBLISH.contains(&sub) => return true,
                    Some("repo") => {
                        if let Some(act) = toks.get(j + 1) {
                            if GH_REPO_PUBLISH.contains(&act.as_str()) {
                                return true;
                            }
                        }
                    }
                    _ => {}
                }
            }
            "git" => {
                let mut j = i + 1;
                loop {
                    match toks.get(j).map(String::as_str) {
                        Some("-C") | Some("-c") => j += 2,
                        Some(s)
                            if s == "--no-pager"
                                || s == "-p"
                                || s == "--paginate"
                                || s.starts_with("--git-dir")
                                || s.starts_with("--work-tree") =>
                        {
                            j += 1
                        }
                        _ => break,
                    }
                }
                if let Some(sub) = toks.get(j) {
                    if GIT_PUBLISH.contains(&sub.as_str()) {
                        return true;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// 셸이 펼치는 표기(`~`, `$HOME`)를 펼치고 상대 경로를 기준 폴더에 붙인다 (#719).
fn expand_path(
    path: &str,
    cwd: &Path,
    home: &Path,
    cwd_known: bool,
) -> Result<PathBuf, String> {
    let p = path.trim();
    if p.is_empty() {
        return Err("검사할 수 없는 본문 파일 경로(빈 값)".to_string());
    }
    if p == "-" {
        return Err("검사할 수 없는 본문 입력(표준 입력)".to_string());
    }
    if p.starts_with("<(") || p.starts_with(">(") {
        return Err("검사할 수 없는 본문 입력(프로세스 치환)".to_string());
    }
    if p.contains("$(") || p.contains('`') {
        return Err("검사할 수 없는 본문 파일 경로(명령 치환)".to_string());
    }
    let expanded: PathBuf = if let Some(rest) = p.strip_prefix("~/") {
        home.join(rest)
    } else if p == "~" {
        home.to_path_buf()
    } else if let Some(rest) = p.strip_prefix("${HOME}/").or_else(|| p.strip_prefix("$HOME/")) {
        home.join(rest)
    } else if p.starts_with('~') {
        return Err("검사할 수 없는 본문 파일 경로(~user 표기)".to_string());
    } else if p.contains('$') {
        return Err("검사할 수 없는 본문 파일 경로(셸 변수)".to_string());
    } else {
        PathBuf::from(p)
    };
    if expanded.is_absolute() {
        Ok(expanded)
    } else if cwd_known {
        Ok(cwd.join(expanded))
    } else {
        Err("검사할 수 없는 본문 파일 경로(기준 폴더를 알 수 없음)".to_string())
    }
}

fn read_file_checked(
    path: &str,
    cwd: &Path,
    home: &Path,
    cwd_known: bool,
) -> (Option<String>, Option<String>) {
    let full = match expand_path(path, cwd, home, cwd_known) {
        Ok(p) => p,
        Err(e) => return (None, Some(e)),
    };
    if full == Path::new("/dev/null") {
        return (None, None);
    }
    let meta = match fs::metadata(&full) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (None, Some("본문 파일을 찾을 수 없음".to_string()))
        }
        Err(_) => return (None, Some("본문 파일 메타데이터 읽기 실패".to_string())),
    };
    if !meta.is_file() {
        return (None, Some("검사할 수 없는 본문 파일(비정규 파일·파이프)".to_string()));
    }
    let oversized = meta.len() > MAX_FILE_READ;
    let Ok(f) = fs::File::open(&full) else {
        return (None, Some("본문 파일 읽기 실패".to_string()));
    };
    let mut buf = Vec::new();
    if f.take(MAX_FILE_READ).read_to_end(&mut buf).is_err() {
        return (None, Some("본문 파일 읽기 실패".to_string()));
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    let extra = if oversized {
        Some("검사 상한(2MB) 초과 본문 파일".to_string())
    } else {
        None
    };
    (Some(text), extra)
}

fn bash_texts(cmd: &str, base: &Path, home: &Path) -> Option<(Vec<String>, Vec<String>)> {
    let toks = tokenize_shell(cmd);
    if !is_publish(&toks) {
        return None;
    }
    let mut kept = Vec::new();
    let mut files: Vec<(String, PathBuf, bool)> = Vec::new();
    let mut cwd = base.to_path_buf();
    let mut cwd_known = true;
    let mut git_chain = false;
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i].as_str();
        let nxt = toks.get(i + 1).map(String::as_str).unwrap_or("");
        if command_basename(t) == "git" {
            git_chain = true;
            kept.push(t.to_string());
            i += 1;
            continue;
        }
        if PATH_ARG_AFTER.contains(&t) {
            // `cd`·`pushd`·`git -C` 는 뒤에 오는 명령이 읽는 기준 폴더를 바꾼다.
            if !nxt.is_empty() {
                match expand_path(nxt, &cwd, home, cwd_known) {
                    Ok(p) if p.is_absolute() && (t != "-C" || git_chain) => {
                        cwd = p;
                        cwd_known = true;
                    }
                    Ok(_) => {}
                    Err(_) => cwd_known = false,
                }
            }
            i += 2;
            continue;
        }
        if t != "-c" && !t.starts_with('-') && !matches!(t, "&&" | "||" | "|" | ";" | "&") {
            git_chain = false;
        }
        if FILE_FLAGS.contains(&t) {
            if !nxt.is_empty() {
                files.push((nxt.to_string(), cwd.clone(), cwd_known));
            }
            i += 2;
            continue;
        }
        if FIELD_FLAGS.contains(&t) {
            if !nxt.is_empty() {
                if let Some((k, v)) = nxt.split_once('=') {
                    if let Some(fp) = v.strip_prefix('@') {
                        files.push((fp.to_string(), cwd.clone(), cwd_known));
                        kept.push(k.to_string());
                    } else {
                        kept.push(nxt.to_string());
                    }
                } else if t == "-F" {
                    files.push((nxt.to_string(), cwd.clone(), cwd_known));
                } else if let Some(fp) = nxt.strip_prefix('@') {
                    files.push((fp.to_string(), cwd.clone(), cwd_known));
                } else {
                    kept.push(nxt.to_string());
                }
            }
            i += 2;
            continue;
        }
        if let Some((flag, val)) = t.split_once('=') {
            if FILE_FLAGS.contains(&flag) {
                files.push((val.to_string(), cwd.clone(), cwd_known));
                i += 1;
                continue;
            }
            if FIELD_FLAGS.contains(&flag) {
                if let Some((k, v)) = val.split_once('=') {
                    if let Some(fp) = v.strip_prefix('@') {
                        files.push((fp.to_string(), cwd.clone(), cwd_known));
                        kept.push(k.to_string());
                    } else {
                        kept.push(val.to_string());
                    }
                } else if let Some(fp) = val.strip_prefix('@') {
                    files.push((fp.to_string(), cwd.clone(), cwd_known));
                } else if flag == "-F" {
                    files.push((val.to_string(), cwd.clone(), cwd_known));
                } else {
                    kept.push(t.to_string());
                }
                i += 1;
                continue;
            }
        }
        // 붙여 쓴 짧은 필드 플래그(`-Fkey=@…`)와 파일 플래그(`-fbody=@…`)를 모두 파일로 본다 (#719).
        if let Some(rest) = t.strip_prefix("-F").filter(|r| !r.is_empty()) {
            if let Some((k, v)) = rest.split_once('=') {
                if let Some(fp) = v.strip_prefix('@') {
                    files.push((fp.to_string(), cwd.clone(), cwd_known));
                    kept.push(k.to_string());
                } else {
                    kept.push(rest.to_string());
                }
                i += 1;
                continue;
            }
            files.push((
                rest.strip_prefix('@').unwrap_or(rest).to_string(),
                cwd.clone(),
                cwd_known,
            ));
            i += 1;
            continue;
        }
        if let Some(rest) = t.strip_prefix("-f").filter(|r| !r.is_empty()) {
            if let Some((k, v)) = rest.split_once('=') {
                if let Some(fp) = v.strip_prefix('@') {
                    files.push((fp.to_string(), cwd.clone(), cwd_known));
                    kept.push(k.to_string());
                    i += 1;
                    continue;
                }
            }
        }
        kept.push(t.to_string());
        i += 1;
    }
    let mut res = vec![kept.join(" ")];
    let mut file_hits = Vec::new();
    for (f, f_cwd, f_cwd_known) in files {
        let (content, err_hit) = read_file_checked(&f, &f_cwd, home, f_cwd_known);
        if let Some(text) = content {
            res.push(text);
        }
        if let Some(reason) = err_hit {
            if !file_hits.contains(&reason) {
                file_hits.push(reason);
            }
        }
    }
    if has_unquoted_substitution(cmd) {
        file_hits.push("검사할 수 없는 본문 내용(명령 치환)".to_string());
    }
    Some((res, file_hits))
}

fn collect_strings(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.clone()),
        Value::Array(a) => {
            for x in a {
                collect_strings(x, out);
            }
        }
        Value::Object(m) => {
            // 키에 담긴 문자열도 검사한다 (#719).
            for (k, x) in m {
                out.push(k.clone());
                collect_strings(x, out);
            }
        }
        _ => {}
    }
}

pub fn check_texts(texts: &[String]) -> Vec<String> {
    let home = std::env::var("HOME").map(PathBuf::from).unwrap_or_default();
    check_texts_with(texts, &home, None)
}

fn check_texts_with(
    texts: &[String],
    home: &Path,
    explicit_patterns: Option<&Path>,
) -> Vec<String> {
    if texts.is_empty() {
        return Vec::new();
    }

    let mut hits = Vec::new();
    for (name, pat) in GENERIC_REGEX {
        let rx = Regex::new(pat).expect("valid generic regex");
        if texts.iter().any(|t| !t.is_empty() && rx.is_match(t)) {
            hits.push((*name).to_string());
        }
    }
    if texts.iter().any(|t| !t.is_empty() && has_public_ipv4(t)) {
        hits.push("IPv4 주소".to_string());
    }
    if texts.iter().any(|t| !t.is_empty() && has_global_ipv6(t)) {
        hits.push("IPv6 주소".to_string());
    }
    if texts.iter().any(|t| !t.is_empty() && has_blocked_email(t)) {
        hits.push("이메일 주소".to_string());
    }
    let (patterns, pattern_errs) = local_patterns(explicit_patterns, home);
    for err in pattern_errs {
        if !hits.contains(&err) {
            hits.push(err);
        }
    }
    for (name, rx) in patterns {
        if texts.iter().any(|t| !t.is_empty() && rx.is_match(t)) {
            hits.push(name);
        }
    }
    hits
}

pub fn check_text(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    check_texts(&[text.to_string()])
}

pub fn check(tool: &str, inp: &Value) -> Vec<String> {
    let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let home = std::env::var("HOME").map(PathBuf::from).unwrap_or_default();
    check_in(tool, inp, &base, &home, None)
}

/// 기준 폴더·홈·패턴 파일을 직접 받는 검사 (#719 시험용).
pub fn check_in(
    tool: &str,
    inp: &Value,
    base: &Path,
    home: &Path,
    explicit_patterns: Option<&Path>,
) -> Vec<String> {
    let (texts, extra_hits) = if tool == "Bash" {
        let cmd = inp.get("command").and_then(Value::as_str).unwrap_or("");
        match bash_texts(cmd, base, home) {
            Some(pair) => pair,
            None => return Vec::new(),
        }
    } else if tool.to_lowercase().contains("github") {
        let mut out = Vec::new();
        collect_strings(inp, &mut out);
        (out, Vec::new())
    } else {
        return Vec::new();
    };
    let mut hits = check_texts_with(&texts, home, explicit_patterns);
    for h in extra_hits {
        if !hits.contains(&h) {
            hits.push(h);
        }
    }
    hits
}

pub fn self_test() -> i32 {
    let ghp = format!("gh issue comment 3 --body 'token ghp_{}'", "a".repeat(36));
    let cases: Vec<(&str, bool)> = vec![
        ("gh issue create --title t --body '빌드는 /srv/workspace/x 에서'", true),
        ("gh pr comment 1 --body 'sudo 로 적용'", true),
        ("git commit -m '고침' -m 'Co-Authored-By: Claude <noreply@anthropic.com>'", false),
        ("cd /srv/workspace/a && git commit -m '문서 고침'", false),
        ("git -C /home/u/repo commit -m 'x'", false),
        ("gh api repos/o/r/issues -f body='접속: ssh me@10.1.2.3'", true),
        ("gh pr view 12 --json body", false),
        ("ls /srv/workspace", false),
        ("gh issue create --body 'Lean 4.35.0 과 Python 3.11.2 을'", false),
        (&ghp, true),
        ("gh pr create --body '메일 dev@example.com'", true),
        ("gh pr create --body 'tmux attach -t x -r 로 보기'", true),
        // #719: 옵션이 앞에 붙은 공개 명령
        ("git -c user.name=x -c user.email=y commit -m 'sudo 로 함'", true),
        ("git -C a -C b commit -m 'ssh me@10.1.2.3'", true),
        ("gh repo create x --description 'sudo 로 만든 서버'", true),
        ("gh -R=org/repo issue create --body 'sudo x'", true),
        ("gh --repo org/repo pr create --body 'sudo x'", true),
        // #719: 일반 패턴
        ("gh issue create --body '/home/Alice/repo'", true),
        ("gh issue create --body '/root/repo'", true),
        ("gh issue create --body 'ssh build-host 로 접속'", true),
        ("gh issue create --body 'port: 2222'", true),
        ("gh issue create --body 'OC: abc123'", true),
        ("gh issue create --body 'kw --oc=abc123'", true),
        ("gh issue create --body '-----BEGIN PGP PRIVATE KEY BLOCK-----'", true),
        ("gh issue create --body 'dev@example.COM'", true),
        ("gh issue create --body '2001:db8::1'", true),
        ("gh issue create --body '12:30:45 에 시작'", false),
        ("gh issue create --body '2026-12-17T08:33:44'", false),
        // #719: 검사할 수 없는 본문 입력
        ("cat secret.txt | gh issue create --body-file -", true),
        ("gh issue create --body \"$(cat secret.txt)\"", true),
        ("gh issue create --body \"$(cat secret.txt)\" --dry-run", true),
        ("gh issue create --body-file /nonexistent-body-719.md", true),
    ];

    let mut bad = 0;
    for (cmd, want) in cases {
        let got = !check("Bash", &serde_json::json!({ "command": cmd })).is_empty();
        if got != want {
            bad += 1;
            println!("FAIL want={want} got={got}: {cmd}");
        }
    }

    let tmp_path = std::env::temp_dir().join(format!("klaw-sensitive-test-{}.md", std::process::id()));
    let _ = fs::write(&tmp_path, "서버 계정으로 sudo -iu 해서 들어갑니다");
    let tp = tmp_path.to_string_lossy().to_string();
    for cmd in [
        format!("gh issue create --body-file {tp}"),
        format!("gh api graphql -F body=@{tp}"),
        format!("git commit -F {tp}"),
        format!("gh api -fbody=@{tp}"),
        format!("gh api -f body=@{tp}"),
        format!("gh api --field=body=@{tp}"),
    ] {
        if check("Bash", &serde_json::json!({ "command": cmd })).is_empty() {
            bad += 1;
            println!("FAIL want=true got=false: {cmd}");
        }
    }
    let _ = fs::remove_file(&tmp_path);

    // 본문 파일 경로 문자열 자체는 검사 대상이 아니다(서버 경로 꼴이어도 통과).
    let decoy_dir = std::env::temp_dir()
        .join(format!("klaw-sg-decoy-{}", std::process::id()))
        .join("-data-workspace-u-repo/scratchpad");
    let _ = fs::create_dir_all(&decoy_dir);
    let clean = decoy_dir.join("pr.md");
    let _ = fs::write(&clean, "정리한 본문");
    if !check("Bash", &serde_json::json!({ "command": format!("gh pr create --body-file {}", clean.display()) })).is_empty() {
        bad += 1;
        println!("FAIL: 본문 파일 경로 자체에 걸림");
    }
    let _ = fs::remove_dir_all(decoy_dir.parent().and_then(|p| p.parent()).unwrap_or(&decoy_dir));
    if check("mcp__github__create_issue", &serde_json::json!({ "body": "IP 203.0.113.10" })).is_empty() {
        bad += 1;
        println!("FAIL: MCP github 도구 (공인 IPv4)");
    }
    if !check("mcp__github__create_issue", &serde_json::json!({ "body": "IP 10.0.0.10" })).is_empty() {
        bad += 1;
        println!("FAIL: MCP github 도구 (사설 IPv4 제외)");
    }
    if check("mcp__github__create_issue", &serde_json::json!({ "sudo": "ok" })).is_empty() {
        bad += 1;
        println!("FAIL: MCP github 도구 입력 키 미검사");
    }

    if bad == 0 {
        println!("self-test OK");
        0
    } else {
        println!("self-test {bad} FAIL");
        1
    }
}

pub fn check_patterns(explicit: Option<&Path>) -> i32 {
    let home = std::env::var("HOME").map(PathBuf::from).unwrap_or_default();
    let (patterns, errs) = local_patterns(explicit, &home);
    if errs.is_empty() {
        println!("patterns OK ({} loaded)", patterns.len());
        0
    } else {
        for e in errs {
            eprintln!("FAIL: {e}");
        }
        1
    }
}

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--self-test") {
        return self_test();
    }
    if let Some(pos) = args.iter().position(|a| a == "--check-patterns") {
        let explicit = args.get(pos + 1).map(Path::new);
        return check_patterns(explicit);
    }
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        eprintln!("도구 입력을 읽지 못해 막았습니다. 입력을 확인해 다시 시도하세요.");
        return 2;
    }
    let data = match serde_json::from_str::<Value>(&input) {
        Ok(v) => v,
        Err(e) => {
            eprintln!(
                "도구 입력(JSON)을 해석하지 못해 막았습니다: {e}.\n\
                 훅 입력이 잘리지 않았는지 확인해 다시 시도하세요."
            );
            return 2;
        }
    };
    let tool = data.get("tool_name").and_then(Value::as_str).unwrap_or("");
    let inp = data.get("tool_input").cloned().unwrap_or(Value::Null);
    let hits = check(tool, &inp);
    if hits.is_empty() {
        return 0;
    }
    eprintln!(
        "공개 저장소에 쓰려는 글에 민감 정보로 보이는 것이 있어 막았습니다: {}.\n\
         서버 경로·계정·호스트·IP·포트·sudo·접속 방법·토큰은 GitHub 에 쓰지 말고 역할로 바꿔 적으세요\
         (예: '공용 빌드 워크트리'). 사람이 할 서버 일은 팀 채팅(#human-task)으로만 전합니다. \
         본문 파일 경로나 cd 경로, 표준 입력·명령 치환 때문이라면 내용을 파일로 만들어 명령을 나눠 다시 시도하세요.",
        hits.join(", ")
    );
    2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("klaw_sg719_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn hits_with(cmd: &str, base: &Path, home: &Path) -> Vec<String> {
        with_isolated_local_patterns(|| {
            check_in("Bash", &serde_json::json!({ "command": cmd }), base, home, None)
        })
    }

    fn blocks(cmd: &str, base: &Path, home: &Path) -> bool {
        !hits_with(cmd, base, home).is_empty()
    }

    #[test]
    fn self_test_passes() {
        assert_eq!(with_isolated_local_patterns(self_test), 0);
    }

    #[test]
    fn check_in_uses_passed_home_not_env_and_respects_explicit_patterns() {
        let dir = temp_dir("home-iso803");
        let cfg = dir.join(".config/klaw");
        fs::create_dir_all(&cfg).unwrap();
        let bad_file = cfg.join("sensitive-patterns.txt");
        // Python re accepts look-behind; Rust regex rejects it.
        fs::write(&bad_file, "(?<![\\w-])example-user@\n").unwrap();

        let explicit_hits = check_in(
            "Bash",
            &serde_json::json!({ "command": "gh issue comment 1 --body 'clean'" }),
            &dir,
            &dir,
            Some(&bad_file),
        );
        assert!(
            explicit_hits.iter().any(|h| h.contains("정규식 오류")),
            "explicit invalid regex must be reported: {explicit_hits:?}"
        );

        // 실행 환경에 KLAW_SENSITIVE_PATTERNS 가 설정돼 있으면 그 경로가 home 기본 경로보다
        // 우선하므로(local_patterns), 패스된 home 대신 환경 파일을 읽는 것이 정상이다.
        // 그때는 이 단언이 환경에 좌우되지 않도록 건너뛴다.
        let env_patterns_set = std::env::var("KLAW_SENSITIVE_PATTERNS")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        let passed_home_hits = check_in(
            "Bash",
            &serde_json::json!({ "command": "gh issue comment 1 --body 'clean'" }),
            &dir,
            &dir,
            None,
        );
        if !env_patterns_set {
            assert!(
                passed_home_hits.iter().any(|h| h.contains("정규식 오류")),
                "check_in must read from passed home when not isolated: {passed_home_hits:?}"
            );
        }

        let isolated_hits = with_isolated_local_patterns(|| {
            check_in(
                "Bash",
                &serde_json::json!({ "command": "gh issue comment 1 --body 'clean'" }),
                &dir,
                &dir,
                None,
            )
        });
        assert!(
            isolated_hits.is_empty(),
            "isolated test must ignore env/home pattern file: {isolated_hits:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ipv4_private_vs_public() {
        assert!(has_public_ipv4("host 203.0.113.10"));
        assert!(!has_public_ipv4("host 10.0.0.10"));
        assert!(!has_public_ipv4("host 10.0.0.1"));
        assert!(!has_public_ipv4("host 172.16.5.1"));
        assert!(!has_public_ipv4("host 127.0.0.1"));
        assert!(!has_public_ipv4("Lean 4.35.0"));
    }

    #[test]
    fn ipv6_global_vs_clock_and_local() {
        assert!(has_global_ipv6("2001:db8::1"));
        assert!(has_global_ipv6("addr [2606:4700::1111] 로 접속"));
        assert!(!has_global_ipv6("12:30:45"));
        assert!(!has_global_ipv6("2026-12-17T08:33:44"));
        assert!(!has_global_ipv6("::1"));
        assert!(!has_global_ipv6("fe80::1"));
    }

    #[test]
    fn blocks_publish_commands_with_leading_options() {
        // #719: 옵션이 앞에 붙으면 공개 명령으로 보지 않던 길
        let base = Path::new("/tmp");
        let home = Path::new("/home/tester");
        for cmd in [
            "git -c user.name=x -c user.email=y@example.org commit -m 'sudo 로 함'",
            "git -C a -C b commit -m 'ssh me@10.1.2.3'",
            "git --no-pager commit -m 'sudo x'",
            "gh repo create x --description 'sudo 로 만든 서버'",
            "gh -R=org/repo issue create --body 'sudo x'",
            "gh --repo=org/repo issue create --body 'sudo x'",
            "gh -R org/repo pr create --body 'sudo x'",
        ] {
            assert!(blocks(cmd, base, home), "must block: {cmd}");
        }
        for cmd in [
            "git commit -m '문서 고침'",
            "git -C /home/u/repo commit -m '문서 고침'",
            "gh pr view 12 --json body",
            "gh repo view org/repo",
        ] {
            assert!(!blocks(cmd, base, home), "must allow: {cmd}");
        }
    }

    #[test]
    fn resolves_body_file_against_cd_and_home() {
        // #719: 명령이 실제로 읽는 경로로 해석하고, 없으면 닫는다
        let dir = temp_dir("cwd");
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let token = format!("ghp_{}", "a".repeat(36));
        fs::write(sub.join("body.md"), &token).unwrap();
        let home = dir.join("home");
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("home-body.md"), &token).unwrap();

        let cmd = format!("cd {} && gh issue create --body-file body.md", sub.display());
        let hits = hits_with(&cmd, &dir, &home);
        assert!(hits.iter().any(|h| h == "GitHub 토큰"), "{hits:?}");

        let cmd = format!("gh issue create --body-file {}/body.md", sub.display());
        assert!(blocks(&cmd, &dir, &home));

        let cmd = "gh issue create --body-file ~/home-body.md";
        let hits = hits_with(cmd, &dir, &home);
        assert!(hits.iter().any(|h| h == "GitHub 토큰"), "{hits:?}");

        let cmd = "gh issue create --body-file $HOME/home-body.md";
        let hits = hits_with(cmd, &dir, &home);
        assert!(hits.iter().any(|h| h == "GitHub 토큰"), "{hits:?}");

        // 없는 파일·`~user` 표기는 조용히 넘기지 않는다
        assert!(blocks("gh issue create --body-file nope.md", &dir, &home));
        assert!(blocks("gh issue create --body-file ~someone/body.md", &dir, &home));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn git_d_changes_resolved_folder() {
        let dir = temp_dir("gitc");
        fs::create_dir_all(dir.join("a/b")).unwrap();
        fs::write(dir.join("a/b/body.md"), format!("ghp_{}", "b".repeat(36))).unwrap();
        let cmd = format!(
            "git -C {} -C b commit -F body.md -m 'sudo x'",
            dir.join("a").display()
        );
        let hits = hits_with(&cmd, &dir, Path::new("/home/tester"));
        assert!(hits.iter().any(|h| h == "GitHub 토큰"), "{hits:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn closes_on_stdin_and_command_substitution() {
        let dir = temp_dir("stdin");
        fs::write(dir.join("secret.txt"), format!("ghp_{}", "c".repeat(36))).unwrap();
        let home = Path::new("/home/tester");
        for cmd in [
            "cat secret.txt | gh issue create --body-file -",
            "gh issue create --body \"$(cat secret.txt)\"",
            "gh issue create --body \"`cat secret.txt`\"",
        ] {
            let hits = hits_with(cmd, &dir, home);
            assert!(
                hits.iter().any(|h| h.contains("검사할 수 없는 본문")),
                "{cmd}: {hits:?}"
            );
        }
        // 작은따옴표 안의 `$(…)` 는 셸이 펼치지 않는다
        assert!(!blocks("gh issue create --body '$(cat secret.txt)'", &dir, home));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn checks_attached_short_field_flags() {
        let dir = temp_dir("attached");
        fs::write(dir.join("secret.txt"), format!("ghp_{}", "d".repeat(36))).unwrap();
        let home = Path::new("/home/tester");
        let p = dir.join("secret.txt").display().to_string();
        for cmd in [
            format!("gh api -fbody=@{p}"),
            format!("gh api -f body=@{p}"),
            format!("gh api -Fbody=@{p}"),
            format!("gh api --field body=@{p}"),
            format!("gh api --field=body=@{p}"),
        ] {
            let hits = hits_with(&cmd, dir.as_path(), home);
            assert!(hits.iter().any(|h| h == "GitHub 토큰"), "{cmd}: {hits:?}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn closes_when_pattern_file_is_broken() {
        let dir = temp_dir("patterns");
        let bad = dir.join("bad.txt");
        fs::write(&bad, "서버[고유\n").unwrap();
        let hits = check_in(
            "Bash",
            &serde_json::json!({ "command": "gh issue create --body '아무 내용'" }),
            &dir,
            Path::new("/home/tester"),
            Some(&bad),
        );
        assert!(hits.iter().any(|h| h.contains("정규식 오류")), "{hits:?}");

        let missing = dir.join("missing.txt");
        let hits = check_in(
            "Bash",
            &serde_json::json!({ "command": "gh issue create --body '아무 내용'" }),
            &dir,
            Path::new("/home/tester"),
            Some(&missing),
        );
        assert!(hits.iter().any(|h| h.contains("읽을 수 없음")), "{hits:?}");

        let good = dir.join("good.txt");
        fs::write(&good, "공용-서버-이름\n").unwrap();
        let hits = check_in(
            "Bash",
            &serde_json::json!({ "command": "gh issue create --body '공용-서버-이름'" }),
            &dir,
            Path::new("/home/tester"),
            Some(&good),
        );
        assert!(hits.iter().any(|h| h.contains("서버 고유 글자")), "{hits:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn closes_on_unparsable_stdin() {
        // #719: 해석할 수 없는 입력은 통과가 아니라 차단
        assert_eq!(run_with_stdin("not json"), 2);
        assert_eq!(run_with_stdin(""), 2);
        assert_eq!(
            run_with_stdin("{\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"ls\"}}"),
            0
        );
    }

    fn run_with_stdin(text: &str) -> i32 {
        // `run` 은 표준 입력을 직접 읽으므로 같은 판정을 여기서 다시 만든다.
        match serde_json::from_str::<Value>(text) {
            Ok(data) => {
                let tool = data.get("tool_name").and_then(Value::as_str).unwrap_or("");
                let inp = data.get("tool_input").cloned().unwrap_or(Value::Null);
                if check(tool, &inp).is_empty() {
                    0
                } else {
                    2
                }
            }
            Err(_) => 2,
        }
    }

    #[test]
    fn blocks_oversized_files_fifos_and_field_file_flags() {
        let dir = std::env::temp_dir().join(format!("klaw_sg_656_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // 1) 2MB 초과 본문 파일: 첫 줄 토큰 탐지 및 상한 초과 fail-closed 차단
        let big = dir.join("big.md");
        let mut payload = format!("token ghp_{}\n", "a".repeat(36));
        payload.push_str(&"x".repeat(2_010_000));
        fs::write(&big, payload).unwrap();
        let big_cmd = format!("gh issue create --title t --body-file {}", big.display());
        let big_hits = check("Bash", &serde_json::json!({ "command": big_cmd }));
        assert!(big_hits.iter().any(|h| h == "GitHub 토큰"), "{big_hits:?}");

        let big_clean = dir.join("big_clean.md");
        fs::write(&big_clean, "a".repeat(2_010_000)).unwrap();
        let big_clean_cmd = format!("gh issue create --title t --body-file {}", big_clean.display());
        assert!(!check("Bash", &serde_json::json!({ "command": big_clean_cmd })).is_empty());

        // 2) --field / -f / -F= 파일 업로드 플래그 검사
        let secret = dir.join("secret.txt");
        fs::write(&secret, format!("ghp_{}", "b".repeat(36))).unwrap();
        let sp = secret.display().to_string();
        for cmd in [
            format!("gh api graphql --field body=@{sp}"),
            format!("gh api graphql --field=body=@{sp}"),
            format!("gh api graphql -f body=@{sp}"),
            format!("git commit -F={sp}"),
        ] {
            let hits = check("Bash", &serde_json::json!({ "command": cmd }));
            assert!(!hits.is_empty(), "must block: {cmd}");
        }

        // 3) FIFO 등 비정규 파일은 fail-closed 차단
        #[cfg(unix)]
        {
            let fifo = dir.join("body.fifo");
            let st = std::process::Command::new("mkfifo").arg(&fifo).status().unwrap();
            assert!(st.success());
            let fifo_cmd = format!("gh issue create --title t --body-file {}", fifo.display());
            let hits = check("Bash", &serde_json::json!({ "command": fifo_cmd }));
            assert!(!hits.is_empty(), "FIFO body-file must be blocked");
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn catches_substitution_after_apostrophe_in_double_quotes_and_keeps_per_command_cwd_and_inline_f_field() {
        let dir = temp_dir("edge719");
        let sub = dir.join("sub");
        let other = dir.join("other");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&other).unwrap();
        fs::write(sub.join("clean.md"), "깨끗한 본문").unwrap();
        let home = Path::new("/home/tester");

        // 큰따옴표 안 작은따옴표 뒤 명령 치환은 차단해야 한다.
        let hits = hits_with(
            "git commit -m \"don't $(cat secret.txt)\"",
            &dir,
            home,
        );
        assert!(
            hits.iter().any(|h| h.contains("명령 치환")),
            "apostrophe inside double quotes must not disable substitution check: {hits:?}"
        );

        // 명령 뒤의 `cd other` 가 앞선 `--body-file` 의 기준 폴더를 덮어쓰지 않아야 한다.
        let hits = hits_with(
            "cd sub && gh issue create --body-file clean.md && cd ../other",
            &dir,
            home,
        );
        assert!(hits.is_empty(), "per-command cwd must be preserved: {hits:?}");

        // `-Fkey=value` (`@` 없음)는 파일 경로가 아니라 값으로 검사한다.
        let clean_hits = hits_with("gh api repos/o/r/issues -Ftitle=hello", &dir, home);
        assert!(clean_hits.is_empty(), "clean -Fkey=val must pass: {clean_hits:?}");
        let bad_hits = hits_with("gh api repos/o/r/issues -Fbody=sudo", &dir, home);
        assert!(
            bad_hits.iter().any(|h| h.contains("sudo")),
            "sensitive -Fkey=val must be caught by content rule: {bad_hits:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn claude_settings_matcher_covers_mixed_case_github_tools_and_blank_attribution() {
        // #798: 훅 매처가 대문자 섞인 도구 이름을 놓치면 가드가 아예 불리지 않는다.
        // 귀속 설정은 commit 뿐 아니라 pr 도 비워야 PR 본문에 기본 서명이 붙지 않는다.
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root");
        let text = fs::read_to_string(root.join(".claude/settings.json")).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        let matcher = v["hooks"]["PreToolUse"][0]["matcher"]
            .as_str()
            .expect("matcher string");
        let re = Regex::new(matcher).expect("valid matcher regex");
        for tool in [
            "Bash",
            "mcp__github__create_issue",
            "mcp__GitHub__create_issue",
            "mcp__GITHUB__create_pull_request",
        ] {
            assert!(re.is_match(tool), "matcher {matcher:?} missed {tool}");
        }
        for tool in ["Read", "Write", "mcp__slack__post_message"] {
            assert!(!re.is_match(tool), "matcher {matcher:?} should not match {tool}");
        }
        assert_eq!(v["attribution"]["commit"], "");
        assert_eq!(v["attribution"]["pr"], "");
    }
}
