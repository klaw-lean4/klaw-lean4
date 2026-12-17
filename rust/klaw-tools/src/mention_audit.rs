//! PR·이슈의 사람 @멘션 사후 감사 (`scripts/mention_audit.py` Rust 포팅, #70, #366).
//!
//! - `klaw-tools mention-audit --repo owner/repo [--since ISO8601] [--format table|json]`
//!
//! GitHub 이 멘션으로 만들지 않는 글자는 세지 않고(#724), 세는 글자는 로그인 단위로
//! 구별한다. 대상은 제목·본문·댓글·리뷰·인라인 댓글이고, 기간은 수정 시각(`updated_at`)
//! 기준이다. 리뷰 본문의 수정 시각은 REST 응답에 없어 GraphQL 로만 받을 수 있고,
//! 받지 못하면 제출 시각으로 되돌아가면서 그 사실을 출력에 적는다.

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::process::Command;
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub struct Post {
    pub thread: String,
    pub author: String,
    pub body: String,
    pub kind: String,
    pub url: String,
}

/// 수집 결과. `warnings` 는 감사 결과를 바꾸지 않지만 판정 범위를 좁히는 사실이다.
#[derive(Debug, Default)]
pub struct Collection {
    pub posts: Vec<Post>,
    pub warnings: Vec<String>,
}

/// GitHub 로그인 최대 길이.
const MAX_LOGIN_LEN: usize = 39;

fn fence_marker(line: &str) -> Option<(char, usize)> {
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| Regex::new(r"^\s{0,3}(`{3,}|~{3,})").expect("valid fence regex"));
    let cap = rx.captures(line)?;
    let m = &cap[1];
    Some((m.chars().next()?, m.len()))
}

/// 인용 문단의 lazy 연속 줄이 끝나는 자리(새 블록이 시작되는 줄)인지 본다.
fn starts_new_block(trimmed: &str) -> bool {
    if trimmed.starts_with('#') || trimmed.starts_with('>') || trimmed.starts_with('<') {
        return true;
    }
    if fence_marker(trimmed).is_some() {
        return true;
    }
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if matches!(first, '-' | '*' | '+') {
        return chars.next().is_some_and(char::is_whitespace);
    }
    if first.is_ascii_digit() {
        let rest: String = chars.collect();
        let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        return rest.starts_with(". ") || rest.starts_with(") ");
    }
    false
}

/// 멘션으로 세지 않는 글(펜스·주석·블록 인용·들여쓴 코드 블록·HTML 속성·링크)을 지운다.
///
/// GitHub 은 닫히지 않은 HTML 주석을 문서 끝까지 감추고, 블록 인용 문단의 다음 줄을
/// 인용의 연속 줄로 보고(`> 인용` 다음 줄 `@alice`), 빈 줄 없이 이어지는 들여쓰기는
/// 코드 블록이 아니라 문단의 연속 줄로 본다.
pub fn strip_non_mentions(body: &str) -> String {
    static TAG_RE: OnceLock<Regex> = OnceLock::new();
    let tag_re = TAG_RE.get_or_init(|| Regex::new(r"</?[A-Za-z][^<>]*>").expect("valid tag regex"));
    static LINK_RE: OnceLock<Regex> = OnceLock::new();
    let link_re = LINK_RE.get_or_init(|| Regex::new(r"\]\([^)]*\)|<https?://[^>]*>|https?://\S+").expect("valid link regex"));

    let mut kept: Vec<String> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut in_comment = false;
    let mut quote_lazy = false;
    let mut code_block = false;
    let mut blank_before = true;

    for raw in body.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some((fch, flen)) = fence {
            if let Some((ch, len)) = fence_marker(line) {
                if ch == fch && len >= flen && line.trim()[len..].trim().is_empty() {
                    fence = None;
                }
            }
            continue;
        }
        if let Some((ch, len)) = fence_marker(line) {
            fence = Some((ch, len));
            blank_before = false;
            continue;
        }
        let mut rest = line;
        let mut cleaned = String::with_capacity(line.len());
        loop {
            if in_comment {
                match rest.find("-->") {
                    Some(p) => {
                        in_comment = false;
                        rest = &rest[p + 3..];
                    }
                    None => break,
                }
            } else {
                match rest.find("<!--") {
                    Some(p) => {
                        cleaned.push_str(&rest[..p]);
                        cleaned.push(' ');
                        in_comment = true;
                        rest = &rest[p + 4..];
                    }
                    None => {
                        cleaned.push_str(rest);
                        break;
                    }
                }
            }
        }
        let line = cleaned.as_str();
        let trimmed = line.trim();
        if trimmed.is_empty() {
            quote_lazy = false;
            code_block = false;
            blank_before = true;
            kept.push(String::new());
            continue;
        }
        if line.trim_start().starts_with('>') {
            quote_lazy = true;
            blank_before = false;
            continue;
        }
        if quote_lazy && !starts_new_block(trimmed) {
            // 인용 문단의 lazy 연속 줄.
            blank_before = false;
            continue;
        }
        if line.starts_with("    ") || line.starts_with('\t') {
            if code_block || blank_before {
                code_block = true;
                blank_before = false;
                continue;
            }
            // 빈 줄 없이 문단에 이어지는 들여쓰기는 연속 줄이다.
            blank_before = false;
            quote_lazy = false;
            kept.push(line.to_string());
            continue;
        }
        code_block = false;
        quote_lazy = false;
        blank_before = false;
        kept.push(line.to_string());
    }
    let text = strip_inline_code(&kept.join("\n"));
    let text = tag_re.replace_all(&text, " ");
    link_re.replace_all(&text, " ").into_owned()
}

