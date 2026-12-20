//! 해설 문서(docs/guide) 형식·색인·신선도 검사 (`scripts/guide_check.py` Rust 포팅, #366).
//!
//! - `klaw-tools guide-check [--root DIR] [--write] [--check-pdf] [--strict] [--affected [BASE]]`
//! - 형식: 필수 칸의 비어 있지 않은 값, 실제 날짜(`updated`), 커밋 해시 모양(`basis_commit`),
//!   중복 키·장 id·order, 코드 블록 밖 `# 제목` 하나(머리말 `title` 과 같아야 함),
//!   저장소 루트 기준으로 정규화된 상대 경로인 `sources`(중복 금지)를 거부한다. (#712)
//! - 차례: 표지 쌍이 정확히 하나이고 `start` 가 `end` 보다 앞서야 하며, 제목은 표 셀에 맞게
//!   이스케이프하고 치환은 리터럴로 한다. (#712)
//! - 신선도: 같은 커밋의 장 수정으로 소스 변경을 면제하지 않고, 병합 커밋을 빼지 않으며,
//!   `git` 조회 실패를 "판정 불가" 경고로 드러낸다. (#712)
//! - `--affected` 는 커밋·스테이징·작업 트리·추적하지 않는 파일을 모두 본다. (#712)

use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const LANGS: [&str; 2] = ["ko", "en"];
const REQUIRED: [&str; 9] = [
    "id",
    "order",
    "lang",
    "title",
    "summary",
    "updated",
    "basis_commit",
    "sources",
    "keywords",
];
const TOC_START: &str = "<!-- guide-toc:start -->";
const TOC_END: &str = "<!-- guide-toc:end -->";

#[derive(Debug, Clone)]
pub struct Chapter {
    pub id: String,
    pub order: u32,
    pub title: String,
    pub summary: String,
    pub updated: String,
    pub basis_commit: String,
    pub sources: Vec<String>,
    pub keywords: Vec<String>,
    pub file: String,
    pub body: String,
}

#[derive(Debug, Clone)]
enum FmVal {
    Scalar(String),
    Int(u32),
    List(Vec<String>),
}

pub fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        None
    }
}

fn parse_scalar(raw: &str) -> FmVal {
    let v = raw.trim();
    if v.len() >= 2 {
        let b = v.as_bytes();
        if (b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\'') {
            return FmVal::Scalar(v[1..v.len() - 1].to_string());
        }
    }
    if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(n) = v.parse::<u32>() {
            return FmVal::Int(n);
        }
    }
    FmVal::Scalar(v.to_string())
}

#[cfg(test)]
fn scalar_str(val: &FmVal) -> Option<String> {
    match val {
        FmVal::Scalar(s) => Some(s.clone()),
        FmVal::Int(n) => Some(n.to_string()),
        FmVal::List(_) => None,
    }
}
/// 자식의 표준 입력에 `payload`를 전부 쓰면서 동시에 표준 출력을 읽는다.
/// 한쪽을 다 쓴 뒤 다른 쪽을 읽으면 파이프 버퍼(64KiB)를 넘는 순간 서로를 기다려 막힌다 (#911).
fn feed_stdin_while_waiting(
    mut child: std::process::Child,
    payload: Vec<u8>,
) -> std::io::Result<std::process::Output> {
    use std::io::Write;
    let writer = child.stdin.take().map(|mut stdin| {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&payload);
        })
    });
    let waited = child.wait_with_output();
    if let Some(w) = writer {
        let _ = w.join();
    }
    waited
}

fn parse_front_matter(text: &str) -> Result<Option<(HashMap<String, FmVal>, String)>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = text.lines().collect();
    // 시작·종료 줄은 `---`(줄 끝 공백·탭 허용)여야 한다. `----`·`---junk`·`--- id: x` 처럼
    // 첫 줄에 다른 내용이 붙은 경우를 머리말로 보고 첫 줄을 버리지 않는다.
    let is_fm_delim = |l: &str| l.trim_end_matches([' ', '\t', '\r']) == "---";
    if !lines.first().copied().is_some_and(is_fm_delim) {
        return Ok(None);
    }
    let Some(end) = (1..lines.len()).find(|&i| is_fm_delim(lines[i])) else {
        return Ok(None);
    };
    let item_re = Regex::new(r"^\s+-\s+(.*)$").unwrap();
    let kv_re = Regex::new(r"^([A-Za-z_][A-Za-z0-9_]*):\s*(.*)$").unwrap();
    let mut meta: HashMap<String, FmVal> = HashMap::new();
    let mut cur_key: Option<String> = None;

    for &ln in &lines[1..end] {
        let trimmed = ln.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(c) = item_re.captures(ln) {
            let item = match parse_scalar(&c[1]) {
                FmVal::Scalar(s) => s,
                FmVal::Int(n) => n.to_string(),
                FmVal::List(_) => String::new(),
            };
            let Some(k) = cur_key.clone() else {
                return Err(format!("머리말에서 키 없이 시작하는 목록 항목: {ln:?}"));
            };
            match meta.entry(k.clone()) {
                std::collections::hash_map::Entry::Occupied(mut e) => {
                    if let FmVal::List(v) = e.get_mut() {
                        v.push(item);
                    } else {
                        return Err(format!(
                            "머리말 칸 '{k}' 는 값이 있는 칸인데 목록 항목이 뒤따름"
                        ));
                    }
                }
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(FmVal::List(vec![item]));
                }
            }
            continue;
        }
        let Some(c) = kv_re.captures(ln) else {
            return Err(format!("머리말을 읽을 수 없는 줄: {ln:?}"));
        };
        let key = c[1].to_string();
        let val = &c[2];
        if meta.contains_key(&key) {
            return Err(format!("머리말에 같은 칸 '{key}' 이 두 번 나옴"));
        }
        if val.is_empty() {
            meta.insert(key.clone(), FmVal::List(Vec::new()));
        } else {
            meta.insert(key.clone(), parse_scalar(val));
        }
        cur_key = Some(key);
    }
    let body = lines[end + 1..]
        .join("\n")
        .trim_start_matches('\n')
        .to_string();
    Ok(Some((meta, body)))
}

fn valid_date(s: &str) -> bool {
    Regex::new(r"^\d{4}-\d{2}-\d{2}$").unwrap().is_match(s)
        && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

fn valid_basis_commit(s: &str) -> bool {
    (7..=40).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// CommonMark 코드 펜스 열기: 들여쓰기 0~3칸, 백틱/틸드 3개 이상.
/// 백틱 펜스의 정보 문자열에는 백틱이 올 수 없다.
pub(crate) fn fence_open_delim(line: &str) -> Option<(char, usize)> {
    let leading = line.bytes().take_while(|&b| b == b' ').count();
    if leading > 3 {
        return None;
    }
    let rest = &line[leading..];
    let ch = rest.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = rest.chars().take_while(|&c| c == ch).count();
    if count < 3 {
        return None;
    }
    if ch == '`' && rest[count..].contains('`') {
        return None;
    }
    Some((ch, count))
}

pub(crate) fn is_fence_close(line: &str, fch: char, fcnt: usize) -> bool {
    let leading = line.bytes().take_while(|&b| b == b' ').count();
    if leading > 3 {
        return false;
    }
    let rest = &line[leading..];
    let count = rest.chars().take_while(|&c| c == fch).count();
    count >= fcnt && rest[count..].trim().is_empty()
}

/// 인용 접두(`>`, 중첩 포함)를 뗀 줄 내용과 인용 깊이.
/// 펜스는 연 줄의 인용 깊이를 함께 기록해야 인용이 끝난 뒤에도 본문 펜스가 남지 않고,
/// 최상위 펜스 안의 인용 펜스 닫기 줄이 최상위 펜스를 조기 종료하지 않는다.
fn strip_blockquote_prefix_info(mut line: &str) -> (&str, usize) {
    let mut depth = 0usize;
    loop {
        let lead = line.bytes().take_while(|&b| b == b' ').count();
        if lead > 3 {
            break;
        }
        let rest = &line[lead..];
        if let Some(after) = rest.strip_prefix('>') {
            depth += 1;
            line = after.strip_prefix(' ').unwrap_or(after);
        } else {
            break;
        }
    }
    (line, depth)
}

/// 코드 펜스(``` / ~~~)와 들여쓴 코드 블록 밖의 줄을 본문 줄 번호(1부터)와 함께 돌려준다.
/// 코드 블록 안의 줄은 `None` 으로 남겨 앞뒤 줄이 Setext 제목으로 합쳐지지 않게 한다.
fn outside_code_block_lines_numbered(body: &str) -> Vec<(usize, Option<&str>)> {
    let mut out = Vec::new();
    let mut fence: Option<(char, usize, usize)> = None;
    let mut in_indented = false;
    let mut prev_blank = true;
    for (idx, ln) in body.lines().enumerate() {
        let line_no = idx + 1;
        let (bq, depth) = strip_blockquote_prefix_info(ln);
        if let Some((c, want, fdepth)) = fence {
            if fdepth > 0 && depth < fdepth {
                fence = None;
            } else {
                if depth == fdepth && is_fence_close(bq, c, want) {
                    fence = None;
                }
                out.push((line_no, None));
                prev_blank = false;
                continue;
            }
        }
        if in_indented {
            if ln.trim().is_empty() || leading_indent(ln).0 >= 4 {
                out.push((line_no, None));
                prev_blank = ln.trim().is_empty();
                continue;
            }
            in_indented = false;
        }
        if let Some((c, n)) = fence_open_delim(bq) {
            fence = Some((c, n, depth));
            out.push((line_no, None));
            prev_blank = false;
            continue;
        }
        if prev_blank && !ln.trim().is_empty() && leading_indent(ln).0 >= 4 {
            in_indented = true;
            out.push((line_no, None));
            prev_blank = false;
            continue;
        }
        prev_blank = ln.trim().is_empty();
        out.push((line_no, Some(ln)));
    }
    out
}

/// 코드 펜스(``` / ~~~)와 들여쓴 코드 블록 밖의 줄만 돌려준다.
/// 코드 블록이 있던 자리는 `None` 경계 하나로 남겨 앞뒤 줄이 Setext 제목으로 합쳐지지 않게 한다.
fn outside_code_block_lines(body: &str) -> Vec<Option<&str>> {
    let mut out: Vec<Option<&str>> = Vec::new();
    for (_, slot) in outside_code_block_lines_numbered(body) {
        if slot.is_none() {
            if out.last() != Some(&None) {
                out.push(None);
            }
        } else {
            out.push(slot);
        }
    }
    out
}

/// 줄 앞쪽 들여쓰기의 (열 수, 바이트 수). 탭은 다음 4의 배수 열까지 전진한다(CommonMark 탭 정지).
/// 그래서 선행 탭이나 `공백+탭` 조합은 4열 들여쓰기(코드 블록 경계)가 된다.
fn leading_indent(line: &str) -> (usize, usize) {
    let mut col = 0usize;
    let mut bytes = 0usize;
    for c in line.chars() {
        match c {
            ' ' => {
                col += 1;
                bytes += 1;
            }
            '\t' => {
                col = (col / 4 + 1) * 4;
                bytes += 1;
            }
            _ => break,
        }
    }
    (col, bytes)
}

/// 줄 앞쪽 들여쓰기가 0~3열일 때만 나머지를 돌려준다(CommonMark 블록 문맥).
fn strip_block_indent(line: &str) -> Option<&str> {
    let (col, bytes) = leading_indent(line);
    if col > 3 {
        None
    } else {
        Some(&line[bytes..])
    }
}

/// ATX H1 이면 제목 글자를 돌려준다. `#hashtag`·`##` 는 H1 이 아니다.
fn atx_h1_text(line: &str) -> Option<String> {
    let rest = strip_block_indent(line)?;
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if hashes != 1 {
        return None;
    }
    let after = &rest[1..];
    if after.is_empty() {
        return Some(String::new());
    }
    if !(after.starts_with(' ') || after.starts_with('\t')) {
        return None;
    }
    let mut t = after.trim();
    // CommonMark 닫는 # 수열: 앞에 공백이 있고 줄 끝에 있는 # 만 제목 글자에서 뺀다.
    if let Some(trimmed) = t
        .trim_end_matches('#')
        .strip_suffix(|c: char| c == ' ' || c == '\t')
    {
        t = trimmed.trim_end();
    }
    Some(t.to_string())
}

/// Setext 제목 밑줄(`===` 또는 `---`)인지 본다.
fn is_setext_underline(line: &str, ch: char) -> bool {
    let Some(rest) = strip_block_indent(line) else {
        return false;
    };
    let t = rest.trim_end_matches(|c| c == ' ' || c == '\t' || c == '\r');
    !t.is_empty() && t.chars().all(|c| c == ch)
}

/// CommonMark 순서 목록 항목(`1. ` / `1) `)의 시작인지. 마커는 1~9자리 숫자 뒤
/// 점 또는 닫는 괄호이고 그 뒤에 공백·탭이 오거나 줄이 끝나야 한다.
fn ordered_list_marker_len(t: &str) -> Option<usize> {
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=9).contains(&digits) {
        return None;
    }
    let after = &t[digits..];
    let rest = after.strip_prefix('.').or_else(|| after.strip_prefix(')'))?;
    if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
        Some(digits + 1)
    } else {
        None
    }
}

