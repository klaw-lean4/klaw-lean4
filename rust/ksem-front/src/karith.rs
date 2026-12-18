//! karith.py (산술 IR) 와 ktax.krw 의 포팅. 식 트리는 파이썬과 같은 JSON 리스트(`V::List`)로 든다.
use crate::dict;
use crate::py::{self, decimal_value, is_space, re, re_full, split_ws, strip, V};
use fancy_regex::Regex;
use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::{One, ToPrimitive, Zero};
use std::sync::LazyLock;

const RATE_TOK: &str = r"(?:\d[\d,]*\s*[십백천만]?|[십백천만])\s*분\s*의\s*\d+(?:\.\d+)?|\d+(?:\.\d+)?\s*(?:퍼센트|%|％)";
const NUMK: &str = r"\d[\d,.]*\s?(?:[조억천백십만]\s?(?:\d[\d,.]*\s?)?)*";

static NUM_TOK_FULL: LazyLock<Regex> =
    LazyLock::new(|| re_full(&format!(r"(?:{RATE_TOK}|{NUMK}\s*원|\d+(?:\.\d+)?(?![\d,.]))")));
#[allow(dead_code)] // 시험에서 손 구현(split_next)과 견주는 원래 정규식
static SPLIT: LazyLock<Regex> = LazyLock::new(|| re(concat!(
    r"([＋+×Ｘ*÷/()（）\[\]{}]|(?<=\S)\s*[－−]\s*(?=\S)|(?<=\S)\s*-\s+(?=\S)",
    r"|(?<=[A-Za-z)\]}）⟧])\s*-\s*(?=[A-Za-z(\[{（⟦])|(?<=[가-힣)\]}）⟧])\s*-\s*(?=[가-힣0-9(\[{（⟦])",
    r"|(?<=\S)\s+-\s*(?=\S)|^\s*[-－−]|\s[xX]\s)")));
static EREF: LazyLock<Regex> = LazyLock::new(|| re(r"⟦E(\d+)⟧"));
static EREF_FULL: LazyLock<Regex> = LazyLock::new(|| re_full(r"⟦E(\d+)⟧"));
static EREF_END: LazyLock<Regex> = LazyLock::new(|| re(r"⟦E(\d+)⟧$"));
static RATE_FULL: LazyLock<Regex> = LazyLock::new(|| re_full(r"(\d[\d,]*[십백천만]?|[십백천만])분의(\d+(?:\.\d+)?)"));
static PCT_FULL: LazyLock<Regex> = LazyLock::new(|| re_full(r"(\d+(?:\.\d+)?)(?:퍼센트|%|％)"));
static WON_FULL: LazyLock<Regex> = LazyLock::new(|| re_full(r"(.+)원"));
static EQSIGN: LazyLock<Regex> = LazyLock::new(|| re(r"[=＝]"));
static LAYOUT: LazyLock<Regex> = LazyLock::new(|| re(r"[┌┐└┘├┤│─]"));
static AZ1: LazyLock<Regex> = LazyLock::new(|| re_full(r"[A-Z]"));
static NUMW: LazyLock<Regex> = LazyLock::new(|| re_full(r"[\d.,%]+"));
static DIGDOT_END: LazyLock<Regex> = LazyLock::new(|| re(r"\d\.$"));
static UNWRAP1: LazyLock<Regex> = LazyLock::new(|| re(r"(?<=[가-힣])│\s*│(?=[가-힣])"));
static UNWRAP2: LazyLock<Regex> = LazyLock::new(|| re(r"\s*│\s*│\s*"));
static NOT_ARITH: LazyLock<Regex> = LazyLock::new(|| re(r"(?:한다|말한다|본다|같다|이다)\s*$"));
static ARITH_SYM: LazyLock<Regex> = LazyLock::new(|| re(r"[＋+×÷Ｘ]"));
static ARITH_MINUS: LazyLock<Regex> = LazyLock::new(|| re(
    r"(?<=\S)\s*[－−]\s*(?=\S)|(?<=\S)\s+-\s+(?=\S)|(?<=[가-힣)\]}）⟧])-(?=[가-힣0-9(\[{（⟦])|(?<=[A-Za-z)\]}）⟧])-(?=[A-Za-z(\[{（⟦])",
));
static LEGEND: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*([A-Za-z][A-Za-z0-9]{0,2})\s*[:：]\s*(.+?)\s*$"));
static EQ: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*([^=＝:：]{1,60}?)\s*[=＝]\s*(.+)$"));
static BOX: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)┌.*?┘"));
static BOX_TAIL: LazyLock<Regex> = LazyLock::new(|| re(r"[└┘]─.*$"));
static FRAC_LINE: LazyLock<Regex> = LazyLock::new(|| re_full(r"[\s─]*─{3,}[\s─┤]*"));