fn strip_inline_code(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let ticks = i - start;
            if let Some(rel) = find_closing_ticks(&bytes[i..], ticks) {
                out.push(' ');
                i += rel + ticks;
            } else {
                out.push_str(&s[start..i]);
            }
        } else {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn find_closing_ticks(hay: &[u8], ticks: usize) -> Option<usize> {
    let mut i = 0;
    while i < hay.len() {
        if hay[i] == b'`' {
            let start = i;
            while i < hay.len() && hay[i] == b'`' {
                i += 1;
            }
            if i - start == ticks {
                return Some(start);
            }
        } else {
            i += 1;
        }
    }
    None
}

/// `@` 뒤 로그인을 읽는다. 팀 멘션(`@org/team`)은 조직과 팀을 함께 남겨 서로 다른 팀을
/// 구별하고, 끝에 붙은 하이픈은 로그인에 넣지 않는다(로그인은 하이픈으로 끝나지 않는다).
fn scan_login(chars: &[char], start: usize) -> (String, usize) {
    let mut j = start;
    while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '-') {
        j += 1;
    }
    let mut end = j;
    while end > start && chars[end - 1] == '-' {
        end -= 1;
    }
    let mut login: String = chars[start..end]
        .iter()
        .collect::<String>()
        .to_ascii_lowercase();
    let mut pos = j;
    if !login.is_empty() && pos < chars.len() && chars[pos] == '/' && pos + 1 < chars.len() {
        let tstart = pos + 1;
        if chars[tstart].is_ascii_alphanumeric() {
            let mut k = tstart;
            while k < chars.len() && (chars[k].is_ascii_alphanumeric() || chars[k] == '-') {
                k += 1;
            }
            let mut tend = k;
            while tend > tstart && chars[tend - 1] == '-' {
                tend -= 1;
            }
            if tend > tstart {
                let team: String = chars[tstart..tend].iter().collect();
                login = format!("{login}/{}", team.to_ascii_lowercase());
                pos = k;
            }
        }
    }
    (login, pos)
}

pub fn extract_mentions(body: &str) -> Vec<String> {
    let text = strip_non_mentions(body);
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '@' {
            let prev_ok = i == 0 || {
                let p = chars[i - 1];
                !(p.is_alphanumeric() || matches!(p, '_' | '`' | '/' | '@' | '.' | '\\'))
            };
            if prev_ok && i + 1 < chars.len() && chars[i + 1].is_ascii_alphanumeric() {
                let (login, pos) = scan_login(&chars, i + 1);
                // 뒤에 한글 조사가 붙어도(`@alice님`) 멘션은 살아 있다. ASCII 로그인 글자와
                // 밑줄만 로그인의 일부로 본다.
                let next_ok = pos >= chars.len()
                    || !(chars[pos].is_ascii_alphanumeric() || chars[pos] == '_');
                let (user, team) = match login.split_once('/') {
                    Some((u, t)) => (u, Some(t)),
                    None => (login.as_str(), None),
                };
                let len_ok = !user.is_empty()
                    && user.chars().count() <= MAX_LOGIN_LEN
                    && team.is_none_or(|t| t.chars().count() <= MAX_LOGIN_LEN);
                if len_ok && next_ok {
                    out.push(login);
                }
                i = pos.max(i + 1);
                continue;
            }
        }
        i += 1;
    }
    out
}

/// 서명 줄에서 인용 접두(`>`, 중첩 포함)를 뗀 내용.
fn signature_body(line: &str) -> (&str, bool) {
    let mut rest = line.trim_start();
    let mut quoted = false;
    while let Some(after) = rest.strip_prefix('>') {
        quoted = true;
        rest = after.trim_start();
    }
    (rest, quoted)
}

