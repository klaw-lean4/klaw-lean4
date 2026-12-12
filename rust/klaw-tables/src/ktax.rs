//! ksem/ktax.py 포팅: 본문 상자 그림 표에서 누진 구간표를 읽고 이웃 행의 이어짐·경계값을 확인한다.

use crate::frac::{commas, f64_commas_2f, fraction_str, int, q_f64, q_int, q_str, ValueError, Q};
use crate::json::J;
use crate::law::{units, Law};
use crate::lean::{artlabel, lean_doc, lean_ident, prune_stale_lean, write_if_changed};
use crate::py::{is_decimal, is_space, is_word, strip};
use crate::re::{rx, sub, Lb};
use num_bigint::BigInt;
use num_traits::{One, Signed, Zero};
use regex::{Captures, Regex};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

pub const NUMK: &str = r"\d[\d,.]*\s?(?:[조억천백십만]\s?(?:\d[\d,.]*\s?)?)*";

fn deny_num(c: char) -> bool {
    is_decimal(c) || c == ',' || c == '.'
}
fn deny_num_won(c: char) -> bool {
    deny_num(c) || c == '원'
}
fn hangul(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

pub struct Rx {
    pub money: Lb,
    pub bound: Lb,
    pub rate: Lb,
    pub thresh: Lb,
    pub base: Regex,
    pub ws: Regex,
    pub ws1: Regex,
    pub n1: Regex,
    pub n2: Regex,
    pub n3: Regex,
    pub n4: Lb,
    pub split_num: Regex,
    pub op2: Regex,
    pub numk_full: Regex,
    pub range_rest: Regex,
    pub join_fix: Lb,
    pub lead_strip: Regex,
    pub lead_head: Regex,
}

pub fn rxs() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| Rx {
        money: Lb::new(&format!("({NUMK})원")).not_after(deny_num),
        bound: Lb::new(&format!(r"({NUMK})원\s*(이하|초과|이상|미만)")).not_after(deny_num),
        rate: Lb::new(r"(\d[\d,]*\s*[천만]?)\s*분\s*의\s*(\d+(?:\.\d+)?)|(\d+(?:\.\d+)?)\s*(?:퍼센트|%|％)").not_after(deny_num),
        thresh: Lb::new(&format!(r"({NUMK})원\s*(?:을|를)?\s*초과\s*(?:하는\s*)?금액\s*의")).not_after(deny_num),
        base: rx(&format!(r"^\s*\(?\s*({NUMK})원\s*\+")),
        ws: rx(r"\s+"),
        ws1: rx(r"\s"),
        n1: rx(&format!(r"({NUMK})원\s*(?:을|를)?\s*초과하는\s*[가-힣]*금액\s*x\s*")),
        n2: rx(&format!(r"[(\[]\s*[가-힣]+\s*-\s*({NUMK})원\s*[)\]]\s*x\s*")),
        n3: rx(&format!(r"({NUMK})원\s*초과(?:액|분)\s*\)?\s*(?:x|의)\s*")),
        // (?<![\d,.원])([가-힣]*금액|과세표준)\s*x\s*(?=\d): 시작마다 일치 끝이 하나로 정해진다
        n4: Lb::new(r"([가-힣]*금액|과세표준)\s*x\s*").not_after(deny_num_won).followed(is_decimal),
        split_num: rx(r"\d\s+\d"),
        op2: rx(r"중\s*(?:큰|적은)"),
        numk_full: rx(&format!(r"\A(?:{NUMK})원\z")),
        range_rest: rx(r"\A[\s\-~∼～]*\z"),
        // 원\s*(이|초|미)\s+(하|과|상|만)(?![가-힣]): 시작마다 일치 끝이 하나로 정해진다
        join_fix: Lb::new(r"원\s*(이|초|미)\s+(하|과|상|만)").not_followed(hangul),
        lead_strip: rx(r"(?s)<[^>]*>|┌.*"),
        lead_head: rx(r"^\s*(?:[①-㊿]|\d+\.|[가-하]\.)\s*"),
    })
}