/// HTML 블록이 끝나는 조건. 타입 6·7(블록 태그·완전한 태그)은 빈 줄에서,
/// 타입 1~5(pre/script/style/textarea·주석·처리 지시·선언·CDATA)는 종료 표지에서 끝난다.
#[derive(Clone, Debug, PartialEq, Eq)]
enum HtmlBlockEnd {
    BlankLine,
    Contains(&'static str),
    ContainsTag(String),
}

struct HtmlBlockStart {
    end: HtmlBlockEnd,
    /// 문단을 끊을 수 있는가. 타입 7(완전한 태그만 있는 줄)은 문단을 끊지 못하지만
    /// GFM 표는 끝낸다(렌더링 확인). 타입 1~6은 문단도 끊는다.
    interrupts_paragraph: bool,
}

fn html_block_end_reached(end: &HtmlBlockEnd, line: &str) -> bool {
    match end {
        HtmlBlockEnd::BlankLine => line.trim().is_empty(),
        HtmlBlockEnd::Contains(marker) => line.contains(marker),
        HtmlBlockEnd::ContainsTag(tag) => line.to_ascii_lowercase().contains(tag.as_str()),
    }
}

/// CommonMark HTML 블록 타입 6의 블록 태그 목록.
const HTML_BLOCK_TAGS: &[&str] = &[
    "address", "article", "aside", "base", "basefont", "blockquote", "body", "caption", "center",
    "col", "colgroup", "dd", "details", "dialog", "dir", "div", "dl", "dt", "fieldset",
    "figcaption", "figure", "footer", "form", "frame", "frameset", "h1", "h2", "h3", "h4", "h5",
    "h6", "head", "header", "hr", "html", "iframe", "legend", "li", "link", "main", "menu",
    "menuitem", "nav", "noframes", "ol", "optgroup", "option", "p", "param", "search", "section",
    "summary", "table", "tbody", "td", "tfoot", "th", "thead", "title", "tr", "track", "ul",
];

/// `<이름` / `</이름` 시작이면 (닫는 태그인가, 소문자 태그 이름, 이름 뒤 나머지)를 돌려준다.
fn parse_html_tag_name(t: &str) -> Option<(bool, String, &str)> {
    let s = t.strip_prefix('<')?;
    let (closing, s) = match s.strip_prefix('/') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    let name_len = s
        .bytes()
        .take_while(|&b| b.is_ascii_alphanumeric() || b == b'-')
        .count();
    if name_len == 0 || !s.as_bytes()[0].is_ascii_alphabetic() {
        return None;
    }
    Some((closing, s[..name_len].to_ascii_lowercase(), &s[name_len..]))
}

/// 줄 전체가 완전한 여는/닫는 태그 하나뿐인지(HTML 블록 타입 7).
/// `<span> | x` 처럼 태그 뒤에 다른 내용이 있으면 인라인 HTML 이므로 false 다.
fn is_complete_html_tag_alone(t: &str) -> bool {
    let t = t.trim_end();
    let Some((closing, _name, after)) = parse_html_tag_name(t) else {
        return false;
    };
    if closing {
        return after.trim() == ">";
    }
    // 속성 목록을 검증하며 스캔한다. 파이프 같은 무효 문자가 섞이면 태그가 아니다.
    let mut rest = after;
    loop {
        let skipped = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        rest = &rest[skipped..];
        if rest == ">" || rest == "/>" {
            return true;
        }
        if skipped == 0 || rest.is_empty() {
            return false;
        }
        let name_len = rest
            .bytes()
            .take_while(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
            .count();
        if name_len == 0
            || !(rest.as_bytes()[0].is_ascii_alphabetic() || matches!(rest.as_bytes()[0], b'_' | b':'))
        {
            return false;
        }
        rest = &rest[name_len..];
        let eq = rest.trim_start_matches([' ', '\t']);
        if let Some(value) = eq.strip_prefix('=') {
            let value = value.trim_start_matches([' ', '\t']);
            if value.is_empty() {
                return false;
            }
            let first = value.as_bytes()[0];
            if first == b'"' || first == b'\'' {
                let Some(end) = value[1..].find(first as char) else {
                    return false;
                };
                rest = &value[end + 2..];
            } else {
                let vlen = value
                    .bytes()
                    .take_while(|&b| !matches!(b, b' ' | b'\t' | b'"' | b'\'' | b'=' | b'<' | b'>' | b'`'))
                    .count();
                if vlen == 0 {
                    return false;
                }
                rest = &value[vlen..];
            }
        }
    }
}

/// 이 줄이 CommonMark HTML 블록 시작(타입 1~7)인지 판정한다.
/// `<T> | x | y`·`<span> | x | y` 처럼 첫 셀이 꺾쇠 표기인 표 행은 HTML 블록이 아니다.
fn html_block_start(line: &str) -> Option<HtmlBlockStart> {
    let t = strip_block_indent(line)?;
    let start = |end, interrupts_paragraph| {
        Some(HtmlBlockStart {
            end,
            interrupts_paragraph,
        })
    };
    if t.starts_with("<!--") {
        return start(HtmlBlockEnd::Contains("-->"), true);
    }
    if t.starts_with("<?") {
        return start(HtmlBlockEnd::Contains("?>"), true);
    }
    if t.starts_with("<![CDATA[") {
        return start(HtmlBlockEnd::Contains("]]>"), true);
    }
    if t.starts_with("<!")
        && t[2..].chars().next().is_some_and(|c| c.is_ascii_uppercase())
    {
        return start(HtmlBlockEnd::Contains(">"), true);
    }
    let (closing, name, after) = parse_html_tag_name(t)?;
    if !closing
        && matches!(name.as_str(), "pre" | "script" | "style" | "textarea")
        && (after.is_empty() || after.starts_with([' ', '\t', '>']))
    {
        return start(HtmlBlockEnd::ContainsTag(format!("</{name}>")), true);
    }
    if HTML_BLOCK_TAGS.contains(&name.as_str())
        && (after.is_empty() || after.starts_with([' ', '\t', '>']) || after.starts_with("/>"))
    {
        return start(HtmlBlockEnd::BlankLine, true);
    }
    // 타입 7은 여는 태그 이름이 pre/script/style/textarea 인 경우를 제외한다.
    // `<script/>`·`<pre/>` 처럼 이름 바로 뒤가 `/` 라 타입 1에도 걸리지 않는 줄은
    // HTML 블록이 아니라 문단/표 행이다. 닫는 태그(`</script>`)는 타입 7이다.
    if is_complete_html_tag_alone(t)
        && (closing || !matches!(name.as_str(), "pre" | "script" | "style" | "textarea"))
    {
        return start(HtmlBlockEnd::BlankLine, false);
    }
    None
}

/// 각주 정의(`[^라벨]: ...`) 시작인지. GFM에서 표를 끝내고 Setext 문단이 아니다.
fn is_footnote_definition(line: &str) -> bool {
    let Some(rest) = strip_block_indent(line) else {
        return false;
    };
    let Some(after) = rest.strip_prefix("[^") else {
        return false;
    };
    let Some(end) = after.find("]:") else {
        return false;
    };
    let label = &after[..end];
    !label.is_empty() && !label.chars().any(|c| c.is_whitespace() || c == '[' || c == ']')
}

fn is_setext_paragraph_line(line: &str) -> bool {
    let Some(rest) = strip_block_indent(line) else {
        return false;
    };
    let ptrim = rest.trim();
    if ptrim.is_empty()
        || atx_h1_text(line).is_some()
        || is_setext_underline(line, '=')
        || is_setext_underline(line, '-')
        || ptrim.starts_with('>')
        || ptrim.starts_with('#')
        || is_footnote_definition(line)
        || html_block_start(line).is_some()
    {
        return false;
    }
    // 순서 목록 항목은 문단이 아니다(뒤의 `---` 는 Setext 밑줄이 아니라 주제 구분선).
    if ordered_list_marker_len(ptrim).is_some() {
        return false;
    }
    let mut chars = ptrim.chars();
    if let Some(first) = chars.next() {
        if matches!(first, '-' | '*' | '+') && chars.next().is_some_and(char::is_whitespace) {
            return false;
        }
        if matches!(first, '-' | '*' | '_')
            && ptrim.chars().filter(|&c| c == first).count() >= 3
            && ptrim.chars().all(|c| c == first || c == ' ' || c == '\t')
        {
            return false;
        }
    }
    true
}

/// Setext 제목의 본문 줄인지. 타입 7 HTML 줄(완전한 태그만 있는 줄)은 앞 문단의
/// 연속이면 본문 줄이지만, 홀로 서면 HTML 블록이라 본문이 아니다.
fn is_setext_text_at(lines: &[Option<&str>], idx: usize) -> bool {
    let Some(ln) = lines[idx] else {
        return false;
    };
    if is_setext_paragraph_line(ln) {
        return true;
    }
    html_block_start(ln).is_some_and(|h| !h.interrupts_paragraph)
        && idx > 0
        && is_setext_text_at(lines, idx - 1)
}

/// 표 상태에서 이 줄이 GFM 표를 끝내는 블록 시작(최상위)인지 판정한다.
/// 빈 줄·ATX 제목·주제 구분선(`---`/`***`/`___`)·목록 항목·인용·펜스·HTML 블록·각주 정의·
/// 4열 들여쓰기(코드 블록, 탭 포함)가 표를 닫는다.
/// `===`·`--` 같은 Setext 모양 줄과 파이프가 없는 일반 문단 줄은 1셀 표 행이므로 false다.
fn starts_block_ending_table(line: &str) -> bool {
    let Some(rest) = strip_block_indent(line) else {
        return true;
    };
    let t = rest.trim();
    if t.is_empty()
        || atx_heading_level(line).is_some()
        || fence_open_delim(line).is_some()
        || t.starts_with('>')
        || html_block_start(line).is_some()
        || is_footnote_definition(line)
        || ordered_list_marker_len(t).is_some()
    {
        return true;
    }
    if let Some(first) = t.chars().next() {
        if matches!(first, '-' | '*' | '+') {
            let after = &t[first.len_utf8()..];
            if after.is_empty() || after.starts_with(' ') || after.starts_with('\t') {
                return true;
            }
        }
        if matches!(first, '-' | '*' | '_')
            && t.chars().filter(|&c| c == first).count() >= 3
            && t.chars().all(|c| c == first || c == ' ' || c == '\t')
        {
            return true;
        }
    }
    false
}

/// (본문 첫 내용이 ATX `# 제목` 인가, 코드 블록 밖 H1 목록).
/// 첫 제목은 `guide-build` 가 장 앵커를 다는 ATX `# 제목` 이어야 하고, 본문 안의 Setext `제목\n===` 도 H1 개수에 센다.
fn body_h1s(body: &str) -> (bool, Vec<String>) {
    let lines = outside_code_block_lines(body);
    let mut h1s = Vec::new();
    let mut first_content: Option<usize> = None;
    let mut html: Option<HtmlBlockEnd> = None;
    // 표 상태는 check_body_structure 와 같은 판정 헬퍼로 추적한다: 표 뒤 `===` 행이나
    // 표를 끝내는 완전한 태그 줄 뒤 `#` 를 H1 로 오인하지 않기 위해서다.
    // (머리글 열 수, 다음 줄이 구분자 행이어야 하는지)
    let mut table: Option<(usize, bool)> = None;
    // 바로 앞 줄이 표 구분자·행으로 소비됐는지, HTML 블록 시작·내부·종료 표지 줄이었는지.
    // 둘 다 뒤의 Setext 밑줄 본문이나 타입 7 줄의 문단 연속으로 볼 수 없다.
    let mut prev_was_table_line = false;
    let mut prev_was_html_line = false;
    for i in 0..lines.len() {
        let prev_table_line = prev_was_table_line;
        let prev_html_line = prev_was_html_line;
        prev_was_table_line = false;
        prev_was_html_line = false;
        let Some(ln) = lines[i] else {
            table = None;
            continue;
        };
        if ln.trim().is_empty() {
            if matches!(html, Some(HtmlBlockEnd::BlankLine)) {
                html = None;
            }
            table = None;
            continue;
        }
        if first_content.is_none() {
            first_content = Some(i);
        }
        if let Some(end) = &html {
            if html_block_end_reached(end, ln) {
                html = None;
            }
            prev_was_html_line = true;
            continue;
        }
        if let Some(start) = html_block_start(ln) {
            // 타입 7 줄은 앞 문단의 연속이면 인라인 HTML 이지만, 표 안이거나
            // 앞 줄이 HTML 블록 종료 표지이면 새 HTML 블록이다.
            let prev_is_text = !prev_table_line
                && !prev_html_line
                && i > 0
                && is_setext_text_at(&lines, i - 1);
            if start.interrupts_paragraph || table.is_some() || !prev_is_text {
                table = None;
                if !html_block_end_reached(&start.end, ln) {
                    html = Some(start.end);
                }
                prev_was_html_line = true;
                continue;
            }
        }
        if let Some((want, expect_separator)) = table {
            if expect_separator {
                if is_table_separator(ln) {
                    table = Some((want, false));
                    prev_was_table_line = true;
                    continue;
                }
                table = None;
            } else if starts_block_ending_table(ln) {
                table = None;
            } else {
                // `===` 를 포함한 표 행은 Setext 본문이 아니다.
                prev_was_table_line = true;
                continue;
            }
        }
        if atx_heading_level(ln).is_some() {
            if let Some(t) = atx_h1_text(ln) {
                h1s.push(t);
            }
            continue;
        }
        if is_setext_underline(ln, '=')
            && !prev_table_line
            && !prev_html_line
            && i > 0
            && is_setext_text_at(&lines, i - 1)
        {
            if let Some(prev) = lines[i - 1] {
                h1s.push(prev.trim().to_string());
            }
            continue;
        }
        // 표 밖: 머리글 후보이고 바로 다음 줄이 구분자 행이면 표를 연다
        // (check_body_structure 와 같은 조건. 인용 안 표는 열지 않는다).
        let next_line = lines.get(i + 1).copied().flatten();
        if strip_block_indent(ln).is_some_and(|r| !r.starts_with('>'))
            && has_table_pipe(ln)
            && html_block_start(ln).is_none()
            && !is_footnote_definition(ln)
            && next_line.is_some_and(is_table_separator)
        {
            table = Some((table_cells(ln).len(), true));
        }
    }
    let starts = first_content
        .and_then(|i| lines[i])
        .is_some_and(|ln| atx_h1_text(ln).is_some());
    (starts, h1s)
}

/// ATX 제목(`#` 1~6개 뒤 공백)이면 단계(1~6)를 돌려준다.
fn atx_heading_level(line: &str) -> Option<usize> {
    let rest = strip_block_indent(line)?;
    let level = rest.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let after = &rest[level..];
    if after.is_empty() || after.starts_with(' ') || after.starts_with('\t') {
        Some(level)
    } else {
        None
    }
}

/// 이 줄에 셀 구분자로 쓸 수 있는 `|` 가 있는지. 이스케이프 `\|` 는 세지 않지만,
/// 이스케이프된 백슬래시 뒤의 `|`(`\\|`)는 리터럴 백슬래시 + 구분자라 센다.
/// GFM·pandoc 파이프 표는 코드 스팬 안의 `|` 도 셀을 나누므로 코드 스팬을 가리지 않는다.
fn has_table_pipe(line: &str) -> bool {
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if matches!(chars.peek(), Some(&'|') | Some(&'\\')) => {
                chars.next();
            }
            '|' => return true,
            _ => {}
        }
    }
    false
}

/// 표 행을 `|` 기준으로 나눈 셀 목록. 이스케이프 `\|` 는 구분자로 세지 않지만,
/// 이스케이프된 백슬래시 뒤의 `|`(`\\|`)는 구분자로 센다.
/// 코드 스팬 안의 `|` 도 GFM·pandoc 표에서는 셀을 나누므로 가리지 않는다.
fn table_cells(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if matches!(chars.peek(), Some(&'|') | Some(&'\\')) => {
                cur.push(chars.next().unwrap());
            }
            '|' => cells.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    cells.push(cur);
    if cells.first().is_some_and(|s| s.trim().is_empty()) && line.trim_start().starts_with('|') {
        cells.remove(0);
    }
    if cells.last().is_some_and(|s| s.trim().is_empty()) && line.trim_end().ends_with('|') {
        cells.pop();
    }
    cells
}

/// 구분자 행(`| --- | :-- |` 또는 `--- | :--`)인지. `|` 가 있고 모든 셀이 구분자 모양이어야 한다.
/// GFM 구분자 셀은 콜론이 양끝에만 올 수 있는(`:?-+:?`) 하이픈 1개 이상의 조합이다.
fn is_table_separator(line: &str) -> bool {
    if strip_block_indent(line).is_none() || !has_table_pipe(line) {
        return false;
    }
    let cells = table_cells(line);
    !cells.is_empty()
        && cells.iter().all(|c| {
            let t = c.trim();
            let bytes = t.as_bytes();
            if bytes.is_empty() {
                return false;
            }
            let left = bytes[0] == b':';
            let right = bytes.len() > 1 && bytes[bytes.len() - 1] == b':';
            let inner = &bytes[left as usize..bytes.len() - right as usize];
            !inner.is_empty() && inner.iter().all(|&b| b == b'-')
        })
}

/// 본문 구조 검사: 제목 단계 건너뜀과 표 행 열 수. (#789)
/// 코드 블록 밖의 최상위 블록만 본다(인용 `>` 안의 제목·표는 검사하지 않는다).
/// 목록 항목 안의 제목(`- ## A`)도 최상위 제목 단계 기준에 넣지 않는다.
/// 표 행은 앞 `|` 유무와 관계없이 `|` 가 있으면 후보로 보고, 한 행이 어긋나도
/// 표 상태를 유지해 뒤 행의 열 수 검사가 꺼지지 않게 한다.
/// 표 안에서도 GFM 표를 끝내는 블록 시작 줄(`---`, 목록, HTML 블록, 각주 정의, 4열 들여쓰기 등)은
/// 행이 아니라 표 종료로 보고, 파이프가 없는 일반 문단 줄과 `===`·`--` 줄은 1셀 행으로 센다.
/// HTML 블록 안의 줄은 제목·표·Setext 로 해석하지 않는다.
fn check_body_structure(rel: &str, body: &str, errors: &mut Vec<String>) {
    let lines = outside_code_block_lines_numbered(body);
    let slots: Vec<Option<&str>> = lines.iter().map(|(_, slot)| *slot).collect();
    let mut prev_level: Option<usize> = None;
    // HTML 블록 안의 줄은 제목·표·Setext 로 해석하지 않는다(빈 줄 또는 종료 표지까지).
    let mut html: Option<HtmlBlockEnd> = None;
    // 표 상태: (머리글 열 수, 다음 줄이 구분자 행이어야 하는지)
    let mut table: Option<(usize, bool)> = None;
    // 바로 앞 줄이 표의 머리글·구분자·행으로 소비됐는지(뒤의 `---` 를 Setext 밑줄로 오인 방지).
    let mut prev_was_table_line = false;
    // 바로 앞 줄이 HTML 블록 시작·내부·종료 표지(`-->`·`</script>` 등) 줄이었는지.
    // 종료 표지 줄은 Setext 본문이 아니고, 뒤 타입 7 줄의 문단 연속도 아니다.
    let mut prev_was_html_line = false;
    for (idx, (line_no, slot)) in lines.iter().enumerate() {
        let line_no = *line_no;
        let prev_table_line = prev_was_table_line;
        let prev_html_line = prev_was_html_line;
        prev_was_table_line = false;
        prev_was_html_line = false;
        let Some(ln) = slot else {
            table = None;
            continue;
        };
        let next_line = lines.get(idx + 1).and_then(|(_, s)| *s);
        if ln.trim().is_empty() {
            if matches!(html, Some(HtmlBlockEnd::BlankLine)) {
                html = None;
            }
            table = None;
            continue;
        }
        if let Some(end) = &html {
            if html_block_end_reached(end, ln) {
                html = None;
            }
            prev_was_html_line = true;
            continue;
        }
        if let Some(start) = html_block_start(ln) {
            // 타입 7(완전한 태그만 있는 줄)은 앞 문단의 연속이면 인라인 HTML 이지만,
            // 표 안이거나 앞 줄이 HTML 블록 종료 표지면 HTML 블록이다.
            let prev_is_text = !prev_table_line
                && !prev_html_line
                && idx > 0
                && is_setext_text_at(&slots, idx - 1);
            if start.interrupts_paragraph || table.is_some() || !prev_is_text {
                table = None;
                if !html_block_end_reached(&start.end, ln) {
                    html = Some(start.end);
                }
                prev_was_html_line = true;
                continue;
            }
        }
        let mut level: Option<usize> = atx_heading_level(ln);
        if level.is_none()
            && !prev_table_line
            && !prev_html_line
            && idx > 0
            && is_setext_text_at(&slots, idx - 1)
        {
            if is_setext_underline(ln, '=') {
                level = Some(1);
            } else if is_setext_underline(ln, '-') {
                level = Some(2);
            }
        }
        if let Some(level) = level {
            if let Some(prev) = prev_level {
                if level > prev + 1 {
                    errors.push(format!(
                        "{rel}: 본문 {line_no}번째 줄 제목 단계가 {prev}에서 {level}로 건너뜀"
                    ));
                }
            }
            prev_level = Some(level);
            table = None;
            continue;
        }
        if strip_block_indent(ln).is_some_and(|r| r.starts_with('>')) {
            table = None;
            continue;
        }
        if let Some((want, expect_separator)) = table {
            if expect_separator {
                if is_table_separator(ln) {
                    let cols = table_cells(ln).len();
                    if cols != want {
                        errors.push(format!(
                            "{rel}: 본문 {line_no}번째 줄 표 구분자 행 열 수 {cols} 가 머리글 열 수 {want} 와 다름"
                        ));
                    }
                    table = Some((want, false));
                    prev_was_table_line = true;
                    continue;
                }
                table = None;
            } else if starts_block_ending_table(ln) {
                table = None;
            } else {
                // 파이프가 없는 줄도 1셀 표 행이다. 어긋나도 표 상태를 유지해 뒤 행을 계속 검사한다.
                let cols = table_cells(ln).len();
                if cols != want {
                    errors.push(format!(
                        "{rel}: 본문 {line_no}번째 줄 표 행 열 수 {cols} 가 머리글 열 수 {want} 와 다름"
                    ));
                }
                prev_was_table_line = true;
                continue;
            }
        }
        // 표 밖: 이 줄이 머리글 후보이고 바로 다음 줄이 구분자 행이면 표를 연다.
        // 앞 `|` 가 없는 GFM·pandoc 표(`a | b` / `--- | ---`)도 함께 검사한다.
        if strip_block_indent(ln).is_some()
            && has_table_pipe(ln)
            && html_block_start(ln).is_none()
            && !is_footnote_definition(ln)
            && next_line.is_some_and(is_table_separator)
        {
            table = Some((table_cells(ln).len(), true));
        }
    }
}

/// 필수 스칼라 칸을 읽는다. 없으면 None(필수 칸 없음은 따로 보고), 목록이나 빈 값이면 오류를 남긴다.
fn required_scalar(
    rel: &str,
    meta: &HashMap<String, FmVal>,
    key: &str,
    errors: &mut Vec<String>,
) -> Option<String> {
    match meta.get(key) {
        Some(FmVal::Scalar(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(FmVal::Int(n)) => Some(n.to_string()),
        Some(FmVal::Scalar(_)) | Some(FmVal::List(_)) => {
            errors.push(format!("{rel}: '{key}' 는 비어 있지 않은 값이어야 함"));
            None
        }
        None => None,
    }
}

fn check_asset_subdir(dir: &Path, rel_prefix: &str, errors: &mut Vec<String>) {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) => {
            errors.push(format!("{rel_prefix}: 디렉터리 읽기 실패: {err}"));
            return;
        }
    };
    for ent in rd {
        let ent = match ent {
            Ok(e) => e,
            Err(err) => {
                errors.push(format!("{rel_prefix}: 디렉터리 항목 읽기 실패: {err}"));
                continue;
            }
        };
        let name = match ent.file_name().into_string() {
            Ok(n) => n,
            Err(bad) => {
                errors.push(format!("{rel_prefix}: UTF-8 이 아닌 파일 이름: {bad:?}"));
                continue;
            }
        };
        let rel = format!("{rel_prefix}/{name}");
        let meta = match fs::symlink_metadata(ent.path()) {
            Ok(m) => m,
            Err(err) => {
                errors.push(format!("{rel}: 확인 실패: {err}"));
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            errors.push(format!("{rel}: 심볼릭 링크는 해설서 입력에 넣을 수 없음"));
            continue;
        }
        if meta.file_type().is_dir() {
            check_asset_subdir(&ent.path(), &rel, errors);
        } else if !meta.file_type().is_file() {
            errors.push(format!(
                "{rel}: 일반 파일이 아닌 특수 파일은 해설서 입력에 넣을 수 없음"
            ));
        } else {
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".md") || lower.ends_with(".markdown") {
                errors.push(format!(
                    "{rel}: 하위 디렉터리에 장 파일이 있음 (최상위 'NN-이름.md' 여야 함)"
                ));
            }
        }
    }
}

