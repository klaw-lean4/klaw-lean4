//! Pull Request 본문·라벨·이슈 연결 거버넌스 게이트 (`docs/agents/PR_RULES.md` §2, #1073).
//!
//! - `klaw-tools pr-check --event <GITHUB_EVENT_PATH>`
//! - `klaw-tools pr-check --self-test`
//!
//! `INV-03`(공허 통과 금지)에 따라 `--event` 누락이나 `pull_request` 객체 부재를
//! `SKIP (exit 0)` 으로 통과시키지 않고 명시적 비영(non-zero) 종료 코드로 거부한다.

use regex::Regex;
use serde_json::Value;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

const MAX_EVENT_BYTES: u64 = 10 * 1024 * 1024;

/// `docs/agents/PR_RULES.md` §2 필수 영문 6개 섹션 헤더(정준 순서).
pub const REQUIRED_SECTIONS: &[&str] = &[
    "## 1. Issue & Mission",
    "## 2. 30s Human Review Brief",
    "## 3. Spec Impact",
    "## 4. Silent-Bug Checklist",
    "## 5. Verification Evidence",
    "## 6. Security / Mention Clean",
];

/// 구 템플릿 헤더(`klaw-spec@v0.1.0` 레거시 목록). 감지 시 안내 메시지를 덧붙인다.
const LEGACY_SECTIONS: &[&str] = &[
    "## Summary",
    "## Motivation",
    "## Changes",
    "## Verification",
    "## Risk",
    "## Checklist",
];

static ISSUE_LINK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:Fixes|Closes|Refs)\s+(?:[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+)?#[1-9]\d*\b")
        .expect("valid issue reference regex")
});

fn usage() {
    eprintln!(
        "usage: klaw-tools pr-check --event <GITHUB_EVENT_PATH>\n       klaw-tools pr-check --self-test"
    );
}

/// CommonMark HTML 블록 종류(타입 2 `<!--` 주석은 `in_comment` 상태가 따로 처리한다).
#[derive(Clone, Copy)]
enum HtmlBlockKind {
    /// 타입 6·7: 빈 줄이 나올 때까지 HTML 블록이다.
    UntilBlankLine,
    /// 타입 1·3·4·5: 종료 문자열(대소문자 무관)이 나오는 줄까지 HTML 블록이다.
    UntilSequence(&'static str),
}

const HTML_BLOCK_TYPE1_TAGS: &[&str] = &["script", "pre", "style", "textarea"];

const HTML_BLOCK_TYPE6_TAGS: &[&str] = &[
    "address", "article", "aside", "base", "basefont", "blockquote", "body", "caption",
    "center", "col", "colgroup", "dd", "details", "dialog", "dir", "div", "dl", "dt",
    "fieldset", "figcaption", "figure", "footer", "form", "frame", "frameset", "h1", "h2",
    "h3", "h4", "h5", "h6", "head", "header", "hr", "html", "iframe", "legend", "li",
    "link", "main", "menu", "menuitem", "nav", "noframes", "ol", "optgroup", "option",
    "p", "param", "search", "section", "summary", "table", "tbody", "td", "tfoot", "th",
    "thead", "title", "tr", "track", "ul",
];

/// 선행 ASCII 공백/탭의 들여쓰기 칸 수(탭은 다음 4칸 경계로 정렬)와 바이트 오프셋.
fn leading_indent(line: &str) -> (usize, usize) {
    let mut cols = 0usize;
    let mut off = 0usize;
    for (idx, ch) in line.char_indices() {
        match ch {
            ' ' => {
                cols += 1;
                off = idx + 1;
            }
            '\t' => {
                cols = (cols / 4 + 1) * 4;
                off = idx + 1;
            }
            _ => break,
        }
    }
    (cols, off)
}

/// CommonMark HTML 블록 시작 조건(타입 1, 3~7)을 판별한다(`#1073` NB-1 잔여 우회).
/// `<!--` 주석은 호출부의 `in_comment` 처리가 맡는다.
fn html_block_start(line: &str, in_paragraph: bool) -> Option<HtmlBlockKind> {
    let (cols, off) = leading_indent(line);
    if cols >= 4 {
        return None;
    }
    let rest = &line[off..];
    if !rest.starts_with('<') {
        return None;
    }
    // 타입 3~5: `<?`, `<![CDATA[`, `<!` + 대문자 선언.
    if rest.starts_with("<?") {
        return Some(HtmlBlockKind::UntilSequence("?>"));
    }
    if rest.starts_with("<![CDATA[") {
        return Some(HtmlBlockKind::UntilSequence("]]>"));
    }
    if let Some(after_bang) = rest.strip_prefix("<!") {
        if after_bang
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_uppercase())
        {
            return Some(HtmlBlockKind::UntilSequence(">"));
        }
        // `<!--` 주석은 호출부에서 처리한다.
        return None;
    }
    let body = &rest[1..];
    let (is_closing, name_part) = match body.strip_prefix('/') {
        Some(rest) => (true, rest),
        None => (false, body),
    };
    let bytes = name_part.as_bytes();
    if !bytes.first().is_some_and(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let mut name_len = 1usize;
    while name_len < bytes.len()
        && (bytes[name_len].is_ascii_alphanumeric() || bytes[name_len] == b'-')
    {
        name_len += 1;
    }
    let name = name_part[..name_len].to_ascii_lowercase();
    let after = &name_part[name_len..];
    let delim_ok = after.is_empty()
        || after.starts_with([' ', '\t', '>'])
        || after.starts_with("/>");
    if !delim_ok {
        return None;
    }
    if !is_closing && HTML_BLOCK_TYPE1_TAGS.contains(&name.as_str()) {
        let closing = match name.as_str() {
            "script" => "</script>",
            "pre" => "</pre>",
            "style" => "</style>",
            "textarea" => "</textarea>",
            _ => unreachable!(),
        };
        return Some(HtmlBlockKind::UntilSequence(closing));
    }
    if HTML_BLOCK_TYPE6_TAGS.contains(&name.as_str()) {
        return Some(HtmlBlockKind::UntilBlankLine);
    }
    // 타입 7: 완전한 시작/종료 태그만 있는 줄. 문단을 끊지 못한다.
    if in_paragraph {
        return None;
    }
    let trimmed_end = rest.trim_end_matches([' ', '\t']);
    if trimmed_end.ends_with('>') && !trimmed_end[1..trimmed_end.len() - 1].contains('<') {
        return Some(HtmlBlockKind::UntilBlankLine);
    }
    None
}

/// 줄이 문단(지연 연속 줄 가능)으로 이어지는지 갱신한다. ATX 헤더·수평선·빈 줄·주석은
/// 문단을 끝낸다(들여쓴 코드 블록 판정에 사용).
fn line_starts_or_continues_paragraph(visible: &str, inside_comment: bool) -> bool {
    if inside_comment {
        return false;
    }
    let t = visible.trim();
    if t.is_empty() {
        return false;
    }
    let (cols, off) = leading_indent(visible);
    if cols >= 4 {
        return true;
    }
    let rest = &visible[off..];
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && rest[hashes..].starts_with([' ', '\t']) {
        return false;
    }
    let compact: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() >= 3
        && (compact.chars().all(|c| c == '-')
            || compact.chars().all(|c| c == '*')
            || compact.chars().all(|c| c == '_'))
    {
        return false;
    }
    true
}

/// 마크다운 코드 펜스(```` ``` ```` / `~~~`), 들여쓴 코드 블록, HTML 블록/주석을 제거한다.
/// 닫히지 않은 펜스나 닫히지 않은 `<!--` 도 끝까지 제거해 주석·코드블록 내부의 가짜 헤더나
/// 가짜 `Fixes #...` 문자열이 게이트를 우회하지 못하게 한다(fail-closed, `INV-03`).
/// 줄 첫머리(ASCII 공백만 선행)에서 시작한 HTML 블록 주석은 CommonMark상 `-->` 가 있는 줄의
/// 나머지 텍스트까지 HTML로 소비하므로 그 줄의 나머지를 버린다(`#1073` NB-1 `<!--x-->## 1.` 차단).
/// 일반 HTML 블록(`<div>`, `<details>`, 선언 등)은 CommonMark 종료 조건(빈 줄 또는 종료 태그)까지
/// 제거하고, 4칸 이상 들여쓴 코드 블록 줄도 문단 연속 줄이 아닌 한 제거한다(`#1073` NB-1 잔여 우회).
pub fn strip_fences_and_comments(text: &str) -> String {
    let mut out_lines = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    // `None`: 주석 아님, `Some(true)`: 줄 첫머리에서 시작한 HTML 블록 주석,
    // `Some(false)`: 본문 중간에서 시작한 인라인 HTML 주석.
    let mut in_comment: Option<bool> = None;
    let mut html_block: Option<HtmlBlockKind> = None;
    let mut in_paragraph = false;

    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if let Some((fch, flen)) = fence {
            let trimmed = line.trim();
            let run_len = trimmed.chars().take_while(|&c| c == fch).count();
            if run_len >= flen && trimmed[fch.len_utf8() * run_len..].trim().is_empty() {
                fence = None;
            }
            out_lines.push(String::new());
            in_paragraph = false;
            continue;
        }

        if let Some(kind) = html_block {
            let ends = match kind {
                HtmlBlockKind::UntilBlankLine => line.trim().is_empty(),
                HtmlBlockKind::UntilSequence(needle) => {
                    line.to_ascii_lowercase().contains(needle)
                }
            };
            if ends {
                html_block = None;
            }
            out_lines.push(String::new());
            in_paragraph = false;
            continue;
        }

        if in_comment.is_none() {
            let ltrim = line.trim_start();
            for fch in ['`', '~'] {
                let run_len = ltrim.chars().take_while(|&c| c == fch).count();
                if run_len >= 3 {
                    let rest = &ltrim[fch.len_utf8() * run_len..];
                    if fch != '`' || !rest.contains('`') {
                        fence = Some((fch, run_len));
                        break;
                    }
                }
            }
            if fence.is_some() {
                out_lines.push(String::new());
                in_paragraph = false;
                continue;
            }
        }

        // 들여쓴 코드 블록 줄(4칸 이상)은 문단의 지연 연속 줄이 아닌 한 렌더링되지 않으므로 버린다.
        if in_comment.is_none() {
            let (indent_cols, _) = leading_indent(line);
            if !line.trim().is_empty() && indent_cols >= 4 && !in_paragraph {
                out_lines.push(String::new());
                continue;
            }
        }

        // 일반 HTML 블록은 CommonMark 종료 조건까지 헤더·이슈 참조로 인정하지 않는다.
        if in_comment.is_none() {
            if let Some(kind) = html_block_start(line, in_paragraph) {
                let ends_on_this_line = match kind {
                    HtmlBlockKind::UntilBlankLine => false,
                    HtmlBlockKind::UntilSequence(needle) => {
                        line.to_ascii_lowercase().contains(needle)
                    }
                };
                if !ends_on_this_line {
                    html_block = Some(kind);
                }
                out_lines.push(String::new());
                in_paragraph = false;
                continue;
            }
        }

        let mut visible = String::new();
        let mut idx = 0usize;
        while idx < line.len() {
            if let Some(is_block) = in_comment {
                if let Some(rel_end) = line[idx..].find("-->") {
                    in_comment = None;
                    idx += rel_end + 3;
                    if is_block {
                        // HTML 블록은 `-->` 이후 같은 줄의 나머지까지 HTML로 소비된다(CommonMark).
                        break;
                    }
                } else {
                    break;
                }
            } else if let Some(rel_start) = line[idx..].find("<!--") {
                let prefix = &line[idx..idx + rel_start];
                visible.push_str(prefix);
                let starts_line = idx == 0 && prefix.chars().all(|c| c == ' ');
                in_comment = Some(starts_line);
                idx += rel_start + 4;
            } else {
                visible.push_str(&line[idx..]);
                break;
            }
        }
        in_paragraph = line_starts_or_continues_paragraph(&visible, in_comment.is_some());
        out_lines.push(visible);
    }

