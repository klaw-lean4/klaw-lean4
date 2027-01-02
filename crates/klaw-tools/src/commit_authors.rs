//! PR 커밋의 Author 이메일과 Co-authored-by 트레일러 검사 (`scripts/check_commit_authors.py` 포팅).
//!
//! #719: 꺾쇠 안팎의 이메일을 모두 뽑고, 이메일 형식과 표기 변형을 보고,
//! 커밋 본문의 제어 문자에 레코드 구분이 흔들리지 않게 커밋 오브젝트를 직접 읽으며,
//! 빈 범위를 통과가 아니라 오류로 드러낸다.

use regex::Regex;
use std::io::Write;
use std::sync::LazyLock;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub commit: String,
    pub subject: String,
    pub field: &'static str,
    pub email: String,
    pub reason: &'static str,
}

const BLOCKED_RULES: &[(&str, &str)] = &[
    (
        "외부 계정 github.com/noreply 에 귀속되는 잘못된 noreply 주소",
        r"^noreply@users\.noreply\.github\.com$",
    ),
    (
        "GitHub 시스템 공용 주소는 Author/Co-authored-by 로 쓸 수 없음",
        r"^noreply@github\.com$",
    ),
    (
        "공용 Anthropic/Claude 이메일 (여러 기여자가 claude 한 계정으로 묶임)",
        r"^[^@\s]+@(?:[a-z0-9-]+\.)*anthropic\.com$",
    ),
    (
        "공용 Copilot 이메일 (여러 기여자가 Copilot 한 계정으로 묶임)",
        r"^(?:(?:\d+\+)?copilot(?:\+[a-z0-9._-]+)?@users\.noreply\.github\.com|copilot@github\.com)$",
    ),
    (
        "공용 Cursor 에이전트 이메일",
        r"^(?:cursoragent|noreply)@(?:[a-z0-9-]+\.)*cursor\.com$",
    ),
    (
        "공용 OpenAI/Codex 에이전트 이메일",
        r"^(?:noreply|codex|chatgpt)@(?:[a-z0-9-]+\.)*openai\.com$",
    ),
    (
        "공용 Gemini/Google 에이전트 이메일",
        r"^(?:noreply|gemini)@(?:[a-z0-9-]+\.)*google\.com$",
    ),
    (
        "에이전트 공용 계정으로 묶이는 users.noreply 주소",
        r"^(?:claude|copilot|cursoragent|codex|gemini|chatgpt)@users\.noreply\.github\.com$",
    ),
];

/// 검사하는 트레일러. 인용한 사람을 한 계정으로 묶는 공용 주소를 같은 규칙으로 막는다 (#719).
const TRAILERS: &[(&str, &str)] = &[
    ("co-authored-by", "Co-authored-by"),
    ("signed-off-by", "Signed-off-by"),
    ("acked-by", "Acked-by"),
    ("tested-by", "Tested-by"),
    ("reviewed-by", "Reviewed-by"),
    ("reported-by", "Reported-by"),
    ("suggested-by", "Suggested-by"),
    ("helped-by", "Helped-by"),
    ("assisted-by", "Assisted-by"),
    ("authored-by", "Authored-by"),
    ("generated-by", "Generated-by"),
];

/// 이메일 표기를 정규화한다. 꺾쇠·따옴표·끝점 같은 꾸밈만 걷어낸다.
fn normalize_email(email: &str) -> String {
    let mut s = email.trim();
    s = s.trim_matches(|c| matches!(c, '<' | '>' | '"' | '\'' | '(' | ')'));
    let trimmed = s.trim_end_matches(|c| matches!(c, '.' | ',' | ';' | ':'));
    trimmed.trim().to_lowercase()
}

/// 이메일 형식 정규식. 커밋마다 다시 컴파일하지 않고 한 번만 만든다 (#910).
static EMAIL_FORM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[a-z0-9._%+\-\[\]]+@[a-z0-9.\-]+\.[a-z]{2,}$").expect("valid email form regex")
});
static BLOCKED_RXS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    BLOCKED_RULES
        .iter()
        .map(|(reason, pat)| (*reason, Regex::new(pat).expect("valid blocked email regex")))
        .collect()
});
static TRAILER_EMAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\s<>@,;()]+@[^\s<>@,;()]+").expect("valid trailer email regex"));
static HEADER_EMAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<([^>]*)>").expect("valid header email regex"));