fn nump() -> String {
    format!(r"(?P<n>{RATE_TOK}|{NUMK}\s*원|\d+(?:\.\d+)?)(?![\d.])")
}

static PHRASES: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    let n = nump();
    vec![
        ("mul", re(&format!(r"(?P<x>\S+?)에\s*{n}\s*(?:을|를)\s*곱한\s*(?P<w>금액|값|수)"))),
        ("sub", re(&format!(r"(?P<x>\S+?)에서\s*{n}\s*(?:을|를)\s*(?:뺀|차감한|공제한)\s*(?P<w>금액|값|수)"))),
        ("add", re(&format!(r"(?P<x>\S+?)에\s*{n}\s*(?:을|를)\s*(?:더한|가산한)\s*(?P<w>금액|값|수)"))),
        ("div", re(&format!(r"(?P<x>\S+?)(?:을|를)\s*{n}\s*(?:으로|로)\s*나눈\s*(?P<w>금액|값|수|비율)"))),
        ("max", re(&format!(r"(?P<x>\S+?)(?:와|과|또는)\s*{n}\s*중\s*(?:큰|많은|높은)\s*(?P<w>금액|값|수|것)"))),
        ("min", re(&format!(r"(?P<x>\S+?)(?:와|과|또는)\s*{n}\s*중\s*(?:적은|작은|낮은)\s*(?P<w>금액|값|수|것)"))),
        ("mul", re(&format!(r"(?P<x>[^\s의]+?)의\s*(?P<n>{RATE_TOK})(?![\d.])(?!\s*(?:을|를)?\s*(?:곱|초과|넘|이상|이하|미만|범위|이내))"))),
    ]
});

/// `PHRASES` 의 식마다 일치에 꼭 들어가는 글(각 묶음에서 하나 이상). 식의 고정 글자에서 그대로 옮겼다.
const PHRASE_NEED: [&[&[&str]]; 7] = [
    &[&["에"], &["곱한"]],
    &[&["에서"], &["뺀", "차감한", "공제한"]],
    &[&["에"], &["더한", "가산한"]],
    &[&["을", "를"], &["나눈"]],
    &[&["와", "과", "또는"], &["중"], &["큰", "많은", "높은"]],
    &[&["와", "과", "또는"], &["중"], &["적은", "작은", "낮은"]],
    &[&["의"], &["분", "퍼센트", "%", "％"]],
];

// ---------------------------------------------------------------- 수 (Fraction)