    out_lines.join("\n")
}

/// `.github/PULL_REQUEST_TEMPLATE.md` §4·§6 체크박스 자리표시자(정규화: 소문자).
/// 미체크 체크박스는 목록 마커(`-`, `*`, `+`, 순서 목록) 변형과 무관하게 실질 내용으로
/// 인정하지 않는다(`#1073` NB-2).
const TEMPLATE_CHECKBOX_PLACEHOLDERS: &[&str] = &[
    "inv-01 single-schema preserved",
    "inv-02 article/paragraph/item/mok & amount/duration units preserved",
    "inv-03 no vacuous pass (no 0-row comparison, self-cache comparison, or empty-input pass)",
    "inv-04~05 envelope immutability & no proviso/addendum/deleted/expiry context shadowing or leak",
    "inv-06 determinism (timezone, ordering, calendar validity) verified",
    "inv-10 negative and positive control test pair included",
    "no secrets, oc keys, or raw law xml dumps",
    "no private server ips, internal infrastructure paths, or private hostnames/ports",
    "no unnecessary @mention spam",
    "no unnecessary `@mention` spam",
];

/// 목록 마커(`-`, `*`, `+`, 순서 목록 `1.`/`1)`)를 벗겨 본문을 돌려준다.
fn strip_list_marker(t: &str) -> &str {
    if let Some(rest) = t.strip_prefix(['-', '*', '+']) {
        return rest.trim_start();
    }
    let digits = t.bytes().take_while(|b| b.is_ascii_digit()).count();
    if (1..=9).contains(&digits) {
        let rest = &t[digits..];
        if let Some(after) = rest.strip_prefix('.').or_else(|| rest.strip_prefix(')')) {
            if after.is_empty() || after.starts_with([' ', '\t']) {
                return after.trim_start();
            }
        }
    }
    t
}

/// 목록 마커를 뗀 텍스트에서 깃허브 작업 목록 체크박스(`[ ]`/`[x]`/`[X]`)를 분리한다.
/// 반환값은 `(미체크 여부, 체크박스 뒤 본문)`이며, 체크박스가 없으면 `(false, 원문)`이다.
fn split_task_checkbox(t: &str) -> (bool, &str) {
    for (marker, unchecked) in [("[ ]", true), ("[x]", false), ("[X]", false)] {
        if let Some(rest) = t.strip_prefix(marker) {
            if rest.is_empty() || rest.starts_with([' ', '\t']) {
                return (unchecked, rest.trim_start());
            }
        }
    }
    (false, t)
}

/// 인용(`>`)·목록 컨테이너 접두사를 반복해서 벗긴다. `> - [ ] ...`(인용 목록),
/// `- - [ ] ...`(중첩 목록), `>> - [ ] ...`처럼 컨테이너 안에 넣은 미체크 템플릿
/// 체크박스가 자리표시자 대조를 건너뛰지 못하게 한다(`#1073` NB-1 잔여).
fn strip_container_prefixes(mut t: &str) -> &str {
    loop {
        let cur = t.trim_start();
        if let Some(rest) = cur.strip_prefix('>') {
            t = rest;
            continue;
        }
        let after_marker = strip_list_marker(cur);
        if after_marker.len() != cur.len() {
            t = after_marker;
            continue;
        }
        return cur;
    }
}

