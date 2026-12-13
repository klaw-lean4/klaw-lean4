//! klaw-check: `ksem/klawc.py` 의 3단계 구조 검사를 Rust 로 옮긴 것.
//!
//! 옮긴 함수: `art_matches`, `ref_resolves`, `index`, `check`(안의 `_after`, `_art_after`, `plabel` 포함),
//! `ymd`, `last_amend_date`, `tarjan`(= `analysis.sccs`), `detc_check`.
//! 같은 입력에서 파이썬과 같은 결함 목록(키·키 순서·값·형·차례)과, `check` 가 인용 dict 에 남기는 변경
//! (`status`, 대안 법령으로 바꾼 `dst`·`dst_name`·`status_note`)을 낸다. 결정적 코드만 쓴다.

pub mod nonprint;
pub mod py;
pub mod signals;

use indexmap::{IndexMap, IndexSet};
use py::*;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

pub use serde_json;
use std::sync::OnceLock;

pub type R<T> = Result<T, String>;
type Obj = Map<String, Value>;

const GANADA: &[&str] = &["가", "나", "다", "라", "마", "바", "사", "아", "자", "차", "카", "타", "파", "하"];

// ------------------------------------------------------------ 정규식 (klawc.py 와 같은 이름)

fn rx(pat: &str) -> Regex {
    regex::RegexBuilder::new(&pyre(pat)).size_limit(1 << 26).build().unwrap_or_else(|e| panic!("{pat}: {e}"))
}

macro_rules! re_static {
    ($name:ident, $pat:expr) => {
        fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| rx($pat))
        }
    };
}

re_static!(add_amend, r"((?:제\d+조(?:의\d+)?(?:제\d+항)?(?:제\d+호(?:의\d+)?)?\s*(?:(?:및|,|·|ㆍ|부터|까지)\s*)?)+)의\s*개정\s*규정");
re_static!(add_eff, r"(\d{4}년\s*\d{1,2}월\s*\d{1,2}일|공포\s*후\s*\d+\s*(?:개월|년|일)[^,.]{0,15}날)부터\s*시행");
re_static!(add_art, r"제(\d+)조(?:의(\d+))?(?:제(\d+)항)?");
re_static!(amend_mark, r"[<〈＜\[〔【]\s*(?:개\s*정|신\s*설|전\s*문\s*개\s*정|본\s*조\s*신\s*설|제\s*목\s*개\s*정)([^>〉＞\]〕】]*)[>〉＞\]〕】]");
re_static!(ymd_rx, r"(\d{4})\.\s*(\d{1,2})\.\s*(\d{1,2})");
re_static!(detc_deadline, r"(\d{4})\.\s*(\d{1,2})\.\s*(\d{1,2})\.\s*(?:을|를)?\s*(?:시한으로|까지)");
re_static!(detc_jumun, r"(?s)주\s*문(.{0,600})");
re_static!(ruling_wi, r"헌법에\s*위반된다");
re_static!(ruling_bul, r"헌법에\s*합치되지\s*아니한다");

/// CITE 는 앞보기 없는 뒤보기 `(?<![가-힣])` 가 있어 fancy-regex(되짚기)로 돌린다.
fn cite() -> &'static fancy_regex::Regex {
    static R: OnceLock<fancy_regex::Regex> = OnceLock::new();
    R.get_or_init(|| {
        let pat = concat!(
            r"(?:「(?P<law>[^」]{1,80})」\s*(?:\([^)]{0,40}\)\s*)?(?:중\s*)?|(?P<rel>같은\s?법\s?시행(?:령|규칙)|같은\s?법|(?<![가-힣])이\s?(?:법|영|규칙|조례)|같은\s?영|같은\s?규칙|(?<![가-힣])(?:법|영|규칙|조례))\s*(?:중\s*)?)?",
            r"제(?P<a>\d+)조(?:의(?P<ab>\d+))?(?:\([^()]{1,40}\))?(?:\s*제(?P<p>\d+)항)?(?:\s*제(?P<i>\d+)호(?:의(?P<ib>\d+))?)?(?:\s*(?P<m>[가나다라마바사아자차카타파하])목)?"
        );
        fancy_regex::RegexBuilder::new(&pyre(pat))
            .backtrack_limit(10_000_000)
            .build()
            .unwrap_or_else(|e| panic!("CITE: {e}"))
    })
}

/// `re.split(r"(?<=다)\.\s*|시행하고,|시행하며,", s)` (뒤보기를 손으로)
fn add_sent_split(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut piece_start = 0;
    let mut prev: Option<char> = None;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let mut end = None;
        if c == '.' && prev == Some('다') {
            let mut e = i + 1;
            while let Some(&(j, d)) = it.peek() {
                if is_space(d) {
                    e = j + d.len_utf8();
                    it.next();
                } else {
                    break;
                }
            }
            end = Some(e);
        } else if c == '시' && (s[i..].starts_with("시행하고,") || s[i..].starts_with("시행하며,")) {
            let e = i + "시행하고,".len();
            while let Some(&(j, _)) = it.peek() {
                if j < e {
                    it.next();
                } else {
                    break;
                }
            }
            end = Some(e);
        }
        if let Some(e) = end {
            out.push(&s[piece_start..i]);
            piece_start = e;
            // 맞은 조각의 마지막 글자가 다음 뒤보기의 '앞 글자'다
            prev = s[..e].chars().next_back();
        } else {
            prev = Some(c);
        }
    }
    out.push(&s[piece_start..]);
    out
}

// ------------------------------------------------------------ 입력 (법령 JSON 가운데 검사에 쓰는 것만)

fn null() -> Value {
    Value::Null
}
fn empty_str() -> Value {
    Value::String(String::new())
}
fn false_v() -> Value {
    Value::Bool(false)
}

#[derive(Deserialize)]
struct SubIn {
    no: Value,
    #[serde(default = "empty_str")]
    text: Value,
}
#[derive(Deserialize)]
struct ItemIn {
    no: Value,
    #[serde(default = "empty_str")]
    text: Value,
    #[serde(default)]
    subs: Vec<SubIn>,
}
#[derive(Deserialize)]
struct ParaIn {
    no: Value,
    #[serde(default = "null")]
    deleted: Value,
    #[serde(default = "empty_str")]
    text: Value,
    #[serde(default)]
    items: Vec<ItemIn>,
}
#[derive(Deserialize)]
struct ArtIn {
    code: Value,
    #[serde(default = "false_v")]
    deleted: Value,
    #[serde(default = "null")]
    effective: Value,
    #[serde(default = "empty_str")]
    text: Value,
    #[serde(default)]
    paras: Vec<ParaIn>,
}
#[derive(Deserialize)]
struct AnnexIn {
    kind: Value,
    code: Value,
}
#[derive(Deserialize)]
pub struct LawIn {
    id: String,
    name: String,
    #[serde(default = "null")]
    context: Value,
    #[serde(default = "null")]
    effective: Value,
    #[serde(default)]
    articles: Vec<ArtIn>,
    #[serde(default)]
    annexes: Vec<AnnexIn>,
    #[serde(default = "null")]
    addendum: Value,
    #[serde(default = "empty_str")]
    addendum_date: Value,
    /// parse_law_xml 이 모든 부칙에서 뽑은 문언 신호 (d, 종류, 내용, 원문 조각) (#142)
    #[serde(default = "null")]
    add_signals: Value,
    #[serde(default = "null")]
    eff_clause: Value,
    #[serde(default = "null")]
    expiry: Value,
    #[serde(default = "null")]
    doc: Value,
}