pub fn is_agent(login: &str, body: &str) -> bool {
    if login.ends_with("[bot]") {
        return true;
    }
    static AGENT_SIG_RX: OnceLock<Regex> = OnceLock::new();
    let sig_rx = AGENT_SIG_RX.get_or_init(|| {
        Regex::new(r"^_[^_\n]+\([^)\n]*\bagent\b[^)\n]*\)[._]*$").expect("valid agent sig regex")
    });
    static GENERATED_SIG_RX: OnceLock<Regex> = OnceLock::new();
    let generated_rx = GENERATED_SIG_RX.get_or_init(|| {
        Regex::new(r"^_(?:Generated|Written) by [^_\n]+?[._]*$")
            .expect("valid generated sig regex")
    });

    // 서명은 끝자락에 온다. 다만 사람이 서명을 인용하고 자기 글을 이어 쓰는 글은
    // 에이전트 글이 아니므로, 인용된 서명은 그 줄이 마지막 내용 줄일 때만 저자 서명으로 본다.
    let lines: Vec<&str> = body.lines().collect();
    let tail_start = lines.len().saturating_sub(20);
    let nonblank: Vec<usize> = (tail_start..lines.len())
        .filter(|&k| !lines[k].trim().is_empty())
        .collect();
    let last = nonblank.last().copied();
    for &k in &nonblank {
        let (content, quoted) = signature_body(lines[k]);
        if !(sig_rx.is_match(content) || generated_rx.is_match(content)) {
            continue;
        }
        if quoted && Some(k) != last {
            continue;
        }
        return true;
    }
    false
}

pub fn audit_posts(posts: &[Post]) -> Value {
    let mut cnt: BTreeMap<(String, String), (u64, u64, Vec<String>)> = BTreeMap::new();
    for p in posts {
        let agent = is_agent(&p.author, &p.body);
        let author_lc = p.author.to_ascii_lowercase();
        for login in extract_mentions(&p.body) {
            if login == author_lc {
                continue;
            }
            let entry = cnt.entry((p.thread.clone(), login)).or_insert((0, 0, Vec::new()));
            if agent {
                entry.0 += 1;
            } else {
                entry.1 += 1;
            }
            entry.2
                .push(if p.url.is_empty() { p.kind.clone() } else { p.url.clone() });
        }
    }
    let mut rows = Vec::new();
    let mut violations = Vec::new();
    for ((thread, login), (ag, hu, wh)) in cnt {
        let total = ag + hu;
        let row = json!({
            "thread": thread,
            "login": login,
            "agent": ag,
            "human": hu,
            "total": total,
            "where": wh,
        });
        if ag > 0 || total > 1 {
            violations.push(row.clone());
        }
        rows.push(row);
    }
    json!({
        "rows": rows,
        "violations": violations,
    })
}

