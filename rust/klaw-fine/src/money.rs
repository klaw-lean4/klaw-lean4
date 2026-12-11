//! 과태료·벌칙 금액 파싱, 상한 추출, 별표 행 분할, 조례 단위 문장 분석 (`ksem/kfine.py` 전반부 포팅).

use klaw_rec::pyre::PyRe;
use klaw_xml::py::{decimal_value, is_space};
use num_bigint::BigInt;
use num_integer::Integer;
use num_rational::BigRational;
use num_traits::{One, Signed, ToPrimitive, Zero};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

pub const LOCAL_FACILITY: i64 = 500_000;
pub const LOCAL_ORDINANCE: i64 = 10_000_000;
pub const EVASION_TIMES: i64 = 5;

pub struct Rx {
    pub money: PyRe,
    pub part: PyRe,
    pub cap_rx: PyRe,
    pub times_rx: PyRe,
    pub fine_word: PyRe,
    pub crim_words: PyRe,
    pub upto_rx: PyRe,
    pub thresh_after: PyRe,
    pub thresh_before: PyRe,
    pub fixed_rx: PyRe,
    pub table_upto: PyRe,
    pub paren_thresh: PyRe,
    pub range_start: PyRe,
    pub fine_label: PyRe,
    pub cont_rx: PyRe,
    pub blank_border_line: PyRe,
    pub cell_amt_end: PyRe,
    pub cell_won_head: PyRe,
    pub unit_manwon: PyRe,
    pub table_manwon_cell: PyRe,
    pub rule_rx: PyRe,
    pub row_mark_rx: PyRe,
    pub cited_law: PyRe,
    pub cited_parent: PyRe,
    pub chain_next: PyRe,
    pub chain_until: PyRe,
    pub paras_after: PyRe,
    pub paras_in: PyRe,
    pub paras_range: PyRe,
    pub paras_same: PyRe,
    pub annex_ref: PyRe,
    pub alias_def: PyRe,
    pub lawname: PyRe,
    pub art_no: PyRe,
    pub nonfine_title: PyRe,
    pub nonfine_clause: PyRe,
    pub clause_end: PyRe,
    pub evasion: PyRe,
    pub facility: PyRe,
    pub facility_misuse: PyRe,
    pub heading: PyRe,
    pub fam_suf: PyRe,
}