fn small(t: &str) -> Result<Q, ValueError> {
    let mut v = Q::zero();
    let mut num = String::new();
    for ch in t.chars() {
        if is_decimal(ch) || ch == '.' {
            num.push(ch);
        } else if let Some(m) = match ch {
            '천' => Some(1000),
            '백' => Some(100),
            '십' => Some(10),
            _ => None,
        } {
            let f = if num.is_empty() { Q::one() } else { fraction_str(&num)? };
            v += f * q_int(int(m));
            num.clear();
        } else {
            return Err(ValueError(format!("_small({t:?})")));
        }
    }
    if !num.is_empty() {
        v += fraction_str(&num)?;
    }
    Ok(v)
}

/// 한국어 금액 → 원(정수).
pub fn krw(s: &str) -> Result<BigInt, ValueError> {
    let mut s: String = s.chars().filter(|&c| !(is_space(c) || c == ',')).collect();
    let mut total = Q::zero();
    for (unit, mul) in [("조", 12u32), ("억", 8), ("만", 4)] {
        if let Some(i) = s.find(unit) {
            let head = s[..i].to_string();
            s = s[i + unit.len()..].to_string();
            let h = if head.is_empty() { Q::one() } else { small(&head)? };
            total += h * q_int(num_traits::pow(BigInt::from(10), mul as usize));
        }
    }
    if !s.is_empty() {
        total += small(&s)?;
    }
    if !total.denom().is_one() {
        return Err(ValueError(format!("krw({s:?})")));
    }
    Ok(total.numer().clone())
}

/// RATE 일치 → (분자, 분모). 분모가 0 이면 None.
pub fn rate(c: &Captures) -> Result<Option<(BigInt, BigInt)>, ValueError> {
    let r = if let Some(g3) = c.get(3) {
        fraction_str(g3.as_str())? / q_int(int(100))
    } else {
        let d = krw(c.get(1).unwrap().as_str())?;
        if d.is_zero() {
            return Ok(None);
        }
        fraction_str(c.get(2).unwrap().as_str())? / q_int(d)
    };
    Ok(Some((r.numer().clone(), r.denom().clone())))
}

#[derive(Clone, Debug)]
pub struct Range {
    pub lo: BigInt,
    pub lo_kind: String,
    pub hi: Option<BigInt>,
    pub hi_kind: String,
}

pub fn parse_range(cell: &str) -> Result<Option<Range>, ValueError> {
    let r = rxs();
    let bs = r.bound.finditer(cell);
    if bs.is_empty() || bs.len() > 2 {
        return Ok(None);
    }
    let mut out = Range { lo: BigInt::zero(), lo_kind: String::new(), hi: None, hi_kind: String::new() };
    for c in &bs {
        let v = krw(c.get(1).unwrap().as_str())?;
        let kind = c.get(2).unwrap().as_str();
        if kind == "초과" || kind == "이상" {
            if !out.lo_kind.is_empty() {
                return Ok(None);
            }
            out.lo = v;
            out.lo_kind = kind.to_string();
        } else {
            if !out.hi_kind.is_empty() {
                return Ok(None);
            }
            out.hi = Some(v);
            out.hi_kind = kind.to_string();
        }
    }
    let rest = r.bound.sub(cell, |_| String::new());
    let rest = strip(&rest);
    if !rest.is_empty() && !r.range_rest.is_match(rest) {
        return Ok(None);
    }
    Ok(Some(out))
}

pub fn norm_formula(cell: &str) -> String {
    let r = rxs();
    let t = cell.replace('＋', "+").replace('－', "-").replace('×', "x").replace('Ｘ', "x");
    let t = sub(&r.ws, &t, |_| " ".into());
    let t = strip(&t).to_string();
    let rep = |c: &Captures| format!("{}원을 초과하는 금액의 ", &c[1]);
    let t = sub(&r.n1, &t, rep);
    let t = sub(&r.n2, &t, rep);
    let t = sub(&r.n3, &t, rep);
    r.n4.sub(&t, |c| format!("{}의 ", &c[1]))
}