/// klaw-xml parse 출력 한 줄 `{"file", "law", "err"}`
#[derive(Deserialize)]
pub struct Wrapped {
    pub law: Option<LawIn>,
}

// ------------------------------------------------------------ 압축한 법령

pub struct Item {
    no: Code,
    subs: Vec<Code>,
}
pub struct Para {
    no: Code,
    deleted: bool,
    items: Vec<Item>,
}
pub struct Art {
    deleted: bool,
    /// `_after(a.get("effective"))` (기준일이 없으면 "")
    aeff: String,
    paras: Vec<Para>,
    /// `last_amend_date(a)` (헌재결정례 대조를 켰을 때만)
    amend: String,
}

struct Addendum {
    /// `l.get('addendum_date', '')` 의 str()
    date_str: String,
    /// 개정규정이 가리키는 조와 그 문장 앞 120자(번호)
    refs: Vec<(Code, u32)>,
    quotes: Vec<String>,
    dates: IndexMap<(Code, String), BTreeSet<String>>,
}

pub struct Law {
    id: String,
    name: String,
    context: bool,
    /// `_after(l.get("effective"))`
    leff: String,
    have: HashSet<(Code, Code)>,
    /// `index(laws)[id]`: 조 번호 → 같은 번호의 사본들 (처음 나온 차례)
    arts: IndexMap<Code, Vec<Art>>,
    add: Option<Addendum>,
    /// `signal_faults` 가 이 법령에서 내는 결함 (#142)
    pub signals: Vec<Obj>,
    /// `period_faults` 가 이 법령에서 내는 결함 (#221)
    pub periods: Vec<Obj>,
    /// `expiry_faults` 가 이 법령에서 내는 결함 (#214)
    pub expiries: Vec<Obj>,
    doc: Option<String>,
}

/// `_after(v)`: 기준일보다 뒤인 시행일(9999년 자리 표시자 제외)이면 그 값, 아니면 "".
fn after(v: &Value, date: &str) -> R<String> {
    if date.is_empty() {
        return Ok(String::new());
    }
    let s = match v {
        Value::Null => "",
        Value::String(s) => s.as_str(),
        v if !truthy(v) => "",
        v => return Err(format!("시행일이 문자열이 아니다: {v}")),
    };
    let d = digits_only(s);
    Ok(if clen(&d) == 8 && !d.starts_with("9999") && d.as_str() > date { d } else { String::new() })
}

fn text_of(v: &Value) -> R<&str> {
    match v {
        Value::String(s) => Ok(s),
        v if !truthy(v) => Ok(""),
        v => Err(format!("본문이 문자열이 아니다: {v}")),
    }
}

/// `last_amend_date(art)`
fn last_amend_date(a: &ArtIn) -> R<String> {
    let mut parts: Vec<&str> = vec![text_of(&a.text)?];
    for p in &a.paras {
        parts.push(text_of(&p.text)?);
        for it in &p.items {
            parts.push(text_of(&it.text)?);
            for sb in &it.subs {
                parts.push(text_of(&sb.text)?);
            }
        }
    }
    let mut best = String::new();
    for t in parts {
        for m in amend_mark().captures_iter(t) {
            for d in ymd_rx().captures_iter(m.get(1).unwrap().as_str()) {
                let s = format!("{}{:02}{:02}", &d[1], small_int(&d[2]), small_int(&d[3]));
                if s > best {
                    best = s;
                }
            }
        }
    }
    Ok(best)
}

pub fn compact_law(l: LawIn, date: &str, want_amend: bool) -> R<Law> {
    let mut arts: IndexMap<Code, Vec<Art>> = IndexMap::new();
    for a in &l.articles {
        let mut paras = Vec::with_capacity(a.paras.len());
        for p in &a.paras {
            let mut items = Vec::with_capacity(p.items.len());
            for it in &p.items {
                let subs = it.subs.iter().map(|s| Code::from_value(&s.no)).collect::<R<Vec<_>>>()?;
                items.push(Item { no: Code::from_value(&it.no)?, subs });
            }
            paras.push(Para { no: Code::from_value(&p.no)?, deleted: truthy(&p.deleted), items });
        }
        let art = Art {
            deleted: truthy(&a.deleted),
            aeff: after(&a.effective, date)?,
            paras,
            amend: if want_amend { last_amend_date(a)? } else { String::new() },
        };
        arts.entry(Code::from_value(&a.code)?).or_default().push(art);
    }
    let mut have = HashSet::new();
    for x in &l.annexes {
        have.insert((Code::from_value(&x.kind)?, Code::from_value(&x.code)?));
    }
    let add_text = text_of(&l.addendum)?;
    let add = if add_text.is_empty() {
        None
    } else {
        let mut ad = Addendum {
            date_str: py_str(&l.addendum_date),
            refs: Vec::new(),
            quotes: Vec::new(),
            dates: IndexMap::new(),
        };
        for sent in add_sent_split(add_text) {
            let dm = add_eff().captures(sent).map(|c| c.get(1).unwrap().as_str().to_string());
            let mut qi: Option<u32> = None;
            for m in add_amend().captures_iter(sent) {
                for am in add_art().captures_iter(m.get(1).unwrap().as_str()) {
                    let code = artnum(&am[1], am.get(2).map_or("", |x| x.as_str()))?;
                    if let Some(d) = &dm {
                        let pn = am.get(3).map_or("", |x| x.as_str()).to_string();
                        ad.dates.entry((code.clone(), pn)).or_default().insert(d.clone());
                    }
                    let q = *qi.get_or_insert_with(|| {
                        ad.quotes.push(prefix_chars(sent, 120).to_string());
                        (ad.quotes.len() - 1) as u32
                    });
                    ad.refs.push((code, q));
                }
            }
        }
        Some(ad)
    };
    let signals = if truthy(&l.context) {
        Vec::new()
    } else {
        let mut sarts = Vec::with_capacity(l.articles.len());
        for a in &l.articles {
            let mut paras = Vec::with_capacity(a.paras.len());
            for p in &a.paras {
                let mut items = Vec::with_capacity(p.items.len());
                for it in &p.items {
                    let mut t = text_of(&it.text)?.to_string();
                    t.push(' ');
                    for (k, sb) in it.subs.iter().enumerate() {
                        if k > 0 {
                            t.push(' ');
                        }
                        t.push_str(text_of(&sb.text)?);
                    }
                    items.push((Code::from_value(&it.no)?, t));
                }
                paras.push(signals::SPara {
                    no: Code::from_value(&p.no)?,
                    deleted: truthy(&p.deleted),
                    text: text_of(&p.text)?,
                    items,
                });
            }
            sarts.push(signals::SArt { code: Code::from_value(&a.code)?, deleted: truthy(&a.deleted), text: text_of(&a.text)?, paras });
        }
        signals::signal_faults(&l.id, &l.name, &sarts, &l.add_signals)?
    };
    let doc = l.doc.as_str().map(|s| s.to_string());
    let periods = if truthy(&l.context) || !truthy(&l.eff_clause) {
        vec![]
    } else {
        period_faults_for_law(&l.id, &l.name, &l.eff_clause, date)?
    };
    let expiries = if truthy(&l.context) || !truthy(&l.expiry) {
        vec![]
    } else {
        expiry_faults_for_law(&l.id, &l.name, &l.expiry, date)?
    };
    Ok(Law {
        signals,
        periods,
        expiries,
        doc,
        id: l.id,
        name: l.name,
        context: truthy(&l.context),
        leff: after(&l.effective, date)?,
        have,
        arts,
        add,
    })
}

