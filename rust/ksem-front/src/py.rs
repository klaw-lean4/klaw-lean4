//! 파이썬 의미를 그대로 옮긴 작은 도구들: 공백·숫자 판정, strip/split, repr, 정규식 번역, JSON 값.
//!
//! 파이썬 `str.isspace()`(정규식 `\s`)는 U+001C~U+001F 도 공백으로 보고, `\d` 는 `isdecimal`(Nd)이다.
//! 표(`pytables.rs`)는 파이썬이 만든 것이라 유니코드 판까지 같다.
use crate::pytables::{DECIMAL, NONPRINT, SPACE};
use num_bigint::BigInt;
use std::fmt::Write;

fn in_ranges(c: u32, rs: &[(u32, u32)]) -> bool {
    let i = rs.partition_point(|&(_, hi)| hi < c);
    i < rs.len() && rs[i].0 <= c
}

/// `str.isspace()` 한 글자.
pub fn is_space(c: char) -> bool {
    if c.is_ascii() {
        return matches!(c, '\t' | '\n' | '\x0b' | '\x0c' | '\r' | '\x1c'..='\x1f' | ' ');
    }
    in_ranges(c as u32, SPACE)
}

/// `\d`(isdecimal) 한 글자와 그 값.
pub fn decimal_value(c: char) -> Option<u32> {
    if c.is_ascii_digit() {
        return Some(c as u32 - '0' as u32);
    }
    let u = c as u32;
    let i = DECIMAL.partition_point(|&(_, hi, _)| hi < u);
    if i < DECIMAL.len() && DECIMAL[i].0 <= u {
        return Some(DECIMAL[i].2 + (u - DECIMAL[i].0));
    }
    None
}

/// `str.isprintable()` 한 글자 (repr 이 이스케이프하지 않는 글자).
pub fn is_printable(c: char) -> bool {
    let u = c as u32;
    if u < 0x7f {
        return u >= 0x20;
    }
    !in_ranges(u, NONPRINT)
}

/// `str.strip()`.
pub fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// `str.split()` (인자 없음).
pub fn split_ws(s: &str) -> Vec<&str> {
    s.split(is_space).filter(|x| !x.is_empty()).collect()
}

/// `" ".join(s.split())`.
pub fn join_ws(s: &str) -> String {
    split_ws(s).join(" ")
}

/// 글자 수.
pub fn clen(s: &str) -> usize {
    s.chars().count()
}

/// 파이썬 `repr(str)`.
pub fn repr_str(out: &mut String, s: &str) {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    out.push(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ if c == q => {
                out.push('\\');
                out.push(c);
            }
            _ if is_printable(c) => out.push(c),
            _ => {
                let u = c as u32;
                if u < 0x100 {
                    write!(out, "\\x{:02x}", u).unwrap();
                } else if u < 0x10000 {
                    write!(out, "\\u{:04x}", u).unwrap();
                } else {
                    write!(out, "\\U{:08x}", u).unwrap();
                }
            }
        }
    }
    out.push(q);
}

// ---------------------------------------------------------------- 정규식 번역

fn class_body(rs: &[(u32, u32)]) -> String {
    let mut out = String::new();
    for &(lo, hi) in rs {
        if lo == hi {
            write!(out, "\\x{{{:X}}}", lo).unwrap();
        } else {
            write!(out, "\\x{{{:X}}}-\\x{{{:X}}}", lo, hi).unwrap();
        }
    }
    out
}