pub fn load_chapters(root: &Path) -> (BTreeMap<String, Vec<Chapter>>, Vec<String>) {
    let guide = root.join("docs/guide");
    let file_re = Regex::new(r"^(\d{2})-([a-z0-9-]+)\.md$").unwrap();

    let mut chapters: BTreeMap<String, Vec<Chapter>> = BTreeMap::new();
    let mut errors = Vec::new();

    for lang in LANGS {
        let d = guide.join(lang);
        let mut list = Vec::new();
        if !d.is_dir() {
            errors.push(format!("{lang}/ 디렉터리가 없음"));
            chapters.insert(lang.into(), list);
            continue;
        }
        let mut names: Vec<String> = Vec::new();
        match fs::read_dir(&d) {
            Ok(rd) => {
                for ent in rd {
                    match ent {
                        Ok(e) => match e.file_name().into_string() {
                            Ok(n) => {
                                let meta = match fs::symlink_metadata(e.path()) {
                                    Ok(m) => m,
                                    Err(err) => {
                                        errors.push(format!(
                                            "docs/guide/{lang}/{n}: 확인 실패: {err}"
                                        ));
                                        continue;
                                    }
                                };
                                if meta.file_type().is_symlink() {
                                    errors.push(format!(
                                        "docs/guide/{lang}/{n}: 심볼릭 링크는 해설서 입력에 넣을 수 없음"
                                    ));
                                    continue;
                                }
                                if meta.file_type().is_dir() {
                                    // 자산(이미지 등)만 있는 하위 디렉터리는 해시에 넣을 수 있도록 두고,
                                    // 하위 디렉터리에 숨은 장(.md/.MD/.markdown)이나 심볼릭 링크·특수 파일이 있으면 조용히 지나가지 않는다.
                                    check_asset_subdir(
                                        &e.path(),
                                        &format!("docs/guide/{lang}/{n}"),
                                        &mut errors,
                                    );
                                } else if !meta.file_type().is_file() {
                                    errors.push(format!(
                                        "docs/guide/{lang}/{n}: 일반 파일이 아닌 특수 파일은 해설서 입력에 넣을 수 없음"
                                    ));
                                } else if n.ends_with(".md") {
                                    names.push(n);
                                } else {
                                    let lower = n.to_ascii_lowercase();
                                    if lower.ends_with(".md") || lower.ends_with(".markdown") {
                                        errors.push(format!(
                                            "docs/guide/{lang}/{n}: 장 파일 이름은 'NN-이름.md' 꼴(소문자 .md)이어야 함"
                                        ));
                                    }
                                    // 최상위 일반 비-Markdown 자산(diagram.png, .gitkeep 등)은 source_hash 에 포함되므로 허용한다.
                                }
                            }
                            Err(bad) => {
                                errors.push(format!("{lang}/: UTF-8 이 아닌 파일 이름: {bad:?}"))
                            }
                        },
                        Err(e) => errors.push(format!("{lang}/: 디렉터리 항목 읽기 실패: {e}")),
                    }
                }
            }
            Err(e) => errors.push(format!("{lang}/: 디렉터리 읽기 실패: {e}")),
        }
        names.sort();

        for fnm in names {
            let rel = format!("docs/guide/{lang}/{fnm}");
            let Some(caps) = file_re.captures(&fnm) else {
                errors.push(format!("{rel}: 파일 이름은 'NN-이름.md' 꼴이어야 함"));
                continue;
            };
            let text = match fs::read_to_string(d.join(&fnm)) {
                Ok(t) => t,
                Err(e) => {
                    errors.push(format!("{rel}: 읽기 실패: {e}"));
                    continue;
                }
            };
            let (meta, body) = match parse_front_matter(&text) {
                Ok(Some(v)) => v,
                Ok(None) => {
                    errors.push(format!("{rel}: 머리말(--- … ---)이 없음"));
                    continue;
                }
                Err(e) => {
                    errors.push(format!("{rel}: {e}"));
                    continue;
                }
            };
            let missing: Vec<&str> = REQUIRED
                .iter()
                .copied()
                .filter(|k| !meta.contains_key(*k))
                .collect();
            if !missing.is_empty() {
                errors.push(format!("{rel}: 머리말 필수 칸 없음 {missing:?}"));
                continue;
            }
            // HashMap 순회 순서를 그대로 오류에 쓰면 알 수 없는 칸이 둘 이상일 때
            // 메시지 순서가 실행마다 바뀐다(#929).
            let mut unknown: Vec<&str> = meta
                .keys()
                .map(String::as_str)
                .filter(|k| !REQUIRED.contains(k))
                .collect();
            unknown.sort_unstable();
            if !unknown.is_empty() {
                errors.push(format!("{rel}: 머리말에 알 수 없는 칸 {unknown:?}"));
            }
            let mut sources = Vec::new();
            let mut keywords = Vec::new();
            for (k, dst) in [("sources", &mut sources), ("keywords", &mut keywords)] {
                match meta.get(k) {
                    Some(FmVal::List(v)) if !v.is_empty() => *dst = v.clone(),
                    _ => errors.push(format!("{rel}: '{k}' 는 비어 있지 않은 목록이어야 함")),
                }
            }
            // keywords 도 항목 단위로 검사한다. 빈 항목·중복을 index.json 까지 들여보내지 않는다.
            let mut seen_kw: BTreeSet<String> = BTreeSet::new();
            for kw in &keywords {
                let t = kw.trim();
                if t.is_empty() {
                    errors.push(format!("{rel}: keywords 에 빈 항목이 있음"));
                    continue;
                }
                if !seen_kw.insert(t.to_string()) {
                    errors.push(format!("{rel}: keywords 항목이 중복됨: {t:?}"));
                }
            }
            let id = required_scalar(&rel, &meta, "id", &mut errors).unwrap_or_default();
            let order = match required_scalar(&rel, &meta, "order", &mut errors) {
                Some(s) => match s.parse::<u32>() {
                    Ok(n) => n,
                    Err(_) => {
                        errors.push(format!(
                            "{rel}: order 는 0 이상의 정수여야 함 (받은 값: {s:?})"
                        ));
                        u32::MAX
                    }
                },
                None => u32::MAX,
            };
            let fm_lang = required_scalar(&rel, &meta, "lang", &mut errors).unwrap_or_default();
            let title = required_scalar(&rel, &meta, "title", &mut errors).unwrap_or_default();
            let summary = required_scalar(&rel, &meta, "summary", &mut errors).unwrap_or_default();
            let updated = required_scalar(&rel, &meta, "updated", &mut errors).unwrap_or_default();
            let basis_commit =
                required_scalar(&rel, &meta, "basis_commit", &mut errors).unwrap_or_default();

            if !fm_lang.is_empty() && fm_lang != lang {
                errors.push(format!("{rel}: lang 이 '{lang}' 가 아님"));
            }
            if !updated.is_empty() && !valid_date(&updated) {
                errors.push(format!(
                    "{rel}: updated 는 실제 날짜(YYYY-MM-DD)여야 함 (받은 값: {updated:?})"
                ));
            }
            if !basis_commit.is_empty() && !valid_basis_commit(&basis_commit) {
                errors.push(format!(
                    "{rel}: basis_commit 은 커밋 해시(7~40자리 16진수)여야 함 (받은 값: {basis_commit:?})"
                ));
            }
            let file_order: u32 = caps[1].parse().unwrap_or(u32::MAX);
            if order != u32::MAX && order != file_order {
                errors.push(format!(
                    "{rel}: order({order})가 파일 번호({})와 다름",
                    &caps[1]
                ));
            }
            if !id.is_empty() && id != caps[2] {
                errors.push(format!("{rel}: id({id})가 파일 이름({})와 다름", &caps[2]));
            }
            let (starts_h1, h1s) = body_h1s(&body);
            if !starts_h1 {
                errors.push(format!(
                    "{rel}: 본문은 코드 블록 밖 '# 제목' 으로 시작해야 함"
                ));
            } else if h1s.len() != 1 {
                errors.push(format!(
                    "{rel}: 코드 블록 밖 '# 제목' 이 {}개 (하나여야 함)",
                    h1s.len()
                ));
            } else if !title.is_empty() && h1s[0] != title {
                errors.push(format!(
                    "{rel}: 본문 제목 {:?} 가 머리말 title {:?} 과 다름",
                    h1s[0], title
                ));
            }
            check_body_structure(&rel, &body, &mut errors);
            list.push(Chapter {
                id,
                order,
                title,
                summary,
                updated,
                basis_commit,
                sources,
                keywords,
                file: rel,
                body,
            });
        }
        // 같은 언어 안에서 id 와 order 는 유일해야 한다.
        let mut seen_id: HashMap<String, String> = HashMap::new();
        let mut seen_order: HashMap<u32, String> = HashMap::new();
        for c in &list {
            if let Some(prev) = seen_id.insert(c.id.clone(), c.file.clone()) {
                errors.push(format!(
                    "{}: 장 id '{}' 가 {} 와 중복됨",
                    c.file, c.id, prev
                ));
            }
            if let Some(prev) = seen_order.insert(c.order, c.file.clone()) {
                errors.push(format!(
                    "{}: 장 order {} 가 {} 와 중복됨",
                    c.file, c.order, prev
                ));
            }
        }
        if list.is_empty() {
            errors.push(format!("{lang}/ 에 장이 없음"));
        }
        chapters.insert(lang.into(), list);
    }
    (chapters, errors)
}

fn check_pairs(chapters: &BTreeMap<String, Vec<Chapter>>) -> Vec<String> {
    let mut by: BTreeMap<&str, HashMap<&str, &Chapter>> = BTreeMap::new();
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    for lang in LANGS {
        let mut m = HashMap::new();
        if let Some(list) = chapters.get(lang) {
            for c in list {
                m.insert(c.id.as_str(), c);
                ids.insert(c.id.as_str());
            }
        }
        by.insert(lang, m);
    }
    let mut errors = Vec::new();
    for id in ids {
        let have: Vec<&str> = LANGS
            .iter()
            .copied()
            .filter(|l| by[l].contains_key(id))
            .collect();
        if have.len() != LANGS.len() {
            errors.push(format!(
                "장 '{id}': {} 에만 있음 (ko·en 짝이 필요)",
                have.join(", ")
            ));
            continue;
        }
        let ko = by["ko"][id];
        let en = by["en"][id];
        if ko.order != en.order {
            errors.push(format!("장 '{id}': ko·en order 가 다름"));
        }
        let mut ks = ko.sources.clone();
        let mut es = en.sources.clone();
        ks.sort();
        es.sort();
        if ks != es {
            errors.push(format!("장 '{id}': ko·en sources 가 다름"));
        }
    }
    errors
}

/// 저장소 루트 기준의 정규화된 상대 경로인지 확인한다.
/// 빈 문자열·`.`·`./x`·`x//y`·`../x`·절대 경로·후미 `/` 는 거부한다. (#712)
fn normalize_repo_path(s: &str) -> Option<String> {
    if s.is_empty() || s.starts_with('/') || s.contains('\\') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for c in Path::new(s).components() {
        match c {
            std::path::Component::Normal(x) => match x.to_str() {
                Some(v) => parts.push(v),
                None => return None,
            },
            _ => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("/");
    if joined != s {
        return None;
    }
    Some(joined)
}

/// `sources` 항목 하나가 바뀐 파일 목록을 가리키는지 본다(디렉터리는 하위 파일까지).
fn source_matches(src: &str, touched: &BTreeSet<String>) -> bool {
    touched.iter().any(|f| source_matches_file(src, f))
}

fn source_matches_file(src: &str, file: &str) -> bool {
    let s = src.trim_end_matches('/');
    let f = file.trim_end_matches('/');
    if s.is_empty() || f.is_empty() {
        return false;
    }
    // 디렉터리는 하위 파일을 포함한다. 서브모듈 포인터처럼 git 이 상위 경로 하나만
    // 바꾸는 경우(`vendor/lib`)도 그 안의 `sources`(`vendor/lib/src/lib.rs`)와 맞춘다.
    f == s || f.starts_with(&format!("{s}/")) || s.starts_with(&format!("{f}/"))
}

/// `sources` 경로가 실제로 저장소 안의 추적 가능한 파일/디렉터리를 가리키는지 확인한다.
/// 심볼릭 링크를 거치는 경로(저장소 밖 탈출 포함)와 `.git` 내부 경로는 git 변경 목록에
/// 나타나지 않으므로 신선도·`--affected`가 영원히 놓친다.
fn check_source_path(root: &Path, s: &str) -> Result<(), String> {
    let mut cur = root.to_path_buf();
    for comp in Path::new(s).components() {
        let std::path::Component::Normal(name) = comp else {
            continue;
        };
        let name_str = name.to_string_lossy();
        if name_str == ".git" {
            return Err(".git 경로는 sources 일 수 없음".into());
        }
        cur.push(name);
        match fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err("심볼릭 링크를 거치는 sources 경로임".into());
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // 존재 여부는 호출부의 exists 검사가 따로 보고한다.
                return Ok(());
            }
            Err(e) => return Err(format!("경로 확인 실패: {e}")),
        }
    }
    let canon_root = fs::canonicalize(root).map_err(|e| format!("저장소 루트 확인 실패: {e}"))?;
    let canon = fs::canonicalize(root.join(s)).map_err(|e| format!("경로 확인 실패: {e}"))?;
    if !canon.starts_with(&canon_root) {
        return Err("저장소 밖을 가리키는 sources 경로임".into());
    }
    Ok(())
}

fn check_sources(root: &Path, chapters: &BTreeMap<String, Vec<Chapter>>) -> Vec<String> {
    let mut errors = Vec::new();
    // gitignore 판정은 후보를 모아 한 번에 한다. 등장 위치는 오류 보고용으로 남긴다.
    let mut candidates: BTreeSet<String> = BTreeSet::new();
    let mut occurrences: Vec<(String, String)> = Vec::new();
    for lang in LANGS {
        if let Some(list) = chapters.get(lang) {
            for c in list {
                let mut seen: BTreeSet<&str> = BTreeSet::new();
                for s in &c.sources {
                    if normalize_repo_path(s).is_none() {
                        errors.push(format!(
                            "{}: sources 경로는 저장소 루트 기준 정규화된 상대 경로여야 함: {s:?}",
                            c.file
                        ));
                        continue;
                    }
                    if !seen.insert(s.as_str()) {
                        errors.push(format!("{}: sources 경로가 중복됨: {s}", c.file));
                        continue;
                    }
                    if !root.join(s).exists() {
                        errors.push(format!("{}: sources 경로가 없음: {s}", c.file));
                        continue;
                    }
                    if let Err(e) = check_source_path(root, s) {
                        errors.push(format!("{}: sources 경로 {s:?}: {e}", c.file));
                        continue;
                    }
                    candidates.insert(s.clone());
                    occurrences.push((c.file.clone(), s.clone()));
                }
            }
        }
    }
    // gitignore 에 걸려 추적되지 않는 sources 는 커밋 변경 목록에도 `--affected` 에도
    // 나타나지 않아 신선도를 영원히 놓친다. 판정 자체가 실패해도 통과로 만들지 않는다.
    match ignored_sources(root, &candidates) {
        Ok(ignored) => {
            for (file, s) in &occurrences {
                if ignored.contains(s) {
                    errors.push(format!(
                        "{file}: sources 경로가 gitignore 에 걸려 추적되지 않음: {s}"
                    ));
                }
            }
        }
        Err(e) => errors.push(format!("sources gitignore 판정 실패: {e}")),
    }
    errors
}

/// 후보 중 gitignore 규칙에 걸려 추적되지 않는 경로 집합.
/// 강제 추가로 추적 중인 파일은 변경이 보이므로 무시된 것으로 세지 않는다(`--no-index` 금지).
/// 종료 코드 0(일부 무시됨)과 1(전부 아님)은 정상이고, 그 밖은 판정 실패다.
fn ignored_sources(
    root: &Path,
    candidates: &BTreeSet<String>,
) -> Result<BTreeSet<String>, String> {
    if candidates.is_empty() {
        return Ok(BTreeSet::new());
    }
    // 디렉터리 패턴(`build/`)은 끝 슬래시가 있어야 걸리므로 디렉터리 후보는 두 모양으로 묻는다.
    let mut queries: Vec<(String, String)> = Vec::new();
    for s in candidates {
        queries.push((s.clone(), s.clone()));
        if root.join(s).is_dir() {
            queries.push((format!("{s}/"), s.clone()));
        }
    }
    use std::process::Stdio;
    let mut child = Command::new("git")
        .args(["check-ignore", "-z", "--stdin"])
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git check-ignore 실행 실패: {e}"))?;
    let payload: Vec<u8> = queries
        .iter()
        .flat_map(|(q, _)| q.bytes().chain(std::iter::once(0)))
        .collect();
    // 자식 출력을 동시에 읽지 않고 stdin 에 몰아 쓰면 파이프 버퍼가 가득 찰 때
    // 서로 기다리다 막힌다. 쓰기는 별도 스레드에 맡기고 wait_with_output 이 출력을 읽게 한다.
    let writer = child.stdin.take().map(|mut stdin| {
        std::thread::spawn(move || {
            use std::io::Write;
            stdin.write_all(&payload)
        })
    });
    let out = child
        .wait_with_output()
        .map_err(|e| format!("git check-ignore 실행 실패: {e}"))?;
    if let Some(handle) = writer {
        match handle.join() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(format!("git check-ignore 입력 실패: {e}")),
            Err(_) => return Err("git check-ignore 입력 스레드가 패닉함".into()),
        }
    }
    match out.status.code() {
        Some(0) | Some(1) => {
            let by_query: std::collections::HashMap<&str, &str> = queries
                .iter()
                .map(|(q, orig)| (q.as_str(), orig.as_str()))
                .collect();
            let mut ignored = BTreeSet::new();
            for field in out.stdout.split(|&b| b == 0) {
                if field.is_empty() {
                    continue;
                }
                let q = String::from_utf8_lossy(field);
                if let Some(orig) = by_query.get(q.as_ref()) {
                    ignored.insert((*orig).to_string());
                }
            }
            Ok(ignored)
        }
        code => Err(format!(
            "git check-ignore 가 종료 상태 {code:?} 로 끝남: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )),
    }
}

fn build_index(chapters: &BTreeMap<String, Vec<Chapter>>) -> Value {
    let mut by: BTreeMap<&str, HashMap<&str, &Chapter>> = BTreeMap::new();
    for lang in LANGS {
        let mut m = HashMap::new();
        if let Some(list) = chapters.get(lang) {
            for c in list {
                m.insert(c.id.as_str(), c);
            }
        }
        by.insert(lang, m);
    }
    let mut ko_sorted: Vec<&Chapter> = chapters
        .get("ko")
        .map(|v| v.iter().collect())
        .unwrap_or_default();
    ko_sorted.sort_by_key(|c| c.order);

    let mut out = Vec::new();
    let mut rev: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for c in ko_sorted {
        let Some(&ko) = by["ko"].get(c.id.as_str()) else {
            continue;
        };
        let Some(&en) = by["en"].get(c.id.as_str()) else {
            continue;
        };
        let mut srcs = c.sources.clone();
        srcs.sort();
        out.push(json!({
            "id": c.id,
            "order": c.order,
            "title": {"ko": ko.title, "en": en.title},
            "summary": {"ko": ko.summary, "en": en.summary},
            "files": {"ko": ko.file, "en": en.file},
            "updated": {"ko": ko.updated, "en": en.updated},
            "basis_commit": {"ko": ko.basis_commit, "en": en.basis_commit},
            "sources": srcs,
            "keywords": {"ko": ko.keywords, "en": en.keywords},
        }));
        for s in &c.sources {
            rev.entry(s.clone()).or_default().push(c.id.clone());
        }
    }
    let mut s2c = Map::new();
    for (k, mut v) in rev {
        v.sort();
        s2c.insert(k, json!(v));
    }

    sort_json_keys(json!({
        "schema": 1,
        "about": "docs/guide 장(章) 색인. klaw-tools guide-check --write 가 각 장의 머리말에서 만든다. 손으로 고치지 말 것.",
        "how_to_use": [
            "소스 파일을 바꿨으면 source_to_chapters 에서 그 파일을 찾아 해당 장을 다시 읽고 고친다.",
            "장을 고쳤으면 머리말의 updated·basis_commit 을 고치고 CHANGELOG.md 에 한 줄 남긴다.",
            "그다음 rust/target/release/klaw-tools guide-check --write 를 돌린다. PDF 는 CI(guide-pdf)가 산출물로 만든다.",
        ],
        "pdf_artifact": "GitHub Actions (guide-pdf)",
        "pdf_build_cmd": "rust/target/release/klaw-tools guide-build",
        "chapters": out,
        "source_to_chapters": Value::Object(s2c),
    }))
}

fn sort_json_keys(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut entries: Vec<(String, Value)> = m
                .into_iter()
                .map(|(k, val)| (k, sort_json_keys(val)))
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let mut out = Map::new();
            for (k, val) in entries {
                out.insert(k, val);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(sort_json_keys).collect()),
        other => other,
    }
}