/// 이메일 형식인지 본다 (#719). `not-an-email`·`@anthropic.com` 같은 값은 형식 오류다.
fn is_email_form(norm: &str) -> bool {
    EMAIL_FORM.is_match(norm)
}

pub fn check_email(email: &str) -> Option<&'static str> {
    let norm = normalize_email(email);
    if norm.is_empty() {
        return Some("이메일이 비어 있음");
    }
    if !is_email_form(&norm) {
        return Some("이메일 형식이 아님");
    }
    for (reason, rx) in BLOCKED_RXS.iter() {
        if rx.is_match(&norm) {
            return Some(*reason);
        }
    }
    None
}

pub fn check_committer_email(email: &str) -> Option<&'static str> {
    let norm = normalize_email(email);
    // GitHub 웹 머지·스쿼시 커밋의 기본 Committer 주소만 예외 허용
    if norm == "noreply@github.com" {
        return None;
    }
    check_email(email)
}

/// 본문의 트레일러에서 이메일을 모두 뽑는다 (#719).
///
/// 꺾쇠 안에 쉼표로 여러 개를 적거나 꺾쇠 밖에 덧붙여도 하나도 빠뜨리지 않는다.
/// 트레일러에 이메일이 아예 없으면 그 줄 전체를 값으로 돌려 형식 검사에 걸리게 한다.
fn extract_trailers(body: &str) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let email_re = &*TRAILER_EMAIL;
    for raw in body.lines() {
        let line = raw.trim_end_matches('\r').trim_start();
        for (key, field) in TRAILERS {
            if line.len() <= key.len()
                || !line.is_char_boundary(key.len())
                || !line[..key.len()].eq_ignore_ascii_case(key)
            {
                continue;
            }
            let Some(rest) = line[key.len()..].strip_prefix(':') else {
                continue;
            };
            let mut found = false;
            for m in email_re.find_iter(rest) {
                out.push((*field, m.as_str().to_string()));
                found = true;
            }
            if !found {
                let value = rest.trim();
                if !value.is_empty() {
                    out.push((*field, value.to_string()));
                }
            }
        }
    }
    out
}

pub fn check_commit_with_committer(
    commit: &str,
    author_email: &str,
    committer_email: &str,
    subject: &str,
    body: &str,
) -> Vec<Violation> {
    let mut out = Vec::new();
    if let Some(reason) = check_email(author_email) {
        out.push(Violation {
            commit: commit.to_string(),
            subject: subject.to_string(),
            field: "Author",
            email: author_email.to_string(),
            reason,
        });
    }
    if let Some(reason) = check_committer_email(committer_email) {
        out.push(Violation {
            commit: commit.to_string(),
            subject: subject.to_string(),
            field: "Committer",
            email: committer_email.to_string(),
            reason,
        });
    }
    for (field, email) in extract_trailers(body) {
        if let Some(reason) = check_email(&email) {
            out.push(Violation {
                commit: commit.to_string(),
                subject: subject.to_string(),
                field,
                email,
                reason,
            });
        }
    }
    out
}

// 테스트 전용 헬퍼(비테스트 호출자 없음): 비테스트 빌드 dead_code 경고 제거를 위해 cfg(test)로 한정한다 (#1272).
#[cfg(test)]
pub fn check_commit(commit: &str, author_email: &str, subject: &str, body: &str) -> Vec<Violation> {
    check_commit_with_committer(commit, author_email, "noreply@github.com", subject, body)
}

fn git_output(args: &[&str], cwd: Option<&str>) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new("git");
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("git {} 실행 실패: {e}", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "git {} 실패 ({}): {}",
            args.join(" "),
            output.status,
            stderr.trim()
        ));
    }
    Ok(output.stdout)
}

