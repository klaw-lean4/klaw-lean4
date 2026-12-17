//! PreToolUse 민감 정보 훅 (`.claude/hooks/sensitive_guard.py` 포팅).

use regex::Regex;
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::path::PathBuf;

const GENERIC_REGEX: &[(&str, &str)] = &[
    ("서버 절대 경로", r"/data/workspace\b|/home/[a-z_][\w-]*|/Users/[\w.-]+|/Volumes/[\w.-]+"),
    ("sudo·sudoers", r"\bsudo\b|\bsudoers\b|NOPASSWD"),
    ("접속 방법(ssh·tmux attach)", r"\bssh\s+(-\w+\s+\S+\s+)*[\w.-]+@[\w.-]+|\bssh\s+-p\s*\d+|\btmux\s+(attach|a)\b|\bPort\s+\d{2,5}\b"),
    ("GitHub 토큰", r"\bgh[pousr]_[A-Za-z0-9]{20,}|\bgithub_pat_[A-Za-z0-9_]{20,}"),
    ("API 키", r"\bsk-(ant-)?[A-Za-z0-9_-]{20,}|\bAKIA[0-9A-Z]{16}\b|\bxox[abprs]-[A-Za-z0-9-]{10,}"),
    ("Discord 토큰·웹훅", r"discord(app)?\.com/api/webhooks/|\b[MN][A-Za-z\d_-]{23,25}\.[A-Za-z\d_-]{6}\.[A-Za-z\d_-]{27,}"),
    ("개인 키", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
    ("법령 API 인증키", r"[?&]OC=[A-Za-z0-9]{3,}"),
];

const FILE_FLAGS: &[&str] = &["--body-file", "--file", "--input", "--notes-file"];
const FIELD_FLAGS: &[&str] = &["-F", "-f", "--field", "--raw-field"];
const PATH_ARG_AFTER: &[&str] = &["cd", "-C", "pushd"];
const MAX_FILE_READ: u64 = 2_000_000;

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

fn has_blocked_email(text: &str) -> bool {
    let rx = Regex::new(r"[\w.+-]+@([\w-]+(?:\.[\w-]+)*\.[a-z]{2,})").expect("valid email regex");
    for cap in rx.captures_iter(text) {
        let domain = &cap[1];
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

fn local_patterns() -> Vec<(String, Regex)> {
    let path = match std::env::var("KLAW_SENSITIVE_PATTERNS") {
        Ok(v) if !v.is_empty() => PathBuf::from(v),
        _ => {
            let home = std::env::var("HOME").unwrap_or_default();
            PathBuf::from(home).join(".config/klaw/sensitive-patterns.txt")
        }
    };
    let Ok(text) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("sensitive-patterns.txt");
    let mut out = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Ok(rx) = Regex::new(&format!("(?i){line}")) {
            out.push((format!("서버 고유 글자({fname}:{})", idx + 1), rx));
        }
    }
    out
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

fn read_file_checked(path: &str) -> (Option<String>, Option<&'static str>) {
    if path.is_empty() || path == "-" {
        return (None, None);
    }
    if path.starts_with("<(") {
        return (None, Some("검사할 수 없는 본문 입력(프로세스 치환)"));
    }
    let expanded = if let Some(rest) = path.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_default();
        PathBuf::from(home).join(rest)
    } else {
        PathBuf::from(path)
    };
    if expanded == std::path::Path::new("/dev/null") {
        return (None, None);
    }
    let meta = match fs::metadata(&expanded) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (None, None),
        Err(_) => return (None, Some("본문 파일 메타데이터 읽기 실패")),
    };
    if !meta.is_file() {
        return (None, Some("검사할 수 없는 본문 파일(비정규 파일·파이프)"));
    }
    let oversized = meta.len() > MAX_FILE_READ;
    let Ok(f) = fs::File::open(&expanded) else {
        return (None, Some("본문 파일 읽기 실패"));
    };
    let mut buf = Vec::new();
    if f.take(MAX_FILE_READ).read_to_end(&mut buf).is_err() {
        return (None, Some("본문 파일 읽기 실패"));
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    let extra = if oversized {
        Some("검사 상한(2MB) 초과 본문 파일")
    } else {
        None
    };
    (Some(text), extra)
}

fn bash_texts(cmd: &str) -> Option<(Vec<String>, Vec<String>)> {
    let publish = Regex::new(
        r"\bgh\s+(?:-R\s+\S+\s+|--repo\s+\S+\s+)?(?:issue|pr|release|gist|discussion|label|repo\s+edit|api)\b|\bgit\s+(?:-C\s+\S+\s+)?(?:commit|tag|notes)\b",
    )
    .expect("valid publish regex");
    if !publish.is_match(cmd) {
        return None;
    }
    let toks = tokenize_shell(cmd);
    let mut kept = Vec::new();
    let mut files = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i].as_str();
        let nxt = toks.get(i + 1).map(String::as_str).unwrap_or("");
        if PATH_ARG_AFTER.contains(&t) {
            kept.push(t.to_string());
            i += 2;
            continue;
        }
        if FILE_FLAGS.contains(&t) {
            if !nxt.is_empty() {
                files.push(nxt.to_string());
            }
            i += 2;
            continue;
        }
        if FIELD_FLAGS.contains(&t) {
            if !nxt.is_empty() {
                if let Some((k, v)) = nxt.split_once('=') {
                    if let Some(fp) = v.strip_prefix('@') {
                        files.push(fp.to_string());
                        kept.push(k.to_string());
                    } else {
                        kept.push(nxt.to_string());
                    }
                } else if t == "-F" {
                    files.push(nxt.to_string());
                } else if let Some(fp) = nxt.strip_prefix('@') {
                    files.push(fp.to_string());
                } else {
                    kept.push(nxt.to_string());
                }
            }
            i += 2;
            continue;
        }
        if let Some((flag, val)) = t.split_once('=') {
            if FILE_FLAGS.contains(&flag) {
                files.push(val.to_string());
                i += 1;
                continue;
            }
            if FIELD_FLAGS.contains(&flag) {
                if let Some((k, v)) = val.split_once('=') {
                    if let Some(fp) = v.strip_prefix('@') {
                        files.push(fp.to_string());
                        kept.push(k.to_string());
                    } else {
                        kept.push(val.to_string());
                    }
                } else if let Some(fp) = val.strip_prefix('@') {
                    files.push(fp.to_string());
                } else if flag == "-F" {
                    files.push(val.to_string());
                } else {
                    kept.push(t.to_string());
                }
                i += 1;
                continue;
            }
        }
        if let Some(rest) = t.strip_prefix("-F") {
            if !rest.is_empty() {
                files.push(rest.strip_prefix('@').unwrap_or(rest).to_string());
                i += 1;
                continue;
            }
        }
        kept.push(t.to_string());
        i += 1;
    }
    let mut res = vec![kept.join(" ")];
    let mut file_hits = Vec::new();
    for f in files {
        let (content, err_hit) = read_file_checked(&f);
        if let Some(text) = content {
            res.push(text);
        }
        if let Some(reason) = err_hit {
            if !file_hits.iter().any(|h: &String| h == reason) {
                file_hits.push(reason.to_string());
            }
        }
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
            for x in m.values() {
                collect_strings(x, out);
            }
        }
        _ => {}
    }
}