fn p_days_in(y: i64, m: i64) -> i64 {
    const D: [i64; 12] = [31, 0, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if m == 2 {
        let leap = y.rem_euclid(4) == 0 && (y.rem_euclid(100) != 0 || y.rem_euclid(400) == 0);
        return if leap { 29 } else { 28 };
    }
    if (1..=12).contains(&m) { D[(m - 1) as usize] } else { 0 }
}

fn p_succ((y, m, d): (i64, i64, i64)) -> (i64, i64, i64) {
    if d < p_days_in(y, m) {
        (y, m, d + 1)
    } else if m < 12 {
        (y, m + 1, 1)
    } else {
        (y + 1, 1, 1)
    }
}

fn p_pred((y, m, d): (i64, i64, i64)) -> (i64, i64, i64) {
    if 1 < d {
        (y, m, d - 1)
    } else if 1 < m {
        (y, m - 1, p_days_in(y, m - 1))
    } else {
        (y - 1, 12, 31)
    }
}

fn p_add_days(n: i64, mut x: (i64, i64, i64)) -> (i64, i64, i64) {
    for _ in 0..n {
        x = p_succ(x);
    }
    x
}

fn p_month_end((y, m, d): (i64, i64, i64), k: i64) -> (i64, i64, i64) {
    let t = m - 1 + k;
    let cy = y + t.div_euclid(12);
    let cm = t.rem_euclid(12) + 1;
    let dm = p_days_in(cy, cm);
    if d <= dm { p_pred((cy, cm, d)) } else { (cy, cm, dm) }
}

fn p_expiry(s: (i64, i64, i64), n: i64, unit: &str) -> (i64, i64, i64) {
    if unit == "days" {
        p_add_days((n - 1).max(0), s)
    } else {
        p_month_end(s, if unit == "months" { n } else { 12 * n })
    }
}

fn p_elapsed_day(p: (i64, i64, i64), n: i64, unit: &str) -> (i64, i64, i64) {
    p_succ(p_expiry(p_succ(p), n, unit))
}

fn p_last_day(p: (i64, i64, i64), n: i64, unit: &str, zero_hour: bool) -> (i64, i64, i64) {
    p_expiry(if zero_hour { p } else { p_succ(p) }, n, unit)
}

fn d8_tuple(date: &str) -> Option<(i64, i64, i64)> {
    let d = digits_only(date);
    if d.len() == 8 {
        Some((d[0..4].parse().ok()?, d[4..6].parse().ok()?, d[6..8].parse().ok()?))
    } else {
        None
    }
}

fn ymd_from_val(v: &Value) -> R<(i64, i64, i64)> {
    let a = v.as_array().ok_or("eff_clause date is not array")?;
    if a.len() != 3 {
        return Err("eff_clause date len != 3".into());
    }
    Ok((
        a[0].as_i64().ok_or("y")?,
        a[1].as_i64().ok_or("m")?,
        a[2].as_i64().ok_or("d")?,
    ))
}

fn ymd_val((y, m, d): (i64, i64, i64)) -> Value {
    serde_json::json!([y, m, d])
}

fn fmt_ymd((y, m, d): (i64, i64, i64)) -> String {
    format!("{y}.{m}.{d}.")
}

fn period_faults_for_law(law_id: &str, law_name: &str, c: &Value, date: &str) -> R<Vec<Obj>> {
    let mut out = Vec::new();
    let basis = d8_tuple(date);
    let prom = ymd_from_val(c.get("prom").ok_or("eff_clause.prom")?)?;
    let eff = ymd_from_val(c.get("eff").ok_or("eff_clause.eff")?)?;
    if let Some(form) = c.get("form").and_then(|v| v.as_str()) {
        let (exp, how) = if form == "elapsed" {
            let n = c.get("n").and_then(|v| v.as_i64()).ok_or("eff_clause.n")?;
            let unit = c.get("unit").and_then(|v| v.as_str()).ok_or("eff_clause.unit")?;
            (p_elapsed_day(prom, n, unit), "elapsed")
        } else if form == "date" {
            (ymd_from_val(c.get("date").ok_or("eff_clause.date")?)?, "date")
        } else {
            (prom, "prom")
        };
        if exp != eff {
            let txt = c.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let mut msg = format!(
                "부칙 '{}'에 따른 시행일은 {}{}인데 법령정보 시행일자는 {}이다",
                txt,
                fmt_ymd(exp),
                if how == "elapsed" { "(민법 제157조·제160조로 계산)" } else { "" },
                fmt_ymd(eff)
            );
            let mut fields = vec![
                ("grade", s("M")),
                ("law", s(law_id)),
                ("law_name", s(law_name)),
                ("art", Value::from(0)),
                ("para", Value::from(0)),
                ("item", Value::from(0)),
                ("kind", s("effectiveDate")),
                ("form", s(how)),
                ("prom", ymd_val(prom)),
                ("eff", ymd_val(eff)),
                ("expect", ymd_val(exp)),
                ("proviso", Value::from(c.get("proviso").and_then(|v| v.as_bool()).unwrap_or(false))),
                ("quote", s(txt)),
                ("msg", s("")),
                ("meta_is_prom", Value::from(eff == prom)),
            ];
            if how == "elapsed" {
                let n = c.get("n").and_then(|v| v.as_i64()).unwrap_or(0);
                let unit = c.get("unit").and_then(|v| v.as_str()).unwrap_or("days");
                let fdc = p_succ(p_expiry(prom, n, unit)) == eff;
                if fdc {
                    msg.push_str(". 초일을 산입해 세면 시행일자와 같다");
                }
                fields.push(("n", Value::from(n)));
                fields.push(("unit", s(unit)));
                fields.push(("first_day_counted", Value::from(fdc)));
            }
            for (k, v) in fields.iter_mut() {
                if *k == "msg" {
                    *v = s(&msg);
                }
            }
            out.push(obj(fields));
        }
    }
    if let (Some(v), Some(b)) = (c.get("valid").filter(|v| v.is_object()), basis) {
        let from = v.get("from").and_then(|x| x.as_str()).unwrap_or("");
        let n = v.get("n").and_then(|x| x.as_i64()).unwrap_or(0);
        let unit = v.get("unit").and_then(|x| x.as_str()).unwrap_or("days");
        let txt = v.get("text").and_then(|x| x.as_str()).unwrap_or("");
        let start = if from == "시행" { eff } else { prom };
        let e0 = p_last_day(start, n, unit, false);
        let e1 = p_last_day(start, n, unit, true);
        if e0 < b && e1 < b {
            out.push(obj(vec![
                ("grade", s("M")),
                ("law", s(law_id)),
                ("law_name", s(law_name)),
                ("art", Value::from(0)),
                ("para", Value::from(0)),
                ("item", Value::from(0)),
                ("kind", s("validityExpired")),
                ("start", ymd_val(start)),
                ("n", Value::from(n)),
                ("unit", s(unit)),
                ("basis", ymd_val(b)),
                ("ends", serde_json::json!([[e0.0, e0.1, e0.2], [e1.0, e1.1, e1.2]])),
                ("quote", s(txt)),
                ("msg", s(&format!(
                    "부칙 '{}'의 기간이 기준일 {} 전에 끝났다(초일 불산입 {}, 산입 {})",
                    txt, fmt_ymd(b), fmt_ymd(e0), fmt_ymd(e1)
                ))),
            ]));
        }
    }
    Ok(out)
}

fn expiry_faults_for_law(law_id: &str, law_name: &str, exp: &Value, date: &str) -> R<Vec<Obj>> {
    let mut out = Vec::new();
    let Some(basis) = d8_tuple(date) else { return Ok(out) };
    let Some(targets) = exp.get("targets").and_then(|v| v.as_array()) else { return Ok(out) };
    for t in targets {
        let Some(tobj) = t.as_object() else { continue };
        let expires = ymd_from_val(tobj.get("expires").ok_or("expiry.expires")?)?;
        if !(expires < basis) {
            continue;
        }
        let prom = ymd_from_val(tobj.get("prom").ok_or("expiry.prom")?)?;
        let art = Code::from_value(tobj.get("art").ok_or("expiry.art")?)?;
        let para = Code::from_value(tobj.get("para").ok_or("expiry.para")?)?;
        let item = Code::from_value(tobj.get("item").ok_or("expiry.item")?)?;
        let mut lab = artlabel(&art);
        if para.nz() {
            lab.push_str(&format!("제{}항", para));
        }
        if item.nz() {
            lab.push_str(&itemlabel(&item));
        }
        let mut m = obj(vec![
            ("grade", s("M")),
            ("kind", s("provisionExpired")),
            ("law", s(law_id)),
            ("law_name", s(law_name)),
        ]);
        for (k, v) in tobj {
            m.insert(k.clone(), v.clone());
        }
        m.insert("basis".into(), ymd_val(basis));
        m.insert("msg".into(), s(&format!(
            "부칙({})이 정한 {}의 효력 기한 {}이 기준일 {} 전에 지났고, 그 조항이 본문에 있다",
            fmt_ymd(prom), lab, fmt_ymd(expires), fmt_ymd(basis)
        )));
        out.push(m);
    }
    Ok(out)
}

// ------------------------------------------------------------ 검사

pub struct Checker {
    pub laws: Vec<Law>,
    /// `byid`: 법령 ID → 위치 (같은 ID 가 둘이면 나중 것, 파이썬 dict 와 같다)
    byid: HashMap<String, usize>,
    /// `byname`·`byname_chk`: norm(이름) → 위치 (나중 것)
    byname: HashMap<String, usize>,
    /// 정리한 기준일 (YYYYMMDD 또는 "")
    pub date: String,
}

/// 인용 하나의 대상 항·호·목
struct Want {
    para: Code,
    item: Code,
    mok: Code,
}

fn art_matches(a: &Art, w: &Want) -> bool {
    if a.deleted {
        return false;
    }
    if w.mok.nz() && !w.item.nz() {
        return false;
    }
    if w.para.nz() {
        let mut any = false;
        let mut all_del = true;
        for p in a.paras.iter().filter(|p| p.no == w.para) {
            any = true;
            all_del &= p.deleted;
        }
        if !any || all_del {
            return false;
        }
    }
    let pool = || a.paras.iter().filter(|p| !p.deleted && (!w.para.nz() || p.no == w.para));
    if w.item.nz() && !pool().any(|p| p.items.iter().any(|i| i.no == w.item)) {
        return false;
    }
    if w.mok.nz() && w.item.nz() && !pool().any(|p| p.items.iter().filter(|i| i.no == w.item).any(|i| i.subs.contains(&w.mok))) {
        return false;
    }
    true
}

fn get<'a>(o: &'a Obj, k: &str) -> R<&'a Value> {
    o.get(k).ok_or_else(|| format!("KeyError: {k}"))
}
fn get_str<'a>(o: &'a Obj, k: &str) -> R<&'a str> {
    get(o, k)?.as_str().ok_or_else(|| format!("{k} 가 문자열이 아니다"))
}
fn get_code(o: &Obj, k: &str) -> R<Code> {
    Code::from_value(get(o, k)?)
}
/// `f.get(k)` 를 번호로 (없거나 None 이면 None)
fn opt_code(o: &Obj, k: &str) -> R<Option<Code>> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => Code::from_value(v).map(Some),
    }
}