/// 범위 안 커밋의 오브젝트를 직접 읽는다 (#719).
///
/// `git log --format` 출력은 본문에 든 제어 문자(U+001E 등)에서 레코드가 갈라져
/// 뒤따르는 트레일러가 조각으로 버려진다. 커밋 오브젝트는 크기로 잘라 읽으므로
/// 본문에 무엇이 들어 있어도 커밋 단위가 유지된다.
fn iter_git_commits(
    rev_range: &str,
    cwd: Option<&str>,
) -> Result<Vec<(String, String, String, String, String)>, String> {
    let revs = git_output(&["rev-list", rev_range], cwd)?;
    let shas: Vec<String> = String::from_utf8_lossy(&revs)
        .lines()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if shas.is_empty() {
        return Ok(Vec::new());
    }

    let mut cmd = Command::new("git");
    cmd.args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("git cat-file 실행 실패: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("git cat-file 입력을 열 수 없음")?;
    let input = format!("{}\n", shas.join("\n"));
    // 자식이 출력을 내보내는 동안 stdin 쓰기가 막히지 않게 따로 쓴다.
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    let output = child
        .wait_with_output()
        .map_err(|e| format!("git cat-file 실패: {e}"))?;
    let _ = writer.join();
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "git cat-file 실패 ({}): {}",
            output.status,
            stderr.trim()
        ));
    }

    let buf = output.stdout;
    let mut commits = Vec::new();
    let mut pos = 0usize;
    while pos < buf.len() {
        let Some(nl) = buf[pos..].iter().position(|&b| b == b'\n') else {
            break;
        };
        let header = String::from_utf8_lossy(&buf[pos..pos + nl]).into_owned();
        pos += nl + 1;
        let mut parts = header.split(' ');
        let sha = parts.next().unwrap_or("").to_string();
        let kind = parts.next().unwrap_or("");
        let size: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        if kind != "commit" || size == 0 {
            // `missing`·다른 종류는 건너뛴다(크기만큼 밀어낸다).
            if size > 0 && pos + size <= buf.len() {
                pos += size + 1;
            }
            continue;
        }
        let end = (pos + size).min(buf.len());
        let content = String::from_utf8_lossy(&buf[pos..end]).into_owned();
        pos = end + 1;
        let (author, committer, message) = split_commit_object(&content);
        let subject = message.lines().next().unwrap_or("").trim().to_string();
        commits.push((sha, author, committer, subject, message));
    }
    Ok(commits)
}

fn email_of_header(line: &str) -> String {
    HEADER_EMAIL.captures_iter(line)
        .last()
        .map(|c| c[1].to_string())
        .unwrap_or_default()
}

/// 커밋 오브젝트를 머리말과 본문으로 가른다.
fn split_commit_object(content: &str) -> (String, String, String) {
    let (headers, message) = match content.find("\n\n") {
        Some(idx) => (&content[..idx], &content[idx + 2..]),
        None => (content, ""),
    };
    let mut author = String::new();
    let mut committer = String::new();
    for line in headers.lines() {
        if let Some(rest) = line.strip_prefix("author ") {
            author = email_of_header(rest);
        } else if let Some(rest) = line.strip_prefix("committer ") {
            committer = email_of_header(rest);
        }
    }
    (author, committer, message.to_string())
}

