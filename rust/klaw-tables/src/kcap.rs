//! ksem/kcap.py 포팅: 법률이 한도를 정해 위임한 값을 시행령이 채운 짝의 경계 검사.

use crate::frac::{commas, dec_int, f64_g, fraction_str, int, q_f64, q_int, ValueError, Q};
use crate::json::J;
use crate::ktax::{krw, NUMK};
use crate::law::{units, Law};
use crate::lean::{artlabel, lean_doc, write_if_changed};
use crate::py::{char_at, is_space, next_boundary, prefix_chars, strip};
use crate::re::{rx, sub, Lb};
use num_bigint::BigInt;
use num_traits::Zero;
use regex::Regex;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::OnceLock;

const RATE: &str = r"\d[\d,]*\s*[천만]?\s*분\s*의\s*\d+(?:\.\d+)?|\d+(?:\.\d+)?\s*(?:퍼센트|%|％)";
const DELEG: &str = r"대통령령(?:으로|이)\s*정하는";

struct Rxs {
    val_pat: String,
    phrase_pat: String,
    phrases: Vec<(Regex, bool, bool)>,
    quote: Regex,
    tail: Regex,
    lawref: Lb,
    same: Regex,
    other_yong: Lb,
    loc: Regex,
    rate_of: Regex,
    each: Regex,
    ws_plus: Regex,
    tag_strip: Regex,
    lead_core: Regex,
    lo_bound: Regex,
    rate_full1: Regex,
    rate_full2: Regex,
    won_full: Regex,
}

fn rxs() -> &'static Rxs {
    static R: OnceLock<Rxs> = OnceLock::new();
    R.get_or_init(|| {
        let val_pat = format!("(?:{RATE}|{NUMK}원)");
        let in_pat = r"\s*(?:에서|안에서|내에서)";
        let raw_phrases = [
            (format!(r"미만의\s*범위{in_pat}"), true, true),
            (format!(r"이상의\s*범위{in_pat}"), false, false),
            (r"이상으로서".to_string(), false, false),
            (format!(r"[을를]?\s*초과하는\s*범위{in_pat}"), false, true),
            (format!(r"이하의\s*범위{in_pat}"), true, false),
            (r"이내(?:의\s*범위)?\s*에서".to_string(), true, false),
            (format!(r"[을를]\s*(?:넘지|초과하지)\s*(?:아니하는|않는)\s*범위{in_pat}"), true, false),
            (format!(r"의\s*범위{in_pat}"), true, false),
        ];
        let phrase_pat = raw_phrases.iter().map(|(p, _, _)| p.as_str()).collect::<Vec<_>>().join("|");
        let phrases = raw_phrases
            .iter()
            .map(|(p, u, s)| (rx(&format!(r"\A(?:{p})\z")), *u, *s))
            .collect();
        Rxs {
            lo_bound: rx(&format!(r"({val_pat})\s*(이상|초과)\s*\z")),
            val_pat,
            phrase_pat,
            phrases,
            quote: rx(&format!("[\"“]\\s*{DELEG}\\s*([^\"”]+?)\\s*[\"”]")),
            tail: rx(r#"\A\s*(?:이란|란|은|는)\s*([^"“]*?)\s*(?:[을를]\s*말(?:한다|하며|하고)|(?:으로|로)\s*한다)"#),
            lawref: Lb::new(r"법\s*(제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호)?)")
                .not_after(|c| ('가'..='힣').contains(&c) || c == '」'),
            same: rx(r"같은\s*(조|항|호)(?:\s*제(\d+)항)?(?:\s*제(\d+)호)?"),
            other_yong: Lb::new(r"영\s*제\d+조").not_after(|c| ('가'..='힣').contains(&c)),
            loc: rx(r"\A제(\d+)조(?:의(\d+))?(?:\s*제(\d+)항)?(?:\s*제(\d+)호)?\z"),
            rate_of: rx(&format!(r"\A(.+?)의\s*({RATE})(?:\s*(?:에\s*(?:해당|상당)하는|인)\s*[가-힣]+(?:\s*수)?)?\z")),
            each: rx(r"\A다음\s*각\s*호의\s*구분에\s*따른\s*[가-힣 ]+\z"),
            ws_plus: rx(r"\s+"),
            tag_strip: rx(r"<[^>]*>"),
            lead_core: rx(r"\A(?:연|각각)\s*"),
            rate_full1: rx(r"\A(\d[\d,]*\s*[천만]?)\s*분\s*의\s*(\d+(?:\.\d+)?)\z"),
            rate_full2: rx(r"\A(\d+(?:\.\d+)?)\s*(?:퍼센트|%|％)\z"),
            won_full: rx(&format!(r"\A({NUMK})원\z")),
        }
    })
}

