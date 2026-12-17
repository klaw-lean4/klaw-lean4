//! ksem/ktax.py 포팅: 본문 상자 그림 표에서 누진 구간표를 읽고 이웃 행의 이어짐·경계값을 확인한다.

use crate::frac::{commas, f64_commas_2f, fraction_str, int, q_f64, q_int, q_str, ValueError, Q};
use crate::json::J;
use crate::law::{truthy, units, Item, Law};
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
    pub item_label: Regex,
    pub item_del: Regex,
    pub case_rx: Regex,
    pub tail_range: Regex,
    pub other_cmp: Regex,
    pub multi_cond: Regex,
    pub mul_rx: Regex,
    pub norm_over1: Regex,
    pub norm_over2: Regex,
    pub norm_il: Regex,
    pub paren_pair: Regex,
    pub subj_alias: Regex,
    pub subj_josa: Regex,
    pub f_trail_dot: Regex,
    pub f_proviso: Regex,
    pub f_hi_prefix: Regex,
    pub f_lo_prefix: Lb,
    pub f_slash: Regex,
    pub f_over_x: Regex,
    pub f_over_amt: Regex,
    pub f_mid_jung: Regex,
}

pub fn rxs() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| Rx {
        money: Lb::new(&format!("({NUMK})원")).not_after(deny_num),
        bound: Lb::new(&format!(r"({NUMK})원\s*(이하|초과|이상|미만)")).not_after(deny_num),
        rate: Lb::new(r"(\d[\d,]*\s*[십백천만]?|[십백천만])\s*분\s*의\s*(\d+(?:\.\d+)?)|(\d+(?:\.\d+)?)\s*(?:퍼센트|%|％)").not_after(deny_num),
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
        item_label: rx(r"^\s*\d+(?:의\d+)?\.\s*"),
        item_del: rx(r"^\s*\d+(?:의\d+)?\.\s*삭제"),
        case_rx: rx(r"인\s*경우(?:에는|에|\s*[:：])\s*"),
        tail_range: rx(&format!(r"((?:(?:{NUMK})원\s*(?:이상|초과)\s*)?(?:(?:{NUMK})원\s*(?:이하|미만))?)\s*$")),
        other_cmp: rx(r"\d[\d,.]*\s*[^\s\d]{0,8}\s*(?:이하|이상|미만|초과)"),
        multi_cond: rx(r"\.\s|다만|이 경우|대해서는|경우로서|경우에는"),
        mul_rx: rx(&format!(r"\A(.+?)에\s*(.+?)\s*[을를]\s*곱한\s*금액(?:에\s*({NUMK})원\s*을\s*더한\s*금액)?\z")),
        norm_over1: rx(&format!(r"({NUMK})원\s*[을를]\s*넘는\s*경우")),
        norm_over2: rx(&format!(r"({NUMK})원\s*[을를]\s*초과하는\s*경우")),
        norm_il: rx(r"(이상|이하|미만|초과)일\s*경우"),
        paren_pair: rx(r"\([^()]*\)"),
        subj_alias: rx(r#"\(이하[^)]*?["“]([^"”]+)["”]\s*(?:이)?라\s*한다\)\s*[이가은는]?\s*$"#),
        subj_josa: rx(r"\s*[이가은는]\s*$"),
        f_trail_dot: rx(r"\s*\.\s*$"),
        f_proviso: rx(r"다만|그러하지|초과할\s*수\s*없"),
        f_hi_prefix: rx(&format!(r"\A({NUMK})원\s*(?:미만|이하)\s*")),
        f_lo_prefix: Lb::new(&format!(r"\A({NUMK})원\s*(?:이상|초과)")).not_followed(hangul),
        f_slash: rx(r"(\d+)\s*/\s*(\d+)"),
        f_over_x: rx(&format!(r"({NUMK})원\s*초과\s*[가-힣\s]*?x\s*")),
        f_over_amt: rx(&format!(r"({NUMK})원\s*초과[가-힣]*?액\s*의")),
        f_mid_jung: rx(&format!(r"[가-힣]+\s*중\s*({NUMK}원\s*을\s*초과하는)")),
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
    pub orig_row: usize,
    pub rg: Range,
    pub lo_in: bool,
    pub hi_in: bool,
    pub base: BigInt,
    pub thr: BigInt,
    pub num: BigInt,
    pub den: BigInt,
    pub item: Option<i64>,
    pub range_text: String,
    pub formula_text: String,
    pub rate: Option<String>,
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
    pub form: Option<&'static str>,
    pub step: bool,
    pub law: J,
    pub law_id: String,
    pub law_name: String,
    pub art: i64,
    pub para: i64,
    pub item: i64,
    pub bx: i64,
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
                orig_row: k,
                lo_in: rg.lo_kind != "초과",
                hi_in: rg.hi_kind == "이하",
                rg: rg.clone(),
                base,
                thr,
                num,
                den,
                item: None,
                range_text: row[row.len() - 2].clone(),
                formula_text: last(row),
                rate: None,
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

pub fn check(rows: &[Row], step: bool) -> Vec<Fault> {
    let mut faults = Vec::new();
    for k in 0..rows.len().saturating_sub(1) {
        let (a, c) = (&rows[k], &rows[k + 1]);
        // 중간 행이 파싱 실패로 빠진 표에서는 원래 인접하던 유효 행 쌍만 비교한다.
        if a.orig_row.abs_diff(c.orig_row) != 1 {
            continue;
        }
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
        if step || a.rate.is_some() || c.rate.is_some() {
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

fn norm_item(text: &str) -> String {
    let r = rxs();
    let t = r.item_label.replace(text, "");
    let t = sub(&r.ws, &t, |_| " ".into());
    let t = strip(&t);
    let t = r.norm_over1.replace_all(t, "${1}원 초과인 경우");
    let t = r.norm_over2.replace_all(&t, "${1}원 초과인 경우");
    r.norm_il.replace_all(&t, "${1}인 경우").into_owned()
}

fn mask_parens(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut depth: usize = 0;
    for ch in t.chars() {
        if ch == '(' || ch == '（' {
            depth += 1;
            out.push(ch);
        } else if (ch == ')' || ch == '）') && depth > 0 {
            depth -= 1;
            out.push(ch);
        } else if depth > 0 {
            out.push('□');
        } else {
            out.push(ch);
        }
    }
    out
}

/// TAIL_RANGE: 각 NUMK 앞에 `(?<![\d,.])` 를 보장하면서 끝의 구간 문자열을 찾는다.
fn find_tail_range(before: &str) -> Option<(usize, &str)> {
    let r = rxs();
    let m = r.tail_range.find(before)?;
    let s = m.as_str();
    if strip(s).is_empty() {
        return None;
    }
    let start = m.start();
    if start > 0 {
        if let Some(prev) = before[..start].chars().next_back() {
            if deny_num(prev) {
                return None;
            }
        }
    }
    Some((start, s))
}

/// `mask_parens(t)` 의 바이트 오프셋은 `□` 가 3바이트이므로 원본 `t` 와 다를 수 있다.
/// 문자 인덱스 기준으로 `t` 의 바이트 오프셋을 구한다.
fn char_pos_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map_or(s.len(), |(b, _)| b)
}

fn item_case(text: &str) -> Result<(Option<Range>, String), ValueError> {
    let r = rxs();
    let t = norm_item(text);
    let masked = mask_parens(&t);
    let Some(m) = r.case_rx.find(&masked) else {
        return Ok((None, "noCase".into()));
    };
    let c_start = masked[..m.start()].chars().count();
    let c_end = c_start + masked[m.start()..m.end()].chars().count();
    let b_start = char_pos_to_byte(&t, c_start);
    let b_end = char_pos_to_byte(&t, c_end);
    let before = &t[..b_start];
    let after = strip(&t[b_end..]).to_string();
    let Some((rm_start, rm_s)) = find_tail_range(before) else {
        return Ok((None, "noMoneyRange".into()));
    };
    let Some(rg) = parse_range(rm_s)? else {
        return Ok((None, "noMoneyRange".into()));
    };
    let mut head = before[..rm_start].to_string();
    for _ in 0..3 {
        head = r.paren_pair.replace_all(&head, "").into_owned();
    }
    if r.other_cmp.is_match(&head) || r.multi_cond.is_match(&head) {
        return Ok((None, "multiCondition".into()));
    }
    Ok((Some(rg), after))
}

fn item_subject(text: &str) -> String {
    let r = rxs();
    let t = norm_item(text);
    let masked = mask_parens(&t);
    let slice = if let Some(m) = r.case_rx.find(&masked) {
        let c_start = masked[..m.start()].chars().count();
        &t[..char_pos_to_byte(&t, c_start)]
    } else {
        &t[..]
    };
    let head = match find_tail_range(slice) {
        Some((rm_start, _)) => &slice[..rm_start],
        None => slice,
    };
    if let Some(al) = r.subj_alias.captures(head) {
        return al
            .get(1)
            .unwrap()
            .as_str()
            .split(is_space)
            .filter(|x| !x.is_empty())
            .last()
            .unwrap_or("")
            .to_string();
    }
    let head = r.paren_pair.replace_all(head, "");
    let head = r.subj_josa.replace(&head, "");
    head.split(is_space)
        .filter(|x| !x.is_empty())
        .last()
        .unwrap_or("")
        .to_string()
}

fn rate_fullmatch(s: &str) -> Option<Captures<'_>> {
    let r = rxs();
    let c = r.rate.finditer(s).into_iter().next()?;
    let m = c.get(0)?;
    if m.start() == 0 && m.end() == s.len() {
        Some(c)
    } else {
        None
    }
}

fn item_formula(f_in: &str, rg: &Range) -> Result<(Option<(BigInt, BigInt, BigInt, BigInt)>, &'static str), ValueError> {
    let r = rxs();
    let f0 = f_in.replace('＋', "+");
    let mut f = strip(&r.f_trail_dot.replace(&f0, "")).to_string();
    if f.is_empty() {
        return Ok((None, "noFormula"));
    }
    if r.f_proviso.is_match(&f) {
        return Ok((None, "proviso"));
    }
    if let Some(hi) = &rg.hi {
        if let Some(c) = r.f_hi_prefix.captures(&f) {
            if krw(c.get(1).unwrap().as_str())? == *hi {
                f = f[c.get(0).unwrap().end()..].to_string();
            }
        }
    } else if rg.lo > BigInt::zero() {
        if let Some(c) = r.f_lo_prefix.finditer(&f).into_iter().next() {
            if c.get(0).unwrap().start() == 0 && krw(c.get(1).unwrap().as_str())? == rg.lo {
                let mut rest = &f[c.get(0).unwrap().end()..];
                while let Some(ch) = rest.chars().next() {
                    if is_space(ch) {
                        rest = &rest[ch.len_utf8()..];
                    } else {
                        break;
                    }
                }
                f = rest.to_string();
            }
        }
    }
    if let Some(rc) = rate_fullmatch(&f) {
        let Some(_) = rate(&rc)? else {
            return Ok((None, "zeroDenominator"));
        };
        return Ok((Some((BigInt::zero(), rg.lo.clone(), BigInt::zero(), BigInt::one())), "rate"));
    }
    if let Some(mc) = r.mul_rx.captures(&f) {
        let rhs = strip(mc.get(2).unwrap().as_str());
        let Some(rc) = rate_fullmatch(rhs) else {
            return Ok((None, "rate"));
        };
        let Some((num, den)) = rate(&rc)? else {
            return Ok((None, "zeroDenominator"));
        };
        let base = match mc.get(3) {
            Some(m3) => krw(m3.as_str())?,
            None => BigInt::zero(),
        };
        return Ok((Some((base, BigInt::zero(), num, den)), "linear"));
    }
    let f = f.replace('×', "x");
    let f = r.f_slash.replace_all(&f, "${2}분의 ${1}");
    let f = r.f_over_x.replace_all(&f, "${1}원을 초과하는 금액의 ");
    let f = r.f_over_amt.replace_all(&f, "${1}원을 초과하는 금액의");
    let f = r.f_mid_jung.replace_all(&f, "$1");
    let v = match parse_formula(&f, "", &rg.lo)? {
        Ok(v) => v,
        Err(why) => return Ok((None, why)),
    };
    let kind = if v.2.is_zero() { "const" } else { "linear" };
    Ok((Some(v), kind))
}

pub fn read_items(items: &[Item]) -> Result<Option<(Vec<Row>, Vec<Failed>, bool)>, ValueError> {
    let r = rxs();
    let active: Vec<&Item> = items.iter().filter(|it| !r.item_del.is_match(&it.text)).collect();
    let mut cases: Vec<(&Item, Option<Range>, String)> = Vec::with_capacity(active.len());
    for it in active {
        let (rg, after) = item_case(&it.text)?;
        cases.push((it, rg, after));
    }
    let money: Vec<&(&Item, Option<Range>, String)> =
        cases.iter().filter(|c| c.1.is_some() && !c.2.is_empty()).collect();
    if money.len() < 2 {
        return Ok(None);
    }
    let subjs: HashSet<String> = money.iter().map(|c| item_subject(&c.0.text)).collect();
    if subjs.len() > 1 {
        return Ok(None);
    }
    let priced = cases.iter().any(|(_, rg, f)| {
        if rg.is_none() || f.is_empty() {
            return false;
        }
        if r.rate.finditer(f).is_empty() {
            return false;
        }
        let cleaned = r.f_trail_dot.replace(f, "");
        rate_fullmatch(strip(&cleaned)).is_none()
    });
    let mut rows: Vec<Row> = Vec::new();
    let mut failed: Vec<Failed> = Vec::new();
    let mut kinds: HashSet<&'static str> = HashSet::new();
    for (k, (it, rg, f)) in cases.into_iter().enumerate() {
        let Some(rg) = rg else {
            failed.push(Failed { row: k as i64, reason: f, text: crate::py::prefix_chars(&it.text, 200).to_string() });
            continue;
        };
        if f.is_empty() {
            failed.push(Failed {
                row: k as i64,
                reason: "noFormula".into(),
                text: crate::py::prefix_chars(&it.text, 200).to_string(),
            });
            continue;
        }
        let (mut v, mut why) = item_formula(&f, &rg)?;
        if v.is_none() && !priced {
            v = Some((BigInt::zero(), rg.lo.clone(), BigInt::zero(), BigInt::one()));
            why = "opaque";
        }
        let Some((base, thr, num, den)) = v else {
            failed.push(Failed {
                row: k as i64,
                reason: why.into(),
                text: crate::py::prefix_chars(&it.text, 200).to_string(),
            });
            continue;
        };
        kinds.insert(why);
        let rate_str = if why == "rate" {
            let cleaned = r.f_trail_dot.replace(&f, "");
            let rc = rate_fullmatch(strip(&cleaned)).unwrap();
            let (rn, rd) = rate(&rc)?.unwrap();
            Some(format!("{rn}/{rd}"))
        } else {
            None
        };
        let lo_in = rg.lo_kind != "초과";
        let hi_in = rg.hi_kind == "이하";
        rows.push(Row {
            orig_row: k,
            rg,
            lo_in,
            hi_in,
            base,
            thr,
            num,
            den,
            item: Some(it.no),
            range_text: String::new(),
            formula_text: f,
            rate: rate_str,
        });
    }
    let only_step = kinds.iter().all(|&k| k == "const" || k == "rate" || k == "opaque");
    if (kinds.contains("rate") || kinds.contains("opaque")) && !only_step {
        failed.push(Failed { row: -1, reason: "mixedRate".into(), text: String::new() });
    }
    if rows.len() > 1 {
        let is_desc = rows.windows(2).all(|w| w[0].rg.lo >= w[1].rg.lo);
        if is_desc {
            rows.reverse();
        }
    }
    if rows.len() > 1 && rows.iter().all(|row| row.rg.hi.is_none()) {
        failed.push(Failed { row: -1, reason: "cumulativeThreshold".into(), text: String::new() });
    } else if !rows.windows(2).all(|w| w[0].rg.lo <= w[1].rg.lo) {
        failed.push(Failed { row: -1, reason: "order".into(), text: String::new() });
    }
    Ok(Some((rows, failed, only_step)))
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
                form: None,
                step: false,
                law: law_j.clone(),
                law_id: l.id_str(),
                law_name: l.name.clone(),
                art,
                para,
                item,
                bx: k as i64,
                lead: ld.get_or_insert_with(|| lead(&text)).clone(),
                faults: vec![],
            };
            if !t.rows.is_empty() && !t.failed.iter().any(|f| f.row < 0) {
                t.faults = check(&t.rows, false);
                for f in &mut t.faults {
                    f.grade = Some(grade(f.kind));
                }
            }
            out.push(t);
        }
    }
    for a in &l.articles {
        if truthy(&a.deleted) {
            continue;
        }
        for p in &a.paras {
            if truthy(&p.deleted) || p.items.len() < 2 {
                continue;
            }
            let Some((rows, failed, step)) = read_items(&p.items)? else { continue };
            let src = if !p.text.is_empty() { &p.text } else { &a.text };
            let mut t = Table {
                header: String::new(),
                rows,
                failed,
                form: Some("items"),
                step,
                law: law_j.clone(),
                law_id: l.id_str(),
                law_name: l.name.clone(),
                art: a.code,
                para: p.no,
                item: 0,
                bx: -1,
                lead: lead(src),
                faults: vec![],
            };
            if !t.rows.is_empty() && !t.failed.iter().any(|f| f.row < 0) {
                t.faults = check(&t.rows, t.step);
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
    let mut kv = vec![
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
    ];
    if let Some(it) = r.item {
        kv.push(("item", J::I(it)));
    }
    kv.push(("range_text", J::s(&r.range_text)));
    kv.push(("formula_text", J::s(&r.formula_text)));
    if let Some(rate) = &r.rate {
        kv.push(("rate", J::s(rate)));
    }
    J::Obj(kv)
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
    let mut kv = vec![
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
    ];
    if let Some(form) = t.form {
        kv.push(("form", J::s(form)));
        kv.push(("step", J::Bool(t.step)));
    }
    kv.extend([
        ("law", t.law.clone()),
        ("law_name", J::s(&t.law_name)),
        ("art", J::I(t.art)),
        ("para", J::I(t.para)),
        ("item", J::I(t.item)),
        ("box", J::I(t.bx)),
        ("lead", J::s(&t.lead)),
        ("faults", J::Arr(faults)),
    ]);
    J::Obj(kv)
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
        if !t.rows.is_empty() && (t.failed.is_empty() || !t.faults.is_empty()) {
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
            let what = if t.form == Some("items") {
                if t.step { "각 호 (계단표: 구간만)".to_string() } else { "각 호".to_string() }
            } else {
                format!("표 {}", t.bx + 1)
            };
            l.push(format!("/-- {wh} {what}: {} -/", lean_doc(&t.lead)));
            l.push(format!("def {n} : List Row := [{}]", t.rows.iter().map(lean_row).collect::<Vec<_>>().join(", ")));
            if t.faults.is_empty() && t.step {
                l.push("/-- 구간이 빈틈없이 이어진다 (값은 구간마다 정해진 정액 또는 비율). -/".into());
                l.push(format!(
                    "theorem {n}_ok : ({n}.all Row.wf && (pairs {n}).all (fun p => adjacent p.1 p.2)) = true := by decide +kernel\n"
                ));
                continue;
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn row(orig_row: usize, lo: i64, hi: Option<i64>, base: i64, thr: i64, num: i64, den: i64) -> Row {
        Row {
            orig_row,
            rg: Range {
                lo: BigInt::from(lo),
                hi: hi.map(BigInt::from),
                lo_kind: (if lo == 0 { "start" } else { "초과" }).to_string(),
                hi_kind: (if hi.is_some() { "이하" } else { "open" }).to_string(),
            },
            lo_in: lo == 0,
            hi_in: hi.is_some(),
            base: BigInt::from(base),
            thr: BigInt::from(thr),
            num: BigInt::from(num),
            den: BigInt::from(den),
            item: None,
            range_text: String::new(),
            formula_text: String::new(),
            rate: None,
        }
    }

    #[test]
    fn partial_failed_table_checks_only_originally_adjacent_rows() {
        // 원 표의 1번 행이 파싱 실패로 빠져 0번과 2번 행이 남았고, 2번과 3번 행 사이에 경계 불일치가 있다.
        let rows = vec![
            row(0, 0, Some(100), 0, 0, 10, 100),
            row(2, 200, Some(300), 30, 200, 20, 100),
            row(3, 350, None, 50, 350, 30, 100),
        ];
        let faults = check(&rows, false);
        assert_eq!(faults.len(), 1, "0-2 비인접 쌍은 오탐 없이 건너뛰고 2-3 인접 불일치만 탐지해야 함: {faults:?}");
        assert_eq!(faults[0].kind, "bracketGap");
        assert_eq!(faults[0].row, 1);
    }

    #[test]
    fn korean_unit_denominator_rate_is_parsed() {
        assert_eq!(
            parse_formula("과세표준의 백분의 20", "세율", &BigInt::zero()).unwrap(),
            Ok((BigInt::zero(), BigInt::zero(), BigInt::from(1), BigInt::from(5)))
        );
        assert_eq!(
            parse_formula("과세표준의 천분의 5", "세율", &BigInt::zero()).unwrap(),
            Ok((BigInt::zero(), BigInt::zero(), BigInt::from(1), BigInt::from(200)))
        );
    }

    #[test]
    fn partial_failed_table_still_sets_mixed_rate_and_avoids_false_bracket_jump_708() {
        let items = vec![
            Item { no: 1, text: "1. 과세표준이 1,000만원 이하인 경우: 100분의 10".into(), subs: vec![] },
            Item {
                no: 2,
                text: "2. 과세표준이 1,000만원 초과 2,000만원 이하인 경우: 과세표준에 100분의 20을 곱한 금액에 50만원을 더한 금액".into(),
                subs: vec![],
            },
            Item {
                no: 3,
                text: "3. 과세표준이 2,000만원 초과 3,000만원 이하인 경우: 다만, 100분의 30으로 한다".into(),
                subs: vec![],
            },
        ];
        let (rows, failed, step) = read_items(&items).unwrap().expect("table items");
        assert!(!step);
        assert_eq!(rows.len(), 2);
        assert!(
            failed.iter().any(|f| f.row == -1 && f.reason == "mixedRate"),
            "부분 실패 표에서도 비율 행과 선형 행이 섞이면 mixedRate 가드가 서야 함: {failed:?}"
        );
        assert!(
            check(&rows, step).is_empty(),
            "비율 자리표시자 행에 대해 거짓 bracketJump가 방출되면 안 됨"
        );
    }
}
