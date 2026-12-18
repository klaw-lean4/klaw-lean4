//! ksem.py 1~4단계: clean, sentences·clauses, lex_refs(인용·괄호), lex_pred(문형 규칙표).
use crate::karith;
use crate::py::{self, decimal_value, is_space, join_ws, re, strip};
use fancy_regex::Regex;
use std::sync::LazyLock;

// ================================================================ 1. clean
static AMEND: LazyLock<Regex> = LazyLock::new(|| re(concat!(
    r"[<〈＜][ \t]*(?:개[ \t]*정|신[ \t]*설|삭[ \t]*제|전[ \t]*문[ \t]*개[ \t]*정|전[ \t]*부[ \t]*개[ \t]*정|전[ \t]*면[ \t]*개[ \t]*정|전[ \t]*면[ \t]*삭[ \t]*제|일[ \t]*부[ \t]*개[ \t]*정|타[ \t]*법[ \t]*개[ \t]*정",
    r"|본[ \t]*조[ \t]*신[ \t]*설|본[ \t]*항[ \t]*신[ \t]*설|본[ \t]*조[ \t]*개[ \t]*정|본[ \t]*항[ \t]*개[ \t]*정|본[ \t]*호[ \t]*개[ \t]*정|본[ \t]*목[ \t]*개[ \t]*정",
    r"|제[ \t]*목[ \t]*개[ \t]*정|조[ \t]*제[ \t]*목[ \t]*개[ \t]*정|제[ \t]*목[ \t]*변[ \t]*경|단[ \t]*서(?:조항)?[ \t]*삭[ \t]*제|종[ \t]*전",
    r"|제[ \t]*\d+[ \t]*(?:조|항|호)(?:[ \t]*의[ \t]*\d+)?에서[ \t]*이동)[^>〉＞<〈＜]*[>〉＞]",
    r"|[<〈＜][^>〉＞<〈＜]*\d{4}[.\-]\s*\d{1,2}[.\-]\s*\d{1,2}\.?\s*삭[ \t]*제[ \t]*[>〉＞]",
    r"|[<〈＜][ \t]*\d{4}[.\-]\s*\d{1,2}[.\-]\s*\d{1,2}\.?(?:\s*,\s*\d{4}[.\-]\s*\d{1,2}[.\-]\s*\d{1,2}\.?)*[ \t]*[>〉＞]",
    r"|&lt;[ \t]*(?:개[ \t]*정|신[ \t]*설|삭[ \t]*제|전[ \t]*문[ \t]*개[ \t]*정|전[ \t]*부[ \t]*개[ \t]*정|전[ \t]*면[ \t]*개[ \t]*정|일[ \t]*부[ \t]*개[ \t]*정|타[ \t]*법[ \t]*개[ \t]*정",
    r"|본[ \t]*조[ \t]*신[ \t]*설|본[ \t]*조[ \t]*개[ \t]*정|제[ \t]*목[ \t]*개[ \t]*정|조[ \t]*제[ \t]*목[ \t]*개[ \t]*정|제[ \t]*목[ \t]*변[ \t]*경|단[ \t]*서(?:조항)?[ \t]*삭[ \t]*제|종[ \t]*전)[^&]*&gt;",
    r"|\([ \t]*(?:\d{4}[.\-]\s*\d{1,2}[.\-]\s*\d{1,2}\.?(?:\s*,\s*\d{4}[.\-]\s*\d{1,2}[.\-]\s*\d{1,2}\.?)*\s*(?:개[ \t]*정|신[ \t]*설|삭[ \t]*제|전[ \t]*문[ \t]*개[ \t]*정|전[ \t]*부[ \t]*개[ \t]*정|전[ \t]*면[ \t]*개[ \t]*정|일[ \t]*부[ \t]*개[ \t]*정|본[ \t]*조[ \t]*신[ \t]*설|본[ \t]*항[ \t]*신[ \t]*설|본[ \t]*조[ \t]*개[ \t]*정)",
    r"|(?:개[ \t]*정|신[ \t]*설|전[ \t]*문[ \t]*개[ \t]*정|전[ \t]*부[ \t]*개[ \t]*정|전[ \t]*면[ \t]*개[ \t]*정|일[ \t]*부[ \t]*개[ \t]*정|본[ \t]*조[ \t]*신[ \t]*설|본[ \t]*항[ \t]*신[ \t]*설|본[ \t]*조[ \t]*개[ \t]*정)\s+\d{4}[.\-]\s*\d{1,2}[.\-]\s*\d{1,2}\.?(?:\s*,\s*\d{4}[.\-]\s*\d{1,2}[.\-]\s*\d{1,2}\.?)*)[ \t]*\)")));
static IMG_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)<img\b[^>]*>(?:\s*</img>)?|</img\s*>"));
static HTML_TAG: LazyLock<Regex> = LazyLock::new(|| re(concat!(
    r"(?i)</?(?:br|p|div|span|table|thead|tbody|tr|td|th|sup|sub|font|b|i|u|a|strong|em|center|hr|col|colgroup|caption",
    r"|li|ul|ol|h[1-6]|blockquote|pre|nobr|small|s|strike|ins|del",
    r"|(?:[ovw]|st1):[A-Za-z]+)\b(?:\s[^<>]*)?/?>")));
static FORMULA_PAREN: LazyLock<Regex> = LazyLock::new(|| re(r"\[수식\]\s+\((?![0-9]{1,3}\)|[가-힣ⅰ-ⅻⅠ-Ⅻ]\))"));
pub static FORMULA_ONLY: LazyLock<Regex> = LazyLock::new(|| py::re_full(r"\s*(?:\[수식\]\s*)+[.。,、]?\s*"));
static BRACKET: LazyLock<Regex> = LazyLock::new(|| re(concat!(
    r"[\[\〔][ \t]*(?:개[ \t]*정|신[ \t]*설|삭[ \t]*제|본[ \t]*조[ \t]*신[ \t]*설|본[ \t]*항[ \t]*신[ \t]*설|본[ \t]*호[ \t]*신[ \t]*설|본[ \t]*목[ \t]*신[ \t]*설",
    r"|본[ \t]*조[ \t]*개[ \t]*정|본[ \t]*항[ \t]*개[ \t]*정|본[ \t]*호[ \t]*개[ \t]*정|본[ \t]*목[ \t]*개[ \t]*정",
    r"|전[ \t]*문[ \t]*개[ \t]*정|전[ \t]*부[ \t]*개[ \t]*정|전[ \t]*면[ \t]*개[ \t]*정|전[ \t]*면[ \t]*삭[ \t]*제|일[ \t]*부[ \t]*개[ \t]*정|타[ \t]*법[ \t]*개[ \t]*정|제[ \t]*목[ \t]*개[ \t]*정|제[ \t]*목[ \t]*변[ \t]*경|단[ \t]*서(?:조항)?[ \t]*삭[ \t]*제|종[ \t]*전|시행일|법률|대통령령",
    r"|헌법불합치|단순위헌|한정위헌|위헌|(?:종전[ \t]*)?제\s*\d+\s*(?:조|항|호)(?:\s*의\s*\d+)?에서\s*이동)[^\]\〕]*[\]\〕]")));