fn obj(pairs: Vec<(&str, Value)>) -> Obj {
    let mut m = Obj::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    m
}
fn s(x: &str) -> Value {
    Value::String(x.to_string())
}

/// 준용 그래프의 꼭짓점 (법, 조, 항). 법이 None 이면 None.
pub type Node = (Option<String>, Code, Code);

/// 인용 하나를 처리한 결과
pub struct RefOut {
    pub fault: Option<Obj>,
    pub ok: bool,
    /// `(r["src"], r["dst"], r["dst_art"])` (dst 가 참일 때)
    pub recv: Option<(String, String, Code)>,
    /// 준용 간선 `(src, src_art, src_para) → (dst, dst_art, dst_para)` (요청했을 때만)
    pub jun: Option<(Node, Node)>,
}

pub fn jun_nodes(r: &Obj) -> R<(Node, Node)> {
    let law = |k: &str| -> R<Option<String>> {
        Ok(match get(r, k)? {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            v => return Err(format!("{k} 가 문자열이 아니다: {v}")),
        })
    };
    Ok((
        (law("src")?, get_code(r, "src_art")?, get_code(r, "src_para")?),
        (law("dst")?, get_code(r, "dst_art")?, get_code(r, "dst_para")?),
    ))
}

impl Checker {
    pub fn new(laws: Vec<Law>, date: String) -> Checker {
        let mut byid = HashMap::new();
        let mut byname = HashMap::new();
        for (i, l) in laws.iter().enumerate() {
            byid.insert(l.id.clone(), i);
            byname.insert(norm(&l.name), i);
        }
        Checker { laws, byid, byname, date }
    }

    /// `idx[id]` (= byid 가 가리키는 법령의 조 표)
    fn idx(&self, id: &str) -> Option<&IndexMap<Code, Vec<Art>>> {
        self.byid.get(id).map(|&i| &self.laws[i].arts)
    }

