//! ksemcheck.quantities_ex / quantities / mask_nonbounds / qual_template / qual_window 포팅.
use crate::py::{py_int, pyre, strip_all_ws};
use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::{One, Signed, Zero};
use regex::Regex;
use std::sync::OnceLock;

pub struct Rx {
    pub qty: Regex,
    ratio: Regex,
    date: Regex,
    rate: Regex,
    period_after: Regex,
    period_before: Regex,
    paren: Regex,
    ym: Regex,
    eok: Regex,
    man: Regex,
    frac: Regex,
}

const NUM: &str = r"(\d+(?:,\d{3})*(?:\.\d+)?)";

pub fn rx() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| Rx {
        qty: pyre(&format!(
            r"{NUM}\s*(년|개월|월|주|일|시간|분|억\s*원|천만\s*원|백만\s*원|만\s*원|천\s*원|원|명|퍼센트|%)\s*(이내|이상|이하|미만|초과|까지|전까지)?"
        )),
        ratio: pyre(r"(\d+)\s*분의\s*(\d+)\s*(이상|이하|미만|초과)?"),
        date: pyre(concat!(
            r"\d{4}\s*년(?:\s*\d{1,2}\s*월)?(?:\s*\d{1,2}\s*일)?|\d{1,2}\s*월\s*\d{1,2}\s*일|",
            r"\d{1,2}\s*월\s*(?:말일?|초|중|분)|(?:매년|매월|매분기)\s*\d{1,2}\s*(?:월|일)"
        )),
        rate: pyre(r"\d+\s*(?:주일|주|일|개월|월|년|시간)\s*(?:에|당|마다)?\s*[\d,.]+\s*(?:시간|분|일|회|명|원|만원)"),
        // PERIOD_AFTER.match(text, pos): 자리에 붙여 맞춘다
        period_after: pyre(r"^\s*(?:이내|이상|이하)?\s*마다"),
        // PERIOD_BEFORE.search(text, 0, end): '매\s*$' 는 끝(또는 끝 줄바꿈 앞)에서 맞는다. \s 가 줄바꿈을 먹으므로 \z 와 같다
        period_before: pyre(r"매\s*\z"),
        paren: pyre(r"\([^()]*\)"),
        ym: pyre(r"(\d+)\s*년\s*(\d+)\s*개월"),
        eok: pyre(r"(\d+)\s*억\s*(\d+)\s*천만\s*원"),
        man: pyre(r"(\d+)\s*만\s*(\d+)\s*천\s*원"),
        frac: pyre(r"(\d+)\s*⁄\s*(\d+)\s*(이상|이하|미만|초과)?"),
    })
}

pub fn mask_nonbounds(text: &str) -> String {
    let r = rx();
    let mut text = r.date.replace_all(text, " ").into_owned();
    text = r.rate.replace_all(&text, " ").into_owned();
    loop {
        let next = r.paren.replace_all(&text, " ").into_owned();
        if next == text {
            return text;
        }
        text = next;
    }
}

/// (lo, hi, lo_open, hi_open), hi None = 열림
pub type Iv = (BigRational, Option<BigRational>, bool, bool);