pub fn run(args: &[String]) -> i32 {
    let mut rev_range: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--range" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("--range 값이 필요합니다");
                    return 2;
                }
                rev_range = Some(args[i].clone());
            }
            "--cwd" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("--cwd 값이 필요합니다");
                    return 2;
                }
                cwd = Some(args[i].clone());
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }
    let Some(range) = rev_range else {
        eprintln!("--range 인자가 필요합니다 (예: base..head)");
        return 2;
    };

    let commits = match iter_git_commits(&range, cwd.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    if commits.is_empty() {
        // 범위가 비었거나 지정이 틀렸다. 0건 통과는 범위 오류를 숨긴다 (#719).
        eprintln!(
            "commit-authors FAIL: 범위에 커밋이 없습니다 ({range}). base..head 지정을 확인하세요."
        );
        return 1;
    }
    let count = commits.len();
    let mut violations = Vec::new();
    for (sha, ae, ce, subj, body) in &commits {
        violations.extend(check_commit_with_committer(sha, ae, ce, subj, body));
    }
    if violations.is_empty() {
        println!("commit-authors OK ({count} commit(s) checked)");
        return 0;
    }
    eprintln!(
        "commit-authors FAIL: {} violation(s) in {count} commit(s):",
        violations.len()
    );
    for v in &violations {
        let short = &v.commit[..v.commit.len().min(10)];
        eprintln!("  - {short} [{}] <{}>: {} ({})", v.field, v.email, v.reason, v.subject);
    }
    eprintln!(
        "\n해결 방법:\n  \
         1. ~/.gitconfig 의 user.email 을 본인 GitHub noreply 주소(<숫자ID>+<아이디>@users.noreply.github.com)로 설정하세요.\n  \
         2. 커밋 메시지의 Co-authored-by·Signed-off-by 등 트레일러에서 공용 에이전트 이메일을 빼세요.\n  \
         3. 작업 브랜치 커밋을 고쳐 다시 올리세요(AGENTS.md '커밋 작성자' 참고)."
    );
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_shared_agent_emails() {
        assert!(check_email("noreply@anthropic.com").is_some());
        assert!(check_email("noreply@users.noreply.github.com").is_some());
        assert!(check_email("223556219+Copilot@users.noreply.github.com").is_some());
        assert!(check_email("copilot@github.com").is_some());
        assert!(check_email("cursoragent@cursor.com").is_some());
        assert!(check_email("codex@openai.com").is_some());
        assert!(check_email("gemini@google.com").is_some());
        assert!(check_email("").is_some());
    }

    #[test]
    fn blocks_email_variants_and_malformed_values() {
        // #719: 형식이 깨진 값과 표기 변형
        for email in [
            "not-an-email",
            "@anthropic.com",
            "noreply@anthropic.com.",
            "noreply@sub.anthropic.com",
            "copilot+tag@users.noreply.github.com",
            "claude@users.noreply.github.com",
        ] {
            assert!(check_email(email).is_some(), "must block: {email}");
        }
        assert_eq!(check_email("123456+fnhid@users.noreply.github.com"), None);
        assert_eq!(check_email("dev@example.COM"), None);
        assert_eq!(check_email("a@b.example.org"), None);
        // GitHub 봇 계정의 `[bot]` 표기는 형식 오류가 아니다(기존 통과를 유지한다).
        assert_eq!(
            check_email("176961590+gemini-code-assist[bot]@users.noreply.github.com"),
            None
        );
    }

    #[test]
    fn extracts_every_email_in_trailers() {
        // #719: 꺾쇠 안 복수 이메일·꺾쇠 밖 이메일
        let body = "feat: test\n\n\
             Co-authored-by: A <a@example.com, codex@openai.com>\n\
             Co-authored-by: B <b@example.com> codex@openai.com\n";
        let found: Vec<String> = extract_trailers(body).into_iter().map(|(_, e)| e).collect();
        assert_eq!(
            found,
            vec![
                "a@example.com",
                "codex@openai.com",
                "b@example.com",
                "codex@openai.com"
            ]
        );

        let v = check_commit("abcdef123456", "12345+user@users.noreply.github.com", "feat: test", body);
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(v.iter().all(|x| x.email.contains("codex@openai.com")), "{v:?}");

        // 꺾쇠 안 공백 및 꺾쇠 없는 이메일 표기도 차단해야 한다 (#656).
        let spaced = "feat: test\n\nCo-authored-by: Claude < noreply@anthropic.com >\nCo-authored-by: Bot codex@openai.com\n";
        let v2 = check_commit("abcdef123456", "12345+user@users.noreply.github.com", "feat: test", spaced);
        assert_eq!(v2.len(), 2, "{v2:?}");
        assert_eq!(v2[0].email, "noreply@anthropic.com");
        assert_eq!(v2[1].email, "codex@openai.com");
    }

    #[test]
    fn checks_other_trailers_too() {
        let body = "fix: x\n\nSigned-off-by: Bot <noreply@anthropic.com>\n";
        let v = check_commit("abcdef123456", "12345+user@users.noreply.github.com", "fix: x", body);
        assert_eq!(v.len(), 1, "{v:?}");
        assert_eq!(v[0].field, "Signed-off-by");
    }

    #[test]
    fn commit_objects_survive_control_characters() {
        // #719: 본문의 U+001E 가 git log 레코드를 갈라 트레일러를 삼키던 길
        let dir = std::env::temp_dir().join(format!("klaw_ca_cr_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str], envs: &[(&str, &str)]| {
            let mut cmd = Command::new("git");
            cmd.args(args).current_dir(&dir);
            for (k, v) in envs {
                cmd.env(k, v);
            }
            let st = cmd.status().unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        git(&["init", "-q"], &[]);
        let msg = dir.join("msg.txt");
        std::fs::write(
            &msg,
            "4: \u{1e} 뒤 트레일러\n\nCo-authored-by: Claude <noreply@anthropic.com>\n",
        )
        .unwrap();
        std::fs::write(dir.join("a.txt"), "1\n").unwrap();
        git(&["add", "."], &[]);
        git(
            &["commit", "-q", "-F", msg.to_str().unwrap(), "--cleanup=verbatim"],
            &[
                ("GIT_AUTHOR_NAME", "User"),
                ("GIT_AUTHOR_EMAIL", "12345+user@users.noreply.github.com"),
                ("GIT_COMMITTER_NAME", "User"),
                ("GIT_COMMITTER_EMAIL", "12345+user@users.noreply.github.com"),
            ],
        );

        let cwd = dir.to_string_lossy().into_owned();
        let commits = iter_git_commits("HEAD", Some(&cwd)).unwrap();
        assert_eq!(commits.len(), 1, "{commits:?}");
        assert!(
            commits[0].4.contains("Co-authored-by"),
            "본문이 잘렸다: {:?}",
            commits[0].4
        );
        assert_eq!(run(&["--range".into(), "HEAD".into(), "--cwd".into(), cwd.clone()]), 1);

        // 빈 범위는 통과가 아니라 오류다.
        assert_eq!(run(&["--range".into(), "HEAD..HEAD".into(), "--cwd".into(), cwd]), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checks_committer_email_while_allowing_github_web_merge_committer() {
        let dir = std::env::temp_dir().join(format!("klaw_commit_authors_ce_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str], envs: &[(&str, &str)]| {
            let mut cmd = Command::new("git");
            cmd.args(args).current_dir(&dir);
            for (k, v) in envs {
                cmd.env(k, v);
            }
            let st = cmd.status().unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        git(&["init", "-q"], &[]);
        std::fs::write(dir.join("a.txt"), "1\n").unwrap();
        git(&["add", "."], &[]);
        git(
            &["commit", "-qm", "web merge style"],
            &[
                ("GIT_AUTHOR_NAME", "User"),
                ("GIT_AUTHOR_EMAIL", "12345+user@users.noreply.github.com"),
                ("GIT_COMMITTER_NAME", "GitHub"),
                ("GIT_COMMITTER_EMAIL", "noreply@github.com"),
            ],
        );
        let cwd = dir.to_string_lossy().into_owned();
        assert_eq!(run(&["--range".into(), "HEAD".into(), "--cwd".into(), cwd.clone()]), 0);

        std::fs::write(dir.join("a.txt"), "2\n").unwrap();
        git(
            &["commit", "-aqm", "bad committer"],
            &[
                ("GIT_AUTHOR_NAME", "User"),
                ("GIT_AUTHOR_EMAIL", "12345+user@users.noreply.github.com"),
                ("GIT_COMMITTER_NAME", "Agent"),
                ("GIT_COMMITTER_EMAIL", "noreply@anthropic.com"),
            ],
        );
        assert_eq!(run(&["--range".into(), "HEAD~1..HEAD".into(), "--cwd".into(), cwd]), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