/// `Fraction(s)`: 이 단계에서는 십진 숫자와 점만 든 문자열이 온다. `(?=\d|\.\d)\d*(?:\.\d*)?`.
fn fraction(s: &str) -> Result<BigRational, ()> {
    let s = strip(s);
    let (ip, fp) = match s.find('.') {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let digs = |t: &str| -> Result<Vec<u32>, ()> { t.chars().map(|c| decimal_value(c).ok_or(())).collect() };
    let a = digs(ip)?;
    let b = match fp {
        Some(f) => digs(f)?,
        None => vec![],
    };
    if a.is_empty() && b.is_empty() {
        return Err(());
    }
    let mut num = BigInt::zero();
    for d in a.iter().chain(b.iter()) {
        num = num * 10 + *d;
    }
    let den = BigInt::from(10u32).pow(b.len() as u32);
    Ok(BigRational::new(num, den))
}

fn small(t: &str) -> Result<BigRational, ()> {
    let mut v = BigRational::zero();
    let mut num = String::new();
    for ch in t.chars() {
        if decimal_value(ch).is_some() || ch == '.' {
            num.push(ch);
        } else if let Some(m) = match ch {
            '천' => Some(1000),
            '백' => Some(100),
            '십' => Some(10),
            _ => None,
        } {
            let base = if num.is_empty() { BigRational::one() } else { fraction(&num)? };
            v += base * BigRational::from_integer(BigInt::from(m));
            num.clear();
        } else {
            return Err(());
        }
    }
    Ok(v + if num.is_empty() { BigRational::zero() } else { fraction(&num)? })
}

/// `ktax.krw(s)`: 한국어 금액 → 원(정수). ValueError 는 Err.
pub fn krw(s: &str) -> Result<BigInt, ()> {
    let mut s: String = s.chars().filter(|&c| !is_space(c) && c != ',').collect();
    let mut total = BigRational::zero();
    for (unit, exp) in [("조", 12u32), ("억", 8), ("만", 4)] {
        if let Some(i) = s.find(unit) {
            let head = s[..i].to_string();
            s = s[i + unit.len()..].to_string();
            let h = if head.is_empty() { BigRational::one() } else { small(&head)? };
            total += h * BigRational::from_integer(BigInt::from(10u32).pow(exp));
        }
    }
    if !s.is_empty() {
        total += small(&s)?;
    }
    if !total.denom().is_one() {
        return Err(());
    }
    Ok(total.to_integer())
}

fn num_v(q: &BigRational, unit: &str) -> V {
    V::List(vec![V::s("num"), V::Int(q.numer().clone()), V::Int(q.denom().clone()), V::s(unit)])
}

/// `karith.number(s)`.
pub fn number(s: &str) -> Option<V> {
    let s: String = s.chars().filter(|&c| !is_space(c)).collect();
    if let Some(m) = py::search(&RATE_FULL, &s) {
        // 파이썬은 여기서 krw 오류를 잡지 않지만, 이 정규식이 받는 글은 krw 가 늘 읽는다
        let d = krw(m.get(1).unwrap().as_str()).expect("krw(rate)");
        if d.is_zero() {
            return None;
        }
        let q = fraction(m.get(2).unwrap().as_str()).expect("Fraction") / BigRational::from_integer(d);
        return Some(num_v(&q, "rate"));
    }
    if let Some(m) = py::search(&PCT_FULL, &s) {
        let q = fraction(m.get(1).unwrap().as_str()).expect("Fraction") / BigRational::from_integer(BigInt::from(100));
        return Some(num_v(&q, "rate"));
    }
    if let Some(m) = py::search(&WON_FULL, &s) {
        return match krw(m.get(1).unwrap().as_str()) {
            Ok(v) => Some(num_v(&BigRational::from_integer(v), "won")),
            Err(()) => None,
        };
    }
    match fraction(&s) {
        Ok(q) => Some(num_v(&q, "")),
        Err(()) => None,
    }
}

// ---------------------------------------------------------------- 기호 식

#[derive(Clone, Debug)]
enum Tok {
    Lp(char),
    Rp(char),
    Op(char),
    Val(V),
    Ref(usize),
}

pub fn name_of(t: &str) -> String {
    strip(&py::sub(&EREF, t, "", 0)).to_string()
}

fn int_of(s: &str) -> usize {
    // \d+ 를 int() 한 값. 아주 큰 수는 어떤 식 목록 길이보다 크므로 usize::MAX 로 둔다.
    let mut v: usize = 0;
    for c in s.chars() {
        let d = decimal_value(c).unwrap() as usize;
        v = match v.checked_mul(10).and_then(|x| x.checked_add(d)) {
            Some(x) => x,
            None => return usize::MAX,
        };
    }
    v
}

fn tokens(s: &str) -> Option<Vec<Tok>> {
    let mut out = Vec::new();
    let piece = |t: &str, out: &mut Vec<Tok>| -> bool {
        let t = strip(t);
        if t.is_empty() {
            return true;
        }
        if let Some(r) = py::search(&EREF_FULL, t) {
            out.push(Tok::Ref(int_of(r.get(1).unwrap().as_str())));
        } else if py::is_match(&NUM_TOK_FULL, t) {
            match number(t) {
                Some(n) => out.push(Tok::Val(n)),
                None => return false,
            }
        } else if py::is_match(&EQSIGN, t) {
            return false;
        } else {
            let v = name_of(t);
            if v.is_empty() {
                return false;
            }
            out.push(Tok::Val(V::List(vec![V::s("var"), V::s(&v)])));
        }
        true
    };
    let mut last = 0;
    while let Some((ms, me)) = split_next(s, last) {
        if !piece(&s[last..ms], &mut out) {
            return None;
        }
        let t = strip(&s[ms..me]);
        let ch = t.chars().next().unwrap();
        debug_assert_eq!(t.chars().count(), 1);
        if "(（[{".contains(ch) {
            out.push(Tok::Lp(ch));
        } else if ")）]}".contains(ch) {
            out.push(Tok::Rp(ch));
        } else {
            let op = match ch {
                '＋' | '+' => '+',
                '－' | '-' | '−' => '-',
                '×' | 'x' | 'X' | 'Ｘ' | '*' => '*',
                '÷' | '/' => '/',
                _ => unreachable!("OPS 에 없는 기호 {ch}"),
            };
            out.push(Tok::Op(op));
        }
        last = me;
    }
    if !piece(&s[last..], &mut out) {
        return None;
    }
    Some(out)
}

/// `SPLIT.search(s, pos)` 를 손으로 옮긴 것: `pos` 부터 처음 맞는 자리와 끝(바이트).
///
/// 정규식은 뒤보기가 있어 `fancy-regex` 의 역추적 기계로 돌면 느리다. 갈래마다 탐욕 `\s*` 뒤에 오는 글자가 공백이 아닌
/// 것을 요구하므로 되짚기가 결과를 바꾸지 않는다(덜 먹으면 다음 글자가 공백이라 실패). 그래서 자리마다 갈래를 차례로
/// 한 번씩 보면 왼쪽 우선 결과와 같다. 정규식과 같은지는 시험 `split_matches_regex` 가 무작위 글로 견준다.
fn split_next(s: &str, pos: usize) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    let ch = |i: usize| -> Option<char> { s[i..].chars().next() };
    let skip_sp = |mut i: usize| -> usize {
        while let Some(c) = ch(i) {
            if !is_space(c) {
                break;
            }
            i += c.len_utf8();
        }
        i
    };
    let mut prev: Option<char> = s[..pos].chars().next_back();
    let mut q = pos;
    while q <= b.len() {
        let cur = ch(q);
        // 1. 연산 기호·괄호 한 글자
        if let Some(c) = cur {
            if "＋+×Ｘ*÷/()（）[]{}".contains(c) {
                return Some((q, q + c.len_utf8()));
            }
        }
        let after_ns = prev.map_or(false, |p| !is_space(p));
        let j = skip_sp(q);
        let cj = ch(j);
        // 2. (?<=\S)\s*[－−]\s*(?=\S)
        if after_ns {
            if let Some(c) = cj.filter(|c| *c == '－' || *c == '−') {
                let k = skip_sp(j + c.len_utf8());
                if k < b.len() {
                    return Some((q, k));
                }
            }
        }
        if cj == Some('-') {
            let k = skip_sp(j + 1);
            let ck = ch(k);
            // 3. (?<=\S)\s*-\s+(?=\S)
            if after_ns && k > j + 1 && ck.is_some() {
                return Some((q, k));
            }
            // 4. (?<=[A-Za-z)\]}）⟧])\s*-\s*(?=[A-Za-z(\[{（⟦])|(?<=[가-힣)\]}）⟧])\s*-\s*(?=[가-힣0-9(\[{（⟦])
            let lb_en = prev.map_or(false, |p| p.is_ascii_alphabetic() || ")]}）⟧".contains(p));
            let la_en = ck.map_or(false, |c| c.is_ascii_alphabetic() || "([{（⟦".contains(c));
            let lb_ko = prev.map_or(false, |p| ('가'..='힣').contains(&p) || ")]}）⟧".contains(p));
            let la_ko = ck.map_or(false, |c| ('가'..='힣').contains(&c) || c.is_ascii_digit() || "([{（⟦".contains(c));
            if (lb_en && la_en) || (lb_ko && la_ko) {
                return Some((q, k));
            }
            // 5. (?<=\S)\s+-\s*(?=\S)
            if after_ns && j > q && ck.is_some() {
                return Some((q, k));
            }
        }
        // 6. ^\s*[-－−]
        if q == 0 {
            if let Some(c) = cj.filter(|c| "-－−".contains(*c)) {
                return Some((0, j + c.len_utf8()));
            }
        }
        // 7. \s[xX]\s
        if let Some(c) = cur.filter(|c| is_space(*c)) {
            let q1 = q + c.len_utf8();
            if let Some(x) = ch(q1).filter(|x| *x == 'x' || *x == 'X') {
                if let Some(c2) = ch(q1 + 1).filter(|c2| is_space(*c2)) {
                    let _ = x;
                    return Some((q, q1 + 1 + c2.len_utf8()));
                }
            }
        }
        match cur {
            Some(c) => {
                prev = Some(c);
                q += c.len_utf8();
            }
            None => break,
        }
    }
    None
}

