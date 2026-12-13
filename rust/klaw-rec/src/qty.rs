//! `quantities_ex` 와 `mask_nonbounds` (분수는 파이썬 Fraction 처럼 늘 기약분수, 크기 제한 없음).

use crate::text::rx;
use crate::util::*;
use indexmap::IndexMap;
use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::{One, Zero};

pub type Q = BigRational;

#[derive(Clone, Debug)]
pub struct Iv {
    pub lo: Q,
    pub hi: Option<Q>,
    pub lo_o: bool,
    pub hi_o: bool,
}

fn mask_nonbounds(text: &str) -> String {
    let r = rx();
    let mut t = r.date.sub(text, " ");
    t = r.rate.sub(&t, " ");
    loop {
        let n = r.paren.sub(&t, " ");
        if n == t {
            return t;
        }
        t = n;
    }
}

/// `Fraction("123.45")` (쉼표를 뺀 `\d+(?:\.\d+)?`)
fn frac_of(s_: &str) -> Q {
    match s_.split_once('.') {
        None => Q::from_integer(py_int(s_)),
        Some((a, b)) => {
            let num = py_int(&format!("{a}{b}"));
            let den = num_traits::pow(BigInt::from(10), b.chars().count());
            Q::new(num, den)
        }
    }
}

/// `PERIOD_AFTER.match(text, pos)`: `\s*(?:이내|이상|이하)?\s*마다`
fn period_after(text: &str, pos: usize) -> bool {
    let mut t = text[pos..].trim_start_matches(klaw_xml::py::is_space);
    for w in ["이내", "이상", "이하"] {
        if let Some(x) = t.strip_prefix(w) {
            t = x;
            break;
        }
    }
    t.trim_start_matches(klaw_xml::py::is_space).starts_with("마다")
}

/// `PERIOD_BEFORE.search(text, 0, end)`: `매\s*$` (endpos 가 끝)
fn period_before(text: &str, end: usize) -> bool {
    text[..end].trim_end_matches(klaw_xml::py::is_space).ends_with('매')
}

fn unit(u: &str) -> Option<(&'static str, Option<i64>)> {
    Some(match u {
        "년" => ("month", Some(12)),
        "개월" | "월" => ("month", Some(1)),
        "주" => ("day", Some(7)),
        "일" => ("day", Some(1)),
        "시간" => ("minute", Some(60)),
        "분" => ("minute", Some(1)),
        "억원" => ("won", Some(100_000_000)),
        "천만원" => ("won", Some(10_000_000)),
        "백만원" => ("won", Some(1_000_000)),
        "만원" => ("won", Some(10_000)),
        "천원" => ("won", Some(1000)),
        "원" => ("won", Some(1)),
        "명" => ("person", Some(1)),
        "퍼센트" | "%" => ("ratio", None),
        _ => return None,
    })
}

fn put(out: &mut IndexMap<&'static str, Iv>, kind: &'static str, mut iv: Iv) {
    if let Some(p) = out.get(kind) {
        if iv.lo > p.lo {
        } else if p.lo > iv.lo {
            iv.lo = p.lo.clone();
            iv.lo_o = p.lo_o;
        } else {
            iv.lo_o = iv.lo_o || p.lo_o;
        }
        match (&p.hi, &iv.hi) {
            (None, _) => {}
            (Some(ph), None) => {
                iv.hi = Some(ph.clone());
                iv.hi_o = p.hi_o;
            }
            (Some(ph), Some(h)) => {
                if h < ph {
                } else if ph < h {
                    iv.hi = Some(ph.clone());
                    iv.hi_o = p.hi_o;
                } else {
                    iv.hi_o = iv.hi_o || p.hi_o;
                }
            }
        }
    }
    out.insert(kind, iv);
}

/// `quantities_ex(text)` → (남긴 구간, 버린 구간 수)
pub fn quantities_ex(text: &str) -> R<(Vec<(&'static str, Iv)>, i64)> {
    let r = rx();
    let mut out: IndexMap<&'static str, Iv> = IndexMap::new();
    let t = r.ratio.sub_with(text, |m| m.get(0).unwrap().as_str().replace("분의", "⁄"));
    let t = mask_nonbounds(&t);
    let t = r.comp_ym.sub_with(&t, |m| {
        format!("{}개월", py_int(m.get(1).unwrap().as_str()) * 12 + py_int(m.get(2).unwrap().as_str()))
    });
    let t = r.comp_eok.sub_with(&t, |m| {
        format!("{}천만원", py_int(m.get(1).unwrap().as_str()) * 10 + py_int(m.get(2).unwrap().as_str()))
    });
    let t = r.comp_man.sub_with(&t, |m| {
        format!("{}천원", py_int(m.get(1).unwrap().as_str()) * 10 + py_int(m.get(2).unwrap().as_str()))
    });
    let mut exact: IndexMap<&'static str, i64> = IndexMap::new();
    let zero = Q::zero();
    for m in r.qty.captures_all(&t) {
        let m0 = m.get(0).unwrap();
        if period_after(&t, m0.end()) || period_before(&t, m0.start()) {
            continue;
        }
        let mut v = frac_of(&m.get(1).unwrap().as_str().replace(',', ""));
        let u = norm(m.get(2).unwrap().as_str());
        let (kind, mul) = unit(&u).ok_or_else(|| format!("KeyError: '{u}'"))?;
        v = match mul {
            None => v / Q::from_integer(BigInt::from(100)),
            Some(k) => v * Q::from_integer(BigInt::from(k)),
        };
        let rel = m.get(3).map(|x| x.as_str());
        let (mut lo, mut hi) = match rel {
            None => (v.clone(), Some(v.clone())),
            Some("이상") | Some("초과") => (v.clone(), None),
            Some(_) => (zero.clone(), Some(v.clone())),
        };
        let (mut lo_o, mut hi_o) = (rel == Some("초과"), rel == Some("미만"));
        if matches!(rel, Some("미만") | Some("초과")) && kind == "person" && v.denom().is_one() {
            if rel == Some("미만") {
                hi = hi.map(|h| h - Q::one());
            } else {
                lo = lo + Q::one();
            }
            lo_o = false;
            hi_o = false;
        }
        if rel.is_none() {
            *exact.entry(kind).or_insert(0) += 1;
        }
        put(&mut out, kind, Iv { lo, hi, lo_o, hi_o });
    }
    for m in r.ratio2.captures_all(&t) {
        let den = py_int(m.get(1).unwrap().as_str());
        let num = py_int(m.get(2).unwrap().as_str());
        let rel = m.get(3).map(|x| x.as_str());
        if den.is_zero() {
            continue;
        }
        let v = Q::new(num, den);
        let (lo, hi) = match rel {
            None => (v.clone(), Some(v.clone())),
            Some("이상") | Some("초과") => (v.clone(), None),
            Some(_) => (zero.clone(), Some(v.clone())),
        };
        put(&mut out, "ratio", Iv { lo, hi, lo_o: rel == Some("초과"), hi_o: rel == Some("미만") });
    }
    let n_all = out.len() as i64;
    let kept: Vec<(&'static str, Iv)> = out
        .into_iter()
        .filter(|(k, v)| {
            exact.get(k).copied().unwrap_or(0) < 2
                && match &v.hi {
                    None => true,
                    Some(h) => v.lo < *h || (v.lo == *h && !v.lo_o && !v.hi_o),
                }
        })
        .collect();
    let dropped = n_all - kept.len() as i64;
    Ok((kept, dropped))
}