/// 파이썬 정규식을 fancy-regex 문법으로: `\s`, `\S`, `\d` 를 파이썬 표의 클래스로 바꾼다.
/// (`$` 는 그대로 둔다: 이 단계의 입력은 clean 뒤라 줄바꿈이 없고, clean 의 `$` 는 앞의 `\s*` 가 줄바꿈을 먹는다.)
pub fn translate(p: &str) -> String {
    let sp = class_body(SPACE);
    let dc = class_body(&DECIMAL.iter().map(|&(a, b, _)| (a, b)).collect::<Vec<_>>());
    let mut out = String::new();
    let mut in_class = false;
    let mut it = p.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\\' {
            let n = it.next().expect("끝의 역슬래시");
            match n {
                's' => {
                    if in_class { out.push_str(&sp) } else { write!(out, "[{sp}]").unwrap() }
                }
                'S' => {
                    assert!(!in_class, "클래스 안의 \\S");
                    write!(out, "[^{sp}]").unwrap()
                }
                'd' => {
                    if in_class { out.push_str(&dc) } else { write!(out, "[{dc}]").unwrap() }
                }
                _ => {
                    out.push('\\');
                    out.push(n);
                }
            }
            continue;
        }
        if in_class {
            if c == ']' {
                in_class = false;
            }
            if c == '[' {
                // 파이썬은 클래스 안의 '[' 를 글자로, Rust 는 중첩 클래스로 읽는다
                out.push_str("\\[");
            } else {
                out.push(c);
            }
            continue;
        }
        if c == '[' {
            in_class = true;
            out.push(c);
            // `[^]...` / `[]...` 처럼 맨 앞 ']' 는 글자다
            if it.peek() == Some(&'^') {
                out.push(it.next().unwrap());
            }
            if it.peek() == Some(&']') {
                out.push_str("\\]");
                it.next();
            }
            continue;
        }
        out.push(c);
    }
    out
}

pub fn re(p: &str) -> fancy_regex::Regex {
    fancy_regex::RegexBuilder::new(&translate(p))
        .backtrack_limit(100_000_000)
        .build()
        .unwrap_or_else(|e| panic!("정규식 {p}: {e}"))
}

/// 전체 일치(`re.fullmatch`)용.
pub fn re_full(p: &str) -> fancy_regex::Regex {
    re(&format!(r"\A(?:{p})\z"))
}

/// 고정 위치에서 일치(`rx.match(s, pos)`)용은 `\G` 가 없으므로 앞에 붙인 정규식을 쓰고 시작 자리를 확인한다.
pub fn find_at<'t>(rx: &fancy_regex::Regex, s: &'t str, pos: usize) -> Option<fancy_regex::Match<'t>> {
    rx.find_from_pos(s, pos).ok().flatten().filter(|m| m.start() == pos)
}

/// `rx.search(s)`.
pub fn search<'t>(rx: &fancy_regex::Regex, s: &'t str) -> Option<fancy_regex::Captures<'t>> {
    rx.captures(s).expect("정규식 실행")
}

pub fn is_match(rx: &fancy_regex::Regex, s: &str) -> bool {
    rx.is_match(s).expect("정규식 실행")
}

/// `rx.sub(f, s, count)` (count 0 = 전부). 빈 일치는 이 단계의 정규식에서 나오지 않는다.
pub fn sub_fn<F: FnMut(&fancy_regex::Captures) -> String>(rx: &fancy_regex::Regex, s: &str, count: usize, mut f: F) -> String {
    let mut out = String::new();
    let mut last = 0;
    let mut n = 0;
    for c in rx.captures_iter(s) {
        let c = c.expect("정규식 실행");
        let m = c.get(0).unwrap();
        debug_assert!(m.end() > m.start(), "빈 일치");
        out.push_str(&s[last..m.start()]);
        out.push_str(&f(&c));
        last = m.end();
        n += 1;
        if count != 0 && n >= count {
            break;
        }
    }
    out.push_str(&s[last..]);
    out
}

/// 고정 글로 바꾸는 `rx.sub(rep, s, count)`. 묶음이 필요 없으므로 `find_iter` 를 쓴다(일치 자리는 `captures` 와
/// 같고, 뒤보기 없는 정규식은 더 빠른 DFA 로 찾는다).
pub fn sub(rx: &fancy_regex::Regex, s: &str, rep: &str, count: usize) -> String {
    sub_m(rx, s, count, |_| rep.to_string())
}