fn back_chars(s: &str, byte_pos: usize, n: usize) -> usize {
    if n == 0 || byte_pos == 0 {
        return byte_pos;
    }
    s[..byte_pos].char_indices().rev().nth(n - 1).map(|(i, _)| i).unwrap_or(0)
}

fn is_cap_follow(c: char) -> bool {
    matches!(
        c,
        '을' | '를' | '이' | '가' | '은' | '는' | '의' | '과' | '와' | '로' | '에' | '도' | '및' | ',' | '.' | ')' | '」'
    ) || is_space(c)
}

fn rm_ws(s: &str) -> String {
    s.chars().filter(|&c| !is_space(c)).collect()
}

pub fn value(s: &str) -> Result<Option<(&'static str, Q)>, ValueError> {
    let s = strip(s);
    let r = rxs();
    if let Some(c) = r.rate_full1.captures(s) {
        let d = krw(c.get(1).unwrap().as_str())?;
        if d.is_zero() {
            return Ok(None);
        }
        return Ok(Some(("rate", fraction_str(c.get(2).unwrap().as_str())? / q_int(d))));
    }
    if let Some(c) = r.rate_full2.captures(s) {
        return Ok(Some(("rate", fraction_str(c.get(1).unwrap().as_str())? / q_int(int(100)))));
    }
    if let Some(c) = r.won_full.captures(s) {
        return match krw(c.get(1).unwrap().as_str()) {
            Ok(v) => Ok(Some(("won", q_int(v)))),
            Err(_) => Ok(None),
        };
    }
    Ok(None)
}