fn pair(c: char) -> u8 {
    match c {
        '(' | '（' | ')' | '）' => 0,
        '[' | ']' => 1,
        _ => 2,
    }
}

pub type Expr = (Option<V>, Option<String>);

/// 식 트리 깊이 상한 (#910). 괄호·단항 부호·연산 사슬이 만드는 나무의 재귀(Drop·직렬화·변수 훑기)가
/// 스택을 넘지 않도록 파싱 단계에서 거부한다.
const MAX_EXPR_DEPTH: usize = 256;

/// 식 트리 노드 수 상한 (#910). 깊이 상한만으로는 `⟦E(k-1)⟧+⟦E(k-1)⟧` 를 쌓아
/// 깊이는 얕은 채 노드 수가 지수로 불어나는 복제를 막지 못한다. 참조를 복제하기 전에
/// (깊이, 노드 수)를 재고, 연산으로 합칠 때 누적 노드 수가 상한을 넘으면 거부한다.
const MAX_EXPR_NODES: usize = 10_000;

fn is_bin(v: &V) -> bool {
    matches!(v, V::List(xs) if xs.len() >= 3 && matches!(xs.first(), Some(V::Str(t)) if matches!(t.as_str(), "add" | "sub" | "mul" | "div" | "min" | "max")))
}