pub fn rx() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| {
        let seg = r"(?:\d[\d,]*(?:\.\d+)?\s*(?:억|천만|백만|십만|만|천|백|십)?)";
        let amt = format!(r"{seg}(?:\s*{seg})*");
        let subpart = r"(?:\s*제\d+항|\s*제\d+호(?:의\d+)?|\s*[가-하]목|\s*(?:본문|단서|전단|후단|각\s?호\s?외의\s?부분))*";
        Rx {
            money: PyRe::new(&format!(r"(?<![\d,.])({amt})\s?원")),
            part: PyRe::new(r"(\d[\d,]*(?:\.\d+)?)\s*(억|천만|백만|십만|만|천|백|십)?"),
            cap_rx: PyRe::new(&format!(r"({amt})\s?원\s*이하의\s*과태료")),
            times_rx: PyRe::new(r"(\d+)\s*배\s*(?:이내|이하|에\s*상당하는)"),
            fine_word: PyRe::new(r"과태료"),
            crim_words: PyRe::new(r"벌금|징역|금고"),
            upto_rx: PyRe::new(&format!(r"({amt})\s?원\s*이하")),
            thresh_after: PyRe::anchored(r"\s*(?:이상|미만|초과|이하인|인\s*경우|을\s*초과|를\s*초과|까지)"),
            thresh_before: PyRe::new(
                r"(?:매출|자산|총액|금액|수입|이익|소득|자본|거래|규모|가액|보증금)[^│\n]{0,12}$",
            ),
            fixed_rx: PyRe::new(&format!(r"({amt})\s?원의\s*과태료")),
            table_upto: PyRe::anchored(r"\s*이하(?!의\s*과태료)"),
            paren_thresh: PyRe::anchored(r"\s*\)\s*(?:이상|미만|초과|이하)"),
            range_start: PyRe::new(r"원\s*(?:이상|초과)\s*$"),
            fine_label: PyRe::new(r"과태료(?:\s*금액)?\s*[:：]?\s*$"),
            cont_rx: PyRe::anchored(r"(?:초과|미만|이상|이하인|인\s*경우)"),
            blank_border_line: PyRe::full(r"[\s│┃|]*"),
            cell_amt_end: PyRe::new(&format!(r"(?<![\d,.])({amt})\s*$")),
            cell_won_head: PyRe::anchored(r"(억|천만|백만|십만|만|천|백|십)?원(?![가-힣])"),
            unit_manwon: PyRe::new(r"단위\s*[:：]\s*만\s*원"),
            table_manwon_cell: PyRe::new(r"[│|]\s*(\d[\d,]*)\s*(?=[│┃|])"),
            rule_rx: PyRe::new(r"[─━┼┠┨├┤┌┐└┘]{3,}"),
            row_mark_rx: PyRe::anchored(
                r"\s*(?:[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]|\d{1,3})(?:\.|\))\s",
            ),
            cited_law: PyRe::new(r"「([^」]{1,80})」\s*제(\d+)조(?:의(\d+))?"),
            cited_parent: PyRe::new(r"(?<![가-힣])법\s*제(\d+)조(?:의(\d+))?"),
            chain_next: PyRe::anchored(&format!(r"{subpart}\s*(,|및|또는|와|과|부터)\s*제(\d+)조(?:의(\d+))?")),
            chain_until: PyRe::anchored(&format!(r"{subpart}\s*까지")),
            paras_after: PyRe::anchored(r"\s*제(\d+)항((?:\s*(?:,|[·ㆍ・]|및|또는|와|과)\s*제\d+항)*)"),
            paras_in: PyRe::new(r"제(\d+)항"),
            paras_range: PyRe::anchored(r"\s*(?:내지|부터|[~～∼-])\s*제\d+항"),
            paras_same: PyRe::anchored(r"[^.。\n]{0,40}?같은\s?조\s*제\d+항"),
            annex_ref: PyRe::new(r"(?<![가-힣])별표\s*(\d+)(?:\s*의\s*(\d+))?"),
            alias_def: PyRe::new(
                r#"「([^」]{1,80})」\s*(?:\([^)]{0,30}\)\s*)?\(\s*이하\s*["“]([^"”]{1,20})["”]\s*(?:이)?라\s?한다"#,
            ),
            lawname: PyRe::new(r"「([^」]{1,80})」"),
            art_no: PyRe::new(r"제(\d+)조(?:의(\d+))?"),
            nonfine_title: PyRe::new(r"포상|기금|재원|보상"),
            nonfine_clause: PyRe::new(r"포상금|포상|재원|기금|보상금"),
            clause_end: PyRe::new(r"과태료(?:(?:를|에|는|은)?\s*[,，]|와\s|\s*및\s)"),
            evasion: PyRe::new(r"징수를\s*면한"),
            facility: PyRe::new(r"공공시설"),
            facility_misuse: PyRe::new(r"부정(?!(?:기|형|합))"),
            heading: PyRe::anchored(r"\s*제\d+조(?:의\d+)?(?:\([^)]*\))?"),
            fam_suf: PyRe::new(r"(?:시행규칙|시행령)$"),
        }
    })
}

/// 문자열 끝에서 글자 단위(`char`)로 최대 `max_chars` 개를 잘라 낸다. Python `s[max(0, len-n):]` 와 같다.
pub fn tail_chars(s: &str, max_chars: usize) -> &str {
    if max_chars == 0 || s.is_empty() {
        return "";
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s;
    }
    let skip = count - max_chars;
    let byte_idx = s.char_indices().nth(skip).map(|(i, _)| i).unwrap_or(0);
    &s[byte_idx..]
}

/// 문자열 앞에서 글자 단위(`char`)로 최대 `max_chars` 개를 잘라 낸다. Python `s[:n]` 와 같다.
pub fn take_chars(s: &str, max_chars: usize) -> &str {
    if max_chars == 0 || s.is_empty() {
        return "";
    }
    match s.char_indices().nth(max_chars) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// Python `str.strip()` (`str.isspace()` 기준).
#[inline]
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// Python `str.rstrip()` (`str.isspace()` 기준).
#[inline]
pub fn py_rstrip(s: &str) -> &str {
    s.trim_end_matches(is_space)
}

/// Python `"".join(s.split())` / `re.sub(r"\s+", "", s)`.
#[inline]
pub fn py_norm(s: &str) -> String {
    s.chars().filter(|&c| !is_space(c)).collect()
}

/// Python `re.split(r"(?<=다)\.\s*", text)` 와 같은 문장 분할.
/// `'다.'` 뒤의 선택적 공백(`\s*`)을 경계로 자른다.
pub fn split_da_dot(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'.' && text[..i].ends_with('다') {
            out.push(&text[start..i]);
            let mut j = i + 1;
            while j < text.len() {
                if let Some(ch) = text[j..].chars().next() {
                    if is_space(ch) {
                        j += ch.len_utf8();
                        continue;
                    }
                }
                break;
            }
            start = j;
            i = j;
            continue;
        }
        i += 1;
    }
    out.push(&text[start..]);
    out
}