    fn ref_resolves(&self, dst: &str, w: &Want, art: &Code) -> bool {
        self.idx(dst).and_then(|a| a.get(art)).is_some_and(|arts| arts.iter().any(|a| art_matches(a, w)))
    }

    /// `_art_after(law_id, code)`
    fn art_after(&self, law_id: &str, code: &Option<Code>) -> String {
        match code {
            Some(c) if c.nz() => self
                .idx(law_id)
                .and_then(|a| a.get(c))
                .map(|arts| arts.iter().map(|a| a.aeff.clone()).max().unwrap_or_default())
                .unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// 기준일 단계: A 결함의 출처·대상 판본이나 조의 시행일이 기준일보다 뒤면 M 으로 내린다 (#136).
    /// 파이썬은 앞의 결함을 모두 모은 뒤 한 번에 돌지만, 결함마다 따로 정해지므로 만들 때 바로 적용한다.
    fn date_adjust(&self, f: &mut Obj) -> R<()> {
        if self.date.is_empty() || f.get("grade").and_then(|g| g.as_str()) != Some("A") {
            return Ok(());
        }
        let mut why: Vec<String> = Vec::new();
        for (side, lk, ck) in [("src", "law", "art"), ("dst", "dst", "dst_art")] {
            let lid = match f.get(lk) {
                Some(v) if truthy(v) => match v.as_str() {
                    Some(s) => s.to_string(),
                    None => continue, // 문자열이 아닌 ID 는 byid 에 없다
                },
                _ => continue,
            };
            let Some(&li) = self.byid.get(&lid) else { continue };
            let code = opt_code(f, ck)?;
            let who = if side == "src" { "출처" } else { "대상" };
            let eff = &self.laws[li].leff;
            if !eff.is_empty() {
                f.insert(format!("{side}_effective"), s(eff));
                why.push(format!("{who} 판본 시행일 {eff}"));
            }
            let aeff = self.art_after(&lid, &code);
            if !aeff.is_empty() {
                f.insert(format!("{side}_art_effective"), s(&aeff));
                why.push(format!("{who} {} 시행일 {aeff}", artlabel(code.as_ref().unwrap())));
            }
        }
        if !why.is_empty() {
            f.insert("grade".into(), s("M"));
            let msg = f.get("msg").and_then(|m| m.as_str()).unwrap_or("").to_string();
            f.insert(
                "msg".into(),
                s(&format!(
                    "{msg} ({}이 기준일 {}보다 뒤: 기준일에 시행 중인 문안이 스냅샷에 없다)",
                    why.join(", "),
                    self.date
                )),
            );
        }
        Ok(())
    }

    /// 없는 별표·별지 인용 (`annex_refs` 한 줄)
    pub fn annex_fault(&self, x: &Obj) -> R<Option<Obj>> {
        let law = get_str(x, "law")?;
        let kind = get_code(x, "kind")?;
        let annex = get_code(x, "annex")?;
        let li = *self.byid.get(law).ok_or_else(|| format!("KeyError: {law}"))?;
        if self.laws[li].have.contains(&(kind.clone(), annex.clone())) {
            return Ok(None);
        }
        let k1 = kind == Code::S(1);
        let (hi, lo) = annex.divmod1000();
        let nm = format!(
            "{}{hi}{}{}",
            if k1 { "별표 " } else { "별지 제" },
            if lo != 0 { format!("의{lo}") } else { String::new() },
            if k1 { "" } else { "호서식" }
        );
        let mut f = obj(vec![
            ("grade", s("A")),
            ("kind", s("danglingAnnex")),
            ("law", get(x, "law")?.clone()),
            ("law_name", get(x, "law_name")?.clone()),
            ("art", get(x, "art")?.clone()),
            ("para", get(x, "para")?.clone()),
            ("item", get(x, "item")?.clone()),
            ("dst", get(x, "law")?.clone()),
            ("dst_art", Value::from(0)),
            ("annex_kind", get(x, "kind")?.clone()),
            ("annex_code", get(x, "annex")?.clone()),
            ("quote", get(x, "quote")?.clone()),
            ("msg", s(&format!("이 법령의 별표 목록에 없는 인용: {nm}"))),
        ]);
        self.date_adjust(&mut f)?;
        Ok(Some(f))
    }

    /// 중복 조문번호
    pub fn duplicate_faults(&self) -> R<Vec<Obj>> {
        let mut out = Vec::new();
        for l in &self.laws {
            if l.context || l.doc.as_deref() == Some("licbyl") {
                continue;
            }
            for (code, arr) in self.idx(&l.id).unwrap() {
                if arr.len() > 1 && code.nz() {
                    let mut f = obj(vec![
                        ("grade", s("A")),
                        ("kind", s("duplicateArticle")),
                        ("law", s(&l.id)),
                        ("law_name", s(&l.name)),
                        ("art", code.to_value()),
                        ("msg", s(&format!("{}가 {}번 나온다", artlabel(code), arr.len()))),
                    ]);
                    self.date_adjust(&mut f)?;
                    out.push(f);
                }
            }
        }
        Ok(out)
    }

    /// 인용 하나: r 을 파이썬처럼 고치고(status 등) 결함을 낸다.
    pub fn check_ref(&self, r: &mut Obj, want_jun: bool) -> R<RefOut> {
        let mut out = RefOut { fault: None, ok: false, recv: None, jun: None };
        let finish = |r: &mut Obj, mut out: RefOut| -> R<RefOut> {
            if let Some(Value::String(d)) = r.get("dst") {
                if !d.is_empty() {
                    out.recv = Some((py_str(get(r, "src")?), d.clone(), get_code(r, "dst_art")?));
                }
            }
            if want_jun {
                out.jun = Some(jun_nodes(r)?);
            }
            Ok(out)
        };
        let dst0 = match get(r, "dst")? {
            Value::Null => {
                r.insert("status".into(), s("external"));
                return finish(r, out);
            }
            Value::String(d) => d.clone(),
            v => return Err(format!("dst 가 문자열이 아니다: {v}")),
        };
        let w = Want {
            para: get_code(r, "dst_para")?,
            item: get_code(r, "dst_item")?,
            mok: opt_code(r, "dst_mok")?.unwrap_or(Code::ZERO),
        };
        let dst_art = get_code(r, "dst_art")?;
        let mut dst = dst0;
        if r.get("alts").is_some_and(truthy) && !self.ref_resolves(&dst, &w, &dst_art) {
            let alts = match r.get("alts") {
                Some(Value::Array(a)) => a.clone(),
                Some(v) => return Err(format!("alts 가 목록이 아니다: {v}")),
                None => vec![],
            };
            for nm in alts {
                let Some(nm) = nm.as_str() else { continue };
                if let Some(&ai) = self.byname.get(nm) {
                    let aid = self.laws[ai].id.clone();
                    if self.ref_resolves(&aid, &w, &dst_art) {
                        r.insert("dst".into(), s(&aid));
                        r.insert("dst_name".into(), s(nm));
                        r.insert("status_note".into(), s("ok_ambig"));
                        dst = aid;
                        break;
                    }
                }
            }
        }
        let di = *self.byid.get(&dst).ok_or_else(|| format!("KeyError: {dst}"))?;
        let dname = self.laws[di].name.clone();
        let arts = self.laws[di].arts.get(&dst_art);
        let base: Vec<(&str, Value)> = vec![
            ("law", get(r, "src")?.clone()),
            ("law_name", get(r, "src_name")?.clone()),
            ("art", get(r, "src_art")?.clone()),
            ("para", get(r, "src_para")?.clone()),
            ("item", get(r, "src_item")?.clone()),
            ("dst", s(&dst)),
            ("dst_name", s(&dname)),
            ("dst_art", get(r, "dst_art")?.clone()),
            ("dst_para", get(r, "dst_para")?.clone()),
            ("dst_item", get(r, "dst_item")?.clone()),
            ("quote", get(r, "quote")?.clone()),
        ];
        let fault = |grade: &str, kind: &str, extra: Vec<(&str, Value)>, msg: String| -> Obj {
            let mut v = vec![("grade", s(grade)), ("kind", s(kind))];
            v.extend(base.iter().cloned());
            v.extend(extra);
            v.push(("msg", s(&msg)));
            obj(v)
        };
        let al = artlabel(&dst_art);
        let f = match arts {
            None => Some(fault("A", "danglingArticle", vec![], format!("「{dname}」 {al}는 없다"))),
            Some(arts) if arts.is_empty() => Some(fault("A", "danglingArticle", vec![], format!("「{dname}」 {al}는 없다"))),
            Some(arts) if arts.iter().all(|a| a.deleted) => {
                Some(fault("A", "deletedArticle", vec![], format!("「{dname}」 {al}는 삭제되었다")))
            }
            Some(arts) if arts.iter().any(|a| art_matches(a, &w)) => None,
            Some(arts) => {
                let (para, item, mok) = (&w.para, &w.item, &w.mok);
                let live: Vec<&Art> = arts.iter().filter(|a| !a.deleted).collect();
                let ps: Vec<&Para> = live
                    .iter()
                    .flat_map(|a| a.paras.iter())
                    .filter(|p| !para.nz() || p.no == *para)
                    .collect();
                let ps_live: Vec<&Para> = ps.iter().copied().filter(|p| !p.deleted).collect();
                let at_para = if para.nz() { format!(" 제{para}항") } else { String::new() };
                if para.nz() && ps.is_empty() {
                    let mx = arts.iter().map(|a| a.paras.len()).max().unwrap();
                    Some(fault("A", "danglingPara", vec![], format!("{al}에는 제{para}항이 없다 (항 {mx}개)")))
                } else if para.nz() && ps.iter().all(|p| p.deleted) {
                    Some(fault("A", "deletedPara", vec![], format!("{al} 제{para}항은 삭제되었다")))
                } else if item.nz() && !ps_live.iter().any(|p| p.items.iter().any(|i| i.no == *item)) {
                    Some(fault("A", "danglingItem", vec![], format!("{al}{at_para}에는 {}가 없다", itemlabel(item))))
                } else if mok.nz()
                    && (!item.nz()
                        || !ps_live
                            .iter()
                            .any(|p| p.items.iter().filter(|i| i.no == *item).any(|i| i.subs.contains(mok))))
                {
                    let mv = mok.small().unwrap_or(i64::MAX);
                    let g = if (1..=14).contains(&mv) {
                        GANADA[(mv - 1) as usize]
                    } else if (-13..=0).contains(&mv) {
                        GANADA[(14 + mv - 1) as usize] // 파이썬 음수 첨자
                    } else {
                        return Err(format!("IndexError: GANADA[{mok} - 1]"));
                    };
                    let mid = if item.nz() { format!(" {}에는 ", itemlabel(item)) } else { "에는 호 없이 ".to_string() };
                    Some(fault(
                        "A",
                        "danglingMok",
                        vec![("dst_mok", mok.to_value())],
                        format!("{al}{at_para}{mid}{g}목이 없다"),
                    ))
                } else {
                    Some(fault(
                        "M",
                        "copySplit",
                        vec![],
                        format!("{al}의 같은 번호 사본이 여럿이고 항·호·목 조건을 한 사본이 모두 만족하지 않는다"),
                    ))
                }
            }
        };
        match f {
            None => {
                r.insert("status".into(), s("ok"));
                out.ok = true;
            }
            Some(mut f) => {
                r.insert("status".into(), s("fault"));
                self.date_adjust(&mut f)?;
                out.fault = Some(f);
            }
        }
        finish(r, out)
    }

    /// 위임 미이행 후보 (deleg 한 줄)
    pub fn deleg_fault(&self, d: &Obj, received: impl Fn(&str, &str, &Code) -> bool) -> R<Option<Obj>> {
        if get(d, "to")?.as_str() != Some("대통령령") {
            return Ok(None);
        }
        let key = norm(get_str(d, "law_name")?) + "시행령";
        let Some(&di) = self.byname.get(&key) else { return Ok(None) };
        let dec = &self.laws[di];
        if dec.context {
            return Ok(None);
        }
        let art = get_code(d, "art")?;
        if received(&dec.id, &py_str(get(d, "law")?), &art) {
            return Ok(None);
        }
        let al = artlabel(&art);
        Ok(Some(obj(vec![
            ("grade", s("M")),
            ("kind", s("delegationUnreceived")),
            ("law", get(d, "law")?.clone()),
            ("law_name", get(d, "law_name")?.clone()),
            ("art", get(d, "art")?.clone()),
            ("para", get(d, "para")?.clone()),
            ("quote", get(d, "quote")?.clone()),
            ("msg", s(&format!("{al}의 대통령령 위임을 「{}」이 '법 {al}'로 인용하지 않는다", dec.name))),
        ])))
    }

    /// 부칙: 없는 조의 개정규정(A), 같은 조에 시행일 둘 이상(M)
    pub fn addendum_faults(&self) -> Vec<Obj> {
        let mut out = Vec::new();
        for l in &self.laws {
            let Some(ad) = &l.add else { continue };
            let idx = self.idx(&l.id).unwrap();
            for (code, qi) in &ad.refs {
                if !idx.contains_key(code) {
                    out.push(obj(vec![
                        ("grade", s("A")),
                        ("kind", s("addendumDangling")),
                        ("law", s(&l.id)),
                        ("law_name", s(&l.name)),
                        ("art", Value::from(0)),
                        ("dst", s(&l.id)),
                        ("dst_art", code.to_value()),
                        ("quote", s(&ad.quotes[*qi as usize])),
                        (
                            "msg",
                            s(&format!(
                                "최근 부칙({})이 가리키는 {}의 개정규정이 본문에 없다",
                                ad.date_str,
                                artlabel(code)
                            )),
                        ),
                    ]));
                }
            }
            for ((code, pn), ds) in &ad.dates {
                if ds.len() > 1 {
                    let pl = if pn.is_empty() { String::new() } else { format!("제{pn}항") };
                    out.push(obj(vec![
                        ("grade", s("M")),
                        ("kind", s("addendumDateClash")),
                        ("law", s(&l.id)),
                        ("law_name", s(&l.name)),
                        ("art", code.to_value()),
                        (
                            "msg",
                            s(&format!(
                                "최근 부칙이 {}{pl}의 개정규정에 시행일을 둘 이상 준다: {}",
                                artlabel(code),
                                py_repr_list(ds.iter())
                            )),
                        ),
                    ]));
                }
            }
        }
        out
    }

    fn name_or(&self, law: &Option<String>, default: &str) -> String {
        law.as_ref()
            .and_then(|id| self.byid.get(id))
            .map(|&i| self.laws[i].name.clone())
            .unwrap_or_else(|| default.to_string())
    }

    /// 준용 순환. 간선은 준용 목록 차례대로 준다.
    ///
    /// 파이썬은 간선 집합을 `set` 으로 들고 있어, 순환을 내는 차례와 순환 안의 꼭짓점 차례가
    /// 문자열 해시(PYTHONHASHSEED)에 따라 실행마다 바뀐다. 여기서는 집합을 넣은 차례로 돈다(결정적).
    /// 어떤 꼭짓점 모임이 순환인지는 차례와 상관없이 같다.
    pub fn junyong_faults(&self, edges: &[(Node, Node)]) -> Vec<Obj> {
        let mut g: IndexMap<Node, IndexSet<Node>> = IndexMap::new();
        let mut paras_of: IndexMap<(Option<String>, Code), IndexSet<Code>> = IndexMap::new();
        for (a, b) in edges {
            if a == b {
                continue;
            }
            g.entry(a.clone()).or_default().insert(b.clone());
            paras_of.entry((a.0.clone(), a.1.clone())).or_default().insert(a.2.clone());
        }
        for ((lid, art), ps) in &paras_of {
            for p in ps {
                let zero: Node = (lid.clone(), art.clone(), Code::ZERO);
                let me: Node = (lid.clone(), art.clone(), p.clone());
                if p.nz() && !g.entry(me.clone()).or_default().contains(&zero) {
                    g.entry(zero).or_default().insert(me);
                }
            }
        }
        let mut out = Vec::new();
        let mut scc_list = sccs(&g);
        scc_list.sort_by(|a, b| a.iter().min().cmp(&b.iter().min()));
        for scc in scc_list {
            if scc.len() > 1 || g.get(&scc[0]).is_some_and(|vs| vs.contains(&scc[0])) {
                // 대표 노드를 최소 튜플로 고르고, SCC 안의 실제 준용 간선(정렬된 인접 노드)을 따라 결정적 순서로 출력 (#206)
                let rep = scc.iter().min().unwrap().clone();
                let scc_set: HashSet<&Node> = scc.iter().collect();
                let mut order: Vec<Node> = Vec::with_capacity(scc.len());
                let mut seen: HashSet<Node> = HashSet::new();
                seen.insert(rep.clone());
                let mut stack: Vec<Node> = vec![rep.clone()];
                while let Some(u) = stack.pop() {
                    order.push(u.clone());
                    if let Some(vs) = g.get(&u) {
                        let mut nbrs: Vec<&Node> = vs.iter().filter(|x| scc_set.contains(*x) && !seen.contains(*x)).collect();
                        nbrs.sort();
                        for v in nbrs.into_iter().rev() {
                            seen.insert(v.clone());
                            stack.push(v.clone());
                        }
                    }
                }
                let parts: Vec<String> = order
                    .iter()
                    .map(|x| {
                        let pl = artlabel(&x.1) + &(if x.2.nz() { format!("제{}항", x.2) } else { String::new() });
                        format!("{} {pl}", self.name_or(&x.0, "?"))
                    })
                    .collect();
                out.push(obj(vec![
                    ("grade", s("M")),
                    ("kind", s("junyongCycle")),
                    ("law", rep.0.as_ref().map_or(Value::Null, |x| s(x))),
                    ("art", rep.1.to_value()),
                    ("law_name", s(&self.name_or(&rep.0, ""))),
                    ("msg", s(&format!("준용 순환: {}", parts.join(" → ")))),
                ]));
            }
        }
        out
    }
}

/// `analysis.sccs(g)`: 반복형 Tarjan. 역위상 순서(싱크 쪽 먼저).
pub fn sccs<N: Clone + Eq + std::hash::Hash>(g: &IndexMap<N, IndexSet<N>>) -> Vec<Vec<N>> {
    let mut ids: IndexSet<N> = IndexSet::new();
    for (k, _) in g {
        ids.insert(k.clone());
    }
    for (_, vs) in g {
        for w in vs {
            ids.insert(w.clone());
        }
    }
    let n = ids.len();
    let adj: Vec<Vec<usize>> = (0..n)
        .map(|i| g.get(&ids[i]).map_or(vec![], |vs| vs.iter().map(|w| ids.get_index_of(w).unwrap()).collect()))
        .collect();
    const UNSET: usize = usize::MAX;
    let (mut index, mut low, mut on) = (vec![UNSET; n], vec![0usize; n], vec![false; n]);
    let (mut st, mut out, mut cnt): (Vec<usize>, Vec<Vec<N>>, usize) = (vec![], vec![], 0);
    for root in 0..n {
        if index[root] != UNSET {
            continue;
        }
        let mut work: Vec<(usize, usize)> = vec![(root, 0)];
        index[root] = cnt;
        low[root] = cnt;
        cnt += 1;
        st.push(root);
        on[root] = true;
        while let Some(&mut (v, ref mut pos)) = work.last_mut() {
            let mut pushed = None;
            while *pos < adj[v].len() {
                let w = adj[v][*pos];
                *pos += 1;
                if index[w] == UNSET {
                    index[w] = cnt;
                    low[w] = cnt;
                    cnt += 1;
                    st.push(w);
                    on[w] = true;
                    pushed = Some(w);
                    break;
                }
                if on[w] {
                    low[v] = low[v].min(index[w]);
                }
            }
            if let Some(w) = pushed {
                work.push((w, 0));
                continue;
            }
            work.pop();
            if let Some(&(u, _)) = work.last() {
                low[u] = low[u].min(low[v]);
            }
            if low[v] == index[v] {
                let mut comp = vec![];
                loop {
                    let w = st.pop().unwrap();
                    on[w] = false;
                    comp.push(ids[w].clone());
                    if w == v {
                        break;
                    }
                }
                out.push(comp);
            }
        }
    }
    out
}

// ------------------------------------------------------------ 헌재결정례 대조

/// `ymd(s)`: 'YYYYMMDD' 또는 'YYYY. M. D.' → 'YYYYMMDD', 아니면 ''.
pub fn ymd(s: &str) -> String {
    // (?<!\d)(\d{8})(?!\d): 10진 글자 연속이 정확히 8자인 첫 자리
    let cs: Vec<(usize, char)> = s.char_indices().collect();
    let mut i = 0;
    while i < cs.len() {
        if is_decimal(cs[i].1) {
            let mut j = i;
            while j < cs.len() && is_decimal(cs[j].1) {
                j += 1;
            }
            if j - i == 8 {
                let end = if j < cs.len() { cs[j].0 } else { s.len() };
                return s[cs[i].0..end].to_string();
            }
            i = j;
        } else {
            i += 1;
        }
    }
    match ymd_rx().captures(s) {
        Some(d) => format!("{}{:02}{:02}", &d[1], small_int(&d[2]), small_int(&d[3])),
        None => String::new(),
    }
}

/// `sorted(glob.glob(os.path.join(d, "**", "*.xml"), recursive=True))` — 숨은 파일·폴더(점으로 시작)는 glob 처럼 건너뛴다.
pub fn glob_xml(d: &str) -> Vec<String> {
    fn walk(dir: &std::path::Path, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            }
            if name.ends_with(".xml") {
                out.push(p.to_string_lossy().into_owned());
            }
        }
    }
    let mut out = vec![];
    // os.path.join(d, "**", "*.xml"): d 가 '/' 로 끝나지 않으면 '/' 를 붙인다
    let base = if d.ends_with('/') || d.is_empty() { d.to_string() } else { format!("{d}/") };
    let root = if base.is_empty() { "." } else { base.as_str() };
    let mut raw = vec![];
    walk(std::path::Path::new(root), &mut raw);
    for p in raw {
        // walk 는 root 를 앞에 붙여 준다. root 가 "." 이면 glob 은 "./" 없이 돌려준다.
        let p = if base.is_empty() { p.trim_start_matches("./").to_string() } else { p };
        out.push(p);
    }
    out.sort();
    out
}