/// (깊이, 노드 수)를 상한에서 끊어 반복으로 잰다. 깊은 외부 트리에서도 재귀하지 않는다.
fn v_size(v: &V) -> (usize, usize) {
    let mut depth = 0usize;
    let mut nodes = 0usize;
    let mut stack: Vec<(&V, usize)> = vec![(v, 1)];
    while let Some((cur, d)) = stack.pop() {
        depth = depth.max(d);
        nodes += 1;
        if depth > MAX_EXPR_DEPTH || nodes > MAX_EXPR_NODES {
            return (depth, nodes);
        }
        if is_bin(cur) {
            if let V::List(xs) = cur {
                stack.push((&xs[1], d + 1));
                stack.push((&xs[2], d + 1));
            }
        }
    }
    (depth, nodes)
}

struct P<'a> {
    ts: Vec<Tok>,
    pos: usize,
    exprs: &'a [Expr],
    nest: usize,
    /// exprs[k] 의 (깊이, 노드 수) 캐시. 같은 참조를 거듭 재지 않는다.
    sizes: Vec<Option<(usize, usize)>>,
}

impl P<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.ts.get(self.pos)
    }
    fn atom(&mut self) -> Result<(V, usize, usize), &'static str> {
        match self.peek().cloned() {
            Some(Tok::Lp(v)) => {
                self.pos += 1;
                if self.nest >= MAX_EXPR_DEPTH {
                    return Err("depth");
                }
                self.nest += 1;
                let r = self.add();
                self.nest -= 1;
                let (e, d, n) = r?;
                match self.peek() {
                    Some(Tok::Rp(v2)) if pair(v) == pair(*v2) => {}
                    _ => return Err("paren"),
                }
                self.pos += 1;
                Ok((e, d, n))
            }
            Some(Tok::Val(v)) => {
                self.pos += 1;
                Ok((v, 1, 1))
            }
            Some(Tok::Ref(v)) => {
                self.pos += 1;
                match self.exprs.get(v) {
                    Some((Some(e), _)) => {
                        let (d, n) = match self.sizes[v] {
                            Some(sz) => sz,
                            None => {
                                let sz = v_size(e);
                                self.sizes[v] = Some(sz);
                                sz
                            }
                        };
                        if d > MAX_EXPR_DEPTH || n > MAX_EXPR_NODES {
                            return Err("depth");
                        }
                        Ok((e.clone(), d, n))
                    }
                    _ => Err("ref"),
                }
            }
            Some(Tok::Op('-')) => {
                self.pos += 1;
                if self.nest >= MAX_EXPR_DEPTH {
                    return Err("depth");
                }
                self.nest += 1;
                let r = self.atom();
                self.nest -= 1;
                let (a, da, na) = r?;
                if da + 1 > MAX_EXPR_DEPTH || na + 2 > MAX_EXPR_NODES {
                    return Err("depth");
                }
                Ok((V::List(vec![V::s("sub"), num_v(&BigRational::zero(), ""), a]), da + 1, na + 2))
            }
            _ => Err("operand"),
        }
    }
    fn mul(&mut self) -> Result<(V, usize, usize), &'static str> {
        let (mut e, mut d, mut n) = self.atom()?;
        while let Some(Tok::Op(op @ ('*' | '/'))) = self.peek().cloned() {
            self.pos += 1;
            let (b, db, nb) = self.atom()?;
            let nd = d.max(db) + 1;
            let nn = n + nb + 1;
            if nd > MAX_EXPR_DEPTH || nn > MAX_EXPR_NODES {
                return Err("depth");
            }
            e = V::List(vec![V::s(if op == '*' { "mul" } else { "div" }), e, b]);
            d = nd;
            n = nn;
        }
        Ok((e, d, n))
    }
    fn add(&mut self) -> Result<(V, usize, usize), &'static str> {
        let (mut e, mut d, mut n) = self.mul()?;
        while let Some(Tok::Op(op @ ('+' | '-'))) = self.peek().cloned() {
            self.pos += 1;
            let (b, db, nb) = self.mul()?;
            let nd = d.max(db) + 1;
            let nn = n + nb + 1;
            if nd > MAX_EXPR_DEPTH || nn > MAX_EXPR_NODES {
                return Err("depth");
            }
            e = V::List(vec![V::s(if op == '+' { "add" } else { "sub" }), e, b]);
            d = nd;
            n = nn;
        }
        Ok((e, d, n))
    }
}