/// 아랍-인도 숫자 등 파이썬 `\d`(`str.isdecimal`)를 포함한 양의 정수 읽기.
pub fn parse_py_int(s: &str) -> BigInt {
    let mut v = BigInt::zero();
    for ch in s.chars() {
        if let Some(d) = decimal_value(ch) {
            v = v * 10u32 + d;
        }
    }
    v
}

pub fn parse_py_int_i64(s: &str) -> i64 {
    parse_py_int(s).to_i64().unwrap_or(i64::MAX)
}

#[inline]
pub fn art_no_code(n: &str, branch: Option<&str>) -> i64 {
    parse_py_int_i64(n)
        .saturating_mul(1000)
        .saturating_add(branch.map(parse_py_int_i64).unwrap_or(0))
}

/// `Fraction(num.replace(",", ""))` — 쉼표를 빼고 소수점과 유니코드 숫자를 정확히 분수로.
fn parse_py_fraction(num: &str) -> BigRational {
    let mut numer = BigInt::zero();
    let mut denom = BigInt::one();
    let mut after_dot = false;
    for ch in num.chars() {
        if ch == ',' {
            continue;
        }
        if ch == '.' {
            after_dot = true;
            continue;
        }
        if let Some(d) = decimal_value(ch) {
            numer = numer * 10u32 + d;
            if after_dot {
                denom *= 10u32;
            }
        }
    }
    BigRational::new(numer, denom)
}

fn unit_mult(u: &str) -> i64 {
    match u {
        "억" => 100_000_000,
        "천만" => 10_000_000,
        "백만" => 1_000_000,
        "십만" => 100_000,
        "만" => 10_000,
        "천" => 1_000,
        "백" => 100,
        "십" => 10,
        _ => 1,
    }
}

fn subwon(s: &str) -> BigRational {
    let mut total = BigRational::zero();
    for c in rx().part.captures_all(s) {
        let num = c.get(1).unwrap().as_str();
        let unit = c.get(2).map(|m| m.as_str()).unwrap_or("");
        let v = parse_py_fraction(num);
        total += v * BigInt::from(unit_mult(unit));
    }
    total
}

/// Python 3 `int(round(Fraction))` (0 이상 분수의 짝수 반올림 / round-half-to-even).
pub fn round_half_to_even(q: &BigRational) -> BigInt {
    debug_assert!(!q.is_negative());
    let (quo, rem) = q.numer().div_rem(q.denom());
    let two_rem: BigInt = &rem << 1;
    match two_rem.cmp(q.denom()) {
        std::cmp::Ordering::Greater => quo + 1u32,
        std::cmp::Ordering::Less => quo,
        std::cmp::Ordering::Equal => {
            if quo.is_odd() {
                quo + 1u32
            } else {
                quo
            }
        }
    }
}

/// `'1천만' -> 10000000, '1억 2천 5백만' -> 125000000`
pub fn won(s: &str) -> BigInt {
    let mut rest = py_strip(s);
    if rest.is_empty() {
        return BigInt::zero();
    }
    let mut total = BigRational::zero();
    if let Some((hi, tail)) = rest.split_once('억') {
        let coeff = if py_strip(hi).is_empty() {
            BigRational::one()
        } else {
            subwon(hi)
        };
        total += coeff * BigInt::from(100_000_000i64);
        rest = tail;
    }
    if let Some((hi, tail)) = rest.split_once('만') {
        let coeff = if py_strip(hi).is_empty() {
            BigRational::one()
        } else {
            subwon(hi)
        };
        total += coeff * BigInt::from(10_000i64);
        rest = tail;
    }
    if !py_strip(rest).is_empty() {
        total += subwon(rest);
    }
    round_half_to_even(&total)
}