static HEAD_BARE: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*제\s*\d+\s*조(?:\s*의\s*\d+)?\s+"));
static ART_CITATION_HEAD: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^\s*제\s*\d+\s*조(?:\s*의\s*\d+)?\s+(?:제\s*\d+\s*(?:항|호)|(?:및|또는|과|와|내지|부터|까지)(?:\s|$))")
});

fn skip_spaces(s: &str) -> &str {
    s.trim_start_matches(is_space)
}

fn take_digits(s: &str) -> Option<(&str, &str)> {
    // 파이썬 `\d`(유니코드 10진 숫자)와 같게 본다 (#910). `is_numeric()` 은 ① 같은 수 글자까지
    // 숫자로 보아, ①이 수천 개 붙은 입력에서 선두 번호 제거 루프가 매번 끝까지 훑어 이차가 됐다.
    let end = s.find(|c: char| decimal_value(c).is_none()).unwrap_or(s.len());
    if end == 0 {
        None
    } else {
        Some((&s[..end], &s[end..]))
    }
}

fn balanced_end(s: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i + c.len_utf8());
            }
        }
    }
    None
}

/// 제목 괄호가 중첩돼도 조 머리말 전체를 벗긴다 (#581).
fn strip_article_head(s: &str) -> Option<&str> {
    let s = skip_spaces(s).strip_prefix('제')?;
    let (_, s) = take_digits(skip_spaces(s))?;
    let mut s = skip_spaces(s).strip_prefix('조')?;
    if let Some(rest) = skip_spaces(s).strip_prefix('의') {
        let (_, rest) = take_digits(skip_spaces(rest))?;
        s = rest;
    }
    let s = skip_spaces(s);
    if s.is_empty() || s.chars().next().map_or(false, |c| ('①'..='㊿').contains(&c)) {
        return Some(s);
    }
    let (open, close) = match s.chars().next()? {
        '(' => ('(', ')'),
        '（' => ('（', '）'),
        '[' => ('[', ']'),
        '［' => ('［', '］'),
        _ => return None,
    };
    let line_end = s.find('\n').unwrap_or(s.len());
    let end = balanced_end(&s[..line_end], open, close)
        .or_else(|| s[1..line_end].find(close).map(|i| 1 + i + close.len_utf8()))?;
    Some(skip_spaces(&s[end..]))
}

/// 선두 소수·날짜를 호 번호로 절삭하지 않는다 (#581, #632).
fn strip_item_no(s: &str) -> &str {
    let t = skip_spaces(s);
    let Some((no, mut rest)) = take_digits(t) else {
        return s;
    };
    let rest_sp = skip_spaces(rest);
    if let Some(branch) = rest_sp.strip_prefix('의') {
        let Some((_, after_branch)) = take_digits(skip_spaces(branch)) else {
            return s;
        };
        rest = after_branch;
    }
    let Some(after_dot) = rest.strip_prefix('.') else {
        return s;
    };
    // 1.5배 같은 소수는 호 번호가 아니다.
    if after_dot.chars().next().map_or(false, |c| c.is_numeric()) {
        return s;
    }
    // 2026. 1. 1. 같은 날짜도 호 번호가 아니다.
    if no.chars().count() == 4 {
        let after_spaces = skip_spaces(after_dot);
        if let Some((_, after_month)) = take_digits(after_spaces) {
            if after_month.starts_with('.') {
                return s;
            }
        }
    }
    skip_spaces(after_dot)
}

fn clean_trans(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\u{200b}' | '\u{feff}' => {}
            'ㆍ' => out.push('·'),
            '“' | '”' => out.push('"'),
            '‘' | '’' => out.push('\''),
            '．' | '。' => out.push('.'),
            '，' => out.push(','),
            '［' => out.push('['),
            '］' => out.push(']'),
            '（' => out.push('('),
            '）' => out.push(')'),
            c => out.push(c),
        }
    }
    out
}

/// `^\s*[①-⑳㉑-㉟㊱-㊿]\s*` 를 벗긴다. 맞지 않으면 원래 조각 그대로.
fn strip_para_no(s: &str) -> &str {
    let t = skip_spaces(s);
    let mut it = t.chars();
    match it.next() {
        Some(c)
            if ('①'..='⑳').contains(&c)
                || ('㉑'..='㉟').contains(&c)
                || ('㊱'..='㊿').contains(&c) =>
        {
            skip_spaces(it.as_str())
        }
        _ => s,
    }
}

/// `^\s*[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]\.\s*` 를 벗긴다.
fn strip_mok_no(s: &str) -> &str {
    let t = skip_spaces(s);
    let mut it = t.chars();
    if let Some(c) = it.next() {
        if "가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허".contains(c) {
            if let Some(rest) = it.as_str().strip_prefix('.') {
                return skip_spaces(rest);
            }
        }
    }
    s
}