fn err(why: &str) -> Expr {
    (None, Some(why.to_string()))
}

/// `karith.parse_expr(s, exprs, wrap)`.
pub fn parse_expr(s: &str, exprs: &[Expr], wrap: bool) -> Expr {
    let s = if wrap { unwrap(s) } else { s.to_string() };
    if py::is_match(&LAYOUT, &s) {
        return err("layout");
    }
    let Some(ts) = tokens(&s) else { return err("token") };
    if !ts.iter().any(|t| matches!(t, Tok::Op(_))) && !ts.iter().any(|t| matches!(t, Tok::Ref(_))) {
        return err("noOperator");
    }
    let mut p = P { ts, pos: 0, exprs, nest: 0, sizes: vec![None; exprs.len()] };
    let e = match p.add() {
        Ok((e, _, _)) => e,
        Err(w) => return err(w),
    };
    if p.pos != p.ts.len() {
        return err("trailing");
    }
    if variables(&e).iter().any(|v| !sane(v)) {
        return err("layout");
    }
    (Some(e), None)
}

pub fn sane(v: &str) -> bool {
    let w = split_ws(v);
    if "※○:：─".chars().any(|c| v.contains(c)) {
        return false;
    }
    if w.len() > 1 && w.iter().any(|x| py::is_match(&AZ1, x)) {
        return false;
    }
    if w.len() > 1 && w.iter().any(|x| py::is_match(&NUMW, x)) {
        return false;
    }
    !py::is_match(&DIGDOT_END, v)
}

pub fn unwrap(s: &str) -> String {
    let s = py::sub(&UNWRAP1, s, "", 0);
    py::sub(&UNWRAP2, &s, " ", 0)
}

/// `karith.is_arith(body)`.
pub fn is_arith(body: &str) -> bool {
    if py::is_match(&NOT_ARITH, body) {
        return false;
    }
    if py::is_match(&ARITH_SYM, body) {
        return true;
    }
    // ARITH_MINUS 는 빼기 글자 없이는 맞지 않는다(뒤보기라 느린 정규식을 건너뜀, 결과 같음).
    body.contains(['－', '−', '-']) && py::is_match(&ARITH_MINUS, body)
}

// ---------------------------------------------------------------- 상자 계산식

enum Line {
    Sep,
    Frac,
    Text(String),
}

/// `box.split("\n")` 또는 `re.split(r"(?=[│├])", box)`.
fn box_pieces(b: &str) -> Vec<&str> {
    if b.contains('\n') {
        return b.split('\n').collect();
    }
    let mut out = Vec::new();
    let mut last = 0;
    for (i, c) in b.char_indices() {
        if c == '│' || c == '├' {
            out.push(&b[last..i]);
            last = i;
        }
    }
    out.push(&b[last..]);
    out
}

fn box_lines(b: &str) -> Option<Vec<Line>> {
    let mut lines = Vec::new();
    for ln in box_pieces(b) {
        let ln = strip(ln);
        if ln.starts_with('├') {
            lines.push(Line::Sep);
            continue;
        }
        if !ln.starts_with('│') {
            continue;
        }
        let t = py::sub(&BOX_TAIL, ln, "", 0);
        let inner = strip(&t).trim_matches('│');
        if py::is_match(&FRAC_LINE, inner) {
            lines.push(Line::Frac);
            continue;
        }
        if inner.contains('│') {
            return None;
        }
        lines.push(Line::Text(strip(inner).to_string()));
    }
    Some(lines)
}