fn unit(u: &str) -> Option<(&'static str, Option<u64>)> {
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

/// Fraction("123.45") (쉼표는 지운 뒤)
fn frac_of(s: &str) -> BigRational {
    match s.split_once('.') {
        None => BigRational::from_integer(py_int(s)),
        Some((a, b)) => {
            let num = py_int(&format!("{a}{b}"));
            let den = num_traits::pow(BigInt::from(10), b.chars().count());
            BigRational::new(num, den)
        }
    }
}

fn put(out: &mut Vec<(&'static str, Iv)>, kind: &'static str, lo: BigRational, hi: Option<BigRational>, lo_o: bool, hi_o: bool) {
    let (mut lo, mut hi, mut lo_o, mut hi_o) = (lo, hi, lo_o, hi_o);
    if let Some(pos) = out.iter().position(|(k, _)| *k == kind) {
        let (plo, phi, plo_o, phi_o) = out[pos].1.clone();
        if lo > plo {
        } else if plo > lo {
            lo = plo;
            lo_o = plo_o;
        } else {
            lo_o = lo_o || plo_o;
        }
        match (&phi, &hi) {
            (None, _) => {}
            (Some(_), None) => { hi = phi; hi_o = phi_o; }
            (Some(p), Some(h)) => {
                if h < p {
                } else if p < h {
                    hi = phi; hi_o = phi_o;
                } else {
                    hi_o = hi_o || phi_o;
                }
            }
        }
        out[pos].1 = (lo, hi, lo_o, hi_o);
    } else {
        out.push((kind, (lo, hi, lo_o, hi_o)));
    }
}

pub fn quantities_ex(text: &str) -> Vec<(&'static str, Iv)> {
    let r = rx();
    let text = r.ratio.replace_all(text, |c: &regex::Captures| c[0].replace("분의", "⁄")).into_owned();
    let text = mask_nonbounds(&text);
    let text = r.ym.replace_all(&text, |c: &regex::Captures| format!("{}개월", py_int(&c[1]) * 12 + py_int(&c[2]))).into_owned();
    let text = r.eok.replace_all(&text, |c: &regex::Captures| format!("{}천만원", py_int(&c[1]) * 10 + py_int(&c[2]))).into_owned();
    let text = r.man.replace_all(&text, |c: &regex::Captures| format!("{}천원", py_int(&c[1]) * 10 + py_int(&c[2]))).into_owned();
    let mut out: Vec<(&'static str, Iv)> = Vec::new();
    let mut exact: Vec<(&'static str, u32)> = Vec::new();
    let zero = || BigRational::zero();
    for m in r.qty.captures_iter(&text) {
        let all = m.get(0).unwrap();
        if r.period_after.is_match(&text[all.end()..]) || r.period_before.is_match(&text[..all.start()]) {
            continue;
        }
        let mut v = frac_of(&m[1].replace(',', ""));
        let u = strip_all_ws(&m[2]);
        let (kind, mul) = unit(&u).expect("UNIT 표에 없는 단위");
        v = match mul {
            None => v / BigRational::from_integer(BigInt::from(100)),
            Some(k) => v * BigRational::from_integer(BigInt::from(k)),
        };
        let rel = m.get(3).map(|x| x.as_str());
        let (mut lo, mut hi) = match rel {
            None => (v.clone(), Some(v.clone())),
            Some("이상") | Some("초과") => (v.clone(), None),
            _ => (zero(), Some(v.clone())),
        };
        let (mut lo_o, mut hi_o) = (rel == Some("초과"), rel == Some("미만"));
        if matches!(rel, Some("미만") | Some("초과")) && kind == "person" && v.denom().is_one() {
            if rel == Some("미만") {
                if v.is_positive() {
                    hi = hi.map(|h| h - BigRational::one());
                    hi_o = false;
                }
                // "0명 미만" 등은 [0, 0) 으로 유지해 음수 경계(-1) 방출을 막는다 (#535).
            } else {
                lo = lo + BigRational::one();
                lo_o = false;
            }
        }
        if rel.is_none() {
            match exact.iter_mut().find(|(k, _)| *k == kind) {
                Some(e) => e.1 += 1,
                None => exact.push((kind, 1)),
            }
        }
        put(&mut out, kind, lo, hi, lo_o, hi_o);
    }
    for m in r.frac.captures_iter(&text) {
        let den = py_int(&m[1]);
        let num = py_int(&m[2]);
        let rel = m.get(3).map(|x| x.as_str());
        if den.is_zero() {
            continue;
        }
        let v = BigRational::new(num, den);
        let (lo, hi) = match rel {
            None => (v.clone(), Some(v.clone())),
            Some("이상") | Some("초과") => (v.clone(), None),
            _ => (zero(), Some(v.clone())),
        };
        put(&mut out, "ratio", lo, hi, rel == Some("초과"), rel == Some("미만"));
    }
    out.into_iter()
        .filter(|(k, (lo, hi, lo_o, hi_o))| {
            let ex = exact.iter().find(|(e, _)| e == k).map_or(0, |e| e.1);
            ex < 2 && match hi {
                None => true,
                Some(h) => lo < h || (lo == h && !lo_o && !hi_o),
            }
        })
        .collect()
}

/// quantities(): 닫힌 구간만
pub fn quantities(text: &str) -> Vec<(&'static str, (BigRational, Option<BigRational>))> {
    quantities_ex(text)
        .into_iter()
        .filter(|(_, (_, _, lo_o, hi_o))| !lo_o && !hi_o)
        .map(|(k, (lo, hi, _, _))| (k, (lo, hi)))
        .collect()
}

pub fn qual_template(q: &str) -> String {
    rx().qty.replace_all(q, "#").into_owned()
}

pub type Win = (BigInt, Option<BigInt>);

/// qual_window: 정수 구간만, 하나라도 정수가 아니면 빈 것
pub fn qual_window(q: &str) -> Vec<(&'static str, Win)> {
    let mut out = Vec::new();
    for (kind, (lo, hi)) in quantities(q) {
        if !lo.denom().is_one() || hi.as_ref().is_some_and(|h| !h.denom().is_one()) {
            return Vec::new();
        }
        out.push((kind, (lo.to_integer(), hi.map(|h| h.to_integer()))));
    }
    out
}

pub fn window_witness(wa: &Win, wb: &Win) -> Option<BigInt> {
    let ((la, ha), (lb, hb)) = (wa, wb);
    if la < lb {
        return Some(la.clone());
    }
    if let Some(hb) = hb {
        if ha.as_ref().is_none_or(|ha| ha > hb) {
            let t = std::cmp::max(la.clone(), hb + 1);
            return if ha.as_ref().is_none_or(|ha| &t <= ha) { Some(t) } else { None };
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_person_under_does_not_produce_negative_bound() {
        // "0명 미만" 은 [0, 0) 으로 유지해 음수 상한(-1)을 만들지 않아야 한다 (#535).
        assert!(quantities("0명 미만인 경우").is_empty());
        // "5명 미만" 은 기존과 같이 [0, 4] 로 정규화한다.
        let qs = quantities("5명 미만인 경우");
        assert_eq!(qs.len(), 1);
        assert_eq!(qs[0].0, "person");
        assert_eq!((qs[0].1).0, BigRational::zero());
        assert_eq!((qs[0].1).1, Some(BigRational::from_integer(BigInt::from(4))));
    }
}