/// `--since` 값과 API 시각을 같은 척도(UTC epoch 초)로 읽는다. 문자열 비교는 시간대가
/// 다른 값을 잘못 자르고, 날짜만 준 값과 잘못된 값을 걸러 내지 못한다.
pub fn parse_ts(text: &str) -> Result<i64, String> {
    let t = text.trim();
    if t.is_empty() {
        return Err("시각 값이 비어 있음".into());
    }
    if let Ok(d) = NaiveDate::parse_from_str(t, "%Y-%m-%d") {
        return Ok(Utc
            .from_utc_datetime(&d.and_hms_opt(0, 0, 0).expect("valid midnight"))
            .timestamp());
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(t) {
        return Ok(dt.timestamp());
    }
    Err(format!("ISO8601 날짜나 시각이 아님: {t:?} (YYYY-MM-DD 또는 RFC3339)"))
}

fn fmt_utc_iso(ts: i64) -> String {
    let dt = Utc
        .timestamp_opt(ts, 0)
        .single()
        .unwrap_or_else(|| Utc.timestamp_opt(0, 0).single().expect("valid epoch"));
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn field_ts(v: &Value, key: &str) -> Option<i64> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .and_then(|s| parse_ts(s).ok())
}

/// 만든 시각이 아니더라도 수정 시각이 기간 안이면 감사한다. 오래된 본문을 기간 안에
/// 고쳐 멘션을 넣은 경우가 여기 걸린다.
fn in_window(v: &Value, since: i64) -> bool {
    [field_ts(v, "updated_at"), field_ts(v, "created_at")]
        .into_iter()
        .flatten()
        .any(|t| t >= since)
}

fn issue_number(item: &Value) -> Option<u64> {
    item.get("number").and_then(Value::as_u64).filter(|n| *n > 0)
}

/// 이슈·PR 한 건의 제목과 본문. 제목도 멘션을 만들 수 있으므로 함께 감사한다.
fn posts_from_issue(item: &Value, since: i64, thread: &str) -> Vec<Post> {
    let mut posts = Vec::new();
    if !in_window(item, since) {
        return posts;
    }
    let author = item["user"]["login"].as_str().unwrap_or("").to_string();
    let url = item["html_url"].as_str().unwrap_or("").to_string();
    let title = item["title"].as_str().unwrap_or("").trim();
    if !title.is_empty() {
        posts.push(Post {
            thread: thread.to_string(),
            author: author.clone(),
            body: title.to_string(),
            kind: "title".into(),
            url: url.clone(),
        });
    }
    let body = item["body"].as_str().unwrap_or("");
    if !body.trim().is_empty() {
        posts.push(Post {
            thread: thread.to_string(),
            author,
            body: body.to_string(),
            kind: "body".into(),
            url,
        });
    }
    posts
}

fn posts_from_comment(comment: &Value, since: i64, thread: &str, kind: &str) -> Option<Post> {
    let body = comment["body"].as_str().unwrap_or("");
    if body.trim().is_empty() || !in_window(comment, since) {
        return None;
    }
    Some(Post {
        thread: thread.to_string(),
        author: comment["user"]["login"].as_str().unwrap_or("").to_string(),
        body: body.to_string(),
        kind: kind.to_string(),
        url: comment["html_url"].as_str().unwrap_or("").to_string(),
    })
}

fn posts_from_review(review: &Value, since: i64, thread: &str) -> Option<Post> {
    let body = review["body"].as_str().unwrap_or("");
    if body.trim().is_empty() {
        return None;
    }
    let ts = [
        field_ts(review, "updated_at"),
        field_ts(review, "submitted_at"),
        field_ts(review, "created_at"),
    ]
    .into_iter()
    .flatten()
    .max();
    if !ts.is_some_and(|t| t >= since) {
        return None;
    }
    Some(Post {
        thread: thread.to_string(),
        author: review["user"]["login"].as_str().unwrap_or("").to_string(),
        body: body.to_string(),
        kind: "review".into(),
        url: review["html_url"].as_str().unwrap_or("").to_string(),
    })
}

/// URL 경로·질의에 넣을 값을 퍼센트 인코딩한다. 저장소 이름이나 시각 값에 든 `&`, `#`,
/// `../` 가 조회 대상을 바꾸지 못하게 한다.
fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn validate_repo(repo: &str) -> Result<(), String> {
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| {
        Regex::new(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$").expect("valid repo regex")
    });
    if rx.is_match(repo) {
        Ok(())
    } else {
        Err(format!("--repo 는 owner/repo 형식이어야 함: {repo:?}"))
    }
}

/// `gh api` 응답 본문을 목록으로 읽는다. 목록이 아닌 응답(객체·스칼라)을 한 건으로
/// 세면 부분 수집이 조용히 성공하므로 오류로 끝낸다.
pub fn parse_gh_list(body: &str) -> Result<Vec<Value>, String> {
    if body.trim().is_empty() {
        return Ok(Vec::new());
    }
    let data: Value = serde_json::from_str(body).map_err(|e| format!("JSON 파싱 실패: {e}"))?;
    match data {
        Value::Array(items) => Ok(items),
        other => {
            let shown: String = other.to_string().chars().take(120).collect();
            Err(format!("목록이 아닌 응답: {shown}"))
        }
    }
}

fn gh_get_all(path: &str) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    let mut page = 1usize;
    loop {
        let sep = if path.contains('?') { '&' } else { '?' };
        let url = format!("{path}{sep}per_page=100&page={page}");
        let res = Command::new("gh")
            .args(["api", "-X", "GET", &url])
            .output()
            .map_err(|e| format!("gh 실행 실패: {e}"))?;
        if !res.status.success() {
            return Err(String::from_utf8_lossy(&res.stderr).trim().to_string());
        }
        let body = String::from_utf8_lossy(&res.stdout);
        let items = parse_gh_list(&body)?;
        let n = items.len();
        out.extend(items);
        if n < 100 {
            return Ok(out);
        }
        page += 1;
    }
}