/// 괄호 안쪽부터 한 겹씩 벗기던 반복 치환(#910)을 괄호 나무 한 번의 훑기로 옮긴다.
///
/// 원래는 `\([^()]*\)` 를 바뀌지 않을 때까지 전역 치환해서, 패스마다 가장 안쪽 괄호 한 겹만
/// 처리하고 문자열 전체를 다시 만들었다(깊이 k 에서 O(k·n)). 여기서는 짝지어진 괄호를 나무로
/// 세우고, 패스에서 처리되던 순서(안쪽 높이 1 부터, 같은 높이면 왼쪽부터)대로 한 번씩 평가한다.
/// 결과 문자열·`excl`/`incl`/산술 식의 순서는 예전 반복 치환과 같다.
fn strip_paren_groups(
    s: &str,
    excl: &mut Vec<String>,
    incl: &mut Vec<String>,
    mut arith: Option<&mut Vec<String>>,
) -> String {
    struct Node {
        start: usize,
        end: usize,
        parent_open: Option<usize>,
        children: Vec<usize>,
        height: usize,
    }
    let mut nodes: Vec<Node> = Vec::new();
    let mut stack: Vec<(usize, Vec<usize>)> = Vec::new();
    for (i, b) in s.bytes().enumerate() {
        if b == b'(' {
            stack.push((i, Vec::new()));
        } else if b == b')' {
            if let Some((open, children)) = stack.pop() {
                let height = 1 + children.iter().map(|c| nodes[*c].height).max().unwrap_or(0);
                let parent_open = stack.last().map(|f| f.0);
                let id = nodes.len();
                nodes.push(Node { start: open, end: i + 1, parent_open, children, height });
                if let Some(frame) = stack.last_mut() {
                    frame.1.push(id);
                }
            }
        }
    }
    if nodes.is_empty() {
        return s.to_string();
    }
    // 짝이 맞은 괄호의 시작 위치. 이 안에 든 조각은 바깥 조각으로 접힌다.
    let matched_opens: std::collections::HashSet<usize> = nodes.iter().map(|n| n.start).collect();
    let mut order: Vec<usize> = (0..nodes.len()).collect();
    order.sort_by_key(|&id| (nodes[id].height, nodes[id].start));
    let mut repl: Vec<String> = vec![String::new(); nodes.len()];
    for id in order {
        let node = &nodes[id];
        let mut body = String::new();
        let mut last = node.start + 1;
        for &ch in &node.children {
            let cn = &nodes[ch];
            body.push_str(&s[last..cn.start]);
            body.push_str(&repl[ch]);
            last = cn.end;
        }
        body.push_str(&s[last..node.end - 1]);
        let body = strip(&body);
        let mut rep = String::new();
        if py::is_match(&EXCL_RX, body) {
            excl.push(strip(&py::sub(&EXCL_RX, body, "", 0)).to_string());
        } else if py::is_match(&INCL_RX, body) {
            incl.push(strip(&py::sub(&INCL_RX, body, "", 0)).to_string());
        } else if let Some(a) = arith.as_deref_mut() {
            if karith::is_arith(body) {
                a.push(body.to_string());
                rep = format!("⟦E{}⟧", a.len() - 1);
            }
        }
        repl[id] = rep;
    }
    // 가장 바깥(짝 없는 괄호 안의 조각 포함)부터 원문 구간을 치환한다.
    let mut outer: Vec<usize> = (0..nodes.len())
        .filter(|&id| nodes[id].parent_open.map_or(true, |p| !matched_opens.contains(&p)))
        .collect();
    outer.sort_by_key(|&id| nodes[id].start);
    let mut out = String::with_capacity(s.len());
    let mut last = 0usize;
    for id in outer {
        let n = &nodes[id];
        out.push_str(&s[last..n.start]);
        out.push_str(&repl[id]);
        last = n.end;
    }
    out.push_str(&s[last..]);
    out
}

fn ascii_tag_at(hay: &str, pat: &str) -> bool {
    hay.len() >= pat.len() && hay.as_bytes()[..pat.len()].eq_ignore_ascii_case(pat.as_bytes())
}

/// `(?is)<style\b[^>]*>.*?</style\s*>|<script\b[^>]*>.*?</script\s*>` 의 전역 치환을 선형으로 옮긴다 (#910).
/// 닫힘 없는 `<style>` 반복에서 시작 자리마다 끝까지 훑던 이차 시간을 없앤다.
fn strip_style_script_tags(s: &str) -> String {
    let bytes = s.as_bytes();
    // 미리 모든 닫힘 태그의 (시작, 끝)을 종류별로 모은다. 종류 0=style, 1=script.
    // 왼쪽부터 훑으므로 종류별 목록은 시작 위치 순으로 정렬돼 있어 이진 탐색으로 찾는다.
    // 열림마다 닫힘 전체를 순회하면 쌍이 많을 때 이차 시간이 된다.
    let mut closings: [Vec<(usize, usize)>; 2] = [Vec::new(), Vec::new()];
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            let mut consumed = false;
            for (kind, name) in [(0u8, "</style"), (1u8, "</script")] {
                if !ascii_tag_at(&s[i..], name) {
                    continue;
                }
                let mut j = i + name.len();
                while j < bytes.len() {
                    let c = s[j..].chars().next().unwrap();
                    if !is_space(c) {
                        break;
                    }
                    j += c.len_utf8();
                }
                if j < bytes.len() && bytes[j] == b'>' {
                    closings[kind as usize].push((i, j + 1));
                    i = j + 1;
                    consumed = true;
                    break;
                }
            }
            if consumed {
                continue;
            }
        }
        i += s[i..].chars().next().unwrap().len_utf8();
    }

    let mut out = String::with_capacity(s.len());
    let mut last = 0usize;
    let mut pos = 0usize;
    let mut gt_cache: Option<usize> = None;
    let mut no_more_gt = false;
    while pos < bytes.len() {
        if no_more_gt {
            break;
        }
        if bytes[pos] != b'<' {
            pos += s[pos..].chars().next().unwrap().len_utf8();
            continue;
        }
        let mut matched = false;
        for (kind, name) in [(0u8, "<style"), (1u8, "<script")] {
            if !ascii_tag_at(&s[pos..], name) {
                continue;
            }
            // \b: 태그 이름 뒤 첫 글자가 단어 글자가 아니어야 한다.
            let after = &s[pos + name.len()..];
            let boundary = match after.chars().next() {
                None => false,
                Some(c) => !(c.is_alphanumeric() || c == '_'),
            };
            if !boundary {
                continue;
            }
            let search_from = pos + name.len();
            if gt_cache.map_or(true, |g| g < search_from) {
                match s[search_from..].find('>') {
                    Some(k) => gt_cache = Some(search_from + k),
                    None => {
                        no_more_gt = true;
                        continue;
                    }
                }
            }
            let gt = gt_cache.unwrap();
            let open_end = gt + 1;
            let kind_closings = &closings[kind as usize];
            let idx = kind_closings.partition_point(|c| c.0 < open_end);
            if let Some(&(_, close_end)) = kind_closings.get(idx) {
                out.push_str(&s[last..pos]);
                out.push(' ');
                last = close_end;
                pos = close_end;
                matched = true;
                break;
            }
        }
        if !matched {
            pos += 1; // '<' 는 1바이트
        }
    }
    out.push_str(&s[last..]);
    out
}