/// 차례 표 셀에 들어가는 제목을 이스케이프한다. `|` 는 열을 나누고 `[`·`]` 는 링크를 깨뜨린다. (#712)
fn escape_cell(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\|"),
            '[' => out.push_str("\\["),
            ']' => out.push_str("\\]"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '\n' | '\r' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn build_toc(index: &Value) -> String {
    let mut rows = vec![
        "| # | 장 (한국어) | Chapter (English) | 갱신 / Updated |".to_string(),
        "|---|---|---|---|".to_string(),
    ];
    if let Some(chs) = index["chapters"].as_array() {
        for c in chs {
            let order = c["order"].as_u64().unwrap_or(0);
            let ko = c["files"]["ko"].as_str().unwrap_or("");
            let en = c["files"]["en"].as_str().unwrap_or("");
            let ko_rel = ko.strip_prefix("docs/guide/").unwrap_or(ko);
            let en_rel = en.strip_prefix("docs/guide/").unwrap_or(en);
            let title_ko = escape_cell(c["title"]["ko"].as_str().unwrap_or(""));
            let title_en = escape_cell(c["title"]["en"].as_str().unwrap_or(""));
            let upd = c["updated"]["ko"].as_str().unwrap_or("");
            rows.push(format!(
                "| {order:02} | [{title_ko}]({ko_rel}) | [{title_en}]({en_rel}) | {upd} |"
            ));
        }
    }
    rows.join("\n")
}

/// 텍스트 구간에서 인라인 코드 스팬(`...`)을 같은 바이트 길이의 공백으로 가린다.
/// 코드 스팬은 문단 안에서 줄을 넘을 수 있으므로 구간 단위로 본다.
fn mask_inline_code_same_len(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let ticks = i - start;
            let mut k = i;
            let mut close = None;
            while k < bytes.len() {
                if bytes[k] == b'`' {
                    let cs = k;
                    while k < bytes.len() && bytes[k] == b'`' {
                        k += 1;
                    }
                    if k - cs == ticks {
                        close = Some(k);
                        break;
                    }
                } else {
                    k += 1;
                }
            }
            if let Some(end) = close {
                for b in &mut out[start..end] {
                    *b = b' ';
                }
                i = end;
            }
        } else {
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| line.to_string())
}

/// 코드 블록(펜스·인용 펜스·들여쓰기)과 인라인 코드 스팬 밖에서 `needle` 이 나오는 바이트 위치를 모두 돌려준다.
/// 인라인 코드 스팬은 문단 안에서 줄을 넘을 수 있어, 빈 줄·코드 블록으로 끊기는 연속 구간을 한 번에 가린다.
fn marker_positions_outside_fences(text: &str, needle: &str) -> Vec<usize> {
    fn collect_segment(
        text: &str,
        segment: &mut Option<(usize, usize)>,
        needle: &str,
        out: &mut Vec<usize>,
    ) {
        if let Some((start, end)) = segment.take() {
            let masked = mask_inline_code_same_len(&text[start..end]);
            let mut search = 0usize;
            while let Some(p) = masked[search..].find(needle) {
                out.push(start + search + p);
                search += p + needle.len();
            }
        }
    }
    let mut out = Vec::new();
    let mut fence: Option<(char, usize, usize)> = None;
    let mut in_indented = false;
    let mut prev_blank = true;
    let mut offset = 0usize;
    let mut segment: Option<(usize, usize)> = None;
    for line in text.split_inclusive('\n') {
        let content = line.strip_suffix('\n').unwrap_or(line);
        let content = content.strip_suffix('\r').unwrap_or(content);
        let (bq, depth) = strip_blockquote_prefix_info(content);
        if let Some((c, want, fdepth)) = fence {
            if fdepth > 0 && depth < fdepth {
                fence = None;
            } else {
                collect_segment(text, &mut segment, needle, &mut out);
                if depth == fdepth && is_fence_close(bq, c, want) {
                    fence = None;
                }
                offset += line.len();
                prev_blank = false;
                continue;
            }
        }
        if in_indented {
            if content.trim().is_empty() || content.starts_with("    ") || content.starts_with('\t')
            {
                collect_segment(text, &mut segment, needle, &mut out);
                offset += line.len();
                prev_blank = content.trim().is_empty();
                continue;
            }
            in_indented = false;
        }
        if let Some((c, n)) = fence_open_delim(bq) {
            collect_segment(text, &mut segment, needle, &mut out);
            fence = Some((c, n, depth));
            offset += line.len();
            prev_blank = false;
            continue;
        }
        if prev_blank
            && !content.trim().is_empty()
            && (content.starts_with("    ") || content.starts_with('\t'))
        {
            collect_segment(text, &mut segment, needle, &mut out);
            in_indented = true;
            offset += line.len();
            prev_blank = false;
            continue;
        }
        if content.trim().is_empty() {
            // 문단 경계에서는 코드 스팬을 이어 붙이지 않는다.
            collect_segment(text, &mut segment, needle, &mut out);
            prev_blank = true;
            offset += line.len();
            continue;
        }
        prev_blank = false;
        match &mut segment {
            Some((_, end)) => *end = offset + line.len(),
            None => segment = Some((offset, offset + line.len())),
        }
        offset += line.len();
    }
    collect_segment(text, &mut segment, needle, &mut out);
    out
}

fn replace_toc(readme_text: &str, toc: &str) -> String {
    let starts = marker_positions_outside_fences(readme_text, TOC_START);
    let ends = marker_positions_outside_fences(readme_text, TOC_END);
    if starts.len() != 1 || ends.len() != 1 || starts[0] > ends[0] {
        return readme_text.to_string();
    }
    let replacement = format!("{TOC_START}\n{toc}\n{TOC_END}");
    let mut out = String::with_capacity(readme_text.len() + replacement.len());
    out.push_str(&readme_text[..starts[0]]);
    out.push_str(&replacement);
    out.push_str(&readme_text[ends[0] + TOC_END.len()..]);
    out
}

fn hash_entry(h: &mut Sha256, name: &str, content: &[u8]) {
    // 이름과 내용을 길이와 함께 넣어 경계를 옮겨도 같은 해시가 나오지 않게 한다. (#712)
    h.update(b"N");
    h.update((name.len() as u64).to_be_bytes());
    h.update(name.as_bytes());
    h.update(b"C");
    h.update((content.len() as u64).to_be_bytes());
    h.update(content);
}

/// 디렉터리 아래ทุก 일반 파일을 재귀적으로 모은다(이름순). 숨김 파일도 포함한다.
fn guide_files(dir: &Path, what: &str) -> Result<Vec<(String, PathBuf)>, String> {
    fn walk(
        cur: &Path,
        prefix: &str,
        what: &str,
        out: &mut Vec<(String, PathBuf)>,
    ) -> Result<(), String> {
        let rd = fs::read_dir(cur).map_err(|e| format!("{what} 읽기 실패: {e}"))?;
        for ent in rd {
            let ent = ent.map_err(|e| format!("{what} 읽기 실패: {e}"))?;
            let name = ent
                .file_name()
                .into_string()
                .map_err(|bad| format!("{what}: UTF-8 이 아닌 파일 이름: {bad:?}"))?;
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let path = ent.path();
            let meta =
                fs::symlink_metadata(&path).map_err(|e| format!("{what}{rel} 확인 실패: {e}"))?;
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "{what}{rel}: 심볼릭 링크는 PDF 원문 입력에 넣을 수 없음"
                ));
            }
            if meta.file_type().is_dir() {
                walk(&path, &rel, what, out)?;
            } else if meta.file_type().is_file() {
                out.push((rel, path));
            } else {
                // FIFO·소켓·장치 파일은 읽으면 멈추거나 엉뚱한 바이트가 해시에 들어간다.
                return Err(format!(
                    "{what}{rel}: 일반 파일이 아닌 항목(FIFO·소켓·장치 등)은 PDF 원문 입력에 넣을 수 없음"
                ));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, "", what, &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// CRLF/LF 차이를 정규화할 텍스트 입력인지 확장자로 가른다.
/// 바이너리(이미지·압축·임의 확장자)는 원문 바이트를 그대로 해시한다.
fn is_text_hash_input(rel: &str) -> bool {
    let ext = Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "md" | "markdown"
            | "txt"
            | "tex"
            | "sty"
            | "cls"
            | "lua"
            | "bib"
            | "json"
            | "yaml"
            | "yml"
            | "toml"
    )
}

/// PDF 원문 해시. 장 파일·언어 디렉터리의 모든 자산(이미지·.bib·.tex 등)·`CHANGELOG.md`·
/// 조판 입력(`tools/` 이하 모든 파일)을 넣는다. 텍스트만 CRLF 를 정규화하고 바이너리는 원문 그대로다.
pub fn source_hash(root: &Path, lang: &str) -> Result<String, String> {
    let guide = root.join("docs/guide");
    let lang_dir = guide.join(lang);
    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    for (rel, path) in guide_files(&lang_dir, &format!("docs/guide/{lang}/"))? {
        entries.push((format!("docs/guide/{lang}/{rel}"), path));
    }
    entries.push(("docs/guide/CHANGELOG.md".into(), guide.join("CHANGELOG.md")));
    let tools = guide.join("tools");
    if !tools.is_dir() {
        return Err("docs/guide/tools/ 디렉터리가 없음 (PDF 조판 입력)".into());
    }
    for (rel, path) in guide_files(&tools, "docs/guide/tools/")? {
        entries.push((format!("docs/guide/tools/{rel}"), path));
    }

    let mut h = Sha256::new();
    for (name, path) in entries {
        let raw = fs::read(&path).map_err(|e| format!("{name} 읽기 실패: {e}"))?;
        if is_text_hash_input(&name) {
            hash_entry(&mut h, &name, &strip_cr(&raw));
        } else {
            hash_entry(&mut h, &name, &raw);
        }
    }
    let digest = h.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in digest.as_slice() {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    Ok(out)
}

fn strip_cr(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

#[derive(Clone, Debug)]
enum StaleReason {
    MissingCommit,
    NotAncestor,
    Commits(Vec<String>),
    Unknown(String),
}

fn staleness(
    root: &Path,
    chapters: &BTreeMap<String, Vec<Chapter>>,
) -> Vec<(String, String, StaleReason)> {
    // 1) 유일한 basis_commit별로 존재/조상 여부 및 커밋 목록(최신순)을 한 번씩만 조회한다.
    let mut basis_status: HashMap<String, Result<Vec<String>, StaleReason>> = HashMap::new();
    let mut all_commits_order: Vec<String> = Vec::new();
    let mut all_commits_set: BTreeSet<String> = BTreeSet::new();

    for lang in LANGS {
        let Some(list) = chapters.get(lang) else {
            continue;
        };
        for c in list {
            let basis = &c.basis_commit;
            if basis_status.contains_key(basis) {
                continue;
            }
            let obj = format!("{basis}^{{commit}}");
            if git(root, &["cat-file", "-e", &obj]).is_none() {
                basis_status.insert(basis.clone(), Err(StaleReason::MissingCommit));
                continue;
            }
            if git(root, &["merge-base", "--is-ancestor", basis, "HEAD"]).is_none() {
                basis_status.insert(basis.clone(), Err(StaleReason::NotAncestor));
                continue;
            }
            // 병합 커밋에서만 생긴 변경도 목록에 넣는다(`--no-merges` 를 쓰지 않는다). (#712)
            let range = format!("{basis}..HEAD");
            match git(root, &["rev-list", &range]) {
                Some(rev_out) => {
                    let hashes: Vec<String> = rev_out
                        .lines()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .collect();
                    for h in &hashes {
                        if all_commits_set.insert(h.clone()) {
                            all_commits_order.push(h.clone());
                        }
                    }
                    basis_status.insert(basis.clone(), Ok(hashes));
                }
                None => {
                    basis_status.insert(
                        basis.clone(),
                        Err(StaleReason::Unknown(
                            "커밋 목록(git rev-list) 조회에 실패해 신선도를 판정하지 못함".into(),
                        )),
                    );
                }
            }
        }
    }

    // 2) 합집합 커밋 전체의 제목과 변경 파일 목록을 단 1회 git diff-tree --stdin 으로 읽는다.
    let mut commit_info: HashMap<String, (String, BTreeSet<String>)> = HashMap::new();
    let mut info_error: Option<String> = None;
    if !all_commits_order.is_empty() {
        use std::process::Stdio;
        // `-z` 로 파일 이름의 따옴표·공백 문제를 없애고, `-m` 으로 병합 커밋 변경도 받는다. (#712)
        let spawned = Command::new("git")
            .args([
                "-c",
                "diff.renames=false",
                "-c",
                "core.quotePath=false",
                "diff-tree",
                "--stdin",
                "--root",
                "--name-only",
                "-r",
                "--no-renames",
                "-m",
                "--format=%x01%H%x09%h %s",
                "-z",
            ])
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            Ok(child) => {
                let payload = format!("{}\n", all_commits_order.join("\n"));
                match feed_stdin_while_waiting(child, payload.into_bytes()) {
                    Ok(out) if out.status.success() => {
                        let mut cur_hash: Option<String> = None;
                        let mut after_header = false;
                        for field in out.stdout.split(|&b| b == 0) {
                            if field.is_empty() {
                                continue;
                            }
                            let text = String::from_utf8_lossy(field);
                            let text: &str = if after_header {
                                text.strip_prefix('\n').unwrap_or(text.as_ref())
                            } else {
                                text.as_ref()
                            };
                            after_header = false;
                            if let Some(rest) = text.strip_prefix('\u{1}') {
                                let (h, label) = rest.split_once('\t').unwrap_or((rest, ""));
                                let e = commit_info
                                    .entry(h.to_string())
                                    .or_insert_with(|| (label.to_string(), BTreeSet::new()));
                                if e.0.is_empty() {
                                    e.0 = label.to_string();
                                }
                                cur_hash = Some(h.to_string());
                                after_header = true;
                            } else if let Some(ref h) = cur_hash {
                                if let Some((_, files)) = commit_info.get_mut(h) {
                                    files.insert(text.to_string());
                                }
                            }
                        }
                    }
                    Ok(out) => {
                        info_error = Some(format!(
                            "git diff-tree 가 종료 상태 {:?} 로 끝나 변경 파일 목록을 읽지 못함",
                            out.status.code()
                        ))
                    }
                    Err(e) => info_error = Some(format!("git diff-tree 실행 실패: {e}")),
                }
            }
            Err(e) => info_error = Some(format!("git diff-tree 실행 실패: {e}")),
        }
    }

    // 3) 메모리에서 각 장의 sources 와 대조한다.
    let mut out = Vec::new();
    for lang in LANGS {
        let Some(list) = chapters.get(lang) else {
            continue;
        };
        for c in list {
            let basis = &c.basis_commit;
            match basis_status.get(basis) {
                Some(Err(r)) => {
                    out.push((c.file.clone(), basis.clone(), r.clone()));
                }
                Some(Ok(hashes)) => {
                    if hashes.is_empty() {
                        continue;
                    }
                    if let Some(e) = &info_error {
                        out.push((
                            c.file.clone(),
                            basis.clone(),
                            StaleReason::Unknown(format!("{e} — 신선도를 판정하지 못함")),
                        ));
                        continue;
                    }
                    let mut commits = Vec::new();
                    let mut missing: Option<String> = None;
                    for h in hashes {
                        let Some((label, touched)) = commit_info.get(h) else {
                            missing = Some(h.clone());
                            continue;
                        };
                        // 같은 커밋이 장 파일도 고쳤다는 이유로 소스 변경을 면제하지 않는다. (#712)
                        if c.sources.iter().any(|s| source_matches(s, touched)) {
                            commits.push(label.clone());
                        }
                    }
                    if !commits.is_empty() {
                        out.push((c.file.clone(), basis.clone(), StaleReason::Commits(commits)));
                    } else if let Some(h) = missing {
                        out.push((
                            c.file.clone(),
                            basis.clone(),
                            StaleReason::Unknown(format!(
                                "커밋 {h} 의 변경 파일을 조회하지 못해 신선도를 판정하지 못함"
                            )),
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// `git` 을 NUL 구분 출력으로 실행한다(`-z`). 따옴표·공백이 든 파일 이름을 그대로 받는다.
fn git_z(root: &Path, args: &[&str]) -> Option<Vec<String>> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        out.stdout
            .split(|&b| b == 0)
            .filter(|f| !f.is_empty())
            .map(|f| String::from_utf8_lossy(f).into_owned())
            .collect(),
    )
}

/// `--affected` 가 보는 변경 파일 집합: 기준 커밋 이후 커밋된 것 + 스테이징 + 작업 트리 + 추적하지 않는 새 파일. (#712)
/// 기준이 실제 커밋인지 먼저 확인하고, 이름 변경의 옛 경로도 남기도록 `--no-renames` 를 쓴다.
fn changed_files(root: &Path, base: &str) -> Option<BTreeSet<String>> {
    if git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{base}^{{commit}}"),
        ],
    )
    .is_none()
    {
        eprintln!("기준 '{base}' 는 커밋이 아님");
        return None;
    }
    let range = format!("{base}...HEAD");
    let mut set: BTreeSet<String> = BTreeSet::new();
    if let Some(v) = git_z(root, &["diff", "--no-renames", "--name-only", "-z", &range]) {
        set.extend(v);
    } else if let Some(v) = git_z(root, &["diff", "--no-renames", "--name-only", "-z", base]) {
        set.extend(v);
    } else {
        eprintln!("기준 '{base}' 와 HEAD 의 공통 조상 및 차이를 구하지 못함");
        return None;
    }
    for args in [
        ["diff", "--no-renames", "--name-only", "-z", "--cached"].as_slice(),
        ["diff", "--no-renames", "--name-only", "-z"].as_slice(),
        ["ls-files", "-z", "--others", "--exclude-standard"].as_slice(),
    ] {
        match git_z(root, args) {
            Some(v) => set.extend(v),
            None => {
                eprintln!("보조 git 조회 실패: git {}", args.join(" "));
                return None;
            }
        }
    }
    Some(set)
}

fn affected(root: &Path, chapters: &BTreeMap<String, Vec<Chapter>>, base: &str) -> i32 {
    let Some(files) = changed_files(root, base) else {
        eprintln!("기준 '{base}' 와 비교할 수 없습니다.");
        return 2;
    };
    // ko·en 어느 쪽에만 있는 장도 찾는다. 같은 id 는 한 번만 적는다.
    let mut hits: BTreeMap<String, (u32, BTreeSet<String>)> = BTreeMap::new();
    for lang in LANGS {
        let Some(list) = chapters.get(lang) else {
            continue;
        };
        for c in list {
            for s in &c.sources {
                for f in &files {
                    if !source_matches_file(s, f) {
                        continue;
                    }
                    let entry = hits
                        .entry(c.id.clone())
                        .or_insert_with(|| (c.order, BTreeSet::new()));
                    entry.0 = entry.0.min(c.order);
                    entry.1.insert(f.clone());
                }
            }
        }
    }
    if hits.is_empty() {
        println!("바뀐 소스가 설명된 장이 없습니다.");
        return 0;
    }
    println!("다시 읽고 고칠 장 (ko·en 둘 다):");
    let mut matched: Vec<(u32, String, Vec<String>)> = hits
        .into_iter()
        .map(|(id, (order, list))| (order, id, list.into_iter().collect()))
        .collect();
    matched.sort();
    for (order, id, list) in matched {
        println!("  {:02}-{}: {}", order, id, list.join(", "));
    }
    0
}

const USAGE: &str =
    "usage: klaw-tools guide-check [--root DIR] [--write] [--check-pdf] [--strict] [--affected [BASE]]";

struct Opts {
    root: PathBuf,
    write: bool,
    check_pdf: bool,
    strict: bool,
    affected: Option<String>,
}

/// 인자를 해석한다. `--root` 값이 빠졌거나 함께 쓸 수 없는 조합이면 사용법 오류로 돌려준다. (#712)
fn parse_args(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts {
        root: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        write: false,
        check_pdf: false,
        strict: false,
        affected: None,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                i += 1;
                match args.get(i) {
                    Some(v) if !v.starts_with('-') => o.root = PathBuf::from(v),
                    Some(v) => {
                        return Err(format!("--root 뒤에 디렉터리가 필요합니다 (받은 값: {v})"))
                    }
                    None => return Err("--root 뒤에 디렉터리가 필요합니다".into()),
                }
            }
            "--write" => o.write = true,
            "--check-pdf" => o.check_pdf = true,
            "--strict" => o.strict = true,
            "--affected" => {
                let mut base = "origin/develop".to_string();
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') {
                        i += 1;
                        base = next.clone();
                    }
                }
                o.affected = Some(base);
            }
            other => return Err(format!("알 수 없는 인자: {other}")),
        }
        i += 1;
    }
    if o.affected.is_some() {
        if o.write {
            return Err("--affected 와 --write 는 함께 쓸 수 없습니다".into());
        }
        if o.check_pdf {
            return Err("--affected 와 --check-pdf 는 함께 쓸 수 없습니다".into());
        }
        if o.strict {
            return Err("--affected 와 --strict 는 함께 쓸 수 없습니다".into());
        }
    }
    Ok(o)
}

/// 차례 표지는 정확히 한 쌍이고 `start` 가 `end` 보다 앞서야 한다. (#712)
fn check_toc_markers(readme: &str) -> Vec<String> {
    let mut errors = Vec::new();
    let starts = marker_positions_outside_fences(readme, TOC_START);
    let ends = marker_positions_outside_fences(readme, TOC_END);
    if starts.len() != 1 || ends.len() != 1 {
        errors.push(format!(
            "docs/guide/README.md 의 목차 표지는 정확히 한 쌍이여야 함 (guide-toc:start {}개, guide-toc:end {}개)",
            starts.len(),
            ends.len()
        ));
        return errors;
    }
    if starts[0] > ends[0] {
        errors.push(
            "docs/guide/README.md 의 guide-toc:end 가 guide-toc:start 보다 앞에 있음".to_string(),
        );
    }
    errors
}

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        eprintln!("{USAGE}");
        return 0;
    }
    let opts = match parse_args(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return 2;
        }
    };
    let root = opts.root;
    let (write, check_pdf, strict) = (opts.write, opts.check_pdf, opts.strict);

    let (chapters, mut errors) = load_chapters(&root);
    if let Some(base) = opts.affected {
        // `--affected` 도 다른 검사와 같은 sources 유효성·ko·en 짝 검사를 먼저 통과해야 한다.
        // 정규화되지 않았거나 없는 경로는 변경 파일과 맞지 않아 "영향받는 장 없음"으로 숨지 않는다.
        errors.extend(check_pairs(&chapters));
        errors.extend(check_sources(&root, &chapters));
        for e in &errors {
            println!("FAIL: {e}");
        }
        if !errors.is_empty() {
            return 1;
        }
        let code = affected(&root, &chapters, &base);
        return code;
    }

    errors.extend(check_pairs(&chapters));
    errors.extend(check_sources(&root, &chapters));

    let guide = root.join("docs/guide");
    let index = build_index(&chapters);
    let index_text = format!("{}\n", serde_json::to_string_pretty(&index).unwrap());
    let index_path = guide.join("index.json");
    let readme_path = guide.join("README.md");
    let readme = match fs::read_to_string(&readme_path) {
        Ok(t) => Some(t),
        Err(e) => {
            errors.push(format!("docs/guide/README.md 읽기 실패: {e}"));
            None
        }
    };
    let new_readme = match &readme {
        Some(t) => {
            let toc_errors = check_toc_markers(t);
            let toc_ok = toc_errors.is_empty();
            errors.extend(toc_errors);
            if toc_ok {
                replace_toc(t, &build_toc(&index))
            } else {
                t.clone()
            }
        }
        None => String::new(),
    };

    if write && errors.is_empty() {
        if let Err(e) = fs::write(&index_path, &index_text) {
            eprintln!("index.json 쓰기 실패: {e}");
            return 1;
        }
        if let Err(e) = fs::write(&readme_path, &new_readme) {
            eprintln!("README.md 쓰기 실패: {e}");
            return 1;
        }
        println!("index.json 과 README 목차를 다시 만들었습니다.");
    } else {
        match fs::read_to_string(&index_path) {
            Ok(cur) => {
                if cur.replace("\r\n", "\n") != index_text {
                    errors.push(
                        "docs/guide/index.json 이 머리말과 다름 (klaw-tools guide-check --write)"
                            .into(),
                    );
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                errors.push("docs/guide/index.json 이 없음 (klaw-tools guide-check --write)".into())
            }
            Err(e) => errors.push(format!("docs/guide/index.json 읽기 실패: {e}")),
        }
        if let Some(cur) = &readme {
            if cur.replace("\r\n", "\n") != new_readme.replace("\r\n", "\n") {
                errors.push(
                    "docs/guide/README.md 목차가 머리말과 다름 (klaw-tools guide-check --write)"
                        .into(),
                );
            }
        }
    }

    let mut warnings = Vec::new();
    for (file, basis, reason) in staleness(&root, &chapters) {
        match reason {
            StaleReason::MissingCommit => warnings.push(format!(
                "{file}: 기준 커밋 {basis} 을 이 클론에서 찾을 수 없어 신선도를 판정하지 못함"
            )),
            StaleReason::NotAncestor => warnings.push(format!(
                "{file}: 기준 커밋 {basis} 이 현재 브랜치(HEAD)의 조상이 아님 (develop 커밋으로 적어야 함)"
            )),
            StaleReason::Commits(cs) => warnings.push(format!(
                "{file}: 기준 커밋 {basis} 뒤에 설명 대상 소스가 바뀜 ({}건, 최근: {})",
                cs.len(),
                cs[0]
            )),
            StaleReason::Unknown(msg) => warnings.push(format!("{file}: {msg}")),
        }
    }

    let pdf_issues = check_pdf_manifest(&root, &guide, check_pdf);
    if check_pdf {
        errors.extend(pdf_issues);
    } else {
        warnings.extend(pdf_issues);
    }

    for e in &errors {
        println!("FAIL: {e}");
    }
    for w in &warnings {
        println!("WARN: {w}");
    }
    let n: usize = chapters.values().map(Vec::len).sum();
    if !errors.is_empty() || (strict && !warnings.is_empty()) {
        println!(
            "guide check FAILED ({n}개 장, 오류 {}, 경고 {})",
            errors.len(),
            warnings.len()
        );
        1
    } else {
        println!("guide check ok ({n}개 장, 경고 {})", warnings.len());
        0
    }
}