/// PR 리뷰를 GraphQL 로 읽어 수정 시각(`updatedAt`)까지 받는다. REST 리뷰 응답에는
/// 수정 시각이 없어서, 기간 안에 고친 리뷰 본문이 빠진다.
fn gh_graphql_reviews(owner: &str, name: &str, number: u64) -> Result<Vec<Value>, String> {
    const QUERY: &str = "query($owner:String!,$name:String!,$num:Int!,$after:String){\
        repository(owner:$owner,name:$name){pullRequest(number:$num){reviews(first:100,after:$after){\
        pageInfo{hasNextPage endCursor} nodes{author{login} body url submittedAt updatedAt}}}}}";
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut cmd = Command::new("gh");
        cmd.args([
            "api",
            "graphql",
            "-f",
            &format!("query={QUERY}"),
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("name={name}"),
            "-F",
            &format!("num={number}"),
        ]);
        if let Some(c) = cursor.as_deref() {
            cmd.args(["-f", &format!("after={c}")]);
        }
        let res = cmd.output().map_err(|e| format!("gh 실행 실패: {e}"))?;
        if !res.status.success() {
            return Err(String::from_utf8_lossy(&res.stderr).trim().to_string());
        }
        let data: Value = serde_json::from_str(&String::from_utf8_lossy(&res.stdout))
            .map_err(|e| format!("JSON 파싱 실패: {e}"))?;
        if let Some(errors) = data.get("errors").filter(|e| e.as_array().is_none_or(|a| !a.is_empty()))
        {
            return Err(format!("GraphQL 오류: {errors}"));
        }
        let conn = &data["data"]["repository"]["pullRequest"]["reviews"];
        for node in conn["nodes"].as_array().into_iter().flatten() {
            out.push(json!({
                "body": node["body"],
                "html_url": node["url"],
                "user": {"login": node["author"]["login"]},
                "submitted_at": node["submittedAt"],
                "updated_at": node["updatedAt"],
            }));
        }
        if !conn["pageInfo"]["hasNextPage"].as_bool().unwrap_or(false) {
            break;
        }
        let Some(next) = conn["pageInfo"]["endCursor"].as_str() else {
            break;
        };
        cursor = Some(next.to_string());
    }
    Ok(out)
}

fn collect(repo: &str, since: i64) -> Result<Collection, String> {
    validate_repo(repo)?;
    let mut collected = Collection::default();
    let mut graphql_ok = true;
    let since_q = pct_encode(&fmt_utc_iso(since));
    let repo_path = repo
        .split('/')
        .map(pct_encode)
        .collect::<Vec<_>>()
        .join("/");
    let items = gh_get_all(&format!("repos/{repo_path}/issues?state=all&since={since_q}"))?;
    for item in items {
        let Some(number) = issue_number(&item) else {
            collected.warnings.push(format!(
                "번호가 없는 항목을 건너뜀: {}",
                item["html_url"].as_str().unwrap_or("(주소 없음)")
            ));
            continue;
        };
        let is_pr = item.get("pull_request").is_some();
        let thread = format!("{} #{number}", if is_pr { "PR" } else { "issue" });
        collected.posts.extend(posts_from_issue(&item, since, &thread));
        for comment in
            gh_get_all(&format!("repos/{repo_path}/issues/{number}/comments?since={since_q}"))?
        {
            if let Some(post) = posts_from_comment(&comment, since, &thread, "comment") {
                collected.posts.push(post);
            }
        }
        if is_pr {
            let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
            let mut reviews = if graphql_ok {
                match gh_graphql_reviews(owner, name, number) {
                    Ok(reviews) => reviews,
                    Err(e) => {
                        graphql_ok = false;
                        collected.warnings.push(format!(
                            "리뷰 수정 시각을 GraphQL 로 받지 못해 이 실행은 리뷰 제출 시각만 사용: {e}"
                        ));
                        gh_get_all(&format!("repos/{repo_path}/pulls/{number}/reviews"))?
                    }
                }
            } else {
                gh_get_all(&format!("repos/{repo_path}/pulls/{number}/reviews"))?
            };
            for review in reviews {
                if let Some(post) = posts_from_review(&review, since, &thread) {
                    collected.posts.push(post);
                }
            }
            for comment in
                gh_get_all(&format!("repos/{repo_path}/pulls/{number}/comments?since={since_q}"))?
            {
                if let Some(post) = posts_from_comment(&comment, since, &thread, "inline") {
                    collected.posts.push(post);
                }
            }
        }
    }
    Ok(collected)
}

fn usage() {
    eprintln!(
        "usage: klaw-tools mention-audit --repo owner/repo [--since ISO8601] [--format table|json]"
    );
}

/// 값이 필요한 옵션 뒤에서 값을 읽는다. 값이 없거나 다음 옵션을 흡수하면 오류다.
fn take_value(args: &[String], i: &mut usize, name: &str) -> Result<String, String> {
    let Some(value) = args.get(*i + 1) else {
        return Err(format!("{name} 뒤에 값이 없습니다"));
    };
    if value.starts_with('-') {
        return Err(format!("{name} 뒤에 값이 없습니다 (다음 인자 {value:?})"));
    }
    *i += 1;
    Ok(value.clone())
}