pub fn amounts(text: &str) -> Vec<(BigInt, usize, usize)> {
    if !text.contains('원') {
        return Vec::new();
    }
    let mut out = Vec::new();
    for c in rx().money.captures_all(text) {
        let m0 = c.get(0).unwrap();
        let v = won(c.get(1).unwrap().as_str());
        if v.is_positive() {
            out.push((v, m0.start(), m0.end()));
        }
    }
    out
}

pub fn law_caps(text: &str) -> Vec<BigInt> {
    if !text.contains("과태료") {
        return Vec::new();
    }
    rx().cap_rx
        .captures_all(text)
        .into_iter()
        .map(|c| won(c.get(1).unwrap().as_str()))
        .collect()
}

pub fn fine_caps(article_text: &str) -> Vec<BigInt> {
    if !article_text.contains("과태료") || !article_text.contains('원') {
        return Vec::new();
    }
    let r = rx();
    let mut caps = Vec::new();
    for sent in split_da_dot(article_text) {
        if sent.contains("과태료") {
            for c in r.upto_rx.captures_all(sent) {
                caps.push(won(c.get(1).unwrap().as_str()));
            }
            for c in r.fixed_rx.captures_all(sent) {
                caps.push(won(c.get(1).unwrap().as_str()));
            }
        }
    }
    caps
}

#[inline]
fn is_border_char(c: char) -> bool {
    matches!(c, '│' | '┃' | '|')
}

fn has_border(s: &str) -> bool {
    s.chars().any(is_border_char)
}

fn cell_text(line: &str, k: usize) -> &str {
    line.split(is_border_char).nth(k).map(py_strip).unwrap_or("")
}

fn next_cell<'a>(lines: &[&'a str], i: usize, k: usize) -> &'a str {
    let r = &rx().blank_border_line;
    for ln in &lines[i + 1..] {
        if !r.is_match(ln) {
            return if has_border(ln) { cell_text(ln, k) } else { "" };
        }
    }
    ""
}

fn prev_cell<'a>(lines: &[&'a str], i: usize, k: usize) -> &'a str {
    let r = &rx().blank_border_line;
    for j in (0..i).rev() {
        let ln = lines[j];
        if !r.is_match(ln) {
            return if has_border(ln) { cell_text(ln, k) } else { "" };
        }
    }
    ""
}