fn is_safe_pdf_filename(name: &str) -> bool {
    let mut comps = Path::new(name).components();
    matches!(comps.next(), Some(std::path::Component::Normal(_))) && comps.next().is_none()
}

/// 이미 유효한 JSON 문자열에서 객체 중복 키를 찾는다. serde_json::Value 는 같은 키를
/// 마지막 값 하나로 합쳐 앞의 잘못된 항목을 조용히 지운다.
pub(crate) fn duplicate_json_key(raw: &str) -> Option<String> {
    struct P<'a> {
        s: &'a [u8],
        i: usize,
    }
    impl<'a> P<'a> {
        fn ws(&mut self) {
            while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
        }
        fn string_span(&mut self) -> Option<(usize, usize)> {
            self.ws();
            if self.s.get(self.i) != Some(&b'"') {
                return None;
            }
            let start = self.i;
            self.i += 1;
            while self.i < self.s.len() {
                match self.s[self.i] {
                    b'\\' => self.i += 2,
                    b'"' => {
                        self.i += 1;
                        return Some((start, self.i));
                    }
                    _ => self.i += 1,
                }
            }
            None
        }
        fn value(&mut self) -> Option<String> {
            self.ws();
            match self.s.get(self.i).copied()? {
                b'{' => {
                    self.i += 1;
                    let mut seen = BTreeSet::new();
                    self.ws();
                    if self.s.get(self.i) == Some(&b'}') {
                        self.i += 1;
                        return None;
                    }
                    loop {
                        let (a, b) = self.string_span()?;
                        let key_raw = std::str::from_utf8(&self.s[a..b]).ok()?;
                        let key: String =
                            serde_json::from_str(key_raw).unwrap_or_else(|_| key_raw.to_string());
                        if !seen.insert(key.clone()) {
                            return Some(key);
                        }
                        self.ws();
                        if self.s.get(self.i) != Some(&b':') {
                            return None;
                        }
                        self.i += 1;
                        if let Some(d) = self.value() {
                            return Some(d);
                        }
                        self.ws();
                        match self.s.get(self.i) {
                            Some(&b',') => self.i += 1,
                            Some(&b'}') => {
                                self.i += 1;
                                return None;
                            }
                            _ => return None,
                        }
                    }
                }
                b'[' => {
                    self.i += 1;
                    self.ws();
                    if self.s.get(self.i) == Some(&b']') {
                        self.i += 1;
                        return None;
                    }
                    loop {
                        if let Some(d) = self.value() {
                            return Some(d);
                        }
                        self.ws();
                        match self.s.get(self.i) {
                            Some(&b',') => self.i += 1,
                            Some(&b']') => {
                                self.i += 1;
                                return None;
                            }
                            _ => return None,
                        }
                    }
                }
                b'"' => {
                    self.string_span()?;
                    None
                }
                _ => {
                    while self.i < self.s.len()
                        && !matches!(
                            self.s[self.i],
                            b',' | b'}' | b']' | b' ' | b'\n' | b'\r' | b'\t'
                        )
                    {
                        self.i += 1;
                    }
                    None
                }
            }
        }
    }
    P {
        s: raw.as_bytes(),
        i: 0,
    }
    .value()
}

/// 서로 다른 이름이 같은 실제 파일을 가리키는지 비교할 열쇠. 심볼릭 링크는 정규 경로로,
/// 하드 링크는 유닉스 장치·inode 로 잡는다.
fn pdf_file_identity(path: &Path) -> (Option<PathBuf>, Option<(u64, u64)>) {
    let canon = fs::canonicalize(path).ok();
    #[cfg(unix)]
    let inode = fs::metadata(path).ok().map(|m| {
        use std::os::unix::fs::MetadataExt;
        (m.dev(), m.ino())
    });
    #[cfg(not(unix))]
    let inode = None;
    (canon, inode)
}