pub fn check_texts(texts: &[String]) -> Vec<String> {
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
    if texts.iter().any(|t| !t.is_empty() && has_blocked_email(t)) {
        hits.push("이메일 주소".to_string());
    }
    for (name, rx) in local_patterns() {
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
    let (texts, extra_hits) = if tool == "Bash" {
        let cmd = inp.get("command").and_then(Value::as_str).unwrap_or("");
        match bash_texts(cmd) {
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
    let mut hits = check_texts(&texts);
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
        ("gh issue create --title t --body '빌드는 /data/workspace/x 에서'", true),
        ("gh pr comment 1 --body 'sudo 로 적용'", true),
        ("git commit -m '고침' -m 'Co-Authored-By: Claude <noreply@anthropic.com>'", false),
        ("cd /data/workspace/a && git commit -m '문서 고침'", false),
        ("git -C /home/u/repo commit -m 'x'", false),
        ("gh api repos/o/r/issues -f body='접속: ssh me@10.1.2.3'", true),
        ("gh pr view 12 --json body", false),
        ("ls /data/workspace", false),
        ("gh issue create --body 'Lean 4.35.0 과 Python 3.11.2 을'", false),
        (&ghp, true),
        ("gh pr create --body '메일 dev@example.com'", true),
        ("gh pr create --body 'tmux attach -t x -r 로 보기'", true),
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
    ] {
        if check("Bash", &serde_json::json!({ "command": cmd })).is_empty() {
            bad += 1;
            println!("FAIL want=true got=false: {cmd}");
        }
    }
    let _ = fs::remove_file(&tmp_path);

    let clean = "/tmp/claude-x/-data-workspace-u-repo/scratchpad/pr.md";
    if !check("Bash", &serde_json::json!({ "command": format!("gh pr create --body-file {clean}") })).is_empty() {
        bad += 1;
        println!("FAIL: 본문 파일 경로 자체에 걸림");
    }
    if check("mcp__github__create_issue", &serde_json::json!({ "body": "IP 203.0.113.10" })).is_empty() {
        bad += 1;
        println!("FAIL: MCP github 도구 (공인 IPv4)");
    }
    if !check("mcp__github__create_issue", &serde_json::json!({ "body": "IP 192.168.0.10" })).is_empty() {
        bad += 1;
        println!("FAIL: MCP github 도구 (사설 IPv4 제외)");
    }

    if bad == 0 {
        println!("self-test OK");
        0
    } else {
        println!("self-test {bad} FAIL");
        1
    }
}

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--self-test") {
        return self_test();
    }
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return 0;
    }
    let Ok(data) = serde_json::from_str::<Value>(&input) else {
        return 0;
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
         본문 파일 경로나 cd 경로 때문이라면 명령을 나눠 다시 시도하세요.",
        hits.join(", ")
    );
    2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_test_passes() {
        assert_eq!(self_test(), 0);
    }

    #[test]
    fn ipv4_private_vs_public() {
        assert!(has_public_ipv4("host 203.0.113.10"));
        assert!(!has_public_ipv4("host 192.168.0.10"));
        assert!(!has_public_ipv4("host 10.0.0.1"));
        assert!(!has_public_ipv4("host 172.16.5.1"));
        assert!(!has_public_ipv4("host 127.0.0.1"));
        assert!(!has_public_ipv4("Lean 4.35.0"));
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
}