/// 템플릿 기본 줄(`-`, `- Issue: Closes #`, `- Mission Track:` 등)만 남았는지 판별한다.
fn is_substantive_section_line(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return false;
    }
    // 미체크 체크박스(`- [ ]`·`* [ ]`·`+ [ ]`·`1. [ ]` 등 마커 변형과 인용·중첩 목록
    // 컨테이너 변형 포함)만 템플릿 자리표시자로 본다. 저자가 체크(`[x]`/`[X]`)한 항목은
    // 그 자체로 확인 내용이므로 실질 내용으로 인정한다(`#1073` NB-2).
    let after_marker = strip_container_prefixes(t);
    let (unchecked_template_box, normalized) = split_task_checkbox(after_marker);
    if normalized.is_empty() {
        return false;
    }
    // 미작성 템플릿 자리표시자 줄은 실질 내용으로 인정하지 않는다.
    let lower = normalized.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "issue: closes #"
            | "closes #"
            | "fixes #"
            | "refs #"
            | "mission track:"
            | "mission track: m0 | m1 | m2 | m3 | m4"
            | "what changed (1-2 lines):"
            | "what changed (1–2 lines):"
            | "key risk / trade-off (1-2 lines):"
            | "key risk / trade-off (1–2 lines):"
            | "focus review on (file/line):"
            | "commands run:"
            | "summary of results:"
    ) {
        return false;
    }
    if unchecked_template_box && TEMPLATE_CHECKBOX_PLACEHOLDERS.contains(&lower.as_str()) {
        return false;
    }
    normalized.chars().any(|c| c.is_alphanumeric())
}

/// 저장소에 정의된 실제 정준 `mission:*` 라벨 허용 목록(`#1073` NB-1, `#1085`, `#1088` NB-1).
pub const ALLOWED_MISSION_LABELS: &[&str] = &[
    "mission:M0-spec",
    "mission:M1-statute",
    "mission:M2-judgment",
    "mission:M3-enacted",
    "mission:M4-bill",
];

pub fn is_valid_mission_label(label: &str) -> bool {
    ALLOWED_MISSION_LABELS.contains(&label)
}

/// 인라인 코드 구간(백틱 런 쌍 사이)을 비공백 구분자(` ; `)로 치환해 제거한다(`#1073` NB-1, `#1088` BLK-1).
/// 양쪽 텍스트가 접합해 평문 이슈 참조를 위조하지 못하게 하고, 닫히지 않은 백틱은 끝까지
/// 제거한다(fail-closed, `INV-03`).
fn strip_inline_code(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '`' {
            out.push(ch);
            continue;
        }
        let mut run = 1usize;
        while chars.peek() == Some(&'`') {
            chars.next();
            run += 1;
        }
        let mut closed = false;
        while let Some(c) = chars.next() {
            if c == '`' {
                let mut n = 1usize;
                while chars.peek() == Some(&'`') {
                    chars.next();
                    n += 1;
                }
                if n == run {
                    closed = true;
                    break;
                }
            }
        }
        out.push_str(" ; ");
        if !closed {
            break;
        }
    }
    out
}

pub fn validate_pr(body: &str, labels: &[String]) -> Vec<String> {
    let mut errors = Vec::new();
    let visible = strip_fences_and_comments(body);
    let lines: Vec<&str> = visible.lines().collect();

    // `## ` 2단계 헤더 위치를 순서대로 수집한다.
    let mut h2_headings: Vec<(usize, &str)> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        // CommonMark ATX 헤더는 선행 ASCII 공백(`' '`) 최대 3칸만 허용한다(#1085 NB2, #1088 NB-2).
        // 4칸 이상 들여쓰기·탭·NBSP 등 유니코드 공백 선행 헤더는 헤더로 보지 않는다(`#1073` NB-1).
        let after_spaces = line.trim_start_matches(' ');
        let leading_ascii_spaces = line.len() - after_spaces.len();
        if leading_ascii_spaces >= 4 {
            continue;
        }
        let t = after_spaces.trim_end_matches([' ', '\t']);
        if t.starts_with("## ") {
            h2_headings.push((idx, t));
        }
    }

    let mut matched_positions: Vec<(usize, usize)> = Vec::new();
    for &req in REQUIRED_SECTIONS {
        let matches: Vec<(usize, usize)> = h2_headings
            .iter()
            .enumerate()
            .filter(|(_, (_, h))| *h == req)
            .map(|(h_ord, (line_idx, _))| (h_ord, *line_idx))
            .collect();
        match matches.as_slice() {
            [] => errors.push(format!("PR body missing required section `{req}`")),
            [(h_ord, line_idx)] => matched_positions.push((*h_ord, *line_idx)),
            _ => errors.push(format!(
                "PR body contains duplicate required section `{req}` (expected once)"
            )),
        }
    }

    if errors.iter().any(|e| e.contains("missing required section"))
        && LEGACY_SECTIONS
            .iter()
            .any(|legacy| h2_headings.iter().any(|(_, h)| h == legacy))
    {
        errors.push(
            "detected legacy `## Summary`/`## Motivation` headers; `docs/agents/PR_RULES.md` §2 requires `## 1. Issue & Mission` .. `## 6. Security / Mention Clean`"
                .to_string(),
        );
    }

    if matched_positions.len() == REQUIRED_SECTIONS.len() {
        for pair in matched_positions.windows(2) {
            if pair[0].0 > pair[1].0 {
                errors.push(
                    "PR body required sections are out of canonical `docs/agents/PR_RULES.md` §2 order (1..6)"
                        .to_string(),
                );
                break;
            }
        }
    }

    // 발견된 각 필수 섹션에 실질 본문이 있는지 확인한다.
    for (h_ord, start_line) in &matched_positions {
        let sec_title = h2_headings[*h_ord].1;
        let end_line = h2_headings
            .get(h_ord + 1)
            .map(|(l, _)| *l)
            .unwrap_or(lines.len());
        let has_content = lines[start_line + 1..end_line]
            .iter()
            .any(|l| is_substantive_section_line(l));
        if !has_content {
            errors.push(format!(
                "PR section `{sec_title}` has no substantive content (empty or unfilled template)"
            ));
        }
    }

    // 인라인 코드(`Fixes #1`) 안의 참조는 평문 참조로 보지 않는다(#1073 NB-1, #1085 NB2).
    if !ISSUE_LINK_RE.is_match(&strip_inline_code(&visible)) {
        errors.push(
            "PR body missing issue reference (`Fixes #<n>`, `Closes #<n>`, or `Refs #<n>`)"
                .to_string(),
        );
    }

    if !labels.iter().any(|l| is_valid_mission_label(l)) {
        errors.push(
            "PR missing mission label (`mission:*`, e.g. `mission:M0-spec`)"
                .to_string(),
        );
    }

    errors
}