pub type CapBound = (bool, bool, Q);
pub type CapHit = (&'static str, Vec<CapBound>, String, String);

pub fn caps_for(text: &str, what: &str) -> Result<Vec<CapHit>, ValueError> {
    let r = rxs();
    let w = rm_ws(what)
        .chars()
        .map(|c| regex::escape(&c.to_string()))
        .collect::<Vec<_>>()
        .join(r"\s*");
    let re = rx(&format!(
        r"({})\s*({})[^.]{{0,40}}?{}\s*{}",
        r.val_pat, r.phrase_pat, DELEG, w
    ));
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos <= text.len() {
        let Some(m) = re.captures_at(text, pos) else { break };
        let g0 = m.get(0).unwrap();
        let g0_start = g0.start();
        let g0_end = g0.end();
        if !char_at(text, g0_end).map_or(true, is_cap_follow) {
            if g0_start >= text.len() {
                break;
            }
            pos = next_boundary(text, g0_start);
            continue;
        }
        pos = g0_end.max(next_boundary(text, g0_start));

        let g = g0.as_str();
        let m_end_2_rel = m.get(2).unwrap().end() - g0_start;
        if let Some(last_del) = g.rfind("대통령령") {
            if last_del >= m_end_2_rel && g[m_end_2_rel..last_del].contains("대통령령") {
                continue;
            }
        }
        let Some(v) = value(m.get(1).unwrap().as_str())? else { continue };
        let g2 = m.get(2).unwrap().as_str();
        let Some((upper, strict)) = r.phrases.iter().find_map(|(prx, u, s)| prx.is_match(g2).then_some((*u, *s))) else {
            continue;
        };
        let mut bounds = vec![(upper, strict, v.1)];
        let mut start = g0_start;
        if upper {
            let win_start = back_chars(text, start, 40);
            let win = &text[win_start..start];
            if let Some(lo) = r.lo_bound.captures(win) {
                if let Some(lv) = value(lo.get(1).unwrap().as_str())? {
                    if lv.0 == v.0 {
                        bounds.insert(0, (false, lo.get(2).unwrap().as_str() == "초과", lv.1));
                        start = win_start + lo.get(0).unwrap().start();
                    }
                }
            }
        }
        let pre_start = back_chars(text, start, 40);
        let pre = rm_ws(&text[pre_start..start]);
        let ctext = sub(&r.ws_plus, &text[start..g0_end], |_| " ".to_string());
        out.push((v.0, bounds, ctext, pre));
    }
    Ok(out)
}

pub fn values(s: &str, law_pre: &str, kids: &[String]) -> Result<Result<Vec<(&'static str, Q, String)>, &'static str>, ValueError> {
    let r = rxs();
    let s = strip(&sub(&r.ws_plus, s, |_| " ".to_string())).to_string();
    let core = r.lead_core.replace(&s, "").into_owned();
    if let Some((k, q)) = value(&core)? {
        return Ok(Ok(vec![(k, q, s)]));
    }
    if let Some(m) = r.rate_of.captures(&core) {
        let base = rm_ws(m.get(1).unwrap().as_str());
        if !law_pre.ends_with(&format!("{base}의")) && !law_pre.ends_with(&base) {
            return Ok(Err("baseMismatch"));
        }
        if let Some((_, q)) = value(m.get(2).unwrap().as_str())? {
            return Ok(Ok(vec![("rate", q, s)]));
        }
    }
    if r.each.is_match(&s) {
        if kids.is_empty() {
            return Ok(Err("noItems"));
        }
        let mut out = Vec::with_capacity(kids.len());
        for t0 in kids {
            let t1 = sub(&r.ws_plus, t0, |_| " ".to_string());
            let t2 = sub(&r.tag_strip, &t1, |_| String::new());
            let t = strip(&t2).to_string();
            let Some((_, rhs)) = t.rsplit_once(':') else {
                return Ok(Err("itemNotValue"));
            };
            let sub_res = values(rhs, law_pre, &[])?;
            let Ok(vs) = sub_res else {
                return Ok(Err("itemNotValue"));
            };
            if vs.len() != 1 {
                return Ok(Err("itemNotValue"));
            }
            out.push((vs[0].0, vs[0].1.clone(), t));
        }
        return Ok(Ok(out));
    }
    Ok(Err("notSingleValue"))
}

pub type Loc = (BigInt, BigInt, BigInt);

pub fn loc(s: &str) -> Result<Loc, ValueError> {
    let clean = rm_ws(s);
    let m = rxs()
        .loc
        .captures(&clean)
        .ok_or_else(|| ValueError(format!("loc({s:?})")))?;
    let a1 = dec_int(m.get(1).unwrap().as_str())?;
    let a2 = match m.get(2) {
        Some(x) => dec_int(x.as_str())?,
        None => BigInt::zero(),
    };
    let art = a1 * 1000i64 + a2;
    let para = match m.get(3) {
        Some(x) => dec_int(x.as_str())?,
        None => BigInt::zero(),
    };
    let item = match m.get(4) {
        Some(x) => dec_int(x.as_str())? * 1000i64,
        None => BigInt::zero(),
    };
    Ok((art, para, item))
}

pub fn locstr(a: &BigInt, p: &BigInt, i: &BigInt) -> String {
    use num_integer::Integer;
    let (q, rem) = a.div_rem(&BigInt::from(1000));
    let mut s = format!("제{q}조");
    if !rem.is_zero() {
        s.push_str(&format!("의{rem}"));
    }
    if !p.is_zero() {
        s.push_str(&format!("제{p}항"));
    }
    if !i.is_zero() {
        s.push_str(&format!("제{}호", i / 1000i64));
    }
    s
}

#[derive(Clone, Debug)]
pub struct DefItem {
    pub what: String,
    pub where_loc: Option<Loc>,
    pub vtext: Option<String>,
    pub why: Option<&'static str>,
}

enum RefMatch {
    Law(String),
    Same(String, Option<String>, Option<String>),
}

pub fn definitions(text: &str) -> Result<Vec<DefItem>, ValueError> {
    let r = rxs();
    let mut out = Vec::new();
    let mut seg = 0usize;
    let mut prev: Option<Loc> = None;
    for q in r.quote.captures_iter(text) {
        let q0 = q.get(0).unwrap();
        let what = q.get(1).unwrap().as_str().to_string();
        let before = &text[seg..q0.start()];

        let mut best: Option<(usize, RefMatch)> = None;
        for m in r.lawref.finditer(before) {
            let end = m.get(0).unwrap().end();
            let g1 = m.get(1).unwrap().as_str().to_string();
            if best.as_ref().map_or(true, |(b, _)| end > *b) {
                best = Some((end, RefMatch::Law(g1)));
            }
        }
        for m in r.same.captures_iter(before) {
            let end = m.get(0).unwrap().end();
            let rm = RefMatch::Same(
                m.get(1).unwrap().as_str().to_string(),
                m.get(2).map(|x| x.as_str().to_string()),
                m.get(3).map(|x| x.as_str().to_string()),
            );
            if best.as_ref().map_or(true, |(b, _)| end > *b) {
                best = Some((end, rm));
            }
        }

        let mut other_end: Option<usize> = before.rfind('「').map(|i| i + '「'.len_utf8());
        for m in r.other_yong.finditer(before) {
            let end = m.get(0).unwrap().end();
            if other_end.map_or(true, |o| end > o) {
                other_end = Some(end);
            }
        }

        let mut where_loc: Option<Loc> = None;
        let mut why: Option<&'static str> = None;
        match best {
            None => why = Some("noLawRef"),
            Some((end, rm)) => {
                if other_end.map_or(false, |o| o > end) {
                    why = Some("otherRef");
                } else if before[end..].chars().count() > 60 {
                    why = Some("farRef");
                } else {
                    match rm {
                        RefMatch::Law(g1) => where_loc = Some(loc(&g1)?),
                        RefMatch::Same(k, p_opt, i_opt) => match &prev {
                            None => why = Some("noLawRef"),
                            Some((a, p, i)) => {
                                where_loc = Some(if k == "조" {
                                    let np = match p_opt {
                                        Some(s) => dec_int(&s)?,
                                        None => p.clone(),
                                    };
                                    let ni = match i_opt {
                                        Some(s) => dec_int(&s)? * 1000i64,
                                        None => BigInt::zero(),
                                    };
                                    (a.clone(), np, ni)
                                } else if k == "항" {
                                    let ni = match i_opt {
                                        Some(s) => dec_int(&s)? * 1000i64,
                                        None => BigInt::zero(),
                                    };
                                    (a.clone(), p.clone(), ni)
                                } else {
                                    (a.clone(), p.clone(), i.clone())
                                });
                            }
                        },
                    }
                }
            }
        }
        if where_loc.is_some() {
            prev = where_loc.clone();
        }
        let qend = q0.end();
        match r.tail.captures(&text[qend..]) {
            None => {
                out.push(DefItem { what, where_loc, vtext: None, why: Some(why.unwrap_or("defShape")) });
                seg = qend;
            }
            Some(tm) => {
                let vtext = Some(tm.get(1).unwrap().as_str().to_string());
                out.push(DefItem { what, where_loc, vtext, why });
                seg = qend + tm.get(0).unwrap().end();
            }
        }
    }
    Ok(out)
}

#[derive(Clone, Debug)]
pub struct Pair {
    pub law: serde_json::Value,
    pub law_name: String,
    pub law_loc: String,
    pub dec: serde_json::Value,
    pub dec_name: String,
    pub art: i64,
    pub para: i64,
    pub item: i64,
    pub sub: usize,
    pub what: String,
    pub kind: &'static str,
    pub upper: bool,
    pub strict: bool,
    pub cap: [BigInt; 2],
    pub val: [BigInt; 2],
    pub cap_text: String,
    pub val_text: String,
    pub ok: bool,
}

fn id_to_j(v: &serde_json::Value) -> J {
    match v {
        serde_json::Value::String(s) => J::Str(s.clone()),
        serde_json::Value::Number(n) => J::I(n.as_i64().expect("법령 id")),
        v => panic!("법령 id: {v}"),
    }
}

pub fn pair_json(p: &Pair) -> J {
    J::Obj(vec![
        ("law", id_to_j(&p.law)),
        ("law_name", J::s(&p.law_name)),
        ("law_loc", J::s(&p.law_loc)),
        ("dec", id_to_j(&p.dec)),
        ("dec_name", J::s(&p.dec_name)),
        ("art", J::I(p.art)),
        ("para", J::I(p.para)),
        ("item", J::I(p.item)),
        ("sub", J::I(p.sub as i64)),
        ("what", J::s(&p.what)),
        ("kind", J::s(p.kind)),
        ("upper", J::Bool(p.upper)),
        ("strict", J::Bool(p.strict)),
        ("cap", J::Arr(vec![J::Int(p.cap[0].clone()), J::Int(p.cap[1].clone())])),
        ("val", J::Arr(vec![J::Int(p.val[0].clone()), J::Int(p.val[1].clone())])),
        ("cap_text", J::s(&p.cap_text)),
        ("val_text", J::s(&p.val_text)),
        ("ok", J::Bool(p.ok)),
    ])
}

pub fn scan(laws: &[Law]) -> Result<(Vec<Pair>, BTreeMap<String, usize>), ValueError> {
    let mut by_name: HashMap<&str, &Law> = HashMap::new();
    for l in laws {
        by_name.insert(l.name.as_str(), l);
    }
    let mut punits_cache: HashMap<usize, Vec<(i64, i64, i64, String)>> = HashMap::new();
    let ptr_map: HashMap<*const Law, usize> = laws.iter().enumerate().map(|(i, l)| (l as *const Law, i)).collect();

    let mut pairs = Vec::new();
    let mut why: BTreeMap<String, usize> = BTreeMap::new();
    for dec in laws {
        if dec.is_context() || !dec.name.ends_with("시행령") {
            continue;
        }
        let p_key = strip(&dec.name[..dec.name.len() - "시행령".len()]);
        let Some(&parent) = by_name.get(p_key) else { continue };
        let pidx = ptr_map[&(parent as *const Law)];
        let punits = punits_cache.entry(pidx).or_insert_with(|| units(parent));
        let dunits = units(dec);
        for (art, para, item, text) in &dunits {
            for def in definitions(text)? {
                if let Some(bad) = def.why {
                    *why.entry(bad.to_string()).or_default() += 1;
                    continue;
                }
                let (la, lp, li) = def.where_loc.unwrap();
                let vtext = def.vtext.as_deref().unwrap_or("");
                let mut cs = Vec::new();
                for u in punits.iter() {
                    let ua = BigInt::from(u.0);
                    let up = BigInt::from(u.1);
                    let ui = BigInt::from(u.2);
                    if ua == la && (lp.is_zero() || up == lp) && (li.is_zero() || ui == li) {
                        cs.extend(caps_for(&u.3, &def.what)?);
                    }
                }
                if cs.is_empty() {
                    *why.entry("noCap".to_string()).or_default() += 1;
                    continue;
                }
                if cs.len() > 1 {
                    *why.entry("ambiguousCap".to_string()).or_default() += 1;
                    continue;
                }
                let (kind, bounds, ctext, pre) = cs.into_iter().next().unwrap();
                let mut kids: Vec<String> = if *item == 0 {
                    dunits
                        .iter()
                        .filter(|u| u.0 == *art && u.1 == *para && u.2 != 0 && u.2 % 1000 == 0)
                        .map(|u| u.3.clone())
                        .collect()
                } else {
                    Vec::new()
                };
                if *item == 0 && dunits.iter().any(|u| u.0 == *art && u.1 == *para && u.2 % 1000 != 0) {
                    kids.clear();
                }
                let vs = match values(vtext, &pre, &kids)? {
                    Ok(v) => v,
                    Err(reason) => {
                        *why.entry(reason.to_string()).or_default() += 1;
                        continue;
                    }
                };
                if vs.iter().any(|v| v.0 != kind) {
                    *why.entry("kindMismatch".to_string()).or_default() += 1;
                    continue;
                }
                let multi = vs.len() > 1;
                let law_loc = locstr(&la, &lp, &li);
                for (j, (_, v, vt)) in vs.into_iter().enumerate() {
                    for &(upper, strict, ref cap) in &bounds {
                        let ok = if upper {
                            if strict { v < *cap } else { v <= *cap }
                        } else if strict {
                            v > *cap
                        } else {
                            v >= *cap
                        };
                        pairs.push(Pair {
                            law: parent.id.clone(),
                            law_name: parent.name.clone(),
                            law_loc: law_loc.clone(),
                            dec: dec.id.clone(),
                            dec_name: dec.name.clone(),
                            art: *art,
                            para: *para,
                            item: *item,
                            sub: if multi { j + 1 } else { 0 },
                            what: def.what.clone(),
                            kind,
                            upper,
                            strict,
                            cap: [cap.numer().clone(), cap.denom().clone()],
                            val: [v.numer().clone(), v.denom().clone()],
                            cap_text: ctext.clone(),
                            val_text: vt.clone(),
                            ok,
                        });
                    }
                }
            }
        }
    }
    Ok((pairs, why))
}

pub fn fmt(kind: &str, q: &Q) -> String {
    if kind == "won" {
        return format!("{}원", commas(&q.to_integer()));
    }
    format!("{}%", f64_g(q_f64(&(q * q_int(int(100))))))
}

fn lean_item(p: &Pair) -> String {
    let b = |x: bool| if x { "true" } else { "false" };
    format!(
        "⟨{}, {}, {}, {}, {}, {}⟩",
        p.val[0],
        p.val[1],
        p.cap[0],
        p.cap[1],
        b(p.upper),
        b(p.strict)
    )
}

pub fn emit(pairs: &[Pair], out: &Path) -> Vec<String> {
    if pairs.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![
        "import KLawC.Core".to_string(),
        String::new(),
        "/-! 법률이 한도를 정해 위임한 값을 시행령이 채운 짝. 생성됨: 손으로 고치지 말 것. -/".to_string(),
        "namespace KLawC.Caps".to_string(),
        "open KLawC.Cap".to_string(),
        String::new(),
    ];
    for (k, p) in pairs.iter().enumerate() {
        let vt60 = prefix_chars(&p.val_text, 60);
        let ct60 = prefix_chars(&p.cap_text, 60);
        lines.push(format!(
            "/-- {} {}: \"대통령령으로 정하는 {}\" = {} → {} {} {} -/",
            lean_doc(&p.dec_name),
            artlabel(p.art),
            lean_doc(&p.what),
            lean_doc(vt60),
            lean_doc(&p.law_name),
            p.law_loc,
            lean_doc(ct60)
        ));
        lines.push(format!("def c{k} : Item := {}", lean_item(p)));
    }
    let kept = pairs
        .iter()
        .enumerate()
        .filter(|(_, p)| p.ok)
        .map(|(k, _)| format!("c{k}"))
        .collect::<Vec<_>>()
        .join(", ");
    lines.push(format!("\ndef kept : List Item := [{kept}]"));
    lines.push("/-- 짝지은 위임 가운데 시행령이 법률의 한도를 지킨 것 전부. -/".to_string());
    lines.push("theorem kept_ok : kept.all Item.ok = true := by decide +kernel\n".to_string());
    for (k, p) in pairs.iter().enumerate() {
        if p.ok {
            continue;
        }
        let rel = if p.upper {
            if p.strict { "<" } else { "≤" }
        } else if p.strict {
            ">"
        } else {
            "≥"
        };
        let vq = Q::new(p.val[0].clone(), p.val[1].clone());
        let cq = Q::new(p.cap[0].clone(), p.cap[1].clone());
        lines.push(format!(
            "/-- [delegationCapExceeded] {} {}: \"대통령령으로 정하는 {}\" = {}, 법률 {} 한도 {rel} {} -/",
            lean_doc(&p.dec_name),
            artlabel(p.art),
            lean_doc(&p.what),
            fmt(p.kind, &vq),
            p.law_loc,
            fmt(p.kind, &cq)
        ));
        lines.push(format!("theorem over_{k} : c{k}.wf = true ∧ c{k}.ok = false := by decide +kernel\n"));
    }
    lines.push("end KLawC.Caps\n".to_string());
    write_if_changed(&out.join("lean").join("KLawC").join("Caps.lean"), &lines.join("\n"));
    vec!["KLawC.Caps".to_string()]
}

pub fn run(laws: &[Law], out: &Path, emit_lean: bool) -> Result<(Vec<Pair>, BTreeMap<String, usize>, Vec<String>), ValueError> {
    let (pairs, why) = scan(laws)?;
    let f = File::create(out.join("caps.jsonl")).expect("caps.jsonl 을 만들지 못함");
    let mut w = BufWriter::new(f);
    for p in &pairs {
        writeln!(w, "{}", pair_json(p).dumps()).expect("caps.jsonl 쓰기 실패");
    }
    w.flush().expect("caps.jsonl flush 실패");
    let mods = if emit_lean { emit(&pairs, out) } else { Vec::new() };
    Ok((pairs, why, mods))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::law::{Article, Item, Para};
    use serde_json::json;

    fn q(n: i64, d: i64) -> Q {
        Q::new(BigInt::from(n), BigInt::from(d))
    }

    #[test]
    fn value_cases() {
        assert_eq!(value("100분의 10").unwrap(), Some(("rate", q(1, 10))));
        assert_eq!(value("1,000분의 1.5").unwrap(), Some(("rate", q(3, 2000))));
        assert_eq!(value("50퍼센트").unwrap(), Some(("rate", q(1, 2))));
        assert_eq!(value("50%").unwrap(), Some(("rate", q(1, 2))));
        assert_eq!(value("30억원").unwrap(), Some(("won", q(3_000_000_000, 1))));
        assert_eq!(value("다음 각 호의 구분에 따른 비율").unwrap(), None);
        assert_eq!(value("0분의 10").unwrap(), None);
    }

    #[test]
    fn caps_for_cases() {
        let t = "자산의 100분의 30의 범위에서 대통령령으로 정하는 비율 이상을 보유하여야 한다.";
        assert_eq!(
            caps_for(t, "비율").unwrap(),
            vec![("rate", vec![(true, false, q(3, 10))], "100분의 30의 범위에서 대통령령으로 정하는 비율".into(), "자산의".into())]
        );
        assert_eq!(
            caps_for("100분의 5 이상의 범위에서 대통령령으로 정하는 비율", "비율").unwrap()[0].1,
            vec![(false, false, q(1, 20))]
        );
        assert_eq!(
            caps_for("100분의 50을 초과하는 범위에서 대통령령으로 정하는 비율", "비율").unwrap()[0].1,
            vec![(false, true, q(1, 2))]
        );
        assert_eq!(
            caps_for("1천만원 이상 5천만원 이하의 범위에서 대통령령으로 정하는 금액", "금액").unwrap()[0].1,
            vec![(false, false, q(10_000_000, 1)), (true, false, q(50_000_000, 1))]
        );
        assert_eq!(
            caps_for("100분의 10 이상으로서 대통령령이 정하는 비율", "비율").unwrap()[0].1,
            vec![(false, false, q(1, 10))]
        );
        assert!(caps_for("100분의 30의 범위에서 대통령령으로 정하는 기준과 대통령령으로 정하는 비율", "비율").unwrap().is_empty());
        assert!(caps_for("100분의 30의 범위에서 대통령령으로 정하는 비율등", "비율").unwrap().is_empty());
    }

    #[test]
    fn values_cases() {
        assert_eq!(values("연 100분의 20", "", &[]).unwrap(), Ok(vec![("rate", q(1, 5), "연 100분의 20".into())]));
        assert_eq!(values("자기자본의 100분의 25", "은행의자기자본의", &[]).unwrap().unwrap()[0].1, q(1, 4));
        assert_eq!(values("자기자본의 100분의 25", "총자산의", &[]).unwrap(), Err("baseMismatch"));
        let kids = vec!["1. 국가산업단지: 100분의 50 ".to_string(), "2. 농공단지: 100분의 60".to_string()];
        let rs: Vec<Q> = values("다음 각 호의 구분에 따른 비율", "", &kids).unwrap().unwrap().into_iter().map(|v| v.1).collect();
        assert_eq!(rs, vec![q(1, 2), q(3, 5)]);
        let bad = vec!["1. 가: 100분의 50".to_string(), "2. 나: 조례로 정하는 비율".to_string()];
        assert_eq!(values("다음 각 호의 구분에 따른 비율", "", &bad).unwrap(), Err("itemNotValue"));
    }

    #[test]
    fn definitions_and_loc() {
        let d = definitions("① 법 제5조제4항에서 \"대통령령으로 정하는 금액\"이란 1억원을 말하며, 같은 조 제5항에서 \"대통령령으로 정하는 비율\"이란 1천분의 1을 말한다.").unwrap();
        assert_eq!(d.len(), 2);
        assert_eq!((d[0].what.as_str(), &d[0].where_loc, d[0].vtext.as_deref()), ("금액", &Some((BigInt::from(5000), BigInt::from(4), BigInt::zero())), Some("1억원")));
        assert_eq!((d[1].what.as_str(), &d[1].where_loc, d[1].vtext.as_deref()), ("비율", &Some((BigInt::from(5000), BigInt::from(5), BigInt::zero())), Some("1천분의 1")));
        let d2 = definitions("법 제12조제1항에 따른 \"대통령령으로 정하는 비율\"은 100분의 31로 한다.").unwrap();
        assert_eq!((d2[0].what.as_str(), &d2[0].where_loc, d2[0].vtext.as_deref()), ("비율", &Some((BigInt::from(12000), BigInt::from(1), BigInt::zero())), Some("100분의 31")));
        let d3 = definitions("「보상준용법」 제32조에서 \"대통령령으로 정하는 금액\"이란 1억원을 말한다.").unwrap();
        assert_eq!(d3[0].why, Some("noLawRef"));
        let d4 = definitions("법 제3조에서 \"대통령령으로 정하는 기관\"이란 다음 각 호의 기관을 말한다.").unwrap();
        assert_eq!(d4[0].where_loc, Some((BigInt::from(3000), BigInt::zero(), BigInt::zero())));
        assert_eq!(d4[0].vtext.as_deref(), Some("다음 각 호의 기관"));
        assert_eq!(loc("제12조의2제4항제1호").unwrap(), (BigInt::from(12002), BigInt::from(4), BigInt::from(1000)));
    }

    #[test]
    fn scan_over_cap_sample() {
        let parent = Law {
            id: json!("001"),
            name: "가법".into(),
            context: json!(false),
            effective: json!("20260101"),
            articles: vec![Article {
                code: 5000,
                title: None,
                text: "제5조 100분의 30의 범위에서 대통령령으로 정하는 비율로 한다.".into(),
                deleted: json!(false),
                paras: vec![],
            }],
        };
        let dec = Law {
            id: json!("002"),
            name: "가법 시행령".into(),
            context: json!(false),
            effective: json!("20260101"),
            articles: vec![Article {
                code: 3000,
                title: None,
                text: "제3조".into(),
                deleted: json!(false),
                paras: vec![Para {
                    no: 1,
                    text: "① 법 제5조에서 \"대통령령으로 정하는 비율\"이란 100분의 50을 말한다.".into(),
                    deleted: json!(false),
                    items: Vec::<Item>::new(),
                }],
            }],
        };
        let (pairs, why) = scan(&[parent, dec]).unwrap();
        assert!(why.is_empty());
        assert_eq!(pairs.len(), 1);
        assert!(!pairs[0].ok);
    }
}