fn check_pdf_manifest(root: &Path, guide: &Path, check_pdf: bool) -> Vec<String> {
    let mut pdf_issues = Vec::new();
    let pdf_dir = guide.join("pdf");
    let man_path = pdf_dir.join("manifest.json");
    if !man_path.exists() {
        if check_pdf {
            pdf_issues.push("docs/guide/pdf/manifest.json 이 없음 (klaw-tools guide-build)".into());
        }
        return pdf_issues;
    }
    let raw = match fs::read_to_string(&man_path) {
        Ok(s) => s,
        Err(e) => {
            pdf_issues.push(format!(
                "docs/guide/pdf/manifest.json 을 읽지 못함: {e} (klaw-tools guide-build)"
            ));
            return pdf_issues;
        }
    };
    let man: Value = match serde_json::from_str::<Value>(&raw) {
        Ok(v) if v.is_object() => {
            if let Some(dup) = duplicate_json_key(&raw) {
                pdf_issues.push(format!(
                    "docs/guide/pdf/manifest.json 에 같은 키 '{dup}' 가 둘 이상 있음 (klaw-tools guide-build)"
                ));
                return pdf_issues;
            }
            v
        }
        Ok(_) => {
            pdf_issues.push(
                "docs/guide/pdf/manifest.json 최상위가 JSON 객체가 아님 (klaw-tools guide-build)"
                    .into(),
            );
            return pdf_issues;
        }
        Err(e) => {
            pdf_issues.push(format!(
                "docs/guide/pdf/manifest.json JSON 구문이 올바르지 않음: {e} (klaw-tools guide-build)"
            ));
            return pdf_issues;
        }
    };

    let mut seen_pdfs: HashMap<String, &str> = HashMap::new();
    let mut seen_paths: HashMap<PathBuf, String> = HashMap::new();
    let mut seen_inodes: HashMap<(u64, u64), String> = HashMap::new();
    for lang in LANGS {
        let Some(ent) = man.get(lang).filter(|v| v.is_object()) else {
            pdf_issues.push(format!(
                "pdf/klaw-guide-{lang}.pdf 가 아직 만들어지지 않음 (klaw-tools guide-build)"
            ));
            continue;
        };
        match source_hash(root, lang) {
            Ok(h) if ent["source_sha256"].as_str() == Some(h.as_str()) => {}
            Ok(_) => pdf_issues.push(format!(
                "pdf/klaw-guide-{lang}.pdf 가 지금 원문보다 오래됨 (klaw-tools guide-build)"
            )),
            Err(e) => pdf_issues.push(format!(
                "pdf/klaw-guide-{lang}.pdf 의 원문 해시를 계산하지 못함: {e} (klaw-tools guide-build)"
            )),
        }
        let default_name = format!("klaw-guide-{lang}.pdf");
        let pdf_name = match ent.get("pdf") {
            Some(v) => match v.as_str() {
                Some(s) if !s.is_empty() => s,
                _ => {
                    pdf_issues.push(format!(
                        "docs/guide/pdf/manifest.json 의 pdf 파일명이 올바르지 않음 ({lang})"
                    ));
                    continue;
                }
            },
            None => &default_name,
        };
        if !is_safe_pdf_filename(pdf_name) {
            pdf_issues.push(format!(
                "docs/guide/pdf/manifest.json 의 pdf 파일명이 올바르지 않음 ({lang}: {pdf_name})"
            ));
            continue;
        }
        if let Some(prev_lang) = seen_pdfs.insert(pdf_name.to_string(), lang) {
            pdf_issues.push(format!(
                "docs/guide/pdf/manifest.json 의 pdf 파일명이 중복됨 ({prev_lang}, {lang}: {pdf_name})"
            ));
            continue;
        }
        let pdf_path = pdf_dir.join(pdf_name);
        let (canon, inode) = pdf_file_identity(&pdf_path);
        if let Some(cp) = canon {
            if let Some(prev_lang) = seen_paths.insert(cp, lang.to_string()) {
                if prev_lang != lang {
                    pdf_issues.push(format!(
                        "docs/guide/pdf/manifest.json 의 {prev_lang}·{lang} pdf 가 같은 실제 파일을 가리킴 ({pdf_name})"
                    ));
                    continue;
                }
            }
        }
        if let Some(ino) = inode {
            if let Some(prev_lang) = seen_inodes.insert(ino, lang.to_string()) {
                if prev_lang != lang {
                    pdf_issues.push(format!(
                        "docs/guide/pdf/manifest.json 의 {prev_lang}·{lang} pdf 가 같은 실제 파일(하드 링크)임 ({pdf_name})"
                    ));
                    continue;
                }
            }
        }
        if let Err(e) = crate::guide_build::verify_pdf_output(&pdf_path) {
            pdf_issues.push(format!("pdf/{pdf_name} 검증 실패: {e}"));
        }
    }
    pdf_issues
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_matter_parsing() {
        let md = "---\nid: intro\norder: 01\nlang: ko\ntitle: \"소개\"\nsummary: 요약\nupdated: 2026-12-14\nbasis_commit: abcdef123456\nsources:\n  - rust/klaw-build/src/main.rs\nkeywords:\n  - 소개\n---\n\n# 소개\n\n본문\n";
        let (meta, body) = parse_front_matter(md).unwrap().unwrap();
        assert_eq!(scalar_str(&meta["id"]).as_deref(), Some("intro"));
        assert!(body.starts_with("# 소개"));
    }

    fn setup_fake_guide_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "klaw-guide-check-test-{}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let guide = root.join("docs/guide");
        fs::create_dir_all(guide.join("ko")).unwrap();
        fs::create_dir_all(guide.join("en")).unwrap();
        fs::create_dir_all(guide.join("pdf")).unwrap();
        fs::create_dir_all(guide.join("tools")).unwrap();
        fs::write(guide.join("tools/header.tex"), "% header\n").unwrap();
        fs::write(guide.join("tools/codeblock.lua"), "-- filter\n").unwrap();
        fs::write(guide.join("CHANGELOG.md"), "# 변경 기록\n").unwrap();
        fs::write(root.join("README.md"), "# 테스트 저장소\n").unwrap();
        fs::write(guide.join("ko/01-intro.md"), "# 소개\n").unwrap();
        fs::write(guide.join("en/01-intro.md"), "# Intro\n").unwrap();
        root
    }

    #[test]
    fn check_pdf_manifest_validates_json_and_pdf_files() {
        let root = setup_fake_guide_root("valid-and-corrupt");
        let guide = root.join("docs/guide");
        let pdf_dir = guide.join("pdf");

        // 정상 manifest + 정상 PDF 헤더
        let h_ko = source_hash(&root, "ko").unwrap();
        let h_en = source_hash(&root, "en").unwrap();
        fs::write(
            pdf_dir.join("klaw-guide-ko.pdf"),
            b"%PDF-1.7\nbody\nstartxref\n0\n%%EOF\n",
        )
        .unwrap();
        fs::write(
            pdf_dir.join("klaw-guide-en.pdf"),
            b"%PDF-1.7\nbody\nstartxref\n0\n%%EOF\n",
        )
        .unwrap();
        let valid_man = serde_json::json!({
            "ko": { "pdf": "klaw-guide-ko.pdf", "source_sha256": h_ko },
            "en": { "pdf": "klaw-guide-en.pdf", "source_sha256": h_en }
        });
        fs::write(pdf_dir.join("manifest.json"), valid_man.to_string()).unwrap();
        assert!(check_pdf_manifest(&root, &guide, true).is_empty());

        // 해시는 같아도 실제 PDF가 HTML 등으로 덮였으면 검증 실패
        fs::write(pdf_dir.join("klaw-guide-ko.pdf"), b"<!DOCTYPE html>").unwrap();
        let html_issues = check_pdf_manifest(&root, &guide, true);
        assert!(
            html_issues.iter().any(|m| m.contains("검증 실패")),
            "{html_issues:?}"
        );

        // PDF 파일 누락
        fs::remove_file(pdf_dir.join("klaw-guide-ko.pdf")).unwrap();
        let missing_issues = check_pdf_manifest(&root, &guide, true);
        assert!(
            missing_issues.iter().any(|m| m.contains("생성되지 않음")),
            "{missing_issues:?}"
        );

        // 경로 이탈 파일명 거부
        let traversal_man = serde_json::json!({
            "ko": { "pdf": "../klaw-guide-ko.pdf", "source_sha256": h_ko },
            "en": { "pdf": "klaw-guide-en.pdf", "source_sha256": h_en }
        });
        fs::write(pdf_dir.join("manifest.json"), traversal_man.to_string()).unwrap();
        let trav_issues = check_pdf_manifest(&root, &guide, true);
        assert!(
            trav_issues
                .iter()
                .any(|m| m.contains("파일명이 올바르지 않음")),
            "{trav_issues:?}"
        );

        // #630: ko/en 이 같은 PDF 파일명을 가리키면 거부
        let dup_man = serde_json::json!({
            "ko": { "pdf": "klaw-guide-en.pdf", "source_sha256": h_ko },
            "en": { "pdf": "klaw-guide-en.pdf", "source_sha256": h_en }
        });
        fs::write(pdf_dir.join("manifest.json"), dup_man.to_string()).unwrap();
        let dup_issues = check_pdf_manifest(&root, &guide, true);
        assert!(
            dup_issues.iter().any(|m| m.contains("중복됨")),
            "{dup_issues:?}"
        );

        // 손상된 manifest.json 을 조용히 통과시키지 않고 오류로 보고
        fs::write(pdf_dir.join("manifest.json"), "{broken json").unwrap();
        let bad_json = check_pdf_manifest(&root, &guide, true);
        assert!(
            bad_json
                .iter()
                .any(|m| m.contains("JSON 구문이 올바르지 않음")),
            "{bad_json:?}"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn affected_returns_failure_when_chapter_load_fails() {
        let root = setup_fake_guide_root("affected-load-fail");
        // setup_fake_guide_root의 장은 머리말이 없어 load_chapters가 FAIL을 낸다.
        for args in [
            ["init", "-q"].as_slice(),
            ["config", "user.email", "test@example.invalid"].as_slice(),
            ["config", "user.name", "Test"].as_slice(),
            ["add", "."].as_slice(),
            ["commit", "-qm", "init"].as_slice(),
        ] {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .status()
                .unwrap();
            assert!(status.success());
        }
        let code = run(&[
            "--root".into(),
            root.to_string_lossy().into_owned(),
            "--affected".into(),
            "HEAD".into(),
        ]);
        assert_eq!(code, 1);
        let _ = fs::remove_dir_all(&root);
    }

    // ── #712 회귀 시험 ────────────────────────────────────────────────

    fn chapter_text(
        id: &str,
        order: u32,
        lang: &str,
        title: &str,
        updated: &str,
        basis: &str,
        sources: &[&str],
    ) -> String {
        let mut s = format!(
            "---\nid: {id}\norder: {order}\nlang: {lang}\ntitle: {title}\nsummary: 한 줄 요약\nupdated: {updated}\nbasis_commit: {basis}\nsources:\n"
        );
        for src in sources {
            s.push_str(&format!("  - {src}\n"));
        }
        s.push_str(&format!(
            "keywords:\n  - 키워드\n---\n\n# {title}\n\n본문\n"
        ));
        s
    }

    fn valid_root(tag: &str) -> PathBuf {
        let root = setup_fake_guide_root(tag);
        let guide = root.join("docs/guide");
        fs::write(
            guide.join("ko/01-intro.md"),
            chapter_text(
                "intro",
                1,
                "ko",
                "소개",
                "2026-12-10",
                "abcdef123456",
                &["README.md"],
            ),
        )
        .unwrap();
        fs::write(
            guide.join("en/01-intro.md"),
            chapter_text(
                "intro",
                1,
                "en",
                "Introduction",
                "2026-12-10",
                "abcdef123456",
                &["README.md"],
            ),
        )
        .unwrap();
        root
    }

    fn args(root: &Path, extra: &[&str]) -> Vec<String> {
        let mut v = vec!["--root".to_string(), root.to_string_lossy().into_owned()];
        v.extend(extra.iter().map(|s| s.to_string()));
        v
    }

    fn git_run(root: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} 실패");
    }

    fn init_repo(root: &Path) {
        git_run(root, &["init", "-q"]);
        git_run(root, &["config", "user.email", "test@example.invalid"]);
        git_run(root, &["config", "user.name", "Test"]);
    }

    fn commit_all(root: &Path, msg: &str) -> String {
        git_run(root, &["add", "-A"]);
        git_run(root, &["commit", "-qm", msg]);
        git(root, &["rev-parse", "HEAD"]).unwrap()
    }

    #[test]
    fn front_matter_rejects_empty_scalars_bad_date_and_revspec_basis() {
        let root = valid_root("712-fm");
        let p = root.join("docs/guide/ko/01-intro.md");
        let base = chapter_text(
            "intro",
            1,
            "ko",
            "소개",
            "2026-12-10",
            "abcdef123456",
            &["README.md"],
        );

        fs::write(&p, base.replace("title: 소개", "title:")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("'title'")),
            "빈 title 이 통과함: {errors:?}"
        );

        fs::write(&p, base.replace("title: 소개", "title:\n  - 소개")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("'title'")),
            "목록 title 이 통과함: {errors:?}"
        );

        fs::write(&p, base.replace("summary: 한 줄 요약", "summary:")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("'summary'")),
            "빈 summary 가 통과함: {errors:?}"
        );

        fs::write(
            &p,
            base.replace("updated: 2026-12-10", "updated: 2026-02-30"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("updated")),
            "없는 날짜가 통과함: {errors:?}"
        );

        fs::write(
            &p,
            base.replace("basis_commit: abcdef123456", "basis_commit: HEAD"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("basis_commit")),
            "basis_commit: HEAD 가 통과함: {errors:?}"
        );

        // 정상 입력은 통과해야 한다.
        fs::write(&p, &base).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(errors.is_empty(), "정상 장이 실패함: {errors:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn front_matter_rejects_duplicate_keys_list_under_scalar_and_unknown_keys() {
        let root = valid_root("712-fm-dup");
        let p = root.join("docs/guide/ko/01-intro.md");
        let base = chapter_text(
            "intro",
            1,
            "ko",
            "소개",
            "2026-12-10",
            "abcdef123456",
            &["README.md"],
        );

        fs::write(
            &p,
            base.replace(
                "summary: 한 줄 요약",
                "summary: 한 줄 요약\nsummary: 또 요약",
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("두 번")),
            "중복 키가 통과함: {errors:?}"
        );

        fs::write(
            &p,
            base.replace("summary: 한 줄 요약", "summary: 한 줄 요약\n  - 목록"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("목록 항목")),
            "스칼라 뒤 목록 항목이 통과함: {errors:?}"
        );

        fs::write(&p, base.replace("keywords:", "extra: 1\nkeywords:")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("알 수 없는 칸")),
            "알 수 없는 키가 통과함: {errors:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unknown_front_matter_keys_are_reported_in_sorted_order_929() {
        let root = valid_root("929-fm-unknown");
        let p = root.join("docs/guide/ko/01-intro.md");
        let base = chapter_text("intro", 1, "ko", "소개", "2026-12-10", "abcdef123456", &["README.md"]);
        fs::write(
            &p,
            base.replace("keywords:", "zeta: 1\nalpha: 2\nmid: 3\nkeywords:"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        let msg = errors
            .iter()
            .find(|e| e.contains("알 수 없는 칸"))
            .expect("오류 없음");
        assert!(msg.contains("[\"alpha\", \"mid\", \"zeta\"]"), "정렬되지 않음: {msg}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn body_must_start_with_single_h1_outside_code_fence_matching_title() {
        let root = valid_root("712-h1");
        let p = root.join("docs/guide/ko/01-intro.md");
        let front = "---\nid: intro\norder: 1\nlang: ko\ntitle: 소개\nsummary: 요약\nupdated: 2026-12-10\nbasis_commit: abcdef123456\nsources:\n  - README.md\nkeywords:\n  - 소개\n---\n\n";

        // 펜스 안 `# 주석` 만 있고 본문은 `## 소제목` 으로 시작
        fs::write(&p, format!("{front}## 소제목\n\n```bash\n# 주석\n```\n")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("시작해야")),
            "펜스 안 주석으로 통과함: {errors:?}"
        );

        // H1 이 둘
        fs::write(&p, format!("{front}# 소개\n\n## 중간\n\n# 둘째\n")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("하나여야")),
            "H1 두 개가 통과함: {errors:?}"
        );

        // 머리말 title 과 다른 H1
        fs::write(&p, format!("{front}# 다른 제목\n\n본문\n")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("과 다름")),
            "title 과 다른 H1 이 통과함: {errors:?}"
        );

        // 펜스 안 `# 주석` 은 H1 이 아니다(실제 장 17 처럼).
        fs::write(
            &p,
            format!("{front}# 소개\n\n```bash\n# 주석\n$ ls\n```\n\n본문\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(!errors.iter().any(|e| e.contains("제목")), "{errors:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn body_structure_rejects_heading_jumps_and_ragged_table_rows_789() {
        let root = valid_root("789-structure");
        let p = root.join("docs/guide/ko/01-intro.md");
        let front = "---\nid: intro\norder: 1\nlang: ko\ntitle: 소개\nsummary: 요약\nupdated: 2026-12-10\nbasis_commit: abcdef123456\nsources:\n  - README.md\nkeywords:\n  - 소개\n---\n\n";

        // `#` 뒤 `###` 는 단계 건너뜀
        fs::write(&p, format!("{front}# 소개\n\n### Q1. 질문\n\n답변\n")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("건너뜀")),
            "단계 건너뜀이 통과함: {errors:?}"
        );

        // Setext H2 뒤 `####` 도 단계 건너뜀
        fs::write(
            &p,
            format!("{front}# 소개\n\n소제목\n---\n\n#### 깊은 제목\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("제목 단계가 2에서 4로 건너뜀")),
            "Setext 뒤 단계 건너뜀이 통과함: {errors:?}"
        );

        // 머리글 3열에 4셀 행(실제 en 90 패턴)
        fs::write(
            &p,
            format!(
                "{front}# 소개\n\n| 용어 | 뜻 | 장 |\n| --- | --- | --- |\n| **x** | `cmd` | 설명 | 6 |\n"
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("표 행 열 수 4")),
            "4셀 행이 통과함: {errors:?}"
        );

        // 이스케이프하지 않은 `||` 는 열이 두 개 더 된다(빈 셀 포함).
        fs::write(
            &p,
            format!(
                "{front}# 소개\n\n| 표기 | 뜻 | 예 |\n| --- | --- | --- |\n| ==, &&, ||, ! | Bool | `a` |\n"
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("표 행 열 수 5")),
            "이스케이프 없는 || 가 통과함: {errors:?}"
        );

        // 이스케이프 `\|` 는 코드 스팬 안이라도 구분자가 아니다.
        fs::write(
            &p,
            format!(
                "{front}# 소개\n\n| 표기 | 뜻 | 예 |\n| --- | --- | --- |\n| `==`, `&&`, \\|\\|, `!` | Bool | `a` |\n"
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            !errors.iter().any(|e| e.contains("열 수") || e.contains("건너뜀")),
            "이스케이프 표가 오류임: {errors:?}"
        );

        // 코드 스팬 안 이스케이프 없는 `|` 는 GFM·pandoc 표에서 셀을 나눈다.
        fs::write(
            &p,
            format!(
                "{front}# 소개\n\n| a | b |\n| --- | --- |\n| `x || y` | z |\n"
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("표 행 열 수 4")),
            "코드 스팬 안 이스케이프 없는 | 가 통과함: {errors:?}"
        );

        // 코드 스팬 안이라도 `\|` 로 이스케이프하면 구분자가 아니다.
        fs::write(
            &p,
            format!(
                "{front}# 소개\n\n| a | b |\n| --- | --- |\n| `x \\|\\| y` | z |\n"
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            !errors.iter().any(|e| e.contains("열 수") || e.contains("건너뜀")),
            "코드 스팬 안 이스케이프 \\| 가 오류임: {errors:?}"
        );

        // 이스케이프된 백슬래시 뒤 `|` 는 구분자다: 파일 내용 `\\|` 는 3셀이 된다.
        fs::write(
            &p,
            format!(
                "{front}# 소개\n\n| a | b |\n| --- | --- |\n| x \\\\| y | z |\n"
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("표 행 열 수 3")),
            "이스케이프된 백슬래시 뒤 | 가 통과함: {errors:?}"
        );

        // 백슬래시와 파이프를 모두 이스케이프하면(파일 내용 `\\\|`) 구분자가 아니다.
        fs::write(
            &p,
            format!(
                "{front}# 소개\n\n| a | b |\n| --- | --- |\n| x \\\\\\| y | z |\n"
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            !errors.iter().any(|e| e.contains("열 수") || e.contains("건너뜀")),
            "백슬래시·파이프 동시 이스케이프가 오류임: {errors:?}"
        );

        // 앞 `|` 없는 ragged 행이 표 상태를 꺼 뒤 행 검사를 무력화하지 않는다.
        fs::write(
            &p,
            format!(
                "{front}# 소개\n\n| a | b | c |\n| --- | --- | --- |\n1 | 2 | 3 | 4\n| 1 | 2 | 3 | 4 |\n"
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().filter(|e| e.contains("표 행 열 수 4")).count() >= 2,
            "앞 | 없는 ragged 행이 뒤 행 검사를 무력화함: {errors:?}"
        );

        // `|` 가 하나뿐인 행도 표 행으로 보고 계속 검사한다.
        fs::write(
            &p,
            format!(
                "{front}# 소개\n\n| a | b | c |\n| --- | --- | --- |\n| only\n| 1 | 2 | 3 | 4 |\n"
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("표 행 열 수 1"))
                && errors.iter().any(|e| e.contains("표 행 열 수 4")),
            "파이프 1개 행 뒤 검사가 꺼짐: {errors:?}"
        );

        // 앞 `|` 없는 표 전체도 검사한다.
        fs::write(
            &p,
            format!("{front}# 소개\n\na | b | c\n--- | --- | ---\n1 | 2 | 3 | 4\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("표 행 열 수 4")),
            "앞 | 없는 표가 통과함: {errors:?}"
        );

        // 구분자 행 열 수가 머리글과 다르면 오류다.
        fs::write(
            &p,
            format!("{front}# 소개\n\n| a | b | c |\n| --- | --- |\n| 1 | 2 | 3 |\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("표 구분자 행 열 수 2")),
            "구분자 행 열 수 불일치가 통과함: {errors:?}"
        );

        // 코드 펜스 안의 `###` 와 표 모양 줄은 본문 구조가 아니다.
        fs::write(
            &p,
            format!(
                "{front}# 소개\n\n```md\n### Q1. 펜스 안\n\n| a | b |\n| x |\n```\n\n## 소제목\n\n본문\n"
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            !errors.iter().any(|e| e.contains("열 수") || e.contains("건너뜀")),
            "펜스 안 줄이 오류임: {errors:?}"
        );

        // 코드 펜스 뒤 오류 줄 번호는 펜스 줄 수와 무관하게 본문 실제 줄이다.
        fs::write(
            &p,
            format!("{front}# 소개\n\n```md\nx\ny\nz\n```\n\n문단\n\n### Q1. 질문\n\n답변\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("본문 11번째 줄 제목 단계")),
            "펜스 뒤 줄 번호가 어긋남: {errors:?}"
        );

        // 파이프 0개 행도 1셀 표 행이다: 오류로 잡고 뒤 행 검사도 유지한다.
        fs::write(
            &p,
            format!(
                "{front}# 소개\n\n| a | b | c |\n| --- | --- | --- |\nonlyone\n| 1 | 2 | 3 | 4 |\n"
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("표 행 열 수 1"))
                && errors.iter().any(|e| e.contains("표 행 열 수 4")),
            "파이프 0개 행이 무시되거나 뒤 행 검사가 꺼짐: {errors:?}"
        );

        // 표 바로 뒤 주제 구분선 `---` 는 표를 끝낼 뿐 Setext H2 가 아니다(제목 단계 리셋 오탐 방지).
        fs::write(
            &p,
            format!(
                "{front}# 소개\n\n## A\n\n### B\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n---\n\n#### C\n"
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            !errors.iter().any(|e| e.contains("건너뜀") || e.contains("열 수")),
            "표 뒤 --- 를 Setext 로 오인함: {errors:?}"
        );

        // 표 뒤 `===`·`=`·`--` 는 Setext 밑줄이 아니라 1셀 표 행이다: 오류로 잡고 뒤 행 검사도 유지한다.
        for rule in ["===", "=", "--"] {
            fs::write(
                &p,
                format!(
                    "{front}# 소개\n\n| a | b | c |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n{rule}\n| 1 | 2 | 3 | 4 |\n"
                ),
            )
            .unwrap();
            let (_c, errors) = load_chapters(&root);
            assert!(
                errors.iter().any(|e| e.contains("표 행 열 수 1"))
                    && errors.iter().any(|e| e.contains("표 행 열 수 4")),
                "표 뒤 {rule} 행이 침묵 통과하거나 뒤 행 검사가 꺼짐: {errors:?}"
            );
        }

        // 첫 셀이 꺾쇠 표기인 행은 HTML 블록이 아니라 표 행이다: 오류로 잡고 뒤 행 검사도 유지한다.
        for row in [
            "<T> | x | y",
            "<span> | x | y",
            "<a href=\"/u\"> | x | y",
            "< 3 | x | y",
            "<my-widget> | x | y",
            "</span> | x | y",
        ] {
            fs::write(
                &p,
                format!(
                    "{front}# 소개\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n{row}\n| 1 | 2 | 3 |\n"
                ),
            )
            .unwrap();
            let (_c, errors) = load_chapters(&root);
            assert!(
                errors.iter().filter(|e| e.contains("표 행 열 수 3")).count() >= 2,
                "꺾쇠 표기 행 {row:?} 이 침묵 통과하거나 뒤 행 검사가 꺼짐: {errors:?}"
            );
        }

        // 표 바로 뒤 목록·HTML 블록·각주 정의·완전한 태그·탭 들여쓴 줄은 표를 끝낸다
        // (행으로 세어 열 수 오탐하지 않고, 뒤 ragged 행도 표 밖이라 검사하지 않는다).
        for tail in [
            "- note | x | y\n| 1 | 2 | 3 |\n",
            "<div> | x | y\n| 1 | 2 | 3 |\n",
            "</div> | x | y\n| 1 | 2 | 3 |\n",
            "<h2> | x | y\n| 1 | 2 | 3 |\n",
            "<script> | x | y\n| 1 | 2 | 3 |\n",
            "<!-- c --> | x | y\n| 1 | 2 | 3 |\n",
            "<span>\n| 1 | 2 | 3 |\n",
            "<br>\n| 1 | 2 | 3 |\n",
            "[^1]: note | x | y\n| 1 | 2 | 3 |\n",
            "\t| 1 | 2 | 3 |\n| 1 | 2 | 3 |\n",
            "  \t| 1 | 2 | 3 |\n| 1 | 2 | 3 |\n",
        ] {
            fs::write(
                &p,
                format!(
                    "{front}# 소개\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n{tail}"
                ),
            )
            .unwrap();
            let (_c, errors) = load_chapters(&root);
            assert!(
                !errors.iter().any(|e| e.contains("열 수")),
                "표 뒤 블록 시작 줄을 표 행으로 셈({tail:?}): {errors:?}"
            );
        }

        // 순서 목록 뒤 `---` 도 Setext 밑줄이 아니다.
        fs::write(
            &p,
            format!("{front}# 소개\n\n## A\n\n### B\n\n1. item\n---\n\n#### C\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            !errors.iter().any(|e| e.contains("건너뜀")),
            "순서 목록 뒤 주제 구분선을 Setext 로 오인함: {errors:?}"
        );

        // 구분자 셀은 콜론이 양끝에만 올 수 있다: `-:-` 는 GFM 구분자 행이 아니다.
        fs::write(
            &p,
            format!("{front}# 소개\n\na | b\n-:- | -:-\n1 | 2\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            !errors.iter().any(|e| e.contains("표 구분자 행") || e.contains("열 수")),
            "무효 구분자 셀을 표로 인정함: {errors:?}"
        );
        fs::write(
            &p,
            format!("{front}# 소개\n\na | b\n:---: | ---:\n1 | 2\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            !errors.iter().any(|e| e.contains("표 구분자 행") || e.contains("열 수")),
            "유효한 정렬 구분자 셀이 오탐됨: {errors:?}"
        );

        // 4칸 들여쓴 구분자·행은 표 밖(코드 블록 경계)이다.
        fs::write(
            &p,
            format!("{front}# 소개\n\na | b\n    --- | ---\n1 | 2 | 3\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            !errors.iter().any(|e| e.contains("열 수") || e.contains("표 구분자 행")),
            "4칸 들여쓴 구분자 행을 표로 인정함: {errors:?}"
        );
        // 탭 들여쓴 구분자 행은 표가 아니다(공백+탭으로 4열이 되는 경우 포함).
        for sep in ["\t--- | ---", "  \t--- | ---"] {
            fs::write(
                &p,
                format!("{front}# 소개\n\na | b\n{sep}\n1 | 2 | 3\n"),
            )
            .unwrap();
            let (_c, errors) = load_chapters(&root);
            assert!(
                !errors.iter().any(|e| e.contains("열 수") || e.contains("표 구분자 행")),
                "탭 들여쓴 구분자 행을 표로 인정함({sep:?}): {errors:?}"
            );
        }

        // HTML 블록 뒤 `---` 는 Setext H2 가 아니다(블록 시작 줄·블록 내부 줄 모두).
        for html in ["<div> x\n---\n", "<div>\ntext\n---\n", "<span>\n---\n"] {
            fs::write(
                &p,
                format!("{front}# 소개\n\n## A\n\n### B\n\n{html}\n#### C\n"),
            )
            .unwrap();
            let (_c, errors) = load_chapters(&root);
            assert!(
                !errors.iter().any(|e| e.contains("건너뜀")),
                "HTML 블록 뒤 --- 를 Setext 로 오인함({html:?}): {errors:?}"
            );
        }

        // 인라인 HTML 로 시작하는 진짜 문단 뒤 `---` 는 Setext H2 다(단계 리셋이 실제로 난다).
        for para in ["<span> text\n---\n", "text\n<span>\n---\n"] {
            fs::write(
                &p,
                format!("{front}# 소개\n\n## A\n\n### B\n\n{para}\n#### C\n"),
            )
            .unwrap();
            let (_c, errors) = load_chapters(&root);
            assert!(
                errors.iter().any(|e| e.contains("제목 단계가 2에서 4로 건너뜀")),
                "인라인 HTML 문단 뒤 --- Setext 를 놓침({para:?}): {errors:?}"
            );
        }

        // 각주 정의 뒤 `---` 도 Setext 밑줄이 아니라 주제 구분선이다.
        fs::write(
            &p,
            format!("{front}# 소개\n\n## A\n\n### B\n\n[^1]: note\n---\n\n#### C\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            !errors.iter().any(|e| e.contains("건너뜀")),
            "각주 정의 뒤 --- 를 Setext 로 오인함: {errors:?}"
        );

        // 자기닫힘 `<script/>`·`<pre/>` 등은 타입 7에서 제외돼 HTML 블록이 아니다:
        // 1열 표 행으로 남고 뒤 ragged 행 검사도 유지된다.
        for row in [
            "<script/>",
            "<pre/>",
            "<style/>",
            "<textarea/>",
            "<SCRIPT/>",
        ] {
            fs::write(
                &p,
                format!(
                    "{front}# 소개\n\n| a |\n| --- |\n{row}\n| 1 | 2 |\n"
                ),
            )
            .unwrap();
            let (_c, errors) = load_chapters(&root);
            assert!(
                errors.iter().any(|e| e.contains("표 행 열 수 2")),
                "자기닫힘 행 {row:?} 이 표를 닫아 뒤 행 검사가 꺼짐: {errors:?}"
            );
        }
        // 대조: 완전한 태그 `<span/>` 와 닫는 태그 `</script>` 는 타입 7이라 표를 끝낸다.
        for tail in ["<span/>\n| 1 | 2 | 3 |\n", "</script>\n| 1 | 2 | 3 |\n"] {
            fs::write(
                &p,
                format!(
                    "{front}# 소개\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n{tail}"
                ),
            )
            .unwrap();
            let (_c, errors) = load_chapters(&root);
            assert!(
                !errors.iter().any(|e| e.contains("열 수")),
                "타입 7 줄을 표 행으로 셈({tail:?}): {errors:?}"
            );
        }
        // 자기닫힘 줄은 문단이라 뒤 `---` 가 Setext H2 이고, `<span/>` 뒤 `---` 는 HTML 내부다.
        fs::write(
            &p,
            format!("{front}# 소개\n\n## A\n\n### B\n\n<script/>\n---\n\n#### C\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("제목 단계가 2에서 4로 건너뜀")),
            "자기닫힘 문단 뒤 --- Setext 를 놓침: {errors:?}"
        );
        fs::write(
            &p,
            format!("{front}# 소개\n\n## A\n\n### B\n\n<span/>\n---\n\n#### C\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            !errors.iter().any(|e| e.contains("건너뜀")),
            "<span/> HTML 블록 뒤 --- 를 Setext 로 오인함: {errors:?}"
        );

        // 표 뒤 `===` 행은 Setext H1 이 아니다(1열 표는 오류 자체가 없고,
        // 2열 표는 열 수 오류만 나고 가짜 H1 개수 오류는 겹치지 않는다).
        fs::write(
            &p,
            format!("{front}# 소개\n\n| a |\n| --- |\nx\n===\ny\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            !errors
                .iter()
                .any(|e| e.contains("열 수") || e.contains("'# 제목' 이")),
            "표 뒤 === 행을 H1 로 오인함: {errors:?}"
        );
        fs::write(
            &p,
            format!("{front}# 소개\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n===\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("표 행 열 수 1"))
                && !errors.iter().any(|e| e.contains("'# 제목' 이")),
            "표 뒤 === 행에 가짜 H1 오류가 겹침: {errors:?}"
        );
        // 표를 끝내는 완전한 태그 줄 뒤 `#` 는 HTML 블록 내부라 H1 이 아니다.
        for tag in ["<span>", "<span/>"] {
            fs::write(
                &p,
                format!(
                    "{front}# 소개\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n{tag}\n# Second\n\n## 소제목\n"
                ),
            )
            .unwrap();
            let (_c, errors) = load_chapters(&root);
            assert!(
                !errors
                    .iter()
                    .any(|e| e.contains("열 수") || e.contains("'# 제목' 이")),
                "표 뒤 {tag} 다음 # 를 H1 로 오인함: {errors:?}"
            );
        }
        // 대조: 표 뒤 빈 줄 다음 `#` 와 문단 뒤 `===` 는 진짜 두 번째 H1 이다.
        for tail in [
            "| a | b |\n| --- | --- |\n| 1 | 2 |\n\n# Second\n",
            "둘째\n===\n",
            "<script/>\n# Second\n",
        ] {
            fs::write(&p, format!("{front}# 소개\n\n{tail}")).unwrap();
            let (_c, errors) = load_chapters(&root);
            assert!(
                errors.iter().any(|e| e.contains("'# 제목' 이 2개")),
                "진짜 두 번째 H1 을 놓침({tail:?}): {errors:?}"
            );
        }

        // HTML 블록 종료 표지 줄 뒤 `---` 는 Setext H2 가 아니라 주제 구분선이다
        // (타입 1~5 전부, 종료 표지 뒤에 내용이 붙은 줄 포함).
        for html in [
            "<!-- c\n-->\n",
            "<!-- c\n--> text\n",
            "<script>\nx\n</script>\n",
            "<script>\n</script> text\n",
            "<pre>\nx\n</pre>\n",
            "<style>\nx\n</style>\n",
            "<textarea>\nx\n</textarea>\n",
            "<![CDATA[\nx\n]]>\n",
            "<?php\nx\n?>\n",
            "<!DOCTYPE\nhtml>\n",
        ] {
            fs::write(
                &p,
                format!("{front}# 소개\n\n## A\n\n### B\n\n{html}---\n\n#### C\n"),
            )
            .unwrap();
            let (_c, errors) = load_chapters(&root);
            assert!(
                !errors.iter().any(|e| e.contains("건너뜀")),
                "HTML 종료 표지 뒤 --- 를 Setext 로 오인함({html:?}): {errors:?}"
            );
        }
        // 종료 표지 뒤 `===` 도 Setext H1 이 아니고, 뒤 타입 7 줄은 새 HTML 블록이다.
        for tail in [
            "<!-- c\n-->\n===\n",
            "<script>\nx\n</script>\n===\n",
            "<!-- c\n-->\n<span>\n# Second\n\n## 소제목\n",
        ] {
            fs::write(&p, format!("{front}# 소개\n\n{tail}")).unwrap();
            let (_c, errors) = load_chapters(&root);
            assert!(
                !errors.iter().any(|e| e.contains("'# 제목' 이")),
                "HTML 종료 표지 뒤 모양을 H1 로 오인함({tail:?}): {errors:?}"
            );
        }
        // 대조: 종료 표지 뒤 진짜 문단 다음 `---` 는 Setext H2 다.
        fs::write(
            &p,
            format!(
                "{front}# 소개\n\n## A\n\n### B\n\n<!-- c\n-->\n소제목\n---\n\n#### C\n"
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("제목 단계가 2에서 4로 건너뜀")),
            "HTML 종료 뒤 문단 Setext 를 놓침: {errors:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn chapter_ids_and_orders_must_be_unique_and_dirs_non_empty() {
        let root = valid_root("712-dup");
        let g = root.join("docs/guide");
        fs::write(
            g.join("ko/02-intro.md"),
            chapter_text(
                "intro",
                2,
                "ko",
                "소개 둘",
                "2026-12-10",
                "abcdef123456",
                &["README.md"],
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors
                .iter()
                .any(|e| e.contains("id 'intro'") && e.contains("중복")),
            "중복 id 가 통과함: {errors:?}"
        );

        fs::remove_file(g.join("ko/02-intro.md")).unwrap();
        fs::write(
            g.join("ko/03-extra.md"),
            chapter_text(
                "extra",
                1,
                "ko",
                "여분",
                "2026-12-10",
                "abcdef123456",
                &["README.md"],
            ),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors
                .iter()
                .any(|e| e.contains("order 1 가") && e.contains("중복")),
            "중복 order 가 통과함: {errors:?}"
        );

        // 장이 하나도 없는 언어 디렉터리
        fs::remove_file(g.join("ko/01-intro.md")).unwrap();
        fs::remove_file(g.join("ko/03-extra.md")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("ko/ 에 장이 없음")),
            "빈 해설서가 통과함: {errors:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sources_must_be_normalized_repo_relative_paths() {
        let root = valid_root("712-src");
        init_repo(&root);
        let p = root.join("docs/guide/ko/01-intro.md");
        for bad in ["./README.md", "README.md/", "../outside.txt", "/etc/hosts"] {
            fs::write(
                &p,
                chapter_text(
                    "intro",
                    1,
                    "ko",
                    "소개",
                    "2026-12-10",
                    "abcdef123456",
                    &[bad],
                ),
            )
            .unwrap();
            let (_c, errors) = load_chapters(&root);
            let src_errors: Vec<String> = check_sources(&root, &_c);
            assert!(
                src_errors.iter().any(|e| e.contains("정규화된 상대 경로")),
                "{bad:?} 가 통과함: {src_errors:?} / {errors:?}"
            );
        }

        fs::write(
            &p,
            chapter_text(
                "intro",
                1,
                "ko",
                "소개",
                "2026-12-10",
                "abcdef123456",
                &["README.md", "README.md"],
            ),
        )
        .unwrap();
        let (c, _e) = load_chapters(&root);
        let src_errors = check_sources(&root, &c);
        assert!(
            src_errors.iter().any(|e| e.contains("중복됨")),
            "중복 sources 가 통과함: {src_errors:?}"
        );

        // 정상 상대 경로
        fs::write(
            &p,
            chapter_text(
                "intro",
                1,
                "ko",
                "소개",
                "2026-12-10",
                "abcdef123456",
                &["README.md", "docs/guide/tools"],
            ),
        )
        .unwrap();
        let (c, _e) = load_chapters(&root);
        assert!(
            check_sources(&root, &c).is_empty(),
            "{:?}",
            check_sources(&root, &c)
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn toc_escapes_cells_and_substitutes_literally() {
        let index = serde_json::json!({
            "chapters": [{
                "order": 1,
                "files": {"ko": "docs/guide/ko/01-intro.md", "en": "docs/guide/en/01-intro.md"},
                "title": {"ko": "a|b [x](y) $1 $$ $0", "en": "T"},
                "updated": {"ko": "2026-12-10"}
            }]
        });
        let toc = build_toc(&index);
        assert!(
            toc.contains("a\\|b \\[x\\](y) $1 $$ $0"),
            "표 셀 이스케이프가 없음: {toc}"
        );
        let readme = "앞\n<!-- guide-toc:start -->\n옛 차례\n<!-- guide-toc:end -->\n뒤\n";
        let out = replace_toc(readme, &toc);
        assert!(out.contains("$1 $$ $0"), "치환 문자열로 해석됨: {out}");
        assert!(!out.contains("옛 차례"), "{out}");
        // `$$` 가 `$` 로 줄지 않는다.
        assert!(out.contains("$1"), "{out}");
    }

    #[test]
    fn toc_markers_must_be_one_pair_in_order() {
        let root = valid_root("712-toc-mark");
        init_repo(&root);
        let readme = root.join("docs/guide/README.md");
        fs::write(
            &readme,
            "# 안내\n\n<!-- guide-toc:start -->\n<!-- guide-toc:end -->\n",
        )
        .unwrap();
        assert_eq!(run(&args(&root, &["--write"])), 0);

        // 표지 순서가 뒤집힘
        fs::write(
            &readme,
            "# 안내\n\n<!-- guide-toc:end -->\n<!-- guide-toc:start -->\n",
        )
        .unwrap();
        assert_eq!(run(&args(&root, &[])), 1, "뒤집힌 표지가 통과함");

        // 표지 쌍이 둘
        fs::write(
            &readme,
            "# 안내\n\n<!-- guide-toc:start -->\n<!-- guide-toc:end -->\n\n<!-- guide-toc:start -->\n| 1 | 낡음 |\n<!-- guide-toc:end -->\n",
        )
        .unwrap();
        assert_eq!(run(&args(&root, &[])), 1, "표지 쌍 두 개가 통과함");

        // 생성 결과와 다른 차례가 표지 사이에 남아 있으면 실패
        fs::write(
            &readme,
            "# 안내\n\n<!-- guide-toc:start -->\n| 1 | 낡음 |\n<!-- guide-toc:end -->\n",
        )
        .unwrap();
        assert_eq!(run(&args(&root, &[])), 1, "낡은 차례가 통과함");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn source_hash_separates_boundaries_and_includes_typeset_inputs() {
        let root = setup_fake_guide_root("712-hash");
        let g = root.join("docs/guide");

        // (가) 마지막 장 끝과 CHANGELOG 시작 사이로 글자를 옮긴다.
        fs::write(g.join("ko/01-intro.md"), "# 소개\n\n본문X\n").unwrap();
        fs::write(g.join("CHANGELOG.md"), "기록\n").unwrap();
        let h1 = source_hash(&root, "ko").unwrap();
        fs::write(g.join("ko/01-intro.md"), "# 소개\n\n본문\n").unwrap();
        fs::write(g.join("CHANGELOG.md"), "X기록\n").unwrap();
        let h2 = source_hash(&root, "ko").unwrap();
        assert_ne!(h1, h2, "경계를 옮겼는데 해시가 같음");

        // (나) 빈 장 파일을 지우고 그 이름을 앞 장 내용 끝에 붙인다.
        fs::write(g.join("ko/02-extra.md"), "").unwrap();
        let h3 = source_hash(&root, "ko").unwrap();
        fs::remove_file(g.join("ko/02-extra.md")).unwrap();
        fs::write(g.join("ko/01-intro.md"), "# 소개\n\n본문02-extra.md\n").unwrap();
        let h4 = source_hash(&root, "ko").unwrap();
        assert_ne!(h3, h4, "파일 이름과 내용의 경계가 사라짐");

        // (다) 조판 입력만 바뀌어도 해시가 바뀐다.
        let h5 = source_hash(&root, "ko").unwrap();
        fs::write(g.join("tools/header.tex"), "% 바뀐 머리말\n").unwrap();
        let h6 = source_hash(&root, "ko").unwrap();
        assert_ne!(h5, h6, "header.tex 가 해시에 들어가지 않음");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn staleness_reports_source_change_in_commit_that_also_edits_chapter() {
        let root = valid_root("712-stale-same");
        let g = root.join("docs/guide");
        init_repo(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/app.rs"), "fn main() {}\n").unwrap();
        let basis = commit_all(&root, "기준");

        let ko = chapter_text(
            "intro",
            1,
            "ko",
            "소개",
            "2026-12-10",
            &basis,
            &["src/app.rs"],
        );
        let en = chapter_text(
            "intro",
            1,
            "en",
            "Introduction",
            "2026-12-10",
            &basis,
            &["src/app.rs"],
        );
        fs::write(g.join("ko/01-intro.md"), &ko).unwrap();
        fs::write(g.join("en/01-intro.md"), &en).unwrap();
        commit_all(&root, "장 추가");

        // 같은 커밋에서 소스와 장 파일을 함께 고친다.
        fs::write(root.join("src/app.rs"), "fn main() { run(); }\n").unwrap();
        fs::write(g.join("ko/01-intro.md"), ko.replace("본문", "본문(오탈자)")).unwrap();
        commit_all(&root, "소스와 장을 같은 커밋에서 수정");

        let (chapters, errors) = load_chapters(&root);
        assert!(errors.is_empty(), "{errors:?}");
        let warnings = staleness(&root, &chapters);
        assert!(
            warnings
                .iter()
                .any(|(f, _, r)| f.contains("ko/01-intro.md")
                    && matches!(r, StaleReason::Commits(_))),
            "같은 커밋의 소스 변경이 사라짐: {warnings:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn staleness_counts_merge_commit_changes() {
        let root = valid_root("712-stale-merge");
        let g = root.join("docs/guide");
        init_repo(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/app.rs"), "base\n").unwrap();
        let basis = commit_all(&root, "기준");

        fs::write(
            g.join("ko/01-intro.md"),
            chapter_text(
                "intro",
                1,
                "ko",
                "소개",
                "2026-12-10",
                &basis,
                &["src/app.rs"],
            ),
        )
        .unwrap();
        fs::write(
            g.join("en/01-intro.md"),
            chapter_text(
                "intro",
                1,
                "en",
                "Introduction",
                "2026-12-10",
                &basis,
                &["src/app.rs"],
            ),
        )
        .unwrap();
        commit_all(&root, "장 추가");
        let main_branch = git(&root, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap();

        // 두 갈래에서 같은 파일을 다르게 고쳐 병합 커밋에서만 바뀐 내용이 생기게 한다.
        git_run(&root, &["checkout", "-q", "-b", "feat"]);
        fs::write(root.join("src/app.rs"), "feat\n").unwrap();
        commit_all(&root, "갈래 feat");
        git_run(&root, &["checkout", "-q", &main_branch]);
        fs::write(root.join("src/app.rs"), "main\n").unwrap();
        commit_all(&root, "갈래 main");
        let status = std::process::Command::new("git")
            .args(["merge", "--no-ff", "feat"])
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(!status.success(), "충돌이 나야 하는 병합");
        fs::write(root.join("src/app.rs"), "main + feat\n").unwrap();
        commit_all(&root, "충돌 해소 병합");

        let (chapters, errors) = load_chapters(&root);
        assert!(errors.is_empty(), "{errors:?}");
        let counts: Vec<usize> = staleness(&root, &chapters)
            .into_iter()
            .filter(|(f, _, _)| f.contains("ko/01-intro.md"))
            .map(|(_, _, r)| match r {
                StaleReason::Commits(cs) => cs.len(),
                _ => 0,
            })
            .collect();
        // 갈래 두 커밋 + 병합 커밋 = 3
        assert!(
            counts.iter().any(|&n| n == 3),
            "병합 커밋의 소스 변경이 빠짐: {counts:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn affected_sees_uncommitted_staged_and_untracked_changes() {
        let root = valid_root("712-affected-wt");
        let g = root.join("docs/guide");
        init_repo(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/app.rs"), "fn main() {}\n").unwrap();
        fs::write(
            g.join("ko/01-intro.md"),
            chapter_text(
                "intro",
                1,
                "ko",
                "소개",
                "2026-12-10",
                "abcdef123456",
                &["src/app.rs", "docs/guide/tools"],
            ),
        )
        .unwrap();
        fs::write(
            g.join("en/01-intro.md"),
            chapter_text(
                "intro",
                1,
                "en",
                "Introduction",
                "2026-12-10",
                "abcdef123456",
                &["src/app.rs", "docs/guide/tools"],
            ),
        )
        .unwrap();
        commit_all(&root, "기준");

        // 커밋하지 않은 수정
        fs::write(root.join("src/app.rs"), "fn main() { x(); }\n").unwrap();
        let files = changed_files(&root, "HEAD").unwrap();
        assert!(files.contains("src/app.rs"), "{files:?}");

        // 스테이징만 된 수정
        git_run(&root, &["add", "src/app.rs"]);
        git_run(&root, &["checkout", "--", "src/app.rs"]);
        let files = changed_files(&root, "HEAD").unwrap();
        assert!(
            files.contains("src/app.rs"),
            "스테이징 변경이 빠짐: {files:?}"
        );

        // 추적하지 않는 새 파일
        fs::write(root.join("src/new.rs"), "// 새 파일\n").unwrap();
        let files = changed_files(&root, "HEAD").unwrap();
        assert!(
            files.contains("src/new.rs"),
            "추적 없는 파일이 빠짐: {files:?}"
        );

        // `docs/guide/tools` 를 sources 로 적은 장도 걸린다.
        fs::write(g.join("tools/header.tex"), "% 바뀜\n").unwrap();
        assert_eq!(run(&args(&root, &["--affected", "HEAD"])), 0);
        assert!(source_matches_file(
            "docs/guide/tools",
            "docs/guide/tools/header.tex"
        ));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bad_argument_combinations_are_usage_errors() {
        let root = valid_root("712-args");
        assert_eq!(run(&["--root".into()]), 2, "--root 값 없음");
        assert_eq!(
            run(&["--root".into(), "--write".into()]),
            2,
            "--root 값 자리에 --write"
        );
        assert_eq!(
            run(&args(&root, &["--write", "--affected"])),
            2,
            "--write 와 --affected"
        );
        assert_eq!(run(&args(&root, &["--bogus"])), 2, "알 수 없는 인자");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn feed_stdin_while_waiting_does_not_deadlock_on_large_pipes() {
        // `cat` 은 입력을 받는 대로 같은 양을 표준 출력에 되돌린다. 200KiB 는 양쪽 파이프
        // 버퍼(보통 64KiB)를 넘으므로 쓰기→읽기 순서로 하면 교착한다 (#911).
        let payload = vec![b'x'; 200 * 1024];
        let child = std::process::Command::new("sh")
            .args(["-c", "cat"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let out = feed_stdin_while_waiting(child, payload.clone()).unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout.len(), payload.len());
    }
}

// ---- #878 회귀 시험: guide-check ----
#[cfg(test)]
mod tests_878 {
    use super::*;
    use std::process::Command;

    fn write_chapter(
        root: &Path,
        lang: &str,
        file: &str,
        title: &str,
        sources: &[&str],
        keywords: &[&str],
    ) {
        let mut s = format!(
            "---\nid: {}\norder: 1\nlang: {lang}\ntitle: {title}\nsummary: 요약\nupdated: 2026-12-10\nbasis_commit: abcdef123456\nsources:\n",
            file.trim_start_matches(|c: char| c.is_ascii_digit() || c == '-').trim_end_matches(".md")
        );
        for src in sources {
            s.push_str(&format!("  - {src}\n"));
        }
        s.push_str("keywords:\n");
        for kw in keywords {
            s.push_str(&format!("  - {kw}\n"));
        }
        s.push_str(&format!("---\n\n# {title}\n\n본문\n"));
        fs::write(root.join(format!("docs/guide/{lang}/{file}")), s).unwrap();
    }

    fn make_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("klaw878-gc-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let g = root.join("docs/guide");
        fs::create_dir_all(g.join("ko")).unwrap();
        fs::create_dir_all(g.join("en")).unwrap();
        fs::create_dir_all(g.join("pdf")).unwrap();
        fs::create_dir_all(g.join("tools")).unwrap();
        fs::write(g.join("tools/header.tex"), "% header\n").unwrap();
        fs::write(g.join("CHANGELOG.md"), "# 변경 기록\n").unwrap();
        fs::write(g.join("README.md"), "# root\n").unwrap();
        write_chapter(
            &root,
            "ko",
            "01-intro.md",
            "소개",
            &["README.md"],
            &["소개"],
        );
        write_chapter(
            &root,
            "en",
            "01-intro.md",
            "Intro",
            &["README.md"],
            &["intro"],
        );
        root
    }

    fn git_run(root: &Path, args: &[&str]) {
        let st = Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?} 실패");
    }

    fn init_repo(root: &Path) {
        git_run(root, &["init", "-q"]);
        git_run(root, &["config", "user.email", "test@example.invalid"]);
        git_run(root, &["config", "user.name", "Test"]);
        git_run(root, &["add", "-A"]);
        git_run(root, &["commit", "-qm", "init"]);
    }

    #[test]
    fn affected_rejects_non_commit_base_and_keeps_rename_old_path_and_submodule_match() {
        let root = make_root("affected-base");
        init_repo(&root);
        // 파일 이름(pathspec)을 기준으로 넘기면 커밋이 아니므로 조용히 통과하지 않는다.
        assert!(changed_files(&root, "README.md").is_none());
        assert!(changed_files(&root, "no-such-base").is_none());
        assert!(changed_files(&root, "HEAD").is_some());

        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/old.rs"), "fn a() {}\n").unwrap();
        git_run(&root, &["add", "-A"]);
        git_run(&root, &["commit", "-qm", "src"]);
        git_run(&root, &["mv", "src/old.rs", "src/new.rs"]);
        let files = changed_files(&root, "HEAD").unwrap();
        assert!(
            files.contains("src/old.rs"),
            "이름 변경 옛 경로 소실: {files:?}"
        );
        assert!(files.contains("src/new.rs"), "{files:?}");

        assert!(source_matches_file("vendor/lib/src/lib.rs", "vendor/lib"));
        assert!(source_matches_file("vendor/lib", "vendor/lib/src/lib.rs"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn affected_validates_sources_and_pairs_before_returning() {
        let root = make_root("affected-src");
        // 정규화되지 않은 경로 + ko/en 짝의 sources 불일치
        write_chapter(
            &root,
            "ko",
            "01-intro.md",
            "소개",
            &["./README.md"],
            &["소개"],
        );
        let code = run(&[
            "--root".into(),
            root.to_string_lossy().into_owned(),
            "--affected".into(),
            "HEAD".into(),
        ]);
        assert_eq!(code, 1, "정규화되지 않은 sources 가 --affected 에서 통과함");
        write_chapter(
            &root,
            "en",
            "01-intro.md",
            "Intro",
            &["./README.md"],
            &["intro"],
        );
        // 오타 경로도 \"영향받는 장 없음\" 대신 실패해야 한다.
        write_chapter(
            &root,
            "ko",
            "01-intro.md",
            "소개",
            &["no/such/file.rs"],
            &["소개"],
        );
        write_chapter(
            &root,
            "en",
            "01-intro.md",
            "Intro",
            &["no/such/file.rs"],
            &["intro"],
        );
        let code = run(&[
            "--root".into(),
            root.to_string_lossy().into_owned(),
            "--affected".into(),
            "HEAD".into(),
        ]);
        assert_eq!(code, 1, "없는 sources 가 --affected 에서 통과함");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn source_hash_covers_assets_and_keeps_binary_bytes_distinct() {
        let root = make_root("hash-assets");
        let g = root.join("docs/guide");
        let h1 = source_hash(&root, "ko").unwrap();
        let h1_en = source_hash(&root, "en").unwrap();
        fs::create_dir_all(g.join("ko/img")).unwrap();
        fs::write(g.join("ko/img/diagram.bin"), b"\x00\x01PNG").unwrap();
        let h2 = source_hash(&root, "ko").unwrap();
        assert_ne!(h1, h2, "언어 디렉터리의 비-Markdown 자산이 해시에서 빠짐");
        assert_eq!(
            source_hash(&root, "en").unwrap(),
            h1_en,
            "다른 언어 해시가 자산에 흔들림"
        );

        fs::write(g.join("tools/font.bin"), b"a\r\nb").unwrap();
        let h3 = source_hash(&root, "ko").unwrap();
        fs::write(g.join("tools/font.bin"), b"a\nb").unwrap();
        let h4 = source_hash(&root, "ko").unwrap();
        assert_ne!(h3, h4, "바이너리 조판 입력에 CRLF 정규화가 적용됨");

        // 텍스트 입력은 CRLF/LF 차이를 정규화한다.
        fs::write(g.join("tools/header.tex"), b"% a\r\n").unwrap();
        let h5 = source_hash(&root, "ko").unwrap();
        fs::write(g.join("tools/header.tex"), b"% a\n").unwrap();
        assert_eq!(source_hash(&root, "ko").unwrap(), h5);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unexpected_chapter_names_and_subdirectories_are_not_silently_ignored() {
        let root = make_root("unexpected");
        let g = root.join("docs/guide");
        fs::write(g.join("ko/03-new.MD"), "---\n---\n# x\n").unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(errors.iter().any(|e| e.contains("03-new.MD")), "{errors:?}");
        fs::remove_file(g.join("ko/03-new.MD")).unwrap();
        fs::create_dir_all(g.join("ko/sub")).unwrap();
        fs::write(g.join("ko/sub/02-x.md"), "# x\n").unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("하위 디렉터리")),
            "{errors:?}"
        );
        fs::remove_dir_all(g.join("ko/sub")).unwrap();
        // 최상위 비-Markdown 일반 자산은 허용되어 해시에 들어가고, 대소문자 다른 .markdown 은 거부된다.
        fs::write(g.join("ko/diagram.png"), b"PNG").unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(errors.is_empty(), "최상위 자산이 거부됨: {errors:?}");
        fs::write(g.join("ko/04-extra.markdown"), "# x\n").unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("04-extra.markdown")),
            "{errors:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn keywords_empty_and_duplicates_are_rejected() {
        let root = make_root("keywords");
        write_chapter(
            &root,
            "ko",
            "01-intro.md",
            "소개",
            &["README.md"],
            &["", " ", "rust", "rust"],
        );
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors
                .iter()
                .any(|e| e.contains("keywords") && e.contains("빈 항목")),
            "{errors:?}"
        );
        assert!(
            errors
                .iter()
                .any(|e| e.contains("keywords") && e.contains("중복")),
            "{errors:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn front_matter_start_must_be_exact_and_setext_h1_and_fence_rules_count() {
        let root = make_root("fm-h1");
        let p = root.join("docs/guide/ko/01-intro.md");
        let base = fs::read_to_string(&p).unwrap();
        let good_body = format!("{base}\n\nSetext 제목\n===\n");
        fs::write(&p, &good_body).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("하나여야")),
            "Setext H1 이 안 세어짐: {errors:?}"
        );

        // 정보 문자열에 백틱이 있는 ``` 는 CommonMark 펜스가 아니다.
        let fenced = format!("{base}\n\n``` not`fence\n# 둘째\n");
        fs::write(&p, fenced).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("하나여야")),
            "백틱 정보 문자열 펜스가 H1 을 숨김: {errors:?}"
        );

        // 시작 줄이 `---` 가 아니면 머리말이 아니다.
        fs::write(&p, base.replacen("---\n", "----\n", 1)).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("머리말")),
            "---- 가 머리말로 통과: {errors:?}"
        );
        fs::write(&p, base.replacen("---\n", "--- id: intro\n", 1)).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("머리말")),
            "--- id: intro 가 통과: {errors:?}"
        );

        // `## 소제목\n===` 뒤에 `# 소개` 가 오는 문서는 첫 내용이 `# 제목` 이 아니므로 거부되어야 한다.
        let front_only = base.split_once("\n\n# ").unwrap().0;
        fs::write(
            &p,
            format!("{front_only}\n\n## 소제목\n===\n\n# 소개\n\n본문\n"),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.iter().any(|e| e.contains("시작해야")),
            "## 소제목 + === 시작이 통과함: {errors:?}"
        );

        // 코드 펜스를 사이에 둔 문단과 `===` 는 Setext H1 로 합쳐지지 않아야 한다.
        fs::write(&p, format!("{base}\n문단\n```\ncode\n```\n===\n")).unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.is_empty(),
            "코드 펜스 너머 `===` 가 Setext H1 로 오인됨: {errors:?}"
        );
        // UTF-8 BOM 과 `--- ` 뒤 공백이 있는 정상 머리말은 허용한다.
        fs::write(
            &p,
            format!("\u{feff}{}", base.replacen("---\n", "---  \n", 1)),
        )
        .unwrap();
        let (_c, errors) = load_chapters(&root);
        assert!(
            errors.is_empty(),
            "BOM 또는 `--- ` 공백이 거부됨: {errors:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn toc_markers_inside_code_fence_are_ignored_and_html_is_escaped() {
        let readme_in_fence =
            "# 안내\n\n```md\n<!-- guide-toc:start -->\n<!-- guide-toc:end -->\n```\n";
        assert!(
            !check_toc_markers(readme_in_fence).is_empty(),
            "코드 블록 안 표지가 실제 표지로 인정됨"
        );
        let readme_in_inline =
            "# 안내\n\n표지는 `<!-- guide-toc:start -->` 와 `<!-- guide-toc:end -->` 입니다.\n";
        assert!(
            !check_toc_markers(readme_in_inline).is_empty(),
            "인라인 코드 안 표지가 실제 표지로 인정됨"
        );
        let readme_in_indented =
            "# 안내\n\n    <!-- guide-toc:start -->\n    <!-- guide-toc:end -->\n";
        assert!(
            !check_toc_markers(readme_in_indented).is_empty(),
            "들여쓴 코드 블록 안 표지가 실제 표지로 인정됨"
        );
        let toc = "| 1 | 새 |";
        assert_eq!(replace_toc(readme_in_fence, toc), readme_in_fence);

        let outside = "앞\n<!-- guide-toc:start -->\n옛\n<!-- guide-toc:end -->\n\n설명 `<!-- guide-toc:start -->`\n\n```md\n<!-- guide-toc:start -->\n```\n";
        assert!(check_toc_markers(outside).is_empty());
        let replaced = replace_toc(outside, toc);
        assert!(replaced.contains("| 1 | 새 |"));
        assert!(
            replaced.contains("설명 `<!-- guide-toc:start -->`"),
            "인라인 코드 안 표지가 바뀜: {replaced}"
        );
        assert!(
            replaced.contains("```md\n<!-- guide-toc:start -->\n```"),
            "코드 안 표지가 바뀜: {replaced}"
        );

        assert_eq!(escape_cell("<b>&x"), "&lt;b&gt;&amp;x");
    }

    #[test]
    fn manifest_duplicate_keys_and_hardlink_pdfs_are_rejected() {
        let root = make_root("manifest-dup");
        let guide = root.join("docs/guide");
        let pdf_dir = guide.join("pdf");
        let h_ko = source_hash(&root, "ko").unwrap();
        let h_en = source_hash(&root, "en").unwrap();
        let pdf_bytes = b"%PDF-1.7\nbody\nstartxref\n0\n%%EOF\n";
        fs::write(pdf_dir.join("klaw-guide-ko.pdf"), pdf_bytes).unwrap();
        fs::write(pdf_dir.join("klaw-guide-en.pdf"), pdf_bytes).unwrap();
        let ko = format!("{{\"pdf\":\"klaw-guide-ko.pdf\",\"source_sha256\":\"{h_ko}\"}}");
        let en = format!("{{\"pdf\":\"klaw-guide-en.pdf\",\"source_sha256\":\"{h_en}\"}}");
        let dup = format!("{{\"ko\":{ko},\"ko\":{ko},\"en\":{en}}}");
        fs::write(pdf_dir.join("manifest.json"), dup).unwrap();
        let issues = check_pdf_manifest(&root, &guide, true);
        assert!(issues.iter().any(|m| m.contains("같은 키")), "{issues:?}");

        // 다른 이름이지만 같은 실제 파일(하드 링크)을 가리키는 ko·en PDF
        fs::remove_file(pdf_dir.join("klaw-guide-en.pdf")).unwrap();
        fs::hard_link(
            pdf_dir.join("klaw-guide-ko.pdf"),
            pdf_dir.join("klaw-guide-en.pdf"),
        )
        .unwrap();
        let ok_man = format!("{{\"ko\":{ko},\"en\":{en}}}");
        fs::write(pdf_dir.join("manifest.json"), ok_man).unwrap();
        let issues = check_pdf_manifest(&root, &guide, true);
        assert!(
            issues
                .iter()
                .any(|m| m.contains("같은 실제 파일") || m.contains("하드 링크")),
            "{issues:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gitignored_sources_are_rejected_but_tracked_or_untracked_pass() {
        let root = make_root("src-gitignore");
        fs::write(root.join(".gitignore"), "ignored.txt\nbuild/\n").unwrap();
        fs::write(root.join("ignored.txt"), "x\n").unwrap();
        fs::create_dir_all(root.join("build")).unwrap();
        fs::write(root.join("build/x.txt"), "x\n").unwrap();
        fs::write(root.join("new.rs"), "fn x() {}\n").unwrap();
        init_repo(&root);
        let set_sources = |src: &str| {
            write_chapter(&root, "ko", "01-intro.md", "소개", &[src], &["소개"]);
            write_chapter(&root, "en", "01-intro.md", "Intro", &[src], &["intro"]);
            let (c, _e) = load_chapters(&root);
            check_sources(&root, &c)
        };
        let errs = set_sources("ignored.txt");
        assert!(errs.iter().any(|e| e.contains("gitignore")), "{errs:?}");
        let errs = set_sources("build");
        assert!(errs.iter().any(|e| e.contains("gitignore")), "{errs:?}");
        // 무시되지 않은 미추적 새 파일은 `--affected` 가 보므로 정상이다.
        assert!(set_sources("new.rs").is_empty());
        // 강제 추가로 추적 중이면 변경이 보이므로 통과한다.
        git_run(&root, &["add", "-f", "ignored.txt"]);
        assert!(set_sources("ignored.txt").is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn toc_markers_inside_multiline_code_span_are_ignored() {
        // 여러 줄 코드 스팬 안 표지만 있으면 표지가 없는 것이다.
        let only_example =
            "# 안내\n\n설명 `예시 시작\n<!-- guide-toc:start -->\n<!-- guide-toc:end -->\n예시 끝` 입니다.\n";
        assert!(!check_toc_markers(only_example).is_empty());
        assert_eq!(replace_toc(only_example, "| 1 | 새 |"), only_example);
        // 실제 표지 쌍과 다줄 코드 스팬 예시가 함께 있으면 예시는 건드리지 않는다.
        let mixed = "# 안내\n\n<!-- guide-toc:start -->\n옛\n<!-- guide-toc:end -->\n\n설명 `예시\n<!-- guide-toc:start -->\n끝` 입니다.\n";
        assert!(check_toc_markers(mixed).is_empty());
        let replaced = replace_toc(mixed, "| 1 | 새 |");
        assert!(replaced.contains("| 1 | 새 |"), "{replaced}");
        assert!(
            replaced.contains("설명 `예시\n<!-- guide-toc:start -->\n끝`"),
            "{replaced}"
        );
        // 닫는 백틱이 없거나 빈 줄로 끊기면 표지는 실제 표지다.
        let unclosed = "# 안내\n\n설명 `열림\n<!-- guide-toc:start -->\n<!-- guide-toc:end -->\n";
        assert!(check_toc_markers(unclosed).is_empty());
        let split = "# 안내\n\n설명 `열림\n\n<!-- guide-toc:start -->\n<!-- guide-toc:end -->\n\n닫힘`\n";
        assert!(check_toc_markers(split).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn guide_files_reject_fifo_and_socket() {
        let root = make_root("guide-special");
        let fifo = root.join("docs/guide/ko/pipe");
        let st = Command::new("mkfifo").arg(&fifo).status().unwrap();
        assert!(st.success());
        let err = source_hash(&root, "ko").unwrap_err();
        assert!(err.contains("일반 파일이 아닌"), "{err}");
        fs::remove_file(&fifo).unwrap();
        let sock = root.join("docs/guide/tools/sock");
        let _listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let err = source_hash(&root, "ko").unwrap_err();
        assert!(err.contains("일반 파일이 아닌"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn symlink_escape_and_dot_git_sources_are_rejected() {
        let root = make_root("src-escape");
        #[cfg(unix)]
        {
            let outside =
                std::env::temp_dir().join(format!("klaw878-outside-{}", std::process::id()));
            let _ = fs::remove_dir_all(&outside);
            fs::create_dir_all(outside.join("src")).unwrap();
            fs::write(outside.join("src/app.rs"), "fn x() {}\n").unwrap();
            std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
            write_chapter(
                &root,
                "ko",
                "01-intro.md",
                "소개",
                &["link/src/app.rs"],
                &["소개"],
            );
            write_chapter(
                &root,
                "en",
                "01-intro.md",
                "Intro",
                &["link/src/app.rs"],
                &["intro"],
            );
            let (c, _e) = load_chapters(&root);
            let errs = check_sources(&root, &c);
            assert!(errs.iter().any(|e| e.contains("심볼릭 링크")), "{errs:?}");
            let _ = fs::remove_dir_all(&outside);
        }
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/config"), "[core]\n").unwrap();
        write_chapter(
            &root,
            "ko",
            "01-intro.md",
            "소개",
            &[".git/config"],
            &["소개"],
        );
        write_chapter(
            &root,
            "en",
            "01-intro.md",
            "Intro",
            &[".git/config"],
            &["intro"],
        );
        let (c, _e) = load_chapters(&root);
        let errs = check_sources(&root, &c);
        assert!(errs.iter().any(|e| e.contains(".git")), "{errs:?}");
        let _ = fs::remove_dir_all(&root);
    }


    #[test]
    fn top_level_fence_is_not_closed_by_quoted_fence_line() {
        let (_, h1s) = body_h1s("```\n> ```\n# 안쪽\n```\n# 바깥\n");
        assert_eq!(
            h1s,
            vec!["바깥".to_string()],
            "최상위 펜스 안 인용 펜스 닫기 줄이 펜스를 조기 종료함"
        );

        let readme = "```\n> ```\n<!-- guide-toc:start -->\n```\n<!-- guide-toc:start -->\n<!-- guide-toc:end -->\n";
        let starts = marker_positions_outside_fences(readme, TOC_START);
        assert_eq!(starts.len(), 1, "펜스 밖 차례 표지만 세야 함: {starts:?}");
    }

    #[test]
    fn ignored_sources_large_batch_does_not_block_on_pipe() {
        use std::process::Command;
        let root = std::env::temp_dir().join(format!("klaw878-ign-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("docs/guide/ko")).unwrap();
        let st = Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(st.success());
        fs::write(root.join(".gitignore"), "*.ignored\n").unwrap();
        let mut cands = BTreeSet::new();
        for i in 0..4000 {
            cands.insert(format!("docs/guide/ko/generated-{i:04}.ignored"));
        }
        let ignored = ignored_sources(&root, &cands).unwrap();
        assert_eq!(
            ignored.len(),
            cands.len(),
            "큰 입력에서 gitignore 판정 결과가 잘림"
        );
        let _ = fs::remove_dir_all(&root);
    }
}