/// `\b(?:x|÷|/)\b` 가 어디서든 맞는가 (파이썬 단어 글자 기준)
fn has_operator(t: &str) -> bool {
    let cs: Vec<char> = t.chars().collect();
    for (i, &c) in cs.iter().enumerate() {
        if c == 'x' || c == '÷' || c == '/' {
            let w = is_word(c);
            let before = i > 0 && is_word(cs[i - 1]);
            let after = i + 1 < cs.len() && is_word(cs[i + 1]);
            if before != w && w != after {
                return true;
            }
        }
    }
    false
}

pub type Formula = (BigInt, BigInt, BigInt, BigInt);

pub fn parse_formula(cell: &str, header: &str, lo: &BigInt) -> Result<Result<Formula, &'static str>, ValueError> {
    let r = rxs();
    let t = norm_formula(cell);
    let t = t.as_str();
    if r.split_num.is_match(t) {
        return Ok(Err("splitNumber"));
    }
    let rates = r.rate.finditer(t);
    if rates.len() > 1 {
        return Ok(Err("rate>1"));
    }
    let th = r.thresh.search(t);
    let bm = r.base.captures(t);
    let moneys = r.money.finditer(t);
    if rates.is_empty() && th.is_none() && moneys.len() == 1 && r.numk_full.is_match(t) {
        return Ok(Ok((krw(&moneys[0][1])?, lo.clone(), BigInt::zero(), BigInt::one())));
    }
    let mut used = Vec::new();
    for m in [&th, &bm].into_iter().flatten() {
        let g = m.get(1).unwrap();
        used.push((g.start(), g.end()));
    }
    if moneys.iter().any(|m| {
        let g = m.get(1).unwrap();
        !used.contains(&(g.start(), g.end()))
    }) {
        return Ok(Err("unusedAmount"));
    }
    if has_operator(t) || r.op2.is_match(t) {
        return Ok(Err("operator"));
    }
    let base = match &bm {
        Some(m) => krw(&m[1])?,
        None => BigInt::zero(),
    };
    if let Some(rc) = rates.first() {
        let Some((num, den)) = rate(rc)? else { return Ok(Err("zeroDenominator")) };
        if let Some(th) = &th {
            return Ok(Ok((base, krw(&th[1])?, num, den)));
        }
        if bm.is_some() {
            return Ok(Err("baseWithoutThreshold"));
        }
        return Ok(Ok((BigInt::zero(), BigInt::zero(), num, den)));
    }
    if th.is_some() {
        return Ok(Err("thresholdWithoutRate"));
    }
    if !header.is_empty() {
        let a = sub(&r.ws1, t, |_| String::new());
        let b = sub(&r.ws1, header, |_| String::new());
        if a == b {
            return Ok(Ok((BigInt::zero(), BigInt::zero(), BigInt::one(), BigInt::one())));
        }
    }
    Ok(Err("noRate"))
}

/// 본문 안의 상자 그림 표 (┌ … ┘)
pub fn boxes(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(i) = text[pos..].find('┌') {
        let s = pos + i;
        match text[s..].find('┘') {
            Some(j) => {
                let e = s + j + '┘'.len_utf8();
                out.push(&text[s..e]);
                pos = e;
            }
            None => break,
        }
    }
    out
}

fn bound_kinds(cell: &str) -> Vec<String> {
    rxs().bound.finditer(cell).iter().map(|c| c[2].to_string()).collect()
}
fn closed(cell: &str) -> bool {
    bound_kinds(cell).iter().any(|k| k == "이하" || k == "미만")
}
fn opens(cell: &str) -> bool {
    bound_kinds(cell).iter().any(|k| k == "초과" || k == "이상")
}