pub fn run(args: &[String]) -> i32 {
    let mut repo: Option<String> = None;
    let mut since = "2026-12-10T00:00:00Z".to_string();
    let mut format = "table".to_string();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--repo" => match take_value(args, &mut i, "--repo") {
                Ok(v) => repo = Some(v),
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--since" => match take_value(args, &mut i, "--since") {
                Ok(v) => since = v,
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "--format" => match take_value(args, &mut i, "--format") {
                Ok(v) => format = v,
                Err(e) => {
                    eprintln!("{e}");
                    return 2;
                }
            },
            "-h" | "--help" => {
                usage();
                return 0;
            }
            other => {
                eprintln!("알 수 없는 인자: {other}");
                return 2;
            }
        }
        i += 1;
    }
    let Some(repo) = repo else {
        eprintln!("--repo 가 필요합니다");
        return 2;
    };
    if let Err(e) = validate_repo(&repo) {
        eprintln!("{e}");
        return 2;
    }
    if !matches!(format.as_str(), "table" | "json") {
        eprintln!("--format 은 table 또는 json 이어야 함: {format:?}");
        return 2;
    }
    let since_ts = match parse_ts(&since) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("--since: {e}");
            return 2;
        }
    };
    let since_iso = fmt_utc_iso(since_ts);
    let collected = match collect(&repo, since_ts) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("수집 실패: {e}");
            return 1;
        }
    };
    for warning in &collected.warnings {
        eprintln!("주의: {warning}");
    }
    let mut res = audit_posts(&collected.posts);
    let now = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    if let Some(obj) = res.as_object_mut() {
        obj.insert("measured_at".into(), json!(now));
        obj.insert(
            "query".into(),
            json!({
                "repo": repo,
                "since": since_iso,
                "window": "created_at 또는 updated_at(수정 시각)이 --since 이후",
                "sources": [
                    "issue/PR title",
                    "issue/PR body",
                    "issue comments",
                    "review bodies",
                    "inline review comments",
                ],
                "warnings": collected.warnings,
            }),
        );
    }
    if format == "json" {
        println!("{}", serde_json::to_string_pretty(&res).unwrap());
        return 0;
    }
    println!("측정 {now}, 저장소 {repo}, since {since_iso}");
    println!("{:<12} {:<20} {:>6} {:>4} {:>3}", "스레드", "대상", "에이전트", "사람", "계");
    if let Some(rows) = res["rows"].as_array() {
        for r in rows {
            println!(
                "{:<12} {:<20} {:>6} {:>4} {:>3}",
                r["thread"].as_str().unwrap_or(""),
                r["login"].as_str().unwrap_or(""),
                r["agent"].as_u64().unwrap_or(0),
                r["human"].as_u64().unwrap_or(0),
                r["total"].as_u64().unwrap_or(0)
            );
        }
    }
    let viols = res["violations"].as_array().cloned().unwrap_or_default();
    println!(
        "\n위반(에이전트의 사람 멘션 1회 이상 또는 같은 스레드에서 같은 대상 2회 이상): {}건",
        viols.len()
    );
    for r in viols {
        let wh: Vec<&str> = r["where"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
            .collect();
        println!(
            "  {} {} {}회: {}",
            r["thread"].as_str().unwrap_or(""),
            r["login"].as_str().unwrap_or(""),
            r["total"].as_u64().unwrap_or(0),
            wh.join(", ")
        );
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mention_extraction_ignores_code_and_quotes() {
        let body = "확인 @Alice\n`@bob` 금지\n> @carol 인용\n```\n@dave\n```\nemail a@example.com\nhttps://x.com/@eve";
        assert_eq!(extract_mentions(body), vec!["alice"]);
    }

    #[test]
    fn audit_detects_repeat_mentions() {
        let posts = vec![
            Post {
                thread: "PR #1".into(),
                author: "bot[bot]".into(),
                body: "@Alice 확인".into(),
                kind: "comment".into(),
                url: "u1".into(),
            },
            Post {
                thread: "PR #1".into(),
                author: "bot[bot]".into(),
                body: "@alice 다시 확인".into(),
                kind: "comment".into(),
                url: "u2".into(),
            },
        ];
        let res = audit_posts(&posts);
        assert_eq!(res["violations"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn korean_particles_and_trailing_hyphen_keep_the_login() {
        // GitHub 은 `@alice님` 처럼 뒤에 한글 조사가 붙어도 멘션으로 만든다.
        assert_eq!(extract_mentions("@alice님 확인 부탁드립니다"), vec!["alice"]);
        assert_eq!(extract_mentions("@alice의 의견"), vec!["alice"]);
        assert_eq!(extract_mentions("@alice- 확인"), vec!["alice"]);
        // 하이픈이 로그인 안에 있으면 그대로 둔다.
        assert_eq!(extract_mentions("@alice-x 는 다른 사람"), vec!["alice-x"]);
        assert_eq!(extract_mentions("(@alice)"), vec!["alice"]);
    }

    #[test]
    fn escaped_and_joined_mentions_are_not_counted() {
        assert!(extract_mentions("\\@alice").is_empty());
        assert!(extract_mentions("메일 a@example.com").is_empty());
        assert!(extract_mentions("@alice_x").is_empty());
        assert!(extract_mentions("@").is_empty());
    }

    #[test]
    fn team_mentions_keep_org_and_team() {
        assert_eq!(
            extract_mentions("@myorg/team-a 와 @myorg/team-b"),
            vec!["myorg/team-a", "myorg/team-b"]
        );
    }

    #[test]
    fn unclosed_comment_quote_continuation_and_html_attributes_are_not_mentions() {
        assert!(extract_mentions("<!-- 미닫힘 @alice").is_empty());
        assert!(extract_mentions("> 인용\n@alice 계속").is_empty());
        assert!(extract_mentions("<span title=\"@alice\">본문</span>").is_empty());
        // 속성이 아니라 본문 글자는 그대로 센다.
        assert_eq!(extract_mentions("<span>@bob</span>"), vec!["bob"]);
        // 닫힌 주석 뒤의 글자는 살아 있다.
        assert_eq!(extract_mentions("<!-- @alice --> @bob"), vec!["bob"]);
    }

    #[test]
    fn indented_paragraph_continuation_is_a_mention_but_code_block_is_not() {
        assert_eq!(extract_mentions("문단 첫 줄\n    @alice"), vec!["alice"]);
        assert!(extract_mentions("문단\n\n    @alice\n").is_empty());
    }

    #[test]
    fn fenced_and_inline_code_stay_hidden() {
        assert_eq!(extract_mentions("```\n@alice\n```\n@bob"), vec!["bob"]);
        assert_eq!(extract_mentions("~~~\n@alice\n~~~\n@bob"), vec!["bob"]);
        assert_eq!(extract_mentions("``@alice`` @bob"), vec!["bob"]);
    }

    #[test]
    fn is_agent_recognizes_owner_agent_signatures_only_in_tail() {
        assert!(is_agent("Fnhid", "검토 결과입니다.\n\n_Claude (`Fnhid` agent)_"));
        assert!(is_agent("srain0626", "수정 완료.\n\n_Codex (`srain0626` agent)_"));
        assert!(is_agent(
            "user",
            "ok\n_Generated by [Claude Code](https://claude.ai/code)_"
        ));
        assert!(!is_agent("Fnhid", "agent 설정을 바꿨습니다."));
    }

    #[test]
    fn is_agent_recognizes_generated_and_written_signatures() {
        assert!(is_agent("someuser", "본문입니다.\n\n_Generated by GemBridge_"));
        assert!(is_agent("someuser", "본문입니다.\n\n_Generated by Muse_"));
        assert!(is_agent("someuser", "본문입니다.\n\n_Written by Muse_"));
        assert!(!is_agent(
            "someuser",
            "본문입니다.\n\n_Generated by 사람이 직접 씀_ 문장"
        ));
    }

    #[test]
    fn is_agent_sees_signature_beyond_five_lines_quotes_and_period() {
        // 서명 뒤에 여러 줄이 붙어도 끝자락이면 에이전트 글이다.
        let long_tail = format!("본문\n\n_Generated by Muse_\n{}", "덧붙임 줄\n".repeat(7));
        assert!(is_agent("someone", &long_tail));
        // 인용 블록 안 서명이 마지막 내용 줄이면 저자 서명이다.
        assert!(is_agent("someone", "본문\n\n> _Generated by Muse_"));
        // 사람이 서명을 인용하고 자기 글을 이어 쓰면 에이전트 글이 아니다.
        assert!(!is_agent(
            "someone",
            "> _Generated by Muse_\n\n제 의견은 다릅니다."
        ));
        // 마침표가 붙은 서명도 읽는다.
        assert!(is_agent("someone", "본문\n\n_Generated by Muse._"));
        assert!(is_agent("Fnhid", "본문\n\n_Claude (`Fnhid` agent)._"));
        assert!(!is_agent(
            "someone",
            "본문\n\n> _Generated by [Claude Code](https://claude.ai/code)_\n\n동의합니다."
        ));
    }

    #[test]
    fn audit_flags_single_agent_mention_of_human() {
        let posts = vec![Post {
            thread: "PR #2".into(),
            author: "srain0626".into(),
            body: "확인 부탁드립니다 @Alice\n\n_Generated by GemBridge_".into(),
            kind: "comment".into(),
            url: "u1".into(),
        }];
        let res = audit_posts(&posts);
        assert_eq!(res["rows"][0]["agent"], 1);
        assert_eq!(res["rows"][0]["total"], 1);
        assert_eq!(res["violations"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn audit_does_not_flag_single_human_mention() {
        let posts = vec![Post {
            thread: "PR #3".into(),
            author: "humanuser".into(),
            body: "확인 부탁드립니다 @Alice".into(),
            kind: "comment".into(),
            url: "u1".into(),
        }];
        let res = audit_posts(&posts);
        assert!(res["violations"].as_array().unwrap().is_empty());
    }

    #[test]
    fn since_is_compared_as_time_not_as_text() {
        let since = parse_ts("2026-12-10T09:00:00+09:00").unwrap();
        assert_eq!(fmt_utc_iso(since), "2026-12-10T00:00:00Z");
        assert_eq!(parse_ts("2026-12-10").unwrap(), since);
        assert!(parse_ts("2026-13-01").is_err());
        assert!(parse_ts("2026-02-30").is_err());
        assert!(parse_ts("yesterday").is_err());
        assert!(parse_ts("").is_err());
        // 문자열 비교로는 `2026-12-10T01:00:00Z` 가 `2026-12-10T09:00:00+09:00` 보다
        // 뒤로 정렬되지만, 시각으로는 같은 날 01시라 기간 안이다.
        let item = json!({
            "created_at": "2026-12-10T01:00:00Z",
            "updated_at": "2026-12-10T01:00:00Z",
        });
        assert!(in_window(&item, since));
        let older = json!({"created_at": "2026-12-09T23:00:00Z", "updated_at": "2026-12-09T23:00:00Z"});
        assert!(!in_window(&older, since));
    }

    #[test]
    fn edited_title_and_body_inside_window_are_audited() {
        let since = parse_ts("2026-12-10T00:00:00Z").unwrap();
        let item = json!({
            "number": 7,
            "title": "@alice 봐 주세요",
            "body": "본문에는 멘션이 없습니다",
            "html_url": "u",
            "user": {"login": "someone"},
            "created_at": "2026-11-01T00:00:00Z",
            "updated_at": "2026-12-11T00:00:00Z",
        });
        let posts = posts_from_issue(&item, since, "PR #7");
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[0].kind, "title");
        assert_eq!(posts[1].kind, "body");
        assert_eq!(extract_mentions(&posts[0].body), vec!["alice"]);

        // 수정 시각이 기간 밖이면 넣지 않는다.
        let old = json!({
            "number": 8,
            "title": "@alice",
            "body": "본문",
            "created_at": "2026-11-01T00:00:00Z",
            "updated_at": "2026-11-02T00:00:00Z",
        });
        assert!(posts_from_issue(&old, since, "issue #8").is_empty());
    }

    #[test]
    fn edited_review_body_inside_window_is_audited() {
        let since = parse_ts("2026-12-10T00:00:00Z").unwrap();
        let edited = json!({
            "body": "@alice 확인",
            "html_url": "u",
            "user": {"login": "agent"},
            "submitted_at": "2026-11-01T00:00:00Z",
            "updated_at": "2026-12-11T00:00:00Z",
        });
        assert!(posts_from_review(&edited, since, "PR #1").is_some());
        let untouched = json!({
            "body": "@alice 확인",
            "submitted_at": "2026-11-01T00:00:00Z",
        });
        assert!(posts_from_review(&untouched, since, "PR #1").is_none());
        let empty = json!({"body": "   ", "submitted_at": "2026-12-11T00:00:00Z"});
        assert!(posts_from_review(&empty, since, "PR #1").is_none());
    }

    #[test]
    fn items_without_number_are_skipped_not_read_as_zero() {
        assert!(issue_number(&json!({"title": "x"})).is_none());
        assert!(issue_number(&json!({"number": 0})).is_none());
        assert_eq!(issue_number(&json!({"number": 3})), Some(3));
    }

    #[test]
    fn gh_response_must_be_a_list() {
        assert!(parse_gh_list("").unwrap().is_empty());
        assert!(parse_gh_list("[]").unwrap().is_empty());
        assert_eq!(parse_gh_list("[{\"a\":1}]").unwrap().len(), 1);
        assert!(parse_gh_list("{\"message\":\"Not Found\"}").is_err());
    }

    #[test]
    fn repo_and_values_are_validated_and_encoded() {
        assert_eq!(pct_encode("a b&c#d"), "a%20b%26c%23d");
        assert_eq!(pct_encode("../x"), "..%2Fx");
        assert_eq!(pct_encode("2026-12-10T00:00:00Z"), "2026-12-10T00%3A00%3A00Z");
        assert!(validate_repo("owner/repo").is_ok());
        assert!(validate_repo("owner/repo&x=1").is_err());
        assert!(validate_repo("owner/repo/extra").is_err());
        assert!(validate_repo("repo").is_err());
    }

    #[test]
    fn option_values_and_format_are_validated() {
        assert_eq!(run(&["--repo".into()]), 2);
        assert_eq!(run(&["--repo".into(), "owner/repo".into(), "--since".into()]), 2);
        assert_eq!(
            run(&[
                "--repo".into(),
                "owner/repo".into(),
                "--format".into(),
                "xml".into()
            ]),
            2
        );
        assert_eq!(run(&["--repo".into(), "owner/repo&x".into()]), 2);
        assert_eq!(
            run(&[
                "--repo".into(),
                "owner/repo".into(),
                "--since".into(),
                "not-a-date".into()
            ]),
            2
        );
    }
}