fn boxes(text: &str) -> Vec<&str> {
    BOX.find_iter(text).map(|m| m.expect("정규식 실행").as_str()).collect()
}

fn prefix_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// `karith.formulas(text)`.
pub fn formulas(text: &str) -> Vec<V> {
    let mut out = Vec::new();
    for b in boxes(text) {
        if b.matches('┌').count() > 1 {
            out.push(dict! {"name" => V::s(""), "expr" => V::Null, "text" => V::s(prefix_chars(b, 80)),
                "legend" => V::Dict(vec![]), "vars" => V::List(vec![]), "reason" => V::s("nested")});
            continue;
        }
        let Some(lines) = box_lines(b) else { continue };
        let mut legend: Vec<(String, String)> = Vec::new();
        let mut last: Option<String> = None;
        let mut eqs: Vec<(String, String, bool)> = Vec::new();
        let mut cur: Option<usize> = None;
        for ln in &lines {
            // 파이썬은 표지를 글 "├", "─" 로 넣으므로 내용이 꼭 그 글인 줄도 표지로 읽힌다
            let ln = match ln {
                Line::Text(t) if t == "├" => &Line::Sep,
                Line::Text(t) if t == "─" => &Line::Frac,
                l => l,
            };
            let ln = match ln {
                Line::Sep => {
                    cur = None;
                    last = None;
                    continue;
                }
                Line::Frac => {
                    if let Some(c) = cur {
                        eqs[c].2 = true;
                    }
                    continue;
                }
                Line::Text(t) => t.as_str(),
            };
            if ln.is_empty() {
                continue;
            }
            if ln.starts_with("비고") {
                cur = None;
                last = None;
                continue;
            }
            let m = py::search(&LEGEND, ln);
            let q = py::search(&EQ, ln);
            if let (Some(m), None) = (&m, &q) {
                let k = m.get(1).unwrap().as_str().to_string();
                let v = m.get(2).unwrap().as_str().to_string();
                match legend.iter_mut().find(|e| e.0 == k) {
                    Some(e) => e.1 = v,
                    None => legend.push((k.clone(), v)),
                }
                last = Some(k);
                cur = None;
            } else if let Some(q) = &q {
                eqs.push((strip(q.get(1).unwrap().as_str()).to_string(), strip(q.get(2).unwrap().as_str()).to_string(), false));
                cur = Some(eqs.len() - 1);
                last = None;
            } else if let Some(c) = cur {
                eqs[c].1.push(' ');
                eqs[c].1.push_str(ln);
            } else if let Some(k) = &last {
                let e = legend.iter_mut().find(|e| &e.0 == k).unwrap();
                e.1.push(' ');
                e.1.push_str(ln);
            }
        }
        let lg = V::Dict(legend.iter().map(|(k, v)| (k.clone(), V::s(v))).collect());
        for (name, rhs, frac) in eqs {
            let (mut e, mut why) = parse_expr(&rhs, &[], true);
            if frac {
                e = None;
                why = Some("fraction".to_string());
            }
            let vars = match &e {
                Some(e) => {
                    let mut vs = variables(e);
                    vs.sort();
                    vs.dedup();
                    V::strs(&vs)
                }
                None => V::List(vec![]),
            };
            out.push(dict! {"name" => V::s(&name), "expr" => e.unwrap_or(V::Null), "text" => V::s(&rhs),
                "legend" => lg.clone(), "vars" => vars, "reason" => V::opt_s(&why)});
        }
    }
    out
}

pub fn has_table(text: &str) -> bool {
    boxes(text).into_iter().any(|b| box_lines(b).is_none())
}

pub fn variables(e: &V) -> Vec<String> {
    let V::List(xs) = e else { return vec![] };
    match &xs[0] {
        V::Str(t) if t == "var" => match &xs[1] {
            V::Str(s) => vec![s.clone()],
            _ => vec![],
        },
        V::Str(t) if t == "num" => vec![],
        _ => {
            let mut a = variables(&xs[1]);
            a.extend(variables(&xs[2]));
            a
        }
    }
}

// ---------------------------------------------------------------- 말로 된 식