/// `IMG_TAG`/`HTML_TAG` 정규식이 일치할 수 있는 태그 이름이 있는지 선형으로 먼저 본다.
/// 일치 가능성이 없으면 정규식 치환을 건너뛴다: 태그가 수만 개 몰린 입력에서
/// fancy-regex 탐색이 자리마다 되돌아가며 느려지는 것을 막는다 (#910).
/// 이름 토큰이 목록에 정확히 있을 때만 후보로 치므로, 건너뛰어도 결과는 같다.
fn has_tag_candidate(s: &str, img_only: bool) -> bool {
    const NAMES: &[&str] = &[
        "br", "p", "div", "span", "table", "thead", "tbody", "tr", "td", "th", "sup", "sub",
        "font", "b", "i", "u", "a", "strong", "em", "center", "hr", "col", "colgroup", "caption",
        "li", "ul", "ol", "blockquote", "pre", "nobr", "small", "s", "strike", "ins", "del",
    ];
    let b = s.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        if j < b.len() && b[j] == b'/' {
            j += 1;
        }
        let start = j;
        while j < b.len() && b[j].is_ascii_alphanumeric() {
            j += 1;
        }
        if j > start {
            let name = &s[start..j];
            if img_only {
                if name.eq_ignore_ascii_case("img") {
                    return true;
                }
            } else if NAMES.iter().any(|n| name.eq_ignore_ascii_case(n))
                || (name.len() == 2
                    && (name.as_bytes()[0] == b'h' || name.as_bytes()[0] == b'H')
                    && (b'1'..=b'6').contains(&name.as_bytes()[1]))
                || ((name.eq_ignore_ascii_case("o")
                    || name.eq_ignore_ascii_case("v")
                    || name.eq_ignore_ascii_case("w")
                    || name.eq_ignore_ascii_case("st1"))
                    && j < b.len()
                    && b[j] == b':')
            {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// `ksem.clean(s, article)`.
pub fn clean(s: &str, article: bool) -> String {
    if s.is_empty() {
        return String::new();
    }
    let mut s = s.to_string();
    if s.contains('<') {
        s = strip_style_script_tags(&s);
        if has_tag_candidate(&s, true) {
            s = py::sub(&IMG_TAG, &s, " [수식] ", 0);
        }
        if has_tag_candidate(&s, false) {
            s = py::sub(&HTML_TAG, &s, " ", 0);
        }
        if s.contains("[수식]") {
            s = py::sub(&FORMULA_PAREN, &s, "[수식](", 0);
        }
    }
    if s.contains('&') {
        s = s.replace("&quot;", "\"").replace("&nbsp;", " ");
    }
    s = clean_trans(&s);
    if s.contains("[]") {
        s = s.replace("[]", "");
    }
    s = py::sub(&AMEND, &s, "", 0);
    s = py::sub(&BRACKET, &s, "", 0);
    if let Some(rest) = strip_article_head(&s) {
        s = rest.to_string();
    } else if article && !ART_CITATION_HEAD.is_match(&s).unwrap_or(false) {
        s = py::sub(&HEAD_BARE, &s, "", 1);
    }
    // 항(①)·호(1.)·목(가.) 번호는 어느 순서로 붙어 있어도 선두 묶음 전체를 벗긴다.
    // #910: 번호 하나를 벗길 때마다 문자열 전체를 새로 만들던 이차 루프를, 남은 조각을 잘라 내기만 하는
    // 선형 루프로 바꾼다.
    let mut cur: &str = &s;
    loop {
        let before = cur;
        cur = strip_para_no(cur);
        cur = strip_item_no(cur);
        cur = strip_mok_no(cur);
        if cur.len() == before.len() {
            break;
        }
    }
    join_ws(cur)
}

// ================================================================ 2. split
static SENT_END: LazyLock<Regex> = LazyLock::new(|| re(r#"(?<=[다음함임됨라])\.(?:["'”’」』])?(?:\s+(?=\S)|(?=다만|[가-하]\.\s))"#));

/// `ksem.sentences(text)`.
pub fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut last = 0;
    let mut push = |p: &str| {
        let p = strip(p);
        if !p.is_empty() {
            out.push(p.to_string());
        }
    };
    for m in SENT_END.find_iter(text) {
        let m = m.expect("정규식 실행");
        push(&text[last..m.start()]);
        last = m.end();
    }
    push(&text[last..]);
    out
}

pub static PROVISO: LazyLock<Regex> = LazyLock::new(|| re(r"^다만\s*,?\s*"));

/// `PROVISO`(`^다만\s*,?\s*`)와 100% 동치인 무정규식 접두사 제거기.
#[inline]
pub fn strip_proviso(sent: &str) -> Option<&str> {
    let rest = sent.strip_prefix("다만")?;
    let rest = rest.trim_start_matches(is_space);
    let rest = rest.strip_prefix(',').unwrap_or(rest);
    Some(rest.trim_start_matches(is_space))
}

static CLAUSE_SPLIT: LazyLock<Regex> = LazyLock::new(|| re(concat!(
    r"(하며|되며|있으며|없으며|이며|하고|되고|하되|되되|으나|하나|되나|지만|며",
    r"|하므로|되므로|있으므로|없으므로|이므로|였으므로|았으므로|었으므로|으므로|므로",
    r"|하는데|되는데|있는데|없는데|인데|였는데|았는데|었는데",
    r"|있고|없고|이고|였고|았고|었고|아니고|않고|아니하며|않으며|아니하고|아니하나",
    r"|하거나|되거나|있거나|없거나|이거나|않거나|아니하거나|것이나",
    r"|인바|한바|된바|있는바|없는바)(?:\([^()]{1,40}\))?\s*,\s+")));

/// CLAUSE_END_FIX: 연결 어미를 종결형으로. 모두 `…$` 꼴이라 끝 글자 비교로 옮긴다.
/// 마지막 `(\S)며$` → `\1다` 등은 앞 글자가 공백 아닐 때 일반화한다.
fn clause_end_fix(p: &str) -> String {
    const FIX: [(&str, &str); 72] = [
        ("아니하며", "아니한다"), ("아니하고", "아니한다"), ("아니하나", "아니한다"), ("아니하지만", "아니한다"),
        ("아니하거나", "아니한다"), ("아니하므로", "아니한다"), ("않으며", "않는다"), ("않고", "않는다"),
        ("않으나", "않는다"), ("않지만", "않는다"), ("않거나", "않는다"), ("않으므로", "않는다"),
        ("아니고", "아니다"), ("아니지만", "아니다"), ("것이지만", "것이다"), ("것이나", "것이다"),
        ("하며", "한다"), ("되며", "된다"), ("있으며", "있다"), ("없으며", "없다"), ("이며", "이다"),
        ("하고", "한다"), ("되고", "된다"), ("있고", "있다"), ("없고", "없다"), ("이고", "이다"),
        ("였고", "였다"), ("았고", "았다"), ("었고", "었다"),
        ("하되", "한다"), ("되되", "된다"), ("있으나", "있다"), ("없으나", "없다"), ("하나", "한다"), ("되나", "된다"),
        ("하지만", "한다"), ("이지만", "이다"), ("되지만", "된다"), ("있지만", "있다"), ("없지만", "없다"),
        ("았지만", "았다"), ("었지만", "었다"), ("였지만", "였다"),
        ("이었으나", "이었다"), ("였으나", "였다"), ("되었으나", "되었다"), ("하였으나", "하였다"),
        ("했으나", "했다"), ("았으나", "았다"), ("었으나", "었다"),
        ("하므로", "한다"), ("되므로", "된다"), ("있으므로", "있다"), ("없으므로", "없다"), ("이므로", "이다"),
        ("였으므로", "였다"), ("았으므로", "았다"), ("었으므로", "었다"),
        ("하는데", "한다"), ("되는데", "된다"), ("있는데", "있다"), ("없는데", "없다"), ("인데", "이다"),
        ("였는데", "였다"), ("았는데", "았다"), ("었는데", "었다"),
        ("하거나", "한다"), ("되거나", "된다"), ("있거나", "있다"), ("없거나", "없다"), ("이거나", "이다"),
        ("인바", "이다"),
    ];
    for (suf, rep) in FIX {
        if let Some(head) = p.strip_suffix(suf) {
            return format!("{head}{rep}");
        }
    }
    const TAIL_FIX: [(&str, &str); 4] = [
        ("한바", "한다"), ("된바", "된다"), ("있는바", "있다"), ("없는바", "없다"),
    ];
    for (suf, rep) in TAIL_FIX {
        if let Some(head) = p.strip_suffix(suf) {
            return format!("{head}{rep}");
        }
    }
    for suf in ["지만", "으나", "으므로", "므로", "는데"] {
        if let Some(head) = p.strip_suffix(suf) {
            if let Some(c) = head.chars().last() {
                if !is_space(c) {
                    return format!("{head}다");
                }
            }
        }
    }
    if let Some(head) = p.strip_suffix('며') {
        if let Some(c) = head.chars().last() {
            if !is_space(c) {
                return format!("{head}다");
            }
        }
    }
    p.to_string()
}

/// `ksem.clauses(sent)`.
pub fn clauses(sent: &str) -> Vec<String> {
    if !sent.contains(',') {
        return vec![strip(sent).trim_end_matches('.').to_string()];
    }
    let mut parts = Vec::new();
    let mut last = 0;
    for c in CLAUSE_SPLIT.captures_iter(sent) {
        let c = c.expect("정규식 실행");
        parts.push(&sent[last..c.get(1).unwrap().end()]);
        last = c.get(0).unwrap().end();
    }
    parts.push(&sent[last..]);
    let np = parts.len();
    let mut out = Vec::with_capacity(np);
    for (i, p) in parts.into_iter().enumerate() {
        let p = strip(p).trim_end_matches('.');
        if i < np - 1 {
            out.push(clause_end_fix(p));
        } else {
            out.push(p.to_string());
        }
    }
    out
}

static CLAUSE_SPLIT_LOOSE: LazyLock<Regex> = LazyLock::new(|| re(concat!(
    r"((?:하여야|되어야|해야|돼야|할\s*수\s*있|할\s*수\s*없|될\s*수\s*있|볼\s*수\s*있|볼\s*수\s*없)\s*",
    r"(?:하며|하고|하므로|하였으며|하였고|하나|하지만|하되|으나|으며|고|며|므로|는데|지만|거나)",
    r"|하며|되며|있으며|없으며|이며|하고|되고|있고|없고|이고|아니고|않고|아니하며|않으며|아니하고",
    r"|하되|되되|하므로|되므로|있으므로|없으므로|이므로|였으므로|았으므로|었으므로|으므로|므로",
    r"|하는데|되는데|있는데|없는데|인데|였는데|았는데|었는데",
    r"|하였으나|되었으나|이었으나|였으나|았으나|었으나|있으나|없으나|아니하나|않으나|으나",
    r"|이지만|하지만|되지만|있지만|없지만|았지만|었지만|였지만|것이나|것이고|것이므로|뿐이고|뿐이므로",
    r"|[가-힣]+(?:하며|하고|하므로|하였으며|하였고|하여서|이고|이며|이나|으나|지만|는데|므로|면서|되어|되고|되며))",
    r"(?:\([^()]{1,40}\))?\s+")));

/// 90어절 초과 장문(`tooLong`) 실패 복구 전용: 무쉼표 연결어미 경계에서 절을 분할한다.
/// 기존 90어절 이하 문장의 `clauses()` 결과에는 영향을 주지 않는다.
pub fn clauses_long(sent: &str) -> Vec<String> {
    let mut cuts: Vec<(usize, usize)> = Vec::new();
    for c in CLAUSE_SPLIT_LOOSE.captures_iter(sent) {
        let c = c.expect("정규식 실행");
        cuts.push((c.get(1).unwrap().end(), c.get(0).unwrap().end()));
    }
    if cuts.is_empty() {
        return vec![sent.to_string()];
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut prev_cut: Option<(usize, usize)> = None;
    for &(end, next) in &cuts {
        let wc = sent[start..end].split_whitespace().count();
        if wc < 10 {
            continue;
        }
        if wc <= 80 {
            prev_cut = Some((end, next));
            if wc >= 45 {
                let piece = strip(&sent[start..end]).trim_end_matches('.');
                out.push(clause_end_fix(piece));
                start = next;
                prev_cut = None;
            }
        } else if let Some((pe, pn)) = prev_cut {
            let piece = strip(&sent[start..pe]).trim_end_matches('.');
            out.push(clause_end_fix(piece));
            start = pn;
            prev_cut = None;
            let wc2 = sent[start..end].split_whitespace().count();
            if wc2 >= 10 && wc2 <= 80 {
                prev_cut = Some((end, next));
            }
        } else {
            let piece = strip(&sent[start..end]).trim_end_matches('.');
            out.push(clause_end_fix(piece));
            start = next;
        }
    }
    if let Some((pe, pn)) = prev_cut {
        let rem_wc = sent[start..].split_whitespace().count();
        if rem_wc > 85 {
            let piece = strip(&sent[start..pe]).trim_end_matches('.');
            out.push(clause_end_fix(piece));
            start = pn;
        }
    }
    let tail = strip(&sent[start..]).trim_end_matches('.');
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

// ================================================================ 3. lex-ref
static CITE_RX: LazyLock<Regex> = LazyLock::new(|| re(concat!(
    r"(?:「(?P<law>[^」]{1,80})」\s*|(?<![가-힣])(?P<rel>같은\s?법|이\s?법|같은\s?영|같은\s?규칙|이\s?영|이\s?규칙|이\s?조례|법|영|규칙)\s*)?",
    r"(?P<arts>제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호(?:의\d+)?)?(?:\s*[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목)?(?:\s*(?:본문|단서|각\s?호\s?외의\s?부분|전단|후단))?",
    r"(?:(?:\s*(?:및|또는|·|,|부터|까지|ㆍ)\s*)?제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호(?:의\d+)?)?(?:\s*[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목)?(?:\s*(?:본문|단서|각\s?호\s?외의\s?부분|전단|후단))?)*)",
    r"|(?:제\d+항(?:\s*제\d+호(?:의\d+)?)?(?:\s*[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목)?|제\d+호(?:의\d+)?(?:\s*[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목)?|(?<![가-힣])[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목(?=[에의을를은는부까및또\s·,]|$))",
    r"(?:\s*(?:본문|단서|전단|후단))?(?:\s*(?:및|또는|·|,|부터|까지)\s*(?:제\d+항|제\d+호(?:의\d+)?|[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목))*",
    r"|「[^」]{1,80}」")));
static ALIAS_RX: LazyLock<Regex> =
    LazyLock::new(|| re(r#"\(\s*이하\s*(?:이\s*(?:조|항|장|절)에서\s*)?"?([^"()]{1,30})"?\s*(?:이)?라\s*한다\s*\)"#));
static EXCL_RX: LazyLock<Regex> = LazyLock::new(|| re(r"(?:은|는|을|를)?\s*제외(?:한다|하며|한)\s*$"));
static INCL_RX: LazyLock<Regex> = LazyLock::new(|| re(r"(?:을|를)?\s*포함(?:한다|하며|한)\s*$"));
static REF_JOSA_RX: LazyLock<Regex> = LazyLock::new(|| re(r"⟧\s+(?=[에의을를은는이가와과로으도만부까])"));

pub struct Lexed {
    pub s: String,
    pub refs: Vec<String>,
    pub aliases: Vec<String>,
    pub excl: Vec<String>,
    pub incl: Vec<String>,
}

/// `ksem.lex_refs(s, arith)`. `arith` 가 Some 이면 산술 괄호를 ⟦Ek⟧ 로 남기고 본문을 쌓는다.
pub fn lex_refs(s: &str, arith: Option<&mut Vec<String>>) -> Lexed {
    let mut s = s.to_string();
    let mut aliases = Vec::new();
    if s.contains("이하") && s.contains('(') {
        for c in ALIAS_RX.captures_iter(&s) {
            let c = c.expect("정규식 실행");
            aliases.push(strip(c.get(1).unwrap().as_str()).to_string());
        }
        if !aliases.is_empty() {
            s = py::sub(&ALIAS_RX, &s, "", 0);
        }
    }
    let (mut excl, mut incl) = (Vec::new(), Vec::new());
    if s.contains('(') {
        s = strip_paren_groups(&s, &mut excl, &mut incl, arith);
    }
    let mut refs: Vec<String> = Vec::new();
    s = py::sub_m(&CITE_RX, &s, 0, |m| {
        refs.push(strip(m.as_str()).to_string());
        format!(" ⟦R{}⟧", refs.len() - 1)
    });
    if !refs.is_empty() {
        s = py::sub(&REF_JOSA_RX, &s, "⟧", 0);
    }
    Lexed { s: join_ws(&s), refs, aliases, excl, incl }
}

// ================================================================ 4. lex-pred
const DELEG7: &str = r"(?:(?:이|같은)\s+)?(?P<deleg>대통령령|총리령|[가-힣]*부령|부령|[가-힣]*규칙|조례|정관|[가-힣]*고시|[가-힣]*훈령)";
const DELEG4: &str = r"(?:(?:이|같은)\s+)?(?P<deleg>대통령령|총리령|[가-힣]*부령|부령|[가-힣]*규칙|조례|정관)";
const VG: &str = r"(?P<v>\S*?)";

pub struct PredRule {
    pub name: &'static str,
    pub rx: Regex,
    pub mode: &'static str,
}

pub static PRED_RX: LazyLock<Vec<PredRule>> = LazyLock::new(|| {
    let rules: Vec<(&str, String, &str)> = vec![
        ("def", r"(?P<v>)(?:이란|란|이라 함은|라 함은)\s.*(?:을|를)?\s*말(?:한다|합니다)$".into(), "DEF"),
        ("def2", r"(?P<v>)(?:을|를)?\s*말(?:한다|합니다)$".into(), "DEF"),
        ("purpose", r"(?P<v>)(?:을|를)?\s*목적으로\s*(?:한다|합니다)$".into(), "PURPOSE"),
        ("enum", r"(?P<v>)(?:다음\s*각\s*호|다음)(?:와|과)\s*(?:같다|같습니다)$".into(), "ENUM"),
        ("deleg_obl", format!(r"{DELEG7}(?:으로|로)\s*정하여야\s*(?:한다|합니다)$"), "DELEG_OBL"),
        ("deleg_perm", format!(r"{DELEG7}(?:으로|로)\s*(?:따로\s*)?정할\s*수\s*(?:있다|있습니다)$"), "DELEG_PERM"),
        ("deleg", format!(r"{DELEG7}(?:으로|로)\s*(?:따로\s*)?정(?:한다|합니다)$"), "DELEG"),
        ("deleg_follow", format!(r"{DELEG4}(?:으로|로)\s*정하는\s*바에\s*(?:따른다|따릅니다)$"), "DELEG"),
        ("exempt", r"(?P<v>)그러하지\s*(?:아니하다|아니합니다|않습니다)$".into(), "EXEMPT"),
        ("noapply", r"(?P<v>)(?:을|를|은|는)?\s*적용하지\s*(?:아니한다|아니합니다|않습니다)$".into(), "NOAPPLY"),
        ("apply", r"(?P<v>)(?:을|를)?\s*(?:준용|적용)(?:한다|합니다)$".into(), "APPLY"),
        ("follow", r"(?P<v>)에\s*(?:따른다|따릅니다)$".into(), "FOLLOW"),
        ("deem", r"(?P<v>)(?:으로|로)\s*(?:본다|봅니다)$".into(), "DEEM"),
        ("presume", r"(?P<v>)(?:으로|로)?\s*추정(?:한다|합니다)$".into(), "PRESUME"),
        ("penalty", r"(?P<v>)에\s*처(?:한다|합니다)$".into(), "PENALTY"),
        ("penalty2", r"(?P<v>)(?:을|를)\s*(?:병과|감경|면제)(?:한다|합니다|할\s*수\s*(?:있다|있습니다))$".into(), "PENALTY"),
        ("fine", r"(?P<v>)과태료를\s*부과(?:한다|합니다|·징수(?:한다|합니다))$".into(), "SANCTION"),
        ("proh", format!(r"{VG}(?:여서는|어서는|아서는|해서는|서는)\s*아니\s*(?:된다|됩니다)$"), "PROH"),
        ("proh2", format!(r"{VG}(?:하지|되지|받지|두지|지)\s*(?:못한다|못합니다)$"), "PROH"),
        ("obl_thing", r"(?<=것)(?P<v>이)어야\s*(?:한다|합니다)$".into(), "OBL"),
        ("obl", format!(r"{VG}(?:여야|어야|아야|해야|야)\s*(?:한다|합니다)$"), "OBL"),
        ("obl2", format!(r"{VG}(?:여야|어야|아야|해야|야)\s*(?:하는\s*것으로\s*)?(?:본다|봅니다)$"), "OBL"),
        ("noperm", format!(r"{VG}(?:ㄹ|을|할|될|볼|줄|를|를)?\s*수\s*(?:없다|없습니다)$"), "NOPOWER"),
        ("perm", format!(r"{VG}(?:ㄹ|을|할|될|볼|줄)?\s*수\s*(?:있다|있습니다)$"), "PERM"),
        ("establish", r"(?P<v>)(?:을|를)?\s*(?:둔다|둡니다)$".into(), "ESTABLISH"),
        ("establish2", r"(?P<v>)(?:을|를)?\s*둘\s*수\s*(?:있다|있습니다)$".into(), "ESTABLISH"),
        ("effective", r"(?P<v>)\s*시행(?:한다|합니다)$".into(), "EFFECTIVE"),
        ("expire", r"(?P<v>)효력을\s*(?:잃는다|잃습니다|가진다|가집니다|상실한다|상실합니다)$".into(), "EFFECT"),
        ("neg", format!(r"{VG}(?:하지|되지|지)\s*(?:아니한다|아니합니다|않습니다)$"), "NEG"),
        ("same", r"(?P<v>)(?:와|과)\s*같다$".into(), "DECL"),
        ("same_also", r"또한\s+(?P<v>같)다$".into(), "DECL"),
        ("decl", format!(r"{VG}(?:한다|된다|진다|있다|없다|이다|본다|둔다|따른다|갖는다|가진다|받는다|잃는다|든다|된다|른다|친다|낸다|합니다|됩니다|입니다|습니다|다)$"), "DECL"),
        ("order", format!(r"{VG}(?:하라|여라|어라|아라)$"), "OBL"),
        ("def2_nom", r"(?P<v>)(?:을|를)?\s*말함$".into(), "DEF"),
        ("proh_nom", format!(r"{VG}(?:여서는|어서는|아서는|해서는|서는)\s*아니\s*됨$"), "PROH"),
        ("proh2_nom", format!(r"{VG}(?:하지|되지|받지|두지|지)\s*못함$"), "PROH"),
        ("obl_nom", format!(r"{VG}(?:여야|어야|아야|해야|야)\s*함$"), "OBL"),
        ("noperm_nom", format!(r"{VG}(?:ㄹ|을|할|될|볼|줄|를)?\s*수\s*없음$"), "NOPOWER"),
        ("perm_nom", format!(r"{VG}(?:ㄹ|을|할|될|볼|줄)?\s*수\s*있음$"), "PERM"),
        ("neg_nom", format!(r"{VG}(?:하지|되지|지)\s*(?:아니함|않음)$"), "NEG"),
        ("decl_nom", format!(r"{VG}(?:함|됨|임|있음|없음|같음|다름|않음|받음|따름|았음|었음|였음|음)$"), "DECL"),
        ("case_example", format!(r"{VG}(?:고\s*한|한|인|된|본|인정한|판단한|부정한|취소한|기각한|각하한|파기한|선고한|결정한|의결한)\s*(?:재결\s*)?(?:사례|예)$"), "DECL"),
        ("judg_nom", r"(?P<v>)(?:무죄|유죄|공소기각|면소|선고유예|집행유예|형의\s*면제|판결(?:\s*및\s*가집행선고)?|가집행선고)$".into(), "DECL"),
        ("decl_haedang", format!(r"{VG}해당$"), "DECL"),
        ("obl_thing_nom", format!(r"{VG}(?:할|될|볼|줄|둘|있을|없을|받을|않을|말|을|를)\s*것$"), "OBL"),
    ];
    rules.into_iter().map(|(n, rx, m)| PredRule { name: n, rx: re(&format!(r"\s*{rx}")), mode: m }).collect()
});

pub struct Pred {
    pub rule: &'static str,
    pub mode: &'static str,
    pub pre: String,
    pub verb: String,
    pub deleg: Option<String>,
}

/// `_PRED_JOSA_RESTORE_RX.match(c, pos)`: `\s*(을|를|으로|로|에)(?=\s)`.
fn josa_restore(c: &str, pos: usize) -> Option<&str> {
    let t = &c[pos..];
    let t = t.trim_start_matches(is_space);
    for j in ["을", "를", "으로", "로", "에"] {
        if let Some(rest) = t.strip_prefix(j) {
            if rest.chars().next().map_or(false, is_space) {
                return Some(j);
            }
        }
    }
    None
}

/// `ksem.lex_pred(clause)`.
pub fn lex_pred(clause: &str) -> Option<Pred> {
    let mut c = clause.trim_end_matches([' ', '.', ',', ';', '·', '`', '"', '\'', '”', '’', '」', '』']);
    while let Some(head) = c.strip_suffix("[수식]") {
        c = head.trim_end_matches([' ', '.', ',', ';', '·', '`', '"', '\'', '”', '’', '」', '』']);
    }
    if c.is_empty()
        || !(c.ends_with('다')
            || c.ends_with('라')
            || c.ends_with('함')
            || c.ends_with('됨')
            || c.ends_with('음')
            || c.ends_with('임')
            || c.ends_with("사례")
            || c.ends_with(" 예")
            || c.ends_with(" 것")
            || c.ends_with("판결")
            || c.ends_with("가집행선고")
            || c.ends_with("무죄")
            || c.ends_with("유죄")
            || c.ends_with("공소기각")
            || c.ends_with("면소")
            || c.ends_with("선고유예")
            || c.ends_with("집행유예")
            || c.ends_with("면제")
            || c.ends_with("해당"))
    {
        return None;
    }
    for r in PRED_RX.iter() {
        let Some(m) = py::search(&r.rx, c) else { continue };
        let st = m.get(0).unwrap().start();
        let mut pre = c[..st].to_string();
        if let Some(j) = josa_restore(c, st) {
            if !pre.is_empty() && !pre.ends_with(' ') {
                pre.push_str(j);
            }
        }
        let v = m.name("v").map_or("", |x| x.as_str());
        let verb = strip(v).to_string();
        let deleg = m.name("deleg").map(|x| x.as_str().to_string());
        if r.name == "def" {
            pre = c[..m.get(0).unwrap().end()].to_string();
        }
        return Some(Pred { rule: r.name, mode: r.mode, pre: strip(&pre).to_string(), verb, deleg });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polite_endings_map_to_deontic_modes_not_decl() {
        assert_eq!(lex_pred("신고를 하여서는 아니 됩니다").unwrap().mode, "PROH");
        assert_eq!(lex_pred("서류를 제출하여야 합니다").unwrap().mode, "OBL");
        assert_eq!(lex_pred("자료를 요청할 수 있습니다").unwrap().mode, "PERM");
        assert_eq!(lex_pred("영업을 할 수 없습니다").unwrap().mode, "NOPOWER");
        assert_eq!(lex_pred("그러하지 아니합니다").unwrap().mode, "EXEMPT");
        assert_eq!(lex_pred("적용하지 아니합니다").unwrap().mode, "NOAPPLY");
    }
}

#[cfg(test)]
mod clean_tests {
    use super::clean;

    #[test]
    fn style_script_stripper_matches_original_regex() {
        let rx = crate::py::re(r"(?is)<style\b[^>]*>.*?</style\s*>|<script\b[^>]*>.*?</script\s*>");
        for s in [
            "<style>a</style>",
            "<script>x</script>",
            "<STYLE>x</STYLE >",
            "<style type='a'>x</style>y",
            "<style>a<style>b</style>c",
            "<style>no close",
            "<style><script>x</script></style>",
            "a<b>c</b>",
            "<style ></style >",
            "<styl>",
            "<style-x>y</style-x>",
            "</style><style>x</style>",
            "<script>a</script >b<script>c</script>",
            "<style data=\"a>b\">x</style>z",
            "앞<style>가\n나</style>뒤<script type=x>s</script>끝",
        ] {
            assert_eq!(
                super::strip_style_script_tags(s),
                crate::py::sub(&rx, s, " ", 0),
                "input: {s:?}"
            );
        }
    }

    #[test]
    fn clean_preserves_leading_article_citation_after_titled_head() {
        assert_eq!(
            clean("제8조(공백항인용) 제5조 제1항을 위반한 자는 1년 이하의 징역에 처한다.", true),
            "제5조 제1항을 위반한 자는 1년 이하의 징역에 처한다."
        );
    }

    #[test]
    fn clean_preserves_leading_decimal_and_date() {
        assert_eq!(clean("제8조(과태료) 1.5배의 금액을 부과한다.", true), "1.5배의 금액을 부과한다.");
        assert_eq!(clean("① 1.5배의 금액을 부과한다.", false), "1.5배의 금액을 부과한다.");
        assert_eq!(
            clean("제8조(시행일) 2026. 1. 1.부터 시행한다.", true),
            "2026. 1. 1.부터 시행한다."
        );
    }

    #[test]
    fn clean_preserves_nested_parentheses_in_article_title() {
        assert_eq!(
            clean("제1조(정의(용어)) 이 훈령에서 사용하는 용어는 다음과 같다.", true),
            "이 훈령에서 사용하는 용어는 다음과 같다."
        );
    }

    #[test]
    fn clean_removes_only_bare_head_before_leading_article_citation() {
        assert_eq!(
            clean("제8조 제5조 제1항을 위반한 자는 1년 이하의 징역에 처한다.", true),
            "제5조 제1항을 위반한 자는 1년 이하의 징역에 처한다."
        );
        assert_eq!(
            clean("제5조 제1항을 위반한 자는 1년 이하의 징역에 처한다.", true),
            "제5조 제1항을 위반한 자는 1년 이하의 징역에 처한다."
        );
        assert_eq!(
            clean("제2조 이 영은 공포한 날부터 시행한다.", true),
            "이 영은 공포한 날부터 시행한다."
        );
        assert_eq!(
            clean("제8조(시행일) 2026. 1.부터 시행한다.", true),
            "2026. 1.부터 시행한다."
        );
        assert_eq!(
            clean("제1조(정의(용어) 이 훈령에서 사용하는 용어는 다음과 같다.", true),
            "이 훈령에서 사용하는 용어는 다음과 같다."
        );
    }

    #[test]
    fn clean_strips_leading_number_bundle_in_any_order() {
        for input in [
            "1. 가. 신고할 것",
            "가. 1. 신고할 것",
            "① 가. 신고할 것",
            "가. ① 신고할 것",
            "1. ① 신고할 것",
            "① 1. 신고할 것",
            "가. 1. ① 신고할 것",
        ] {
            assert_eq!(clean(input, false), "신고할 것", "입력: {input}");
        }
        // 번호 묶음을 벗긴 뒤에도 소수·날짜는 호 번호로 절삭하지 않는다.
        assert_eq!(clean("가. 1.5배의 금액을 부과한다.", false), "1.5배의 금액을 부과한다.");
        assert_eq!(clean("가. 2026. 1. 1.부터 시행한다.", false), "2026. 1. 1.부터 시행한다.");
    }

    #[test]
    fn clean_handles_fullwidth_heading_and_spaced_item_branch_632() {
        assert_eq!(
            clean("제 1 조（목적（세부）） 신고를 하여야 한다.", true),
            "신고를 하여야 한다."
        );
        assert_eq!(clean("2 의 1. 신고를 하여야 한다.", false), "신고를 하여야 한다.");
        assert_eq!(clean("2의 3. 신고를 하여야 한다.", false), "신고를 하여야 한다.");
    }
}

#[cfg(test)]
mod ref_tests {
    use super::lex_refs;

    #[test]
    fn cite_does_not_absorb_last_syllable_of_ordinary_noun() {
        let l = lex_refs("방법 제1조에 따라 신고한다", None);
        assert_eq!(l.refs, vec!["제1조"]);
        assert_eq!(l.s, "방법 ⟦R0⟧에 따라 신고한다");

        let l = lex_refs("운영 제1조에 따라 신고한다", None);
        assert_eq!(l.refs, vec!["제1조"]);
        assert_eq!(l.s, "운영 ⟦R0⟧에 따라 신고한다");

        // 독립한 관계어는 종전대로 인용에 포함한다.
        let l = lex_refs("법 제1조에 따라 신고한다", None);
        assert_eq!(l.refs, vec!["법 제1조"]);
        assert_eq!(l.s, "⟦R0⟧에 따라 신고한다");
    }

    #[test]
    fn cite_leaves_trailing_connectors_in_body() {
        for (input, expected_s) in [
            ("제1조 및 신고하여야 한다", "⟦R0⟧ 및 신고하여야 한다"),
            ("제1조, 신고하여야 한다", "⟦R0⟧, 신고하여야 한다"),
            ("제1조부터 신고하여야 한다", "⟦R0⟧부터 신고하여야 한다"),
            ("제1항 및 신고하여야 한다", "⟦R0⟧ 및 신고하여야 한다"),
        ] {
            let l = lex_refs(input, None);
            assert_eq!(l.refs.len(), 1, "입력: {input}");
            assert_eq!(l.refs[0], if input.contains("항") { "제1항" } else { "제1조" }, "입력: {input}");
            assert_eq!(l.s, expected_s, "입력: {input}");
        }
        // 인용이 이어지는 연결어는 종전대로 하나의 인용으로 묶는다.
        let l = lex_refs("제1조 및 제2조에 따라 신고한다", None);
        assert_eq!(l.refs, vec!["제1조 및 제2조"]);
        assert_eq!(l.s, "⟦R0⟧에 따라 신고한다");
    }

    #[test]
    fn nested_parentheses_are_removed_at_any_depth() {
        assert_eq!(lex_refs("신고(가(나(다)))하여야 한다", None).s, "신고하여야 한다");
        assert_eq!(lex_refs("신고(가(나(다(라))))하여야 한다", None).s, "신고하여야 한다");
        assert_eq!(
            lex_refs("신고(가(나(다(라(마)))))하여야 한다", None).s,
            "신고하여야 한다"
        );
        // 깊은 안쪽의 포함·제외 판정도 안쪽부터 그대로 적용된다.
        let l = lex_refs("신고(가(나(다(라를 포함한다))))하여야 한다", None);
        assert_eq!(l.s, "신고하여야 한다");
        assert_eq!(l.incl, vec!["라"]);
        let l = lex_refs("신고(가(나(다(라를 제외한다))))하여야 한다", None);
        assert_eq!(l.s, "신고하여야 한다");
        assert_eq!(l.excl, vec!["라"]);
    }
}
