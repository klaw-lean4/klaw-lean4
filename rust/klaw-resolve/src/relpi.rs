//! `REL_PI` 를 손으로 옮긴 것.
//!
//! ```text
//! (?P<same>(?:같은|이|동)\s?(?:조|항)\s*)?
//! (?:제(?P<p>\d+)항(?:\s*제(?P<i>\d+)호(?:의(?P<ib>\d+))?(?:\s*(?P<m1>[가-하])목)?)?
//!   |(?<![\d항])제(?P<i2>\d+)호(?:의(?P<ib2>\d+))?(?:\s*(?P<m2>[가-하])목)?)
//! (?!\s*(?:의\s*\d+\s*)?(?:서식|증|표))
//! ```
//!
//! 뒤보기와 끝의 부정 앞보기가 있어 Rust regex 로 옮길 수 없다. 앞보기가 실패하면 파이썬은 되돌아가
//! 더 짧은 후보를 고르므로(예: `제1항제2호서식` 은 `제1항` 으로, `제3호의12표` 는 `제3호의1` 로 맞는다),
//! 시작 자리마다 파이썬 역추적과 같은 우선순위로 후보를 차례로 만들고 앞보기를 통과한 첫 후보를 고른다.
//! 위치는 모두 글자(코드포인트) 단위다.

use klaw_xml::py::{is_decimal, is_space};

pub const GANADA: &str = "가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허";

#[derive(Clone, Copy, Debug, Default)]
pub struct Span(pub usize, pub usize);

#[derive(Debug, Default)]
pub struct RelPi {
    pub start: usize,
    pub end: usize,
    pub same: Option<Span>,
    pub p: Option<Span>,
    pub i: Option<Span>,
    pub ib: Option<Span>,
    pub m1: Option<usize>,
    pub i2: Option<Span>,
    pub ib2: Option<Span>,
    pub m2: Option<usize>,
}

fn at(t: &[char], k: usize) -> Option<char> {
    t.get(k).copied()
}

fn skip_ws(t: &[char], mut k: usize) -> usize {
    while k < t.len() && is_space(t[k]) {
        k += 1;
    }
    k
}

fn digits(t: &[char], mut k: usize) -> usize {
    while k < t.len() && is_decimal(t[k]) {
        k += 1;
    }
    k
}

fn is_ganada(c: char) -> bool {
    GANADA.contains(c)
}

/// `(?:\s*X목)?` 를 시도: 맞으면 (끝, X 자리).
fn mok_at(t: &[char], k: usize) -> Option<(usize, usize)> {
    let j = skip_ws(t, k);
    if at(t, j).map_or(false, is_ganada) && at(t, j + 1) == Some('목') {
        Some((j + 2, j))
    } else {
        None
    }
}

/// 끝의 부정 앞보기 `\s*(?:의\s*\d+\s*)?(?:서식|증|표)` 가 e 에서 맞는가.
fn la(t: &[char], e: usize) -> bool {
    let k = skip_ws(t, e);
    let tail = |j: usize| -> bool {
        match at(t, j) {
            Some('증') | Some('표') => true,
            Some('서') => at(t, j + 1) == Some('식'),
            _ => false,
        }
    };
    if at(t, k) == Some('의') {
        let j = skip_ws(t, k + 1);
        let d = digits(t, j);
        if d > j && tail(skip_ws(t, d)) {
            return true;
        }
    }
    tail(k)
}

/// `제N호(?:의M)?(?:\s*X목)?` 꼴의 후보(역추적 순서). q 는 `제` 의 자리, 앞부분은 이미 맞았다.
/// 돌려주는 것: (끝, 호 숫자, 의 숫자, 목 자리).
fn ho_cands(t: &[char], q: usize) -> Vec<(usize, Span, Option<Span>, Option<usize>)> {
    let mut out = Vec::new();
    if at(t, q) != Some('제') {
        return out;
    }
    let d = digits(t, q + 1);
    if d == q + 1 || at(t, d) != Some('호') {
        return out;
    }
    let num = Span(q + 1, d);
    let e1 = d + 1;
    if at(t, e1) == Some('의') {
        let dd = digits(t, e1 + 1);
        // \d+ 는 긴 것부터
        let mut l = dd;
        while l > e1 + 1 {
            let ib = Some(Span(e1 + 1, l));
            if let Some((e3, mk)) = mok_at(t, l) {
                out.push((e3, num, ib, Some(mk)));
            }
            out.push((l, num, ib, None));
            l -= 1;
        }
    }
    if let Some((e3, mk)) = mok_at(t, e1) {
        out.push((e3, num, None, Some(mk)));
    }
    out.push((e1, num, None, None));
    out
}

/// 자리 s 에서 시작하는 맞춤(파이썬 re 가 그 자리에서 고르는 것).
pub fn match_at(t: &[char], s: usize) -> Option<RelPi> {
    let c0 = at(t, s)?;
    let (same, q) = match c0 {
        '같' | '이' | '동' => {
            let mut k = s;
            if c0 == '같' {
                if at(t, s + 1) != Some('은') {
                    return None;
                }
                k += 2;
            } else {
                k += 1;
            }
            // \s? (욕심): 공백을 먹으면 다음이 조|항 이어야 한다. 안 먹으면 지금 글자가 조|항
            let jo = |c: Option<char>| matches!(c, Some('조') | Some('항'));
            if at(t, k).map_or(false, is_space) {
                if !jo(at(t, k + 1)) {
                    return None;
                }
                k += 2;
            } else if jo(at(t, k)) {
                k += 1;
            } else {
                return None;
            }
            let k = skip_ws(t, k);
            (Some(Span(s, k)), k)
        }
        '제' => (None, s),
        _ => return None,
    };
    if at(t, q) != Some('제') {
        // same 을 빼고 다시 해도 s 에 '제' 가 없으므로 실패
        return None;
    }
    // 갈래 1: 제P항(...)?
    let d = digits(t, q + 1);
    if d > q + 1 && at(t, d) == Some('항') {
        let p = Some(Span(q + 1, d));
        let e0 = d + 1;
        let g = skip_ws(t, e0);
        for (e, num, ib, mk) in ho_cands(t, g) {
            if !la(t, e) {
                return Some(RelPi { start: s, end: e, same, p, i: Some(num), ib, m1: mk, ..Default::default() });
            }
        }
        if !la(t, e0) {
            return Some(RelPi { start: s, end: e0, same, p, ..Default::default() });
        }
    }
    // 갈래 2: (?<![\d항])제I호...
    let lb_ok = q == 0 || !(is_decimal(t[q - 1]) || t[q - 1] == '항');
    if lb_ok {
        for (e, num, ib, mk) in ho_cands(t, q) {
            if !la(t, e) {
                return Some(RelPi { start: s, end: e, same, i2: Some(num), ib2: ib, m2: mk, ..Default::default() });
            }
        }
    }
    None
}

/// `REL_PI.finditer(text)`.
pub fn find_iter(t: &[char]) -> Vec<RelPi> {
    let mut out = Vec::new();
    let mut s = 0;
    while s < t.len() {
        // 시작 글자는 같·이·동·제 뿐이다
        if matches!(t[s], '같' | '이' | '동' | '제') {
            if let Some(m) = match_at(t, s) {
                s = m.end;
                out.push(m);
                continue;
            }
        }
        s += 1;
    }
    out
}