/// `karith.phrases(s, exprs)`.
pub fn phrases(s: &str, exprs: &[Expr]) -> Vec<V> {
    let mut out: Vec<(usize, V)> = Vec::new();
    let mut taken: Vec<(usize, usize)> = Vec::new();
    // 어느 식이든 수(`\d` 로 시작)가 있어야 맞는다. 없으면 정규식을 돌리지 않는다(결과는 같음).
    if !s.chars().any(|c| decimal_value(c).is_some()) {
        return vec![];
    }
    for (pi, (op, rx)) in PHRASES.iter().enumerate() {
        // 식마다 반드시 들어 있어야 하는 글자들(갈래마다 하나 이상). 하나라도 빠지면 맞을 수 없다.
        if !PHRASE_NEED[pi].iter().all(|alts| alts.iter().any(|a| s.contains(a))) {
            continue;
        }
        for m in rx.captures_iter(s) {
            let m = m.expect("정규식 실행");
            let (ms, me) = (m.get(0).unwrap().start(), m.get(0).unwrap().end());
            if taken.iter().any(|&(a, b)| a < me && ms < b) {
                continue;
            }
            let Some(n) = number(m.name("n").unwrap().as_str()) else { continue };
            let x = m.name("x").unwrap().as_str();
            let left = match py::search(&EREF_END, x) {
                Some(r) => {
                    let i = int_of(r.get(1).unwrap().as_str());
                    match exprs.get(i) {
                        Some((Some(e), _)) => e.clone(),
                        _ => V::List(vec![V::s("var"), V::s(&name_of(x))]),
                    }
                }
                None => V::List(vec![V::s("var"), V::s(&name_of(x))]),
            };
            if left == V::List(vec![V::s("var"), V::s("")]) {
                continue;
            }
            out.push((ms, dict! {"op" => V::s(op), "expr" => V::List(vec![V::s(op), left, n]),
                "text" => V::s(m.get(0).unwrap().as_str())}));
            taken.push((ms, me));
        }
    }
    out.sort_by_key(|x| x.0); // 안정 정렬: 바이트 자리 순서 = 글자 자리 순서
    out.into_iter().map(|x| x.1).collect()
}

#[allow(dead_code)]
fn _unused(x: &BigInt) -> Option<i64> {
    x.to_i64()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `split_next` 가 원래 정규식 `SPLIT` 의 finditer 와 같은 자리를 내는지 무작위 글로 견준다.
    #[test]
    fn split_matches_regex() {
        let alpha: Vec<char> = " \t\u{1c}\u{3000}aAxXz9가원-－−+＋×Ｘ*÷/()（）[]{}⟦⟧.,:".chars().collect();
        let mut seed: u64 = 0x1234_5678;
        for _ in 0..200_000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let len = (seed % 12) as usize;
            let mut t = String::new();
            let mut x = seed;
            for _ in 0..len {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                t.push(alpha[((x >> 33) as usize) % alpha.len()]);
            }
            let want: Vec<(usize, usize)> =
                SPLIT.captures_iter(&t).map(|c| { let m = c.unwrap().get(0).unwrap(); (m.start(), m.end()) }).collect();
            let mut got = vec![];
            let mut p = 0;
            while let Some((a, b)) = split_next(&t, p) {
                got.push((a, b));
                p = b;
            }
            assert_eq!(got, want, "{t:?}");
        }
    }

    #[test]
    fn parses_nospace_minus_korean_rates_and_inline_eref() {
        assert!(is_arith("산출세액-기납부세액"));
        assert!(is_arith("100만원-50만원"));
        assert!(!is_arith("2025-01-01"));
        assert!(!is_arith("별표 1-1"));
        let (e, why) = parse_expr("산출세액-기납부세액", &[], false);
        assert_eq!(why, None);
        assert_eq!(e, Some(V::List(vec![V::s("sub"), V::List(vec![V::s("var"), V::s("산출세액")]), V::List(vec![V::s("var"), V::s("기납부세액")])])));

        assert_eq!(number("백분의 20"), Some(V::List(vec![V::s("num"), V::i(1), V::i(5), V::s("rate")])));
        assert_eq!(number("천분의 5"), Some(V::List(vec![V::s("num"), V::i(1), V::i(200), V::s("rate")])));

        let inner = parse_expr("총수입금액-필요경비", &[], false);
        let ps = phrases("금액⟦E0⟧의 백분의 20", &[inner.clone()]);
        assert_eq!(ps.len(), 1);
        let expected = V::List(vec![
            V::s("mul"),
            inner.0.unwrap(),
            V::List(vec![V::s("num"), V::i(1), V::i(5), V::s("rate")]),
        ]);
        let V::Dict(entries) = &ps[0] else { panic!("expected dict") };
        let got_expr = entries.iter().find(|(k, _)| k == "expr").map(|(_, v)| v);
        assert_eq!(got_expr, Some(&expected));
    }
}