pub fn rows_of(bx: &str) -> Vec<Vec<String>> {
    let mut groups: Vec<Vec<Vec<String>>> = Vec::new();
    let mut cur: Vec<Vec<String>> = Vec::new();
    for l in bx.split('\n') {
        let s = strip(l);
        if s.starts_with('├') || s.starts_with('└') || s.starts_with('┌') {
            if !cur.is_empty() {
                groups.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if !s.starts_with('│') {
            continue;
        }
        let cells: Vec<String> = s.trim_matches('│').split('│').map(|c| strip(c).to_string()).collect();
        if !cells.iter().any(|c| !c.is_empty()) {
            if !cur.is_empty() {
                groups.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if !cur.is_empty() && cells.len() >= 2 && !cells[cells.len() - 2].is_empty() {
            let acc: Vec<&str> = cur.iter().filter(|c| c.len() >= 2).map(|c| c[c.len() - 2].as_str()).collect();
            let acc = acc.join(" ");
            let c2 = &cells[cells.len() - 2];
            let b = &rxs().bound;
            if closed(&acc) || (opens(&acc) && opens(c2)) || (b.search(&acc).is_none() && b.search(c2).is_some()) {
                groups.push(std::mem::take(&mut cur));
            }
        }
        cur.push(cells);
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    let mut out = Vec::new();
    for g in groups {
        let n = g.iter().map(|c| c.len()).max().unwrap();
        out.push((0..n).map(|i| join(g.iter().filter(|c| i < c.len()).map(|c| c[i].as_str()))).collect());
    }
    out
}

fn join<'a>(parts: impl Iterator<Item = &'a str>) -> String {
    let mut s = String::new();
    for p in parts {
        if p.is_empty() {
            continue;
        }
        let tail = s.chars().next_back().map_or(false, |c| is_decimal(c) || c == ',');
        let head = p.chars().next().map_or(false, is_decimal);
        if tail && head {
            s.push_str(p);
        } else if !s.is_empty() {
            s.push(' ');
            s.push_str(p);
        } else {
            s.push_str(p);
        }
    }
    let r = rxs();
    let s = r.join_fix.sub(&s, |c| format!("원 {}{}", &c[1], &c[2]));
    let s = sub(&r.ws, &s, |_| " ".into());
    strip(&s).to_string()
}

#[derive(Clone, Debug)]
pub struct Row {
    pub rg: Range,
    pub lo_in: bool,
    pub hi_in: bool,
    pub base: BigInt,
    pub thr: BigInt,
    pub num: BigInt,
    pub den: BigInt,
    pub range_text: String,
    pub formula_text: String,
}

#[derive(Clone, Debug)]
pub struct Failed {
    pub row: i64,
    pub reason: String,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Fault {
    pub kind: &'static str,
    pub row: usize,
    pub jump: Option<(BigInt, String, String)>,
    pub msg: String,
    pub grade: Option<&'static str>,
}

#[derive(Clone, Debug)]
pub struct Table {
    pub header: String,
    pub rows: Vec<Row>,
    pub failed: Vec<Failed>,
    pub law: J,
    pub law_id: String,
    pub law_name: String,
    pub art: i64,
    pub para: i64,
    pub item: i64,
    pub bx: usize,
    pub lead: String,
    pub faults: Vec<Fault>,
}

pub fn read_table(bx: &str) -> Result<Option<(String, Vec<Row>, Vec<Failed>)>, ValueError> {
    let rs = rows_of(bx);
    if rs.is_empty() || rs.iter().map(|r| r.len()).min().unwrap() < 2 {
        return Ok(None);
    }
    let mut head: Vec<&Vec<String>> = Vec::new();
    let mut data: Vec<(&Vec<String>, Option<Range>)> = Vec::new();
    for r in &rs {
        let c2 = &r[r.len() - 2];
        let rg = if !c2.is_empty() { parse_range(c2)? } else { None };
        if rg.is_none() && data.is_empty() {
            head.push(r);
            continue;
        }
        data.push((r, rg));
    }
    if data.len() < 2 {
        return Ok(None);
    }
    let last = |r: &Vec<String>| r[r.len() - 1].clone();
    let r = rxs();
    if !data.iter().any(|(row, _)| r.thresh.search(&norm_formula(&last(row))).is_some()) {
        if data.iter().filter(|(_, rg)| rg.is_some()).count() >= 2
            && data.iter().any(|(row, _)| r.rate.search(&last(row)).is_some())
            && data.iter().any(|(row, _)| last(row).contains("초과"))
        {
            return Ok(Some((
                String::new(),
                vec![],
                vec![Failed { row: -1, reason: "notProgressive".into(), text: last(data[0].0) }],
            )));
        }
        return Ok(None);
    }
    let hs: Vec<&str> = head.iter().map(|h| h[h.len() - 2].as_str()).collect();
    let header = hs.join(" ");
    let header = header.trim_matches(|c: char| c == '<' || c == '>' || c == ' ').to_string();
    let mut rows = Vec::new();
    let mut failed = Vec::new();
    for (k, (row, rg)) in data.iter().enumerate() {
        let Some(rg) = rg else {
            failed.push(Failed { row: k as i64, reason: "range".into(), text: row[row.len() - 2].clone() });
            continue;
        };
        match parse_formula(&last(row), &header, &rg.lo)? {
            Err(why) => failed.push(Failed { row: k as i64, reason: why.into(), text: last(row) }),
            Ok((base, thr, num, den)) => rows.push(Row {
                lo_in: rg.lo_kind != "초과",
                hi_in: rg.hi_kind == "이하",
                rg: rg.clone(),
                base,
                thr,
                num,
                den,
                range_text: row[row.len() - 2].clone(),
                formula_text: last(row),
            }),
        }
    }
    Ok(Some((header, rows, failed)))
}

pub fn scaled(r: &Row, x: &BigInt) -> BigInt {
    let d = x - &r.thr;
    let d = if d.is_negative() { BigInt::zero() } else { d };
    &r.base * &r.den + d * &r.num
}

pub fn value(r: &Row, x: &BigInt) -> Q {
    Q::new(scaled(r, x), r.den.clone())
}

fn opt_str(v: &Option<BigInt>) -> String {
    match v {
        Some(v) => v.to_string(),
        None => "None".into(),
    }
}

pub fn fmt(q: &Q) -> String {
    if q.denom().is_one() {
        commas(q.numer())
    } else {
        f64_commas_2f(q_f64(q))
    }
}

pub fn check(rows: &[Row]) -> Vec<Fault> {
    let mut faults = Vec::new();
    for k in 0..rows.len().saturating_sub(1) {
        let (a, c) = (&rows[k], &rows[k + 1]);
        if a.rg.hi.as_ref() != Some(&c.rg.lo) {
            faults.push(Fault {
                kind: "bracketGap",
                row: k,
                jump: None,
                msg: format!("{}행 상한 {}원과 {}행 하한 {}원이 다르다", k + 1, opt_str(&a.rg.hi), k + 2, c.rg.lo),
                grade: None,
            });
            continue;
        }
        if a.hi_in == c.lo_in {
            faults.push(Fault {
                kind: "bracketGap",
                row: k,
                jump: None,
                msg: format!(
                    "경계 {}원이 {}행 '{}'와 {}행 '{}'에 {}",
                    commas(&c.rg.lo),
                    k + 1,
                    a.rg.hi_kind,
                    k + 2,
                    c.rg.lo_kind,
                    if a.hi_in { "둘 다 든다" } else { "어느 쪽에도 들지 않는다" }
                ),
                grade: None,
            });
            continue;
        }
        let b = &c.rg.lo;
        if scaled(a, b) * &c.den != scaled(c, b) * &a.den {
            let (va, vc) = (value(a, b), value(c, b));
            faults.push(Fault {
                kind: "bracketJump",
                row: k,
                msg: format!("경계 {}원에서 {}행 식은 {}원, {}행 식은 {}원을 준다", commas(b), k + 1, fmt(&va), k + 2, fmt(&vc)),
                jump: Some((b.clone(), q_str(&va), q_str(&vc))),
                grade: None,
            });
        }
    }
    for (k, r) in rows.iter().enumerate() {
        let ok = r.den > BigInt::zero() && r.thr <= r.rg.lo && r.rg.hi.as_ref().map_or(true, |h| r.rg.lo < *h);
        if !ok {
            faults.push(Fault { kind: "bracketRowShape", row: k, jump: None, msg: format!("{}행: 기준액 ≤ 하한 < 상한 이 아니다", k + 1), grade: None });
        }
    }
    faults
}

fn grade(kind: &str) -> &'static str {
    match kind {
        "bracketGap" => "A",
        _ => "M",
    }
}

pub fn lead(text: &str) -> String {
    let r = rxs();
    let t = sub(&r.lead_strip, text, |_| String::new());
    let t = sub(&r.ws, &t, |_| " ".into());
    let t = sub(&r.lead_head, &t, |_| String::new());
    strip(crate::py::prefix_chars(&t, 90)).to_string()
}

/// 법령 하나 → 표 목록 (문맥 전용 법령은 호출하지 않는다)
pub fn scan_law(l: &Law) -> Result<Vec<Table>, ValueError> {
    let mut out = Vec::new();
    let law_j = match &l.id {
        serde_json::Value::String(s) => J::Str(s.clone()),
        serde_json::Value::Number(n) => J::I(n.as_i64().expect("법령 id 수")),
        v => panic!("법령 id: {v}"),
    };
    for (art, para, item, text) in units(l) {
        if !text.contains('┌') {
            continue;
        }
        let mut ld: Option<String> = None;
        for (k, bx) in boxes(&text).into_iter().enumerate() {
            let Some((header, rows, failed)) = read_table(bx)? else { continue };
            let mut t = Table {
                header,
                rows,
                failed,
                law: law_j.clone(),
                law_id: l.id_str(),
                law_name: l.name.clone(),
                art,
                para,
                item,
                bx: k,
                lead: ld.get_or_insert_with(|| lead(&text)).clone(),
                faults: vec![],
            };
            if !t.rows.is_empty() && t.failed.is_empty() {
                t.faults = check(&t.rows);
                for f in &mut t.faults {
                    f.grade = Some(grade(f.kind));
                }
            }
            out.push(t);
        }
    }
    Ok(out)
}

fn bi(v: &BigInt) -> J {
    J::Int(v.clone())
}

pub fn row_json(r: &Row) -> J {
    J::Obj(vec![
        ("lo", bi(&r.rg.lo)),
        ("lo_kind", J::s(&r.rg.lo_kind)),
        ("hi", r.rg.hi.as_ref().map_or(J::Null, bi)),
        ("hi_kind", J::s(&r.rg.hi_kind)),
        ("lo_in", J::Bool(r.lo_in)),
        ("hi_in", J::Bool(r.hi_in)),
        ("base", bi(&r.base)),
        ("thr", bi(&r.thr)),
        ("num", bi(&r.num)),
        ("den", bi(&r.den)),
        ("range_text", J::s(&r.range_text)),
        ("formula_text", J::s(&r.formula_text)),
    ])
}

pub fn table_json(t: &Table) -> J {
    let faults = t
        .faults
        .iter()
        .map(|f| {
            let mut kv = vec![("kind", J::s(f.kind)), ("row", J::I(f.row as i64))];
            if let Some((at, l, r)) = &f.jump {
                kv.push(("at", bi(at)));
                kv.push(("left", J::s(l)));
                kv.push(("right", J::s(r)));
            }
            kv.push(("msg", J::s(&f.msg)));
            if let Some(g) = f.grade {
                kv.push(("grade", J::s(g)));
            }
            J::Obj(kv)
        })
        .collect();
    J::Obj(vec![
        ("header", J::s(&t.header)),
        ("rows", J::Arr(t.rows.iter().map(row_json).collect())),
        (
            "failed",
            J::Arr(
                t.failed
                    .iter()
                    .map(|f| J::Obj(vec![("row", J::I(f.row)), ("reason", J::s(&f.reason)), ("text", J::s(&f.text))]))
                    .collect(),
            ),
        ),
        ("law", t.law.clone()),
        ("law_name", J::s(&t.law_name)),
        ("art", J::I(t.art)),
        ("para", J::I(t.para)),
        ("item", J::I(t.item)),
        ("box", J::I(t.bx as i64)),
        ("lead", J::s(&t.lead)),
        ("faults", J::Arr(faults)),
    ])
}

pub fn lean_row(r: &Row) -> String {
    let hi = match &r.rg.hi {
        Some(h) => format!("some {h}"),
        None => "none".into(),
    };
    format!("⟨{}, {}, {}, {}, {}, {}, {}, {}⟩", r.rg.lo, hi, r.base, r.thr, r.num, r.den, r.lo_in, r.hi_in)
}

pub fn emit(tables: &[Table], out: &Path) -> Vec<String> {
    let mut by_law: BTreeMap<&str, Vec<&Table>> = BTreeMap::new();
    for t in tables {
        if !t.rows.is_empty() && t.failed.is_empty() {
            by_law.entry(t.law_id.as_str()).or_default().push(t);
        }
    }
    let mut mods = Vec::new();
    for (law, ts) in &by_law {
        let i = lean_ident(law);
        let mut l: Vec<String> = vec![
            "import KLawC.Core".into(),
            "set_option maxRecDepth 100000".into(),
            "".into(),
            format!("/-! 「{}」의 누진 구간표. 생성됨: 손으로 고치지 말 것. -/", lean_doc(&ts[0].law_name)),
            "namespace KLawC.Brackets".into(),
            "open KLawC.Bracket".into(),
            "".into(),
        ];
        for (j, t) in ts.iter().enumerate() {
            let n = format!("{i}_t{j}");
            let mut wh = artlabel(t.art);
            if t.para != 0 {
                wh += &format!(" 제{}항", t.para);
            }
            if t.item != 0 {
                wh += &format!(" 제{}호", t.item.div_euclid(1000));
            }
            l.push(format!("/-- {} 표 {}: {} -/", wh, t.bx + 1, lean_doc(&t.lead)));
            l.push(format!("def {n} : List Row := [{}]", t.rows.iter().map(lean_row).collect::<Vec<_>>().join(", ")));
            if t.faults.is_empty() {
                l.push("/-- 구간이 빈틈없이 이어지고 모든 경계에서 이웃한 두 행의 식이 같은 값을 준다. -/".into());
                l.push(format!("theorem {n}_ok : Table.ok {n} = true := by decide +kernel\n"));
                continue;
            }
            for f in &t.faults {
                let k = f.row;
                let a = format!("({n}[{k}]'(by decide))");
                let c = format!("({n}[{}]'(by decide))", k + 1);
                l.push(format!("/-- [{}] {} -/", f.kind, lean_doc(&f.msg)));
                match f.kind {
                    "bracketGap" => l.push(format!("theorem {n}_gap_{k} : adjacent {a} {c} = false := by decide +kernel\n")),
                    "bracketJump" => l.push(format!(
                        "theorem {n}_jump_{k} : adjacent {a} {c} = true ∧ agreeAt {a} {c} {c}.lo = false := by decide +kernel\n"
                    )),
                    _ => l.push(format!("theorem {n}_shape_{k} : Row.wf {a} = false := by decide +kernel\n")),
                }
            }
        }
        l.push("end KLawC.Brackets\n".into());
        write_if_changed(&out.join("lean/KLawC/Brackets").join(format!("{i}.lean")), &l.join("\n"));
        mods.push(format!("KLawC.Brackets.{i}"));
    }
    let keep: HashSet<String> = mods.iter().map(|m| format!("{}.lean", m.rsplit('.').next().unwrap())).collect();
    prune_stale_lean(&out.join("lean/KLawC/Brackets"), &keep);
    mods
}