pub fn validate_event_json(val: &Value) -> Result<(), Vec<String>> {
    let Some(pr_val) = val.get("pull_request") else {
        return Err(vec![
            "event payload missing `pull_request` object (refusing silent SKIP, INV-03)"
                .to_string(),
        ]);
    };
    let Some(pr) = pr_val.as_object() else {
        return Err(vec![
            "event payload `pull_request` field is not a JSON object".to_string(),
        ]);
    };

    let mut errors = Vec::new();
    let body = match pr.get("body") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => {
            errors.push("event payload `pull_request.body` must be a string or null".to_string());
            ""
        }
    };

    let mut labels = Vec::new();
    match pr.get("labels") {
        None | Some(Value::Null) => {}
        Some(Value::Array(arr)) => {
            for (idx, item) in arr.iter().enumerate() {
                match item.get("name").and_then(Value::as_str) {
                    Some(name) => labels.push(name.to_string()),
                    None => errors.push(format!(
                        "event payload `pull_request.labels[{idx}]` missing string `name`"
                    )),
                }
            }
        }
        Some(_) => {
            errors.push("event payload `pull_request.labels` must be an array".to_string());
        }
    }

    errors.extend(validate_pr(body, &labels));
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn read_bounded_utf8(path: &Path) -> Result<String, String> {
    let f = File::open(path).map_err(|e| format!("failed to open {}: {e}", path.display()))?;
    if let Ok(meta) = f.metadata() {
        if meta.is_dir() {
            return Err(format!("{} is a directory, expected JSON file", path.display()));
        }
        if meta.len() > MAX_EVENT_BYTES {
            return Err(format!(
                "{} exceeds {} bytes limit ({} bytes)",
                path.display(),
                MAX_EVENT_BYTES,
                meta.len()
            ));
        }
    }
    let mut buf = Vec::new();
    f.take(MAX_EVENT_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    if buf.len() as u64 > MAX_EVENT_BYTES {
        return Err(format!(
            "{} exceeds {} bytes limit",
            path.display(),
            MAX_EVENT_BYTES
        ));
    }
    if buf.is_empty() {
        return Err(format!("{} is empty", path.display()));
    }
    String::from_utf8(buf).map_err(|e| format!("{} is not valid UTF-8: {e}", path.display()))
}

pub fn check_event_file(path: &Path) -> Result<(), Vec<String>> {
    let raw = read_bounded_utf8(path).map_err(|e| vec![e])?;
    let val: Value = serde_json::from_str(&raw)
        .map_err(|e| vec![format!("invalid JSON in {}: {e}", path.display())])?;
    validate_event_json(&val)
}

pub fn self_test() -> i32 {
    let compliant_1051 = serde_json::json!({
        "action": "opened",
        "pull_request": {
            "number": 1051,
            "labels": [{"name": "mission:M0-spec"}],
            "body": "## 1. Issue & Mission\n- Issue: Fixes #1050 (Refs #1031, #1046)\n- Mission Track: M0\n\n## 2. 30s Human Review Brief\n- What changed: moved the Korean resolution-breakdown slot after WARNING/NOTE boxes.\n- Key risk / trade-off: none to generated content.\n- Focus review on: `README.md` and `crates/klaw-tools/src/readme_sync.rs`.\n\n## 3. Spec Impact\n- None.\n\n## 4. Silent-Bug Checklist\n- [x] INV-01 single-schema: no schema change\n- [x] INV-03 no vacuous pass\n- [x] INV-10 negative/positive pair included\n\n## 5. Verification Evidence\n- `cargo test --locked -p klaw-tools` -> passed\n\n## 6. Security / Mention Clean\n- [x] No secrets, private IPs, or @mention spam\n"
        }
    });
    if let Err(errs) = validate_event_json(&compliant_1051) {
        eprintln!("pr-check self-test FAIL (positive control #1051 rejected): {errs:?}");
        return 1;
    }

    let noncompliant_1071 = serde_json::json!({
        "action": "opened",
        "pull_request": {
            "number": 1071,
            "labels": [],
            "body": "compute_stage_base_sigs 테스트 호출에 test_pack_sources 적용"
        }
    });
    match validate_event_json(&noncompliant_1071) {
        Ok(()) => {
            eprintln!("pr-check self-test FAIL (negative control #1071 unexpectedly passed)");
            return 1;
        }
        Err(errs) => {
            if errs.len() < 8 {
                eprintln!(
                    "pr-check self-test FAIL (expected >=8 violations on #1071 fixture, got {}): {errs:?}",
                    errs.len()
                );
                return 1;
            }
        }
    }

    println!("pr-check self-test OK (positive #1051 + negative #1071 verified)");
    0
}

pub fn run(args: &[String]) -> i32 {
    if args.len() == 1 && matches!(args[0].as_str(), "-h" | "--help") {
        usage();
        return 0;
    }
    if args.iter().any(|a| matches!(a.as_str(), "-h" | "--help")) {
        eprintln!("pr-check: --help 뒤 여분 인자는 허용되지 않습니다");
        usage();
        return 2;
    }

    let mut event_path: Option<String> = None;
    let mut run_self_test = false;
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--self-test" {
            run_self_test = true;
            i += 1;
        } else if arg == "--event" {
            let Some(val) = args.get(i + 1) else {
                eprintln!("pr-check: --event 에 파일 경로 값이 없습니다");
                usage();
                return 2;
            };
            if event_path.is_some() {
                eprintln!("pr-check: --event 가 중복 지정되었습니다");
                usage();
                return 2;
            }
            event_path = Some(val.clone());
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--event=") {
            if event_path.is_some() {
                eprintln!("pr-check: --event 가 중복 지정되었습니다");
                usage();
                return 2;
            }
            event_path = Some(val.to_string());
            i += 1;
        } else {
            eprintln!("pr-check: 알 수 없는 인자: {arg}");
            usage();
            return 2;
        }
    }

    if run_self_test {
        if event_path.is_some() {
            eprintln!("pr-check: --self-test 와 --event 는 함께 쓸 수 없습니다");
            usage();
            return 2;
        }
        return self_test();
    }

    let Some(path_str) = event_path else {
        eprintln!("pr-check: --event <GITHUB_EVENT_PATH> 인자가 필요합니다 (침묵 SKIP 금지, INV-03)");
        usage();
        return 2;
    };
    if path_str.trim().is_empty() {
        eprintln!("pr-check: --event 경로가 비어 있습니다 (INV-03)");
        usage();
        return 2;
    }

    match check_event_file(Path::new(&path_str)) {
        Ok(()) => {
            println!("pr-check OK");
            0
        }
        Err(errors) => {
            for e in errors {
                eprintln!("FAIL: {e}");
            }
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn compliant_body_1051() -> String {
        concat!(
            "## 1. Issue & Mission\n",
            "- Issue: Fixes #1050 (Refs #1031, #1046)\n",
            "- Mission Track: M0\n\n",
            "## 2. 30s Human Review Brief\n",
            "- What changed: moved Korean resolution-breakdown `<details>` slot after WARNING/NOTE boxes.\n",
            "- Key risk / trade-off: none to generated content.\n",
            "- Focus review on: `README.md` and `crates/klaw-tools/src/readme_sync.rs`.\n\n",
            "## 3. Spec Impact\n",
            "- None. No schema, IR, CLI, or contract changes.\n\n",
            "## 4. Silent-Bug Checklist\n",
            "- [x] INV-01 single-schema: no schema change\n",
            "- [x] INV-02 unit preservation: unchanged\n",
            "- [x] INV-03 no vacuous pass\n",
            "- [x] INV-04~05 envelope/context: not applicable\n",
            "- [x] INV-06 determinism: not applicable\n",
            "- [x] INV-10 negative/positive pair included\n\n",
            "## 5. Verification Evidence\n",
            "- `cargo test --locked -p klaw-tools` -> passed\n\n",
            "## 6. Security / Mention Clean\n",
            "- [x] No secrets, OC keys, or raw law XML dumps\n",
            "- [x] No private server IPs, internal paths, or hostnames\n",
            "- [x] No unnecessary @mentions\n",
        )
        .to_string()
    }

    #[test]
    fn inv10_positive_compliant_pr_1051_and_refs_variants_pass() {
        let labels = vec!["mission:M0-spec".to_string()];
        let errs = validate_pr(&compliant_body_1051(), &labels);
        assert!(errs.is_empty(), "compliant #1051 PR must pass: {errs:?}");

        // `Closes #<n>` 및 `Refs owner/repo#<n>` 형식도 정상 통과해야 한다.
        let closes_body =
            compliant_body_1051().replace("Fixes #1050 (Refs #1031, #1046)", "Closes #1073");
        assert!(validate_pr(&closes_body, &labels).is_empty());

        let refs_body = compliant_body_1051().replace(
            "Fixes #1050 (Refs #1031, #1046)",
            "Refs klaw-lean4/klaw-lean4#1066",
        );
        assert!(validate_pr(&refs_body, &["mission:M1-statute".to_string()]).is_empty());
        assert_eq!(self_test(), 0);
    }

    #[test]
    fn inv10_negative_pr_1071_one_line_body_and_empty_labels_fails() {
        let ev = serde_json::json!({
            "action": "opened",
            "pull_request": {
                "number": 1071,
                "body": "compute_stage_base_sigs 테스트 호출에 test_pack_sources 적용",
                "labels": []
            }
        });
        let errs = validate_event_json(&ev).expect_err("#1071 fixture must fail");
        for sec in REQUIRED_SECTIONS {
            assert!(
                errs.iter().any(|e| e.contains(sec)),
                "expected missing section error for {sec}, got: {errs:?}"
            );
        }
        assert!(errs.iter().any(|e| e.contains("missing issue reference")));
        assert!(errs.iter().any(|e| e.contains("missing mission label")));
    }

    #[test]
    fn inv10_negative_missing_each_section_out_of_order_duplicate_and_legacy_headers_fail() {
        let labels = vec!["mission:M0-spec".to_string()];
        let base = compliant_body_1051();

        for &sec in REQUIRED_SECTIONS {
            let mutated = base.replace(sec, "### Removed Heading");
            let errs = validate_pr(&mutated, &labels);
            assert!(
                errs.iter().any(|e| e.contains(sec)),
                "removing `{sec}` must fail: {errs:?}"
            );
        }

        // 섹션 순서 역전 거부
        let swapped = base
            .replace("## 2. 30s Human Review Brief", "## __TMP__")
            .replace("## 3. Spec Impact", "## 2. 30s Human Review Brief")
            .replace("## __TMP__", "## 3. Spec Impact");
        let errs_order = validate_pr(&swapped, &labels);
        assert!(
            errs_order.iter().any(|e| e.contains("out of canonical")),
            "out-of-order sections must fail: {errs_order:?}"
        );

        // 중복 섹션 거부
        let dup = format!("{base}\n## 3. Spec Impact\n- Extra duplicate\n");
        let errs_dup = validate_pr(&dup, &labels);
        assert!(
            errs_dup.iter().any(|e| e.contains("duplicate required section")),
            "duplicate required section must fail: {errs_dup:?}"
        );

        // 레거시 `klaw-spec@v0.1.0` 6섹션 템플릿은 거부하고 정준 섹션 안내를 출력한다.
        let legacy = "## Summary\nx\n## Motivation\ny\n## Changes\nz\n## Verification\nok\n## Risk\nlow\n## Checklist\n- [x] ok\nFixes #1073\n";
        let errs_legacy = validate_pr(legacy, &labels);
        assert!(
            errs_legacy.iter().any(|e| e.contains("legacy `## Summary`")),
            "legacy 6-section template must fail with guidance: {errs_legacy:?}"
        );
    }

    #[test]
    fn inv10_negative_missing_label_missing_issue_link_and_comment_or_fence_spoofing_fail() {
        let base = compliant_body_1051();

        // 1. mission 라벨 누락 및 빈 접미사(`mission:`) 거부
        assert!(validate_pr(&base, &[])
            .iter()
            .any(|e| e.contains("missing mission label")));
        assert!(validate_pr(&base, &["bug".to_string(), "mission:".to_string()])
            .iter()
            .any(|e| e.contains("missing mission label")));

        // 2. 이슈 참조 누락 및 `#0` 거부
        let no_ref = base.replace("Fixes #1050 (Refs #1031, #1046)", "None");
        assert!(validate_pr(&no_ref, &["mission:M0-spec".to_string()])
            .iter()
            .any(|e| e.contains("missing issue reference")));
        let zero_ref = base.replace("Fixes #1050 (Refs #1031, #1046)", "Fixes #0");
        assert!(validate_pr(&zero_ref, &["mission:M0-spec".to_string()])
            .iter()
            .any(|e| e.contains("missing issue reference")));

        // 3. HTML 주석 또는 코드블록 내부에 숨긴 섹션·이슈 링크 우회 차단
        let spoofed = format!(
            "{}\n<!--\n## 6. Security / Mention Clean\nFixes #1050\n-->\n```markdown\n## 6. Security / Mention Clean\nFixes #1050\n```\n",
            no_ref.replace("## 6. Security / Mention Clean\n- [x] No secrets, OC keys, or raw law XML dumps\n- [x] No private server IPs, internal paths, or hostnames\n- [x] No unnecessary @mentions\n", "")
        );
        let spoof_errs = validate_pr(&spoofed, &["mission:M0-spec".to_string()]);
        assert!(
            spoof_errs
                .iter()
                .any(|e| e.contains("## 6. Security / Mention Clean")),
            "fenced/commented section must not satisfy gate: {spoof_errs:?}"
        );
        assert!(
            spoof_errs
                .iter()
                .any(|e| e.contains("missing issue reference")),
            "fenced/commented Fixes #N must not satisfy gate: {spoof_errs:?}"
        );
    }

    fn replace_sections_4_and_6(base: &str, sec4: &str, sec6: &str) -> String {
        let start4 = base.find("## 4. Silent-Bug Checklist").unwrap();
        let start5 = base.find("## 5. Verification Evidence").unwrap();
        let start6 = base.find("## 6. Security / Mention Clean").unwrap();
        let mut out = String::new();
        out.push_str(&base[..start4]);
        out.push_str("## 4. Silent-Bug Checklist\n");
        out.push_str(sec4);
        out.push_str(&base[start5..start6]);
        out.push_str("## 6. Security / Mention Clean\n");
        out.push_str(sec6);
        out
    }

    #[test]
    fn inv10_1073_nb1_issue_ref_heading_and_mission_label_bypass_fail() {
        let labels = vec!["mission:M0-spec".to_string()];
        let base = compliant_body_1051();

        // (a) 인라인 코드 안의 이슈 참조만으로는 부족하다.
        let inline_only = base.replace("Fixes #1050 (Refs #1031, #1046)", "`Fixes #1050`");
        assert!(validate_pr(&inline_only, &labels)
            .iter()
            .any(|e| e.contains("missing issue reference")));
        // 인라인 코드 제거 구간 양쪽 접합 우회도 거부한다.
        for spliced in ["Fix`x`es #1050", "Fixes #`x`1050", "Fixes `x` #1050"] {
            let spoof = base.replace("Fixes #1050 (Refs #1031, #1046)", spliced);
            assert!(
                validate_pr(&spoof, &labels)
                    .iter()
                    .any(|e| e.contains("missing issue reference")),
                "spliced inline-code issue ref must fail: {spliced}"
            );
        }
        // 인라인 코드에 인접한 평문 이슈 참조는 정상 통과한다.
        for adjacent in [
            "`note` Fixes #1050",
            "`note`Fixes #1050",
            "Fixes #1050`note`",
        ] {
            let ok = base.replace("Fixes #1050 (Refs #1031, #1046)", adjacent);
            assert!(
                validate_pr(&ok, &labels).is_empty(),
                "adjacent plain issue ref must pass: {adjacent}"
            );
        }

        // (b) 4칸·탭·NBSP 선행 헤더와 NBSP 후행 헤더는 헤더가 아니다.
        for prefix in ["    ", "\t", "\u{00A0}", " \u{00A0}", "\u{2003}"] {
            let bad = base.replace(
                "## 1. Issue & Mission",
                &format!("{prefix}## 1. Issue & Mission"),
            );
            assert!(
                validate_pr(&bad, &labels)
                    .iter()
                    .any(|e| e.contains("## 1. Issue & Mission")),
                "non-ATX leading whitespace heading must fail: {prefix:?}"
            );
        }
        let trailing_nbsp = base.replace("## 1. Issue & Mission", "## 1. Issue & Mission\u{00A0}");
        assert!(validate_pr(&trailing_nbsp, &labels)
            .iter()
            .any(|e| e.contains("## 1. Issue & Mission")));
        // 3칸 ASCII 들여쓰기와 후행 ASCII 공백/탭은 정상 헤더다.
        let three_space = base.replace("## 1. Issue & Mission", "   ## 1. Issue & Mission");
        assert!(validate_pr(&three_space, &labels).is_empty());
        let trailing_ascii = base.replace("## 1. Issue & Mission", "## 1. Issue & Mission \t ");
        assert!(validate_pr(&trailing_ascii, &labels).is_empty());

        // (c) `mission:*` 는 저장소에 실제 정의된 정준 5종만 허용한다.
        for label in ALLOWED_MISSION_LABELS {
            assert!(
                validate_pr(&base, &[(*label).to_string()]).is_empty(),
                "{label} must pass"
            );
        }
        for bad_label in [
            "mission:TODO",
            "mission:ZZZ-junk",
            "mission:M0",
            "mission:M99-foo",
        ] {
            assert!(
                validate_pr(&base, &[bad_label.to_string()])
                    .iter()
                    .any(|e| e.contains("missing mission label")),
                "{bad_label} must be rejected"
            );
        }

        // (d) HTML 주석 뒤에 붙은 헤더(`<!--x-->## 1.`)는 CommonMark상 HTML 블록에 숨겨진다.
        for commented in [
            "<!--x-->## 1. Issue & Mission",
            "<!--\n-->## 1. Issue & Mission",
        ] {
            let bad = base.replace("## 1. Issue & Mission", commented);
            assert!(
                validate_pr(&bad, &labels)
                    .iter()
                    .any(|e| e.contains("## 1. Issue & Mission")),
                "comment-prefixed heading must fail: {commented:?}"
            );
        }
        // 정상 헤더 뒤의 인라인 HTML 주석은 헤더 인식을 방해하지 않는다.
        let inline_comment_after = base.replace(
            "## 1. Issue & Mission",
            "## 1. Issue & Mission <!-- note -->",
        );
        assert!(validate_pr(&inline_comment_after, &labels).is_empty());
    }

    #[test]
    fn inv10_1073_nb2_unchecked_template_checkbox_placeholders_are_not_substantive() {
        let labels = vec!["mission:M0-spec".to_string()];
        let base = compliant_body_1051();
        let template_lines = [
            "- [ ] INV-01 single-schema preserved",
            "- [ ] INV-02 article/paragraph/item/mok & amount/duration units preserved",
            "- [ ] INV-03 no vacuous pass (no 0-row comparison, self-cache comparison, or empty-input pass)",
            "- [ ] INV-04~05 envelope immutability & no proviso/addendum/deleted/expiry context shadowing or leak",
            "- [ ] INV-06 determinism (timezone, ordering, calendar validity) verified",
            "- [ ] INV-10 negative and positive control test pair included",
            "- [ ] No secrets, OC keys, or raw law XML dumps",
            "- [ ] No private server IPs, internal infrastructure paths, or private hostnames/ports",
            "- [ ] No unnecessary `@mention` spam",
        ];
        // 미체크 템플릿 체크박스만 남긴 §4·§6 은 미작성으로 거부된다.
        let sec4_unchecked = template_lines[..6]
            .iter()
            .map(|l| format!("{l}\n"))
            .collect::<String>();
        let sec6_unchecked = template_lines[6..]
            .iter()
            .map(|l| format!("{l}\n"))
            .collect::<String>();
        let unfilled = replace_sections_4_and_6(&base, &sec4_unchecked, &sec6_unchecked);
        let errs = validate_pr(&unfilled, &labels);
        assert!(
            errs.iter()
                .any(|e| e.contains("## 4. Silent-Bug Checklist")),
            "unchecked §4 template checklist must not pass: {errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.contains("## 6. Security / Mention Clean")),
            "unchecked §6 template checklist must not pass: {errs:?}"
        );
        // 각 템플릿 체크박스 줄 단독으로도 미체크면 실질 내용이 아니다.
        for line in template_lines {
            let single =
                replace_sections_4_and_6(&base, &format!("{line}\n"), &format!("{line}\n"));
            let single_errs = validate_pr(&single, &labels);
            assert!(
                single_errs
                    .iter()
                    .any(|e| e.contains("## 4. Silent-Bug Checklist")),
                "unchecked template line must not be substantive: {line}"
            );
        }
        // 저자가 체크(`- [x]`)한 템플릿 체크박스는 확인 내용으로 인정된다(라이브 PR #1121 §6 형태).
        let sec4_checked = template_lines[..6]
            .iter()
            .map(|l| format!("{}\n", l.replace("- [ ]", "- [x]")))
            .collect::<String>();
        let sec6_checked = template_lines[6..]
            .iter()
            .map(|l| format!("{}\n", l.replace("- [ ]", "- [x]")))
            .collect::<String>();
        let filled = replace_sections_4_and_6(&base, &sec4_checked, &sec6_checked);
        let filled_errs = validate_pr(&filled, &labels);
        assert!(
            filled_errs.is_empty(),
            "checked template checklist must pass: {filled_errs:?}"
        );
    }

    #[test]
    fn inv10_1085_nb2_inline_code_indented_heading_and_mission_suffix_gaps_fail() {
        let base = compliant_body_1051();

        // 양성: 저장소 실제 정준 mission 라벨 5종은 모두 통과한다(#1088 NB-1).
        for label in ALLOWED_MISSION_LABELS {
            assert!(
                validate_pr(&base, &[(*label).to_string()]).is_empty(),
                "{label} must pass"
            );
        }
        // 음성: 미정의 번호·임의 접미사(`M0`, `M4`, `M5`, `M99-foo`, `M0-TODO`, `TODO`)는 모두 거부한다(#1088 NB-1).
        for bad_label in [
            "mission:TODO",
            "mission:M0",
            "mission:M4",
            "mission:M5",
            "mission:M99-foo",
            "mission:M0-TODO",
        ] {
            assert!(
                validate_pr(&base, &[bad_label.to_string()])
                    .iter()
                    .any(|e| e.contains("missing mission label")),
                "{bad_label} must be rejected"
            );
        }

        // 음성(#1088 BLK-1): 인라인 코드 제거 후 양쪽 문자열 접합 우회 3종을 모두 거부한다.
        for spliced in ["Fix`x`es #1050", "Fixes #`x`1050", "Fixes `x` #1050"] {
            let spoof = base.replace("Fixes #1050 (Refs #1031, #1046)", spliced);
            assert!(
                validate_pr(&spoof, &["mission:M0-spec".to_string()])
                    .iter()
                    .any(|e| e.contains("missing issue reference")),
                "spliced inline-code spoof must fail: {spliced}"
            );
        }
        // 양성(#1088 BLK-1): 인라인 코드 인접 평문 이슈 참조는 정상 통과한다.
        for adjacent_valid in [
            "`note` Fixes #1050",
            "`note`Fixes #1050",
            "Fixes #1050`note`",
        ] {
            let ok_body = base.replace("Fixes #1050 (Refs #1031, #1046)", adjacent_valid);
            assert!(
                validate_pr(&ok_body, &["mission:M0-spec".to_string()]).is_empty(),
                "adjacent plain issue ref must pass: {adjacent_valid}"
            );
        }

        // 음성(#1088 NB-2): NBSP(U+00A0)·EM SPACE(U+2003)·FF(U+000C)·탭 선행/후행 헤더는 모두 거부한다.
        for ws_prefix in ["\u{00A0}", " \u{00A0}", "\u{2003}", "\u{000C}", "\t"] {
            let bad_hdr = base.replace(
                "## 1. Issue & Mission",
                &format!("{ws_prefix}## 1. Issue & Mission"),
            );
            assert!(
                validate_pr(&bad_hdr, &["mission:M0-spec".to_string()])
                    .iter()
                    .any(|e| e.contains("## 1. Issue & Mission")),
                "non-ASCII/tab leading whitespace heading must fail: {ws_prefix:?}"
            );
        }
        let trailing_nbsp = base.replace("## 1. Issue & Mission", "## 1. Issue & Mission\u{00A0}");
        assert!(
            validate_pr(&trailing_nbsp, &["mission:M0-spec".to_string()])
                .iter()
                .any(|e| e.contains("## 1. Issue & Mission")),
            "trailing NBSP heading must fail"
        );
        let trailing_ascii_ws =
            base.replace("## 1. Issue & Mission", "## 1. Issue & Mission \t ");
        assert!(validate_pr(&trailing_ascii_ws, &["mission:M0-spec".to_string()]).is_empty());

        // 양성: 3칸 들여쓴 헤더는 여전히 헤더로 인정한다.
        let three_space = base.replace("## 1. Issue & Mission", "   ## 1. Issue & Mission");
        assert!(validate_pr(&three_space, &["mission:M0-spec".to_string()]).is_empty());
        // 음성: 4칸 들여쓴 헤더는 코드 블록이라 섹션으로 보지 않는다.
        let four_space = base.replace("## 1. Issue & Mission", "    ## 1. Issue & Mission");
        assert!(validate_pr(&four_space, &["mission:M0-spec".to_string()])
            .iter()
            .any(|e| e.contains("## 1. Issue & Mission")));

        // 음성: 인라인 코드 안의 이슈 참조만으로는 부족하다.
        let inline_only = base.replace("Fixes #1050 (Refs #1031, #1046)", "`Fixes #1050`");
        assert!(validate_pr(&inline_only, &["mission:M0-spec".to_string()])
            .iter()
            .any(|e| e.contains("missing issue reference")));
        // 양성: 평문 참조는 그대로 통과한다.
        assert!(validate_pr(&base, &["mission:M0-spec".to_string()]).is_empty());
    }

    #[test]
    fn inv03_cli_rejects_missing_event_flag_non_pr_payload_and_unfilled_template() {
        // `--event` 누락 시 침묵 SKIP(0) 이 아니라 종료 코드 2 로 실패해야 한다.
        assert_eq!(run(&[]), 2);
        assert_eq!(run(&["--event".to_string()]), 2);
        assert_eq!(run(&["--event".to_string(), "".to_string()]), 2);
        assert_eq!(
            run(&[
                "--self-test".to_string(),
                "--event".to_string(),
                "x.json".to_string()
            ]),
            2
        );

        // `pull_request` 키가 없는 이벤트 JSON 도 침묵 SKIP(0) 이 아니라 1 로 실패해야 한다.
        let dir = std::env::temp_dir().join(format!(
            "klaw_tools_pr_check_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();

        let push_ev = dir.join("push_event.json");
        fs::write(&push_ev, r#"{"ref":"refs/heads/develop"}"#).unwrap();
        assert_eq!(
            run(&["--event".to_string(), push_ev.to_str().unwrap().to_string()]),
            1
        );

        let ok_ev = dir.join("ok_1051.json");
        fs::write(
            &ok_ev,
            serde_json::to_vec(&serde_json::json!({
                "pull_request": {
                    "body": compliant_body_1051(),
                    "labels": [{"name": "mission:M0-spec"}]
                }
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            run(&["--event".to_string(), ok_ev.to_str().unwrap().to_string()]),
            0
        );

        // 저장소 실제 `.github/PULL_REQUEST_TEMPLATE.md` 미작성 원본은 그대로 통과하면 안 된다.
        let tpl_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap()
            .join(".github/PULL_REQUEST_TEMPLATE.md");
        let tpl_raw = fs::read_to_string(&tpl_path).expect("read PULL_REQUEST_TEMPLATE.md");
        for sec in REQUIRED_SECTIONS {
            assert!(
                tpl_raw.contains(sec),
                "PULL_REQUEST_TEMPLATE.md must contain `{sec}`"
            );
        }
        let tpl_errs = validate_pr(&tpl_raw, &["mission:M0-spec".to_string()]);
        assert!(
            !tpl_errs.is_empty(),
            "unfilled PULL_REQUEST_TEMPLATE.md must not pass pr-check without edits"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_1073_nb1_residual_indented_code_issue_ref_bypass_fails() {
        let labels = vec!["mission:M0-spec".to_string()];
        let base = compliant_body_1051();
        let no_ref = base.replace("Fixes #1050 (Refs #1031, #1046)", "None");

        // (1) 4칸·탭 들여쓴 코드 블록 안의 `Fixes #N`은 렌더링되지 않으므로 이슈 참조가 아니다.
        for (prefix, name) in [("    ", "4 spaces"), ("\t", "tab")] {
            let indented = no_ref.replace(
                "- Issue: None\n",
                &format!("- Issue: None\n\n{prefix}Fixes #1050\n"),
            );
            let errs = validate_pr(&indented, &labels);
            assert!(
                errs.iter().any(|e| e.contains("missing issue reference")),
                "indented code block issue ref must fail ({name}): {errs:?}"
            );
        }

        // 양성 대조: 평문 참조, 3칸 들여쓰기 문단 줄, 목록 항목의 4칸 지연 연속 줄은 렌더링되므로 통과한다.
        assert!(validate_pr(&base, &labels).is_empty());
        let three_space_ref =
            no_ref.replace("- Issue: None\n", "- Issue: None\n\n   Fixes #1050\n");
        assert!(
            validate_pr(&three_space_ref, &labels).is_empty(),
            "3-space paragraph line issue ref must pass"
        );
        let continuation_ref =
            no_ref.replace("- Issue: None\n", "- Issue: None\n    Fixes #1050\n");
        assert!(
            validate_pr(&continuation_ref, &labels).is_empty(),
            "4-space lazy continuation in list item must pass"
        );
    }

    #[test]
    fn inv10_1073_nb1_residual_html_block_heading_and_ref_bypass_fails() {
        let labels = vec!["mission:M0-spec".to_string()];
        let base = compliant_body_1051();
        let sec4_original = concat!(
            "## 4. Silent-Bug Checklist\n",
            "- [x] INV-01 single-schema: no schema change\n",
            "- [x] INV-02 unit preservation: unchanged\n",
            "- [x] INV-03 no vacuous pass\n",
            "- [x] INV-04~05 envelope/context: not applicable\n",
            "- [x] INV-06 determinism: not applicable\n",
            "- [x] INV-10 negative/positive pair included\n\n",
        );

        // (2) `<div>` HTML 블록(빈 줄 없음) 안의 헤더는 렌더링되지 않으므로 필수 섹션이 아니다.
        let html_hidden = base.replace(
            sec4_original,
            "<div>\n## 4. Silent-Bug Checklist\n- [x] INV-01 single-schema: no schema change\n</div>\n\n",
        );
        let errs = validate_pr(&html_hidden, &labels);
        assert!(
            errs.iter()
                .any(|e| e.contains("## 4. Silent-Bug Checklist")),
            "heading inside HTML block must fail: {errs:?}"
        );
        // `<details>` 안 헤더도 마찬가지다.
        let details_hidden = base.replace(
            sec4_original,
            "<details>\n<summary>x</summary>\n## 4. Silent-Bug Checklist\n- [x] ok\n</details>\n\n",
        );
        assert!(validate_pr(&details_hidden, &labels)
            .iter()
            .any(|e| e.contains("## 4. Silent-Bug Checklist")));
        // HTML 블록 안의 이슈 참조도 인정하지 않는다.
        let no_ref = base.replace("Fixes #1050 (Refs #1031, #1046)", "None");
        let html_ref = no_ref.replace(
            "- Issue: None\n",
            "- Issue: None\n\n<div>\nFixes #1050\n</div>\n",
        );
        assert!(validate_pr(&html_ref, &labels)
            .iter()
            .any(|e| e.contains("missing issue reference")));

        // 양성 대조: 빈 줄로 HTML 블록을 끝낸 뒤의 헤더·내용은 정상 인정된다.
        let closed_html = base.replace(
            sec4_original,
            "<details>\n<summary>checklist</summary>\n\n## 4. Silent-Bug Checklist\n- [x] INV-01 single-schema: no schema change\n</details>\n\n",
        );
        let closed_errs = validate_pr(&closed_html, &labels);
        assert!(
            closed_errs.is_empty(),
            "heading after blank line ending HTML block must pass: {closed_errs:?}"
        );
        // 인라인 HTML 언급은 문단 안에서 HTML 블록을 시작하지 않는다.
        let inline_html = base.replace(
            "moved Korean resolution-breakdown `<details>` slot after WARNING/NOTE boxes",
            "moved Korean resolution-breakdown slot after WARNING/NOTE boxes; see <details> usage",
        );
        assert!(validate_pr(&inline_html, &labels).is_empty());
    }

    #[test]
    fn inv10_1073_nb2_residual_checkbox_marker_variant_bypass_fails() {
        let labels = vec!["mission:M0-spec".to_string()];
        let base = compliant_body_1051();
        let template_lines = [
            "INV-01 single-schema preserved",
            "INV-02 article/paragraph/item/mok & amount/duration units preserved",
            "INV-03 no vacuous pass (no 0-row comparison, self-cache comparison, or empty-input pass)",
            "INV-04~05 envelope immutability & no proviso/addendum/deleted/expiry context shadowing or leak",
            "INV-06 determinism (timezone, ordering, calendar validity) verified",
            "INV-10 negative and positive control test pair included",
            "No secrets, OC keys, or raw law XML dumps",
            "No private server IPs, internal infrastructure paths, or private hostnames/ports",
            "No unnecessary `@mention` spam",
        ];
        // (3) `*`, `+`, 순서 목록 등 마커 변형의 미체크 템플릿 체크박스도 실질 내용이 아니다.
        for marker in ["*", "+", "1.", "1)"] {
            let sec4 = template_lines[..6]
                .iter()
                .map(|l| format!("{marker} [ ] {l}\n"))
                .collect::<String>();
            let sec6 = template_lines[6..]
                .iter()
                .map(|l| format!("{marker} [ ] {l}\n"))
                .collect::<String>();
            let body = replace_sections_4_and_6(&base, &sec4, &sec6);
            let errs = validate_pr(&body, &labels);
            assert!(
                errs.iter()
                    .any(|e| e.contains("## 4. Silent-Bug Checklist")),
                "unchecked `{marker}` §4 checklist must not pass: {errs:?}"
            );
            assert!(
                errs.iter()
                    .any(|e| e.contains("## 6. Security / Mention Clean")),
                "unchecked `{marker}` §6 checklist must not pass: {errs:?}"
            );
        }
        // 단일 줄 미체크 변형도 거부한다.
        for marker in ["*", "+", "1."] {
            let line = format!("{marker} [ ] No secrets, OC keys, or raw law XML dumps\n");
            let body = replace_sections_4_and_6(&base, &line, &line);
            assert!(validate_pr(&body, &labels)
                .iter()
                .any(|e| e.contains("## 4. Silent-Bug Checklist")));
        }
        // 양성 대조: 마커 변형이라도 체크(`[x]`/`[X]`)한 항목은 확인 내용으로 인정된다.
        for marker in ["*", "+", "1."] {
            let sec4 = format!("{marker} [x] INV-01 single-schema: no schema change\n");
            let sec6 = format!("{marker} [X] No secrets, OC keys, or raw law XML dumps\n");
            let body = replace_sections_4_and_6(&base, &sec4, &sec6);
            let errs = validate_pr(&body, &labels);
            assert!(
                errs.is_empty(),
                "checked `{marker}` checklist must pass: {errs:?}"
            );
        }
    }

    #[test]
    fn inv10_1073_nb2_residual_checkbox_container_variant_bypass_fails() {
        let labels = vec!["mission:M0-spec".to_string()];
        let base = compliant_body_1051();
        let sec4_line = "INV-01 single-schema preserved";
        let sec6_line = "No secrets, OC keys, or raw law XML dumps";
        // 인용·중첩 목록 컨테이너 안 미체크 템플릿 체크박스만으로 §4·§6을 채우면 거부된다.
        for container in ["> -", "- -", ">> -", "> > -", "- > -", "> 1.", "1. -", ">-"] {
            let sec4 = format!("{container} [ ] {sec4_line}\n");
            let sec6 = format!("{container} [ ] {sec6_line}\n");
            let body = replace_sections_4_and_6(&base, &sec4, &sec6);
            let errs = validate_pr(&body, &labels);
            assert!(
                errs.iter()
                    .any(|e| e.contains("## 4. Silent-Bug Checklist")),
                "unchecked `{container}` §4 container checklist must not pass: {errs:?}"
            );
            assert!(
                errs.iter()
                    .any(|e| e.contains("## 6. Security / Mention Clean")),
                "unchecked `{container}` §6 container checklist must not pass: {errs:?}"
            );
        }
        // 양성 대조: 컨테이너 안이라도 체크한 항목과 인용된 실질 내용은 인정된다.
        for container in ["> -", "- -"] {
            let sec4 = format!("{container} [x] INV-01 single-schema: no schema change\n");
            let sec6 = format!("{container} [X] {sec6_line}\n");
            let body = replace_sections_4_and_6(&base, &sec4, &sec6);
            let errs = validate_pr(&body, &labels);
            assert!(
                errs.is_empty(),
                "checked `{container}` container checklist must pass: {errs:?}"
            );
        }
        let quoted = replace_sections_4_and_6(
            &base,
            "> INV-01 single-schema: no schema change\n",
            "> No secrets or private infrastructure details in this PR\n",
        );
        assert!(
            validate_pr(&quoted, &labels).is_empty(),
            "quoted substantive content must pass"
        );
    }

    #[test]
    fn inv10_issue1159_pr_rules_doc_and_pr_check_required_sections_stay_in_sync() {
        let pr_rules_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/agents/PR_RULES.md");
        let doc = std::fs::read_to_string(&pr_rules_path)
            .expect("docs/agents/PR_RULES.md must be readable");
        let mut in_markdown_fence = false;
        let mut doc_sections: Vec<String> = Vec::new();
        for line in doc.lines() {
            let trimmed = line.trim();
            if !in_markdown_fence {
                if trimmed == "```markdown" {
                    in_markdown_fence = true;
                }
                continue;
            }
            if trimmed == "```" {
                break;
            }
            if trimmed.starts_with("## ") {
                doc_sections.push(trimmed.to_string());
            }
        }
        let expected: Vec<String> = REQUIRED_SECTIONS.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(
            doc_sections, expected,
            "PR_RULES.md §2 canonical 6-section template must match pr_check::REQUIRED_SECTIONS 1:1"
        );

        // 음성 대조: 게이트 도입 이전 구 템플릿(Human Review Brief / Spec Impact 누락)은 현재 게이트에서 거부된다.
        let labels = vec!["mission:M0-spec".to_string()];
        let legacy_1032_shape = "\
## Summary
- Refs #1159

## Changes
- Stage checkpoint probing & manifest persistence

## Verification
- cargo test --workspace

## Checklist
- [x] verified
";
        let errs = validate_pr(legacy_1032_shape, &labels);
        assert!(
            errs.iter().any(|e| e.contains("## 2. 30s Human Review Brief")),
            "missing Human Review Brief must be rejected: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| e.contains("## 3. Spec Impact")),
            "missing Spec Impact must be rejected: {errs:?}"
        );
    }
}