fn basename(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// 결정례 파일 하나: (읽었는가, 결함들)
pub fn detc_file(ck: &Checker, f: &str, snapshot: &str) -> R<(bool, Vec<Obj>)> {
    const WANT: &[&str] = &["주문", "결정요지", "판시사항", "전문", "심판대상조문", "사건번호", "종국일자", "선고일자"];
    let Ok(raw) = std::fs::read(f) else { return Ok((false, vec![])) };
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
    let Ok(text) = std::str::from_utf8(raw) else { return Ok((false, vec![])) };
    let opt = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    let Ok(doc) = roxmltree::Document::parse_with_options(text, opt) else { return Ok((false, vec![])) };
    let mut fields: HashMap<&str, String> = HashMap::new();
    for el in doc.root_element().descendants().filter(|n| n.is_element()) {
        let tn = el.tag_name();
        if tn.namespace().is_some() {
            continue; // lxml 태그는 "{ns}이름" 이라 아래 이름 어디와도 같지 않다
        }
        let Some(k) = WANT.iter().find(|w| **w == tn.name()) else { continue };
        if let Some(t) = el.text() {
            let t = strip(t);
            if !t.is_empty() {
                let e = fields.entry(k).or_default();
                e.push_str(t);
                e.push('\n');
            }
        }
    }
    let fget = |k: &str| fields.get(k).map(|s| s.as_str()).unwrap_or("");
    let mut ruling_text: String = [fget("주문"), fget("결정요지"), fget("판시사항")]
        .into_iter()
        .find(|x| !x.is_empty())
        .unwrap_or("")
        .to_string();
    if ruling_text.is_empty() {
        ruling_text = detc_jumun().captures(fget("전문")).map(|c| c[1].to_string()).unwrap_or_default();
    }
    let ruling = if ruling_wi().is_match(&ruling_text) {
        "위헌"
    } else if ruling_bul().is_match(&ruling_text) {
        "헌법불합치"
    } else {
        return Ok((true, vec![]));
    };
    let target = if fget("심판대상조문").is_empty() { ruling_text.as_str() } else { fget("심판대상조문") };
    let case = strip(if fget("사건번호").is_empty() { basename(f) } else { fget("사건번호") }).to_string();
    let decided = ymd(if fget("종국일자").is_empty() { fget("선고일자") } else { fget("종국일자") });
    let deadline = detc_deadline()
        .captures(&ruling_text)
        .map(|d| format!("{}{:02}{:02}", &d[1], small_int(&d[2]), small_int(&d[3])))
        .unwrap_or_default();
    let mut out = vec![];
    let mut last_law: Option<String> = None;
    for m in cite().captures_iter(target) {
        let m = m.map_err(|e| format!("CITE: {e}"))?;
        if let Some(l) = m.name("law") {
            if !l.as_str().is_empty() {
                last_law = Some(norm(l.as_str()));
            }
        }
        let Some(ll) = last_law.as_ref().filter(|x| !x.is_empty()) else { continue };
        let Some(&li) = ck.byname.get(ll) else { continue };
        let l = &ck.laws[li];
        let code = artnum(m.name("a").unwrap().as_str(), m.name("ab").map_or("", |x| x.as_str()))?;
        let Some(arts) = ck.idx(&l.id).unwrap().get(&code) else { continue };
        if arts.is_empty() || arts.iter().all(|a| a.deleted) {
            continue;
        }
        let amended = arts.iter().filter(|a| !a.deleted).map(|a| a.amend.clone()).max().unwrap_or_default();
        let after = clen(&decided) == 8 && !amended.is_empty() && amended > decided;
        let al = artlabel(&code);
        let mut msg = if ruling == "위헌" {
            let note = if after {
                format!("종국 {decided} 뒤 개정 표지 {amended}")
            } else if !decided.is_empty() {
                format!("종국 {decided} 뒤 개정 표지 없음")
            } else {
                "종국일자 없음, 결정 뒤 개정 여부 모름".to_string()
            };
            format!("헌재 {case} 위헌결정 대상 {al}가 현행 원문에 아직 있다 ({note})")
        } else if !deadline.is_empty() && deadline.as_str() < snapshot {
            format!("헌재 {case} 헌법불합치, 개선입법 시한 {deadline} 경과, {al}가 현행 원문에 있다")
        } else {
            continue;
        };
        if after && ruling != "위헌" {
            msg += &format!(" (종국 {decided} 뒤 개정 표지 {amended})");
        }
        out.push(obj(vec![
            ("grade", s("M")),
            ("kind", s(if after { "unconstitutionalAmendedAfter" } else { "unconstitutionalInForce" })),
            ("law", s(&l.id)),
            ("law_name", s(&l.name)),
            ("art", code.to_value()),
            ("case", s(&case)),
            ("ruling", s(ruling)),
            ("deadline", s(&deadline)),
            ("decided", s(&decided)),
            ("amended", s(&amended)),
            ("msg", s(&msg)),
        ]));
    }
    Ok((true, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_sent() {
        assert_eq!(add_sent_split("가다. 나다.시행하고,라"), vec!["가다", "나다", "", "라"]);
        assert_eq!(add_sent_split("a.b"), vec!["a.b"]);
    }
    #[test]
    fn ymd_cases() {
        assert_eq!(ymd("20050331\n"), "20050331");
        assert_eq!(ymd("2005. 3. 31."), "20050331");
        assert_eq!(ymd("120050331"), "");
    }
    #[test]
    fn cite_compiles() {
        let c = cite().captures("「민법」 제3조의2제1항").unwrap().unwrap();
        assert_eq!(c.name("law").unwrap().as_str(), "민법");
        assert_eq!(c.name("ab").unwrap().as_str(), "2");
    }
}
