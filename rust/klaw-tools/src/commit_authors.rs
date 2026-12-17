//! PR 커밋의 Author 이메일과 Co-authored-by 트레일러 검사 (`scripts/check_commit_authors.py` 포팅).

use regex::Regex;
use std::process::Command;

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
        r"^[^@\s]+@anthropic\.com$",
    ),
    (
        "공용 Copilot 이메일 (여러 기여자가 Copilot 한 계정으로 묶임)",
        r"^(?:(?:\d+\+)?copilot@users\.noreply\.github\.com|copilot@github\.com)$",
    ),
    (
        "공용 Cursor 에이전트 이메일",
        r"^(?:cursoragent|noreply)@cursor\.com$",
    ),
    (
        "공용 OpenAI/Codex 에이전트 이메일",
        r"^(?:noreply|codex|chatgpt)@openai\.com$",
    ),
    (
        "공용 Gemini/Google 에이전트 이메일",
        r"^(?:noreply|gemini)@google\.com$",
    ),
];

pub fn check_email(email: &str) -> Option<&'static str> {
    let norm = email.trim().to_lowercase();
    if norm.is_empty() {
        return Some("이메일이 비어 있음");
    }
    for (reason, pat) in BLOCKED_RULES {
        let rx = Regex::new(pat).expect("valid blocked email regex");
        if rx.is_match(&norm) {
            return Some(*reason);
        }
    }
    None
}

pub fn check_committer_email(email: &str) -> Option<&'static str> {
    let norm = email.trim().to_lowercase();
    // GitHub 웹 머지·스쿼시 커밋의 기본 Committer 주소만 예외 허용
    if norm == "noreply@github.com" {
        return None;
    }
    check_email(email)
}

pub fn extract_co_authors(body: &str) -> Vec<String> {
    let line_rx = Regex::new(r"(?im)^\s*Co-authored-by:\s*(.+)$").expect("valid co-author line regex");
    let angle_rx = Regex::new(r"<([^>]*)>").expect("valid angle email regex");
    let bare_rx = Regex::new(r"([^\s<>]+@[^\s<>]+)").expect("valid bare email regex");
    let mut out = Vec::new();
    for cap in line_rx.captures_iter(body) {
        let rest = cap[1].trim();
        if let Some(a) = angle_rx.captures(rest) {
            out.push(a[1].trim().to_string());
        } else if let Some(b) = bare_rx.captures(rest) {
            out.push(b[1].trim().to_string());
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
    for email in extract_co_authors(body) {
        if let Some(reason) = check_email(&email) {
            out.push(Violation {
                commit: commit.to_string(),
                subject: subject.to_string(),
                field: "Co-authored-by",
                email,
                reason,
            });
        }
    }
    out
}

pub fn check_commit(commit: &str, author_email: &str, subject: &str, body: &str) -> Vec<Violation> {
    check_commit_with_committer(commit, author_email, "noreply@github.com", subject, body)
}

fn iter_git_commits(
    rev_range: &str,
    cwd: Option<&str>,
) -> Result<Vec<(String, String, String, String, String)>, String> {
    let mut cmd = Command::new("git");
    cmd.args(["log", "--format=%H%x1f%ae%x1f%ce%x1f%s%x1f%B%x1e", rev_range]);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let output = cmd.output().map_err(|e| format!("git log 실행 실패: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git log 실패 ({}): {}", output.status, stderr.trim()));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut commits = Vec::new();
    for rec in stdout.split('\x1e') {
        let rec = rec.trim_matches('\n');
        if rec.is_empty() {
            continue;
        }
        let mut parts = rec.splitn(5, '\x1f');
        let (Some(sha), Some(ae), Some(ce), Some(subj), Some(body)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        commits.push((
            sha.to_string(),
            ae.to_string(),
            ce.to_string(),
            subj.to_string(),
            body.to_string(),
        ));
    }
    Ok(commits)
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
         2. 커밋 메시지의 Co-authored-by 에서 공용 에이전트 이메일을 빼세요.\n  \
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
    fn allows_personal_noreply_email() {
        assert_eq!(check_email("123456+fnhid@users.noreply.github.com"), None);
    }

    #[test]
    fn extracts_co_author_violations() {
        let body = "feat: test\n\nCo-authored-by: Copilot <223556219+Copilot@users.noreply.github.com>\n";
        let v = check_commit("abcdef123456", "12345+user@users.noreply.github.com", "feat: test", body);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].field, "Co-authored-by");

        // 꺾쇠 안 공백 및 꺾쇠 없는 이메일 표기도 차단해야 한다 (#656).
        let spaced = "feat: test\n\nCo-authored-by: Claude < noreply@anthropic.com >\nCo-authored-by: Bot codex@openai.com\n";
        let v2 = check_commit("abcdef123456", "12345+user@users.noreply.github.com", "feat: test", spaced);
        assert_eq!(v2.len(), 2, "{v2:?}");
        assert_eq!(v2[0].email, "noreply@anthropic.com");
        assert_eq!(v2[1].email, "codex@openai.com");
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