/// `sub_fn` 과 같되 바꿀 함수가 일치 전체만 본다.
pub fn sub_m<F: FnMut(&fancy_regex::Match) -> String>(rx: &fancy_regex::Regex, s: &str, count: usize, mut f: F) -> String {
    let mut out = String::new();
    let mut last = 0;
    let mut n = 0;
    for m in rx.find_iter(s) {
        let m = m.expect("정규식 실행");
        debug_assert!(m.end() > m.start(), "빈 일치");
        out.push_str(&s[last..m.start()]);
        out.push_str(&f(&m));
        last = m.end();
        n += 1;
        if count != 0 && n >= count {
            break;
        }
    }
    out.push_str(&s[last..]);
    out
}

// ---------------------------------------------------------------- JSON 값 (삽입 순서 dict)

#[derive(Clone, Debug, PartialEq)]
pub enum V {
    Null,
    Bool(bool),
    Int(BigInt),
    Str(String),
    List(Vec<V>),
    Dict(Vec<(String, V)>),
}

impl V {
    pub fn s(x: &str) -> V {
        V::Str(x.to_string())
    }
    pub fn i(x: i64) -> V {
        V::Int(BigInt::from(x))
    }
    pub fn strs<S: AsRef<str>>(xs: &[S]) -> V {
        V::List(xs.iter().map(|x| V::s(x.as_ref())).collect())
    }
    pub fn opt_s(x: &Option<String>) -> V {
        match x {
            Some(s) => V::s(s),
            None => V::Null,
        }
    }
    /// dict 에 키를 넣거나(있으면 자리 유지) 덮어쓴다 (`d[k] = v`, `d.update`).
    pub fn set(&mut self, k: &str, v: V) {
        if let V::Dict(es) = self {
            if let Some(e) = es.iter_mut().find(|e| e.0 == k) {
                e.1 = v;
            } else {
                es.push((k.to_string(), v));
            }
        } else {
            panic!("dict 가 아님");
        }
    }
    pub fn get(&self, k: &str) -> Option<&V> {
        if let V::Dict(es) = self {
            es.iter().find(|e| e.0 == k).map(|e| &e.1)
        } else {
            None
        }
    }

    /// `json.dumps(v, ensure_ascii=False)`.
    pub fn dumps(&self, out: &mut String) {
        match self {
            V::Null => out.push_str("null"),
            V::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            V::Int(i) => write!(out, "{i}").unwrap(),
            V::Str(s) => json_str(out, s),
            V::List(xs) => {
                out.push('[');
                for (i, x) in xs.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    x.dumps(out);
                }
                out.push(']');
            }
            V::Dict(es) => {
                out.push('{');
                for (i, (k, x)) in es.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    json_str(out, k);
                    out.push_str(": ");
                    x.dumps(out);
                }
                out.push('}');
            }
        }
    }

    /// 파이썬 `repr(v)` (dict·list·str·None·bool·int).
    pub fn repr(&self, out: &mut String) {
        match self {
            V::Null => out.push_str("None"),
            V::Bool(b) => out.push_str(if *b { "True" } else { "False" }),
            V::Int(i) => write!(out, "{i}").unwrap(),
            V::Str(s) => repr_str(out, s),
            V::List(xs) => {
                out.push('[');
                for (i, x) in xs.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    x.repr(out);
                }
                out.push(']');
            }
            V::Dict(es) => {
                out.push('{');
                for (i, (k, x)) in es.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    repr_str(out, k);
                    out.push_str(": ");
                    x.repr(out);
                }
                out.push('}');
            }
        }
    }
}

pub fn json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => write!(out, "\\u{:04x}", c as u32).unwrap(),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[macro_export]
macro_rules! dict {
    ($($k:expr => $v:expr),* $(,)?) => {
        $crate::py::V::Dict(vec![$(($k.to_string(), $v)),*])
    };
}