/// 금액 앞뒤 문맥 (`before`, `after`).
fn table_context(table: &str, start: usize, end: usize) -> (String, String) {
    let ls = table[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let le = table[end..].find('\n').map(|i| end + i).unwrap_or(table.len());
    let k = table[ls..start].chars().filter(|&c| is_border_char(c)).count();
    if k == 0 && !has_border(&table[end..le]) {
        return (
            tail_chars(&table[..start], 20).to_string(),
            take_chars(&table[end..], 12).to_string(),
        );
    }
    let before0 = table[ls..start].rsplit(is_border_char).next().unwrap_or("");
    let after0 = table[end..le].split(is_border_char).next().unwrap_or("");
    let mut before = before0.to_string();
    let mut after = py_strip(after0).to_string();
    let lines: Vec<&str> = table.split('\n').collect();
    let i = table[..start].matches('\n').count();
    if after.chars().count() <= 1 {
        let nxt = next_cell(&lines, i, k);
        let comb = format!("{after}{nxt}");
        if rx().cont_rx.is_match(&comb) {
            after = comb;
        }
    }
    if py_strip(&before).is_empty() && k > 0 {
        let prev = prev_cell(&lines, i, k);
        if rx().range_start.is_match(prev) {
            before = format!("{prev} ");
        } else if after == "이하" {
            before = "\0".to_string();
        }
    }
    (before, after)
}

fn is_thresh_context(before: &str, after: &str, allow_range_or_nul: bool) -> bool {
    let r = rx();
    if r.thresh_after.is_match(after)
        || r.paren_thresh.is_match(after)
        || r.thresh_before.is_match(tail_chars(before, 20))
    {
        return true;
    }
    if r.table_upto.is_match(after) && !r.fine_label.is_match(before) {
        if allow_range_or_nul && (r.range_start.is_match(before) || before == "\0") {
            return false;
        }
        return true;
    }
    false
}

/// 칸 안에서 줄이 나뉜 금액의 (금액, table 내 바이트 오프셋).
fn split_won_hits(table: &str) -> Vec<(BigInt, usize)> {
    let mut out = Vec::new();
    let lines: Vec<&str> = table.split('\n').collect();
    let r = rx();
    let mut line_pos = 0usize;
    for (i, ln) in lines.iter().enumerate() {
        let mut starts = Vec::with_capacity(8);
        starts.push(0usize);
        for (bi, ch) in ln.char_indices() {
            if is_border_char(ch) {
                starts.push(bi + ch.len_utf8());
            }
        }
        for (k, cell) in ln.split(is_border_char).enumerate() {
            if k == 0 || cell.contains('원') {
                continue;
            }
            let rtrimmed = py_rstrip(cell);
            let Some(m) = r.cell_amt_end.captures(rtrimmed) else {
                continue;
            };
            let m0 = m.get(0).unwrap();
            let g1 = m.get(1).unwrap();
            let nxt = next_cell(&lines, i, k);
            let Some(h) = r.cell_won_head.captures(nxt) else {
                continue;
            };
            let h0 = h.get(0).unwrap();
            let before = &cell[..m0.start()];
            let after = py_strip(&nxt[h0.end()..]);
            if is_thresh_context(before, after, false) {
                continue;
            }
            let mut s = g1.as_str().to_string();
            if let Some(u) = h.get(1) {
                s.push_str(u.as_str());
            }
            let v = won(&s);
            if v.is_positive() {
                out.push((v, line_pos + starts[k] + g1.start()));
            }
        }
        line_pos += ln.len() + 1;
    }
    out
}

pub fn table_fine_hits(table: &str) -> Vec<(BigInt, usize)> {
    let mut out = Vec::new();
    let r = rx();
    if table.contains('원') {
        for c in r.money.captures_all(table) {
            let m0 = c.get(0).unwrap();
            let (before, after) = table_context(table, m0.start(), m0.end());
            if is_thresh_context(&before, &after, true) {
                continue;
            }
            out.push((won(c.get(1).unwrap().as_str()), m0.start()));
        }
    }
    out.extend(split_won_hits(table));
    if r.unit_manwon.is_match(table) {
        for c in r.table_manwon_cell.captures_all(table) {
            let g1 = c.get(1).unwrap();
            let v = parse_py_int(g1.as_str()) * 10_000i64;
            out.push((v, g1.start()));
        }
    }
    out
}

pub fn table_fines(table: &str) -> Vec<BigInt> {
    table_fine_hits(table).into_iter().map(|(v, _)| v).collect()
}

fn line_starts_row(ln: &str) -> bool {
    let cells: Vec<&str> = ln.split(is_border_char).filter(|c| !py_strip(c).is_empty()).collect();
    if let Some(first) = cells.first() {
        let probe = format!(" {} ", py_strip(first));
        rx().row_mark_rx.is_match(&probe)
    } else {
        false
    }
}

fn line_is_joinable(ln: &str) -> bool {
    let r = rx();
    let blank = py_strip(ln).is_empty();
    let has_b = has_border(ln);
    let only_border_ws = has_b && ln.chars().all(|c| is_border_char(c) || is_space(c));
    let sep = r.rule_rx.is_match(ln) || only_border_ws;
    !sep && (has_b || blank)
}

/// `pos` (table 내 바이트 오프셋) 가 든 표 행의 줄 범위 `(lo, hi)`.
pub fn row_span(table: &str, pos: usize, lines: &[&str]) -> (usize, usize) {
    if lines.is_empty() {
        return (0, 0);
    }
    let pos = pos.min(table.len());
    let i = table[..pos].matches('\n').count().min(lines.len() - 1);
    if !has_border(lines[i]) {
        return (i, i);
    }
    let mut lo = i;
    while lo > 0 && !line_starts_row(lines[lo]) && line_is_joinable(lines[lo - 1]) {
        lo -= 1;
    }
    let mut hi = i;
    while hi + 1 < lines.len() && line_is_joinable(lines[hi + 1]) && !line_starts_row(lines[hi + 1]) {
        hi += 1;
    }
    (lo, hi)
}

pub fn row_text(table: &str, pos: usize, lines: &[&str]) -> String {
    let (lo, hi) = row_span(table, pos, lines);
    if lo == hi && !has_border(lines[lo]) {
        return lines[lo].to_string();
    }
    let mut cells: BTreeMap<usize, String> = BTreeMap::new();
    for ln in &lines[lo..=hi] {
        if py_strip(ln).is_empty() {
            continue;
        }
        for (k, c) in ln.split(is_border_char).enumerate() {
            cells.entry(k).or_default().push_str(py_strip(c));
        }
    }
    cells.into_values().collect::<Vec<_>>().join(" │ ")
}

/// `pos` 바로 뒤의 항 집합 (`_paras_at(text, pos)`). `None` 이면 조 단위.
pub fn paras_at(text: &str, pos: usize) -> Option<BTreeSet<i64>> {
    let tail = &text[pos..];
    let r = rx();
    let m = r.paras_after.captures(tail)?;
    let mend = m.get(0).unwrap().end();
    let rest = &tail[mend..];
    if r.paras_range.is_match(rest) || r.paras_same.is_match(rest) {
        return None;
    }
    let mut out = BTreeSet::new();
    out.insert(parse_py_int_i64(m.get(1).unwrap().as_str()));
    let g2 = m.get(2).map(|x| x.as_str()).unwrap_or("");
    for c in r.paras_in.captures_all(g2) {
        out.insert(parse_py_int_i64(c.get(1).unwrap().as_str()));
    }
    Some(out)
}

/// `'법 제A조' ...` 인용 목록: `(조 코드, 항 집합 Option)`.
pub fn parent_cites_with_paras(text: &str, codes: &[i64]) -> Vec<(i64, Option<BTreeSet<i64>>)> {
    if !text.contains("법") || !text.contains("조") {
        return Vec::new();
    }
    let r = rx();
    let mut out = Vec::new();
    for m in r.cited_parent.captures_all(text) {
        let mend = m.get(0).unwrap().end();
        let a = parse_py_int_i64(m.get(1).unwrap().as_str());
        let ab = m.get(2).map(|x| parse_py_int_i64(x.as_str())).unwrap_or(0);
        let mut cur = a * 1000 + ab;
        out.push((cur, paras_at(text, mend)));
        let mut pos = mend;
        loop {
            let Some(n) = r.chain_next.captures(&text[pos..]) else {
                break;
            };
            let n_end = pos + n.get(0).unwrap().end();
            let na = parse_py_int_i64(n.get(2).unwrap().as_str());
            let nab = n.get(3).map(|x| parse_py_int_i64(x.as_str())).unwrap_or(0);
            let nxt = na * 1000 + nab;
            let mut end = n_end;
            let is_buteo = n.get(1).unwrap().as_str() == "부터";
            if is_buteo {
                if let Some(u) = r.chain_until.captures(&text[n_end..]) {
                    for &c in codes {
                        if cur < c && c < nxt {
                            out.push((c, None));
                        }
                    }
                    end = n_end + u.get(0).unwrap().end();
                }
            }
            let pa = if !is_buteo { paras_at(text, n_end) } else { None };
            out.push((nxt, pa));
            cur = nxt;
            pos = end;
        }
    }
    out
}

pub fn parent_cites(text: &str, codes: &[i64]) -> Vec<i64> {
    parent_cites_with_paras(text, codes)
        .into_iter()
        .map(|(c, _)| c)
        .collect()
}

pub fn sentence_fines(text: &str) -> Vec<BigInt> {
    if !text.contains("과태료") || !text.contains('원') {
        return Vec::new();
    }
    let r = rx();
    let mut out = Vec::new();
    for sent in split_da_dot(text) {
        if !sent.contains("과태료") || r.crim_words.is_match(sent) {
            continue;
        }
        if !sent.contains('원') {
            continue;
        }
        for c in r.money.captures_all(sent) {
            let m0 = c.get(0).unwrap();
            let v = won(c.get(1).unwrap().as_str());
            if !v.is_positive() {
                continue;
            }
            let after = take_chars(&sent[m0.end()..], 12);
            let before = tail_chars(&sent[..m0.start()], 20);
            if r.thresh_after.is_match(after) || r.thresh_before.is_match(before) {
                continue;
            }
            out.push(v);
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalKind {
    Ordinance,
    Facility,
    Evasion,
}

pub fn fine_clauses(sent: &str) -> Vec<&str> {
    let r = rx();
    let mut out = Vec::new();
    let mut pos = 0usize;
    for m in r.clause_end.captures_all(sent) {
        let mend = m.get(0).unwrap().end();
        let piece = &sent[pos..mend];
        if !py_strip(piece).is_empty() {
            out.push(piece);
        }
        pos = mend;
    }
    let tail = &sent[pos..];
    if !py_strip(tail).is_empty() {
        out.push(tail);
    }
    out
}

pub fn local_fines(text: &str, title: &str) -> Vec<(BigInt, LocalKind)> {
    let r = rx();
    if r.nonfine_title.is_match(title) || !text.contains("과태료") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for sent in split_da_dot(text) {
        if !sent.contains("과태료") || r.crim_words.is_match(sent) {
            continue;
        }
        for cl in fine_clauses(sent) {
            if !cl.contains("과태료") || r.nonfine_clause.is_match(cl) {
                continue;
            }
            if r.evasion.is_match(cl) {
                if let Some(t) = r.times_rx.captures(cl) {
                    out.push((parse_py_int(t.get(1).unwrap().as_str()), LocalKind::Evasion));
                    continue;
                }
            }
            let kind = if r.facility.is_match(cl) && r.facility_misuse.is_match(cl) {
                LocalKind::Facility
            } else {
                LocalKind::Ordinance
            };
            if !cl.contains('원') {
                continue;
            }
            for c in r.money.captures_all(cl) {
                let m0 = c.get(0).unwrap();
                let v = won(c.get(1).unwrap().as_str());
                if !v.is_positive() {
                    continue;
                }
                let after = take_chars(&cl[m0.end()..], 12);
                let before = tail_chars(&cl[..m0.start()], 20);
                if r.thresh_after.is_match(after) || r.thresh_before.is_match(before) {
                    continue;
                }
                out.push((v, kind));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bi(n: i64) -> BigInt {
        BigInt::from(n)
    }

    #[test]
    fn won_and_precision() {
        let cases = [
            ("1천만", "10000000"),
            ("500만", "5000000"),
            ("1억 5천만", "150000000"),
            ("1억 2천 5백만", "125000000"),
            ("1천500만", "15000000"),
            ("9007199254740993", "9007199254740993"),
            ("500,000", "500000"),
            ("2만5천", "25000"),
            ("10", "10"),
            ("0.5만", "5000"),
            ("1.5", "2"),
            ("2.5", "2"),
        ];
        for (s, exp) in cases {
            assert_eq!(won(s).to_string(), exp, "{s}");
        }
    }

    #[test]
    fn amounts_and_sentence_fines() {
        let amts: Vec<i64> = amounts("50만원 이하의 과태료, 1차 위반 10만원")
            .into_iter()
            .map(|(v, _, _)| v.to_i64().unwrap())
            .collect();
        assert_eq!(amts, vec![500_000, 100_000]);
        assert_eq!(
            sentence_fines("50만원 이하의 과태료를 부과한다. 벌금 100만원 과태료 3만원"),
            vec![bi(500_000)]
        );
        assert_eq!(
            sentence_fines("매출액 50억원 이상인 자에게 과태료 1천만원을 부과한다"),
            vec![bi(10_000_000)]
        );
        assert_eq!(
            fine_caps("① 다음 각 호의 자에게는 1천만원의 과태료를 부과한다."),
            vec![bi(10_000_000)]
        );
        assert_eq!(
            fine_caps("① 500만원 이하의 과태료를 부과한다."),
            vec![bi(5_000_000)]
        );
    }

    #[test]
    fn parent_cites_cases() {
        assert_eq!(parent_cites("법 제99조 및 제100조에 따른 과태료", &[]), vec![99000, 100000]);
        assert_eq!(parent_cites("법 제64조제1항 및 제2항에 따른", &[]), vec![64000]);
        let wp = parent_cites_with_paras("법 제64조제1항 및 제2항에 따른", &[]);
        assert_eq!(wp, vec![(64000, Some([1, 2].into_iter().collect()))]);
        let wp2 = parent_cites_with_paras("법 제10조, 제12조제1항 또는 제13조의2", &[]);
        assert_eq!(
            wp2,
            vec![
                (10000, None),
                (12000, Some([1].into_iter().collect())),
                (13002, None),
            ]
        );
        assert_eq!(
            parent_cites("법 제20조부터 제23조까지", &[20000, 21000, 21002, 22000, 23000]),
            vec![20000, 21000, 21002, 22000, 23000]
        );
        assert!(parent_cites("「민법」 제3조 및 제4조", &[]).is_empty());
        assert_eq!(
            parent_cites("법 제10조부터 제12조까지 및 제15조", &[10000, 11000, 12000, 15000]),
            vec![10000, 11000, 12000, 15000]
        );
        assert_eq!(paras_at("제1항 내지 제3항", 0), None);
        assert_eq!(paras_at("제1항부터 제3항까지", 0), None);
        assert_eq!(paras_at("제1항~제3항", 0), None);
        assert_eq!(paras_at("제1항·제3항", 0), Some([1, 3].into_iter().collect()));
        assert_eq!(paras_at("제1항ㆍ제3항", 0), Some([1, 3].into_iter().collect()));
        assert_eq!(paras_at("제1항제2호ㆍ제3호 및 같은 조 제2항부터 제7항까지", 0), None);
    }

    #[test]
    fn table_fines_and_rows() {
        assert!(table_fines("비고\n   마. 조사권의 대상인 경우: 100억원 이하\n").is_empty());
        assert_eq!(
            table_fines("│   │   │가. 수입금액이 1,000억원  │\n\n│   │   │초과인 경우: 2,000만원    │"),
            vec![bi(20_000_000)]
        );
        assert!(table_fines("┃ │ (20억원 초     │ (5억원 이하)   ┃\n┃ │과)             │                ┃").is_empty());
        assert!(table_fines("    가. 상시근로자 50명(10억원) 이상 100명(40억원) 미만: 100분의 90").is_empty());
        assert_eq!(table_fines("│법 제47조 │10만원 이상 100만원 이하 │"), vec![bi(1_000_000)]);
        assert_eq!(table_fines("│주차를 한 │9만원(10만원) │"), vec![bi(90_000), bi(100_000)]);
        assert_eq!(table_fines("│ │과태료 금액 │\n│ │50만원 │"), vec![bi(500_000)]);
        assert_eq!(table_fines("│ │50만원 이상 │\n│ │100만원 이하 │"), vec![bi(1_000_000)]);
        assert_eq!(table_fines("│2) 준수사항을 위반한 경우 │ │500만원 이하 │"), vec![bi(5_000_000)]);
        assert!(table_fines("┃ │ (100억원 초과,   ┃\n┃ │ 1,000억원 이하 ) ┃").is_empty());
        assert_eq!(table_fines("│100억원 │\n│이상 200억원 미만: 10만원 │"), vec![bi(100_000)]);
        assert_eq!(table_fines("│과태료: 100만원 이하│"), vec![bi(1_000_000)]);

        let t39 = "┃타. 관리 의무 위반 │법 제98조의 │500만원 │1000만  │1500만원 ┃\n\n\
                   ┃경우              │2제1호      │        │원      │         ┃";
        let mut s39 = table_fines(t39);
        s39.sort();
        assert_eq!(s39, vec![bi(5_000_000), bi(10_000_000), bi(15_000_000)]);
        let hits39 = table_fine_hits(t39);
        let pos10 = hits39.iter().find(|(v, _)| *v == bi(10_000_000)).unwrap().1;
        assert_eq!(take_chars(&t39[pos10..], 5), "1000만");

        assert_eq!(table_fines("│위반 │1,000   │\n│ │만원    │"), vec![bi(10_000_000)]);
        assert!(table_fines("│ │1000만 │\n│ │원장 │").is_empty());
        assert!(table_fines("│ │1000만 │\n│ │원 이상 │").is_empty());
        assert!(table_fines("│ │매출액 50억 │\n│ │원 │").is_empty());
        assert!(table_fines("│ │제98조의 │\n│ │2제1호 │").is_empty());
        assert_eq!(
            table_fines("(단위: 만원)\n│위반행위 │300 │400 │500 ┃\n"),
            vec![bi(3_000_000), bi(4_000_000), bi(5_000_000)]
        );
        assert_eq!(table_fines("(단위: 만원)\n┃1 │위반행위 │300 ┃\n"), vec![bi(3_000_000)]);

        let t4 = "┃가. 신고 위반 │법 제99조 │100만원 ┃\n┃ │ │200만원 ┃\n┃ │ │300만원 ┃\n┠────┼────┼────┨\n┃나. 관리 위반 │법 제98조의2 │1500만원 ┃";
        let l4: Vec<&str> = t4.split('\n').collect();
        let rt4 = row_text(t4, t4.find("300만원").unwrap(), &l4);
        assert!(rt4.contains("제99조") && !rt4.contains("제98조의2"));
        assert_eq!(row_span(t4, t4.find("100만원").unwrap(), &l4), (0, 2));

        let lf = local_fines(
            "사용료의 징수를 면한 사람에 대하여는 그 징수를 면한 금액의 5배 이내의 과태료와 공공시설물을 부정사용한 사람에 대하여는 50만원 이하의 과태료를 부과한다.",
            "",
        );
        assert_eq!(lf, vec![(bi(5), LocalKind::Evasion), (bi(500_000), LocalKind::Facility)]);
    }
}
