//! 파이썬 값과 그 의미(str(), 참거짓, 비교, json.dumps)를 JSON 에서 그대로 옮긴 작은 값 형.
//!
//! 입력 JSONL 은 파이썬 `json.dumps(…, ensure_ascii=False)` 로 쓴 것이다. 정수는 크기 제한 없이 원문 10진 글자로,
//! 실수는 원문 글자(= 파이썬 repr)로 들고 있는다. 사전은 키 순서(삽입 순서)를 지킨다.

use std::cmp::Ordering;

#[derive(Clone, Debug)]
pub enum V {
    Null,
    Bool(bool),
    /// 정규형 10진 글자 (앞자리 0 없음, 음수면 '-' 로 시작)
    Int(String),
    /// JSON 원문 글자 (Infinity, -Infinity, NaN 포함)
    Float(String),
    Str(String),
    List(Vec<V>),
    Dict(Vec<(String, V)>),
}

pub type R<T> = Result<T, String>;

impl V {
    pub fn get(&self, k: &str) -> Option<&V> {
        match self {
            V::Dict(kv) => kv.iter().rev().find(|(a, _)| a == k).map(|(_, v)| v),
            _ => None,
        }
    }
    /// `d[k]` (없으면 KeyError)
    pub fn at(&self, k: &str) -> R<&V> {
        self.get(k).ok_or_else(|| format!("KeyError: '{}'", k))
    }
    pub fn as_list(&self) -> R<&[V]> {
        match self {
            V::List(v) => Ok(v),
            _ => Err(format!("TypeError: {} is not iterable", self.type_name())),
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            V::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn type_name(&self) -> &'static str {
        match self {
            V::Null => "NoneType",
            V::Bool(_) => "bool",
            V::Int(_) => "int",
            V::Float(_) => "float",
            V::Str(_) => "str",
            V::List(_) => "list",
            V::Dict(_) => "dict",
        }
    }
    /// 파이썬 참거짓
    pub fn truthy(&self) -> bool {
        match self {
            V::Null => false,
            V::Bool(b) => *b,
            V::Int(s) => s != "0",
            V::Float(s) => float_of(s) != 0.0,
            V::Str(s) => !s.is_empty(),
            V::List(v) => !v.is_empty(),
            V::Dict(v) => !v.is_empty(),
        }
    }
    /// `str(v)` (f-string 의 `{v}`)
    pub fn py_str(&self, out: &mut String) {
        match self {
            V::Str(s) => out.push_str(s),
            _ => self.py_repr(out),
        }
    }
    pub fn to_py_str(&self) -> String {
        let mut s = String::new();
        self.py_str(&mut s);
        s
    }
    /// `repr(v)`. 문자열의 repr 은 인쇄 가능 판정을 ASCII 제어 문자만 본다(근사: 생성 코드에 쓰이는 자리에는 문자열·목록이 오지 않는다).
    pub fn py_repr(&self, out: &mut String) {
        match self {
            V::Null => out.push_str("None"),
            V::Bool(true) => out.push_str("True"),
            V::Bool(false) => out.push_str("False"),
            V::Int(s) => out.push_str(s),
            V::Float(s) => out.push_str(match s.as_str() {
                "Infinity" => "inf",
                "-Infinity" => "-inf",
                "NaN" => "nan",
                _ => s,
            }),
            V::Str(s) => str_repr(out, s),
            V::List(v) => {
                out.push('[');
                for (i, x) in v.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    x.py_repr(out);
                }
                out.push(']');
            }
            V::Dict(kv) => {
                out.push('{');
                for (i, (k, x)) in kv.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    str_repr(out, k);
                    out.push_str(": ");
                    x.py_repr(out);
                }
                out.push('}');
            }
        }
    }
    /// `json.dumps(v, ensure_ascii=False)` (기본 구분자 ", ", ": ")
    pub fn json(&self, out: &mut String) {
        match self {
            V::Null => out.push_str("null"),
            V::Bool(true) => out.push_str("true"),
            V::Bool(false) => out.push_str("false"),
            V::Int(s) | V::Float(s) => out.push_str(s),
            V::Str(s) => json_str(out, s),
            V::List(v) => {
                out.push('[');
                for (i, x) in v.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    x.json(out);
                }
                out.push(']');
            }
            V::Dict(kv) => {
                out.push('{');
                for (i, (k, x)) in kv.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    json_str(out, k);
                    out.push_str(": ");
                    x.json(out);
                }
                out.push('}');
            }
        }
    }
    /// 사전 키·집합 원소로서의 동일성 (파이썬 hash/eq: True == 1, 1 == 1.0 은 같은 키).
    pub fn key(&self) -> R<String> {
        Ok(match self {
            V::Null => "n".into(),
            V::Bool(b) => format!("i{}", *b as u8),
            V::Int(s) => format!("i{}", s),
            V::Float(s) => {
                let f = float_of(s);
                if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e15 {
                    format!("i{}", f as i64)
                } else {
                    format!("f{}", s)
                }
            }
            V::Str(s) => format!("s{}", s),
            V::List(_) | V::Dict(_) => return Err(format!("TypeError: unhashable type: '{}'", self.type_name())),
        })
    }
}

fn float_of(s: &str) -> f64 {
    match s {
        "Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        "NaN" => f64::NAN,
        _ => s.parse().unwrap_or(f64::NAN),
    }
}

fn str_repr(out: &mut String, s: &str) {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    out.push(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(q);
}

/// 파이썬 json 의 문자열 이스케이프 (ensure_ascii=False). `\b`, `\f` 는 짧은 꼴이다.
pub fn json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// 부호 있는 10진 정수 글자 비교
fn int_cmp(a: &str, b: &str) -> Ordering {
    let (na, da) = a.strip_prefix('-').map_or((false, a), |d| (true, d));
    let (nb, db) = b.strip_prefix('-').map_or((false, b), |d| (true, d));
    let mag = da.len().cmp(&db.len()).then_with(|| da.cmp(db));
    match (na, nb) {
        (false, false) => mag,
        (true, true) => mag.reverse(),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
    }
}

fn num_text(v: &V) -> Option<&str> {
    match v {
        V::Bool(true) => Some("1"),
        V::Bool(false) => Some("0"),
        V::Int(s) => Some(s),
        _ => None,
    }
}

/// 파이썬 `<` 비교 (sorted 가 쓰는 것). 비교할 수 없는 형이면 TypeError.
pub fn py_cmp(a: &V, b: &V) -> R<Ordering> {
    if let (Some(x), Some(y)) = (num_text(a), num_text(b)) {
        return Ok(int_cmp(x, y));
    }
    let fnum = |v: &V| match v {
        V::Float(s) => Some(float_of(s)),
        _ => num_text(v).map(|t| t.parse::<f64>().unwrap_or(f64::NAN)),
    };
    if let (Some(x), Some(y)) = (fnum(a), fnum(b)) {
        // NaN 은 무엇과도 작지 않다: sorted 에서 같은 것으로 본다
        return Ok(x.partial_cmp(&y).unwrap_or(Ordering::Equal));
    }
    match (a, b) {
        (V::Str(x), V::Str(y)) => Ok(x.as_bytes().cmp(y.as_bytes())),
        (V::List(x), V::List(y)) => {
            for (p, q) in x.iter().zip(y.iter()) {
                if !py_eq(p, q) {
                    return py_cmp(p, q);
                }
            }
            Ok(x.len().cmp(&y.len()))
        }
        _ => Err(format!("TypeError: '<' not supported between instances of '{}' and '{}'", a.type_name(), b.type_name())),
    }
}

/// 파이썬 `==`
pub fn py_eq(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Null, V::Null) => true,
        (V::Str(x), V::Str(y)) => x == y,
        (V::List(x), V::List(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q)),
        (V::Dict(x), V::Dict(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| b.get(k).map_or(false, |w| py_eq(v, w))) && y.iter().all(|(k, _)| a.get(k).is_some())
        }
        _ => match py_cmp(a, b) {
            Ok(o) => o == Ordering::Equal && !matches!((a, b), (V::Float(s), _) | (_, V::Float(s)) if s == "NaN"),
            Err(_) => false,
        },
    }
}

/// 정수 `n % m` (파이썬 부호 규칙: 결과는 m 과 같은 부호, m > 0)
pub fn int_mod(n: &str, m: u64) -> u64 {
    let (neg, d) = n.strip_prefix('-').map_or((false, n), |d| (true, d));
    let mut r: u64 = 0;
    for b in d.bytes() {
        r = (r * 10 + (b - b'0') as u64) % m;
    }
    if neg && r != 0 {
        m - r
    } else {
        r
    }
}

/// `divmod(n, 1000)` (내림 나눗셈). 몫은 10진 글자, 나머지는 0..999.
pub fn divmod1000(n: &str) -> (String, u64) {
    let (neg, d) = n.strip_prefix('-').map_or((false, n), |d| (true, d));
    let r = int_mod(d, 1000);
    let q = if d.len() > 3 { d[..d.len() - 3].to_string() } else { "0".to_string() };
    if !neg {
        return (q, r);
    }
    if r == 0 {
        return (if q == "0" { q } else { format!("-{}", q) }, 0);
    }
    // -(q*1000 + r) = -(q+1)*1000 + (1000 - r)
    (format!("-{}", add_one(&q)), 1000 - r)
}

fn add_one(d: &str) -> String {
    let mut v: Vec<u8> = d.bytes().collect();
    let mut i = v.len();
    loop {
        if i == 0 {
            v.insert(0, b'1');
            break;
        }
        i -= 1;
        if v[i] == b'9' {
            v[i] = b'0';
        } else {
            v[i] += 1;
            break;
        }
    }
    String::from_utf8(v).unwrap()
}

// ------------------------------------------------------------ JSON 읽기

pub fn parse_json(s: &str) -> R<V> {
    parse_json_skip(s, &[])
}

/// skip 에 든 키(어느 깊이든)의 값은 읽지 않고 건너뛰며, 그 키는 결과 dict 에 넣지 않는다.
/// emit 이 읽지 않는 큰 값(조문 본문 등)에 쓴다.
pub fn parse_json_skip(s: &str, skip: &[&str]) -> R<V> {
    let mut p = P { b: s.as_bytes(), s, i: 0, skip };
    p.ws();
    let v = p.val()?;
    p.ws();
    if p.i != p.b.len() {
        return Err(format!("json: extra data at {}", p.i));
    }
    Ok(v)
}

struct P<'a> {
    b: &'a [u8],
    s: &'a str,
    i: usize,
    skip: &'a [&'a str],
}

impl<'a> P<'a> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }
    fn err<T>(&self, m: &str) -> R<T> {
        Err(format!("json: {} at {}", m, self.i))
    }
    fn lit(&mut self, w: &str, v: V) -> R<V> {
        if self.s[self.i..].starts_with(w) {
            self.i += w.len();
            Ok(v)
        } else {
            self.err("bad literal")
        }
    }
    fn val(&mut self) -> R<V> {
        if self.i >= self.b.len() {
            return self.err("eof");
        }
        match self.b[self.i] {
            b'{' => {
                self.i += 1;
                let mut kv: Vec<(String, V)> = Vec::new();
                self.ws();
                if self.b.get(self.i) == Some(&b'}') {
                    self.i += 1;
                    return Ok(V::Dict(kv));
                }
                loop {
                    self.ws();
                    if self.b.get(self.i) != Some(&b'"') {
                        return self.err("key");
                    }
                    let k = self.string()?;
                    self.ws();
                    if self.b.get(self.i) != Some(&b':') {
                        return self.err("colon");
                    }
                    self.i += 1;
                    self.ws();
                    if self.skip.contains(&k.as_str()) {
                        self.skip_val()?;
                        kv.retain(|(a, _)| *a != k);
                    } else {
                    let v = self.val()?;
                    // 파이썬 dict: 같은 키가 다시 오면 값만 바뀌고 자리는 처음 그대로
                    if let Some(e) = kv.iter_mut().find(|(a, _)| *a == k) {
                        e.1 = v;
                    } else {
                        kv.push((k, v));
                    }
                    }
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            return Ok(V::Dict(kv));
                        }
                        _ => return self.err("object"),
                    }
                }
            }
            b'[' => {
                self.i += 1;
                let mut v = Vec::new();
                self.ws();
                if self.b.get(self.i) == Some(&b']') {
                    self.i += 1;
                    return Ok(V::List(v));
                }
                loop {
                    self.ws();
                    v.push(self.val()?);
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            return Ok(V::List(v));
                        }
                        _ => return self.err("array"),
                    }
                }
            }
            b'"' => Ok(V::Str(self.string()?)),
            b'n' => self.lit("null", V::Null),
            b't' => self.lit("true", V::Bool(true)),
            b'f' => self.lit("false", V::Bool(false)),
            b'N' => self.lit("NaN", V::Float("NaN".into())),
            b'I' => self.lit("Infinity", V::Float("Infinity".into())),
            _ => self.number(),
        }
    }
    /// 값 하나를 만들지 않고 건너뛴다(문자열 안의 괄호·따옴표 이스케이프만 신경 쓴다).
    fn skip_val(&mut self) -> R<()> {
        let mut depth = 0usize;
        loop {
            let c = *self.b.get(self.i).ok_or_else(|| "json: eof in skipped value".to_string())?;
            match c {
                b'"' => {
                    self.i += 1;
                    loop {
                        match self.b.get(self.i) {
                            None => return self.err("unterminated string"),
                            Some(b'\\') => self.i += 2,
                            Some(b'"') => {
                                self.i += 1;
                                break;
                            }
                            _ => self.i += 1,
                        }
                    }
                }
                b'{' | b'[' => {
                    depth += 1;
                    self.i += 1;
                }
                b'}' | b']' => {
                    if depth == 0 {
                        return Ok(());
                    }
                    depth -= 1;
                    self.i += 1;
                }
                b',' if depth == 0 => return Ok(()),
                _ => self.i += 1,
            }
            if depth == 0 && matches!(self.b.get(self.i), Some(b',') | Some(b'}') | Some(b']') | None) {
                return Ok(());
            }
        }
    }
    fn number(&mut self) -> R<V> {
        let st = self.i;
        if self.s[self.i..].starts_with("-Infinity") {
            self.i += 9;
            return Ok(V::Float("-Infinity".into()));
        }
        let mut float = false;
        while self.i < self.b.len() {
            match self.b[self.i] {
                b'0'..=b'9' | b'-' | b'+' => {}
                b'.' | b'e' | b'E' => float = true,
                _ => break,
            }
            self.i += 1;
        }
        let t = &self.s[st..self.i];
        if t.is_empty() || t == "-" {
            return self.err("number");
        }
        if float {
            Ok(V::Float(t.to_string()))
        } else {
            // 파이썬 json 이 쓴 정수는 이미 정규형이다. 혹시 모를 "-0" 만 맞춘다.
            Ok(V::Int(if t == "-0" { "0".into() } else { t.to_string() }))
        }
    }
    fn hex4(&mut self) -> R<u32> {
        let h = self.s.get(self.i..self.i + 4).ok_or_else(|| "json: \\u".to_string())?;
        self.i += 4;
        u32::from_str_radix(h, 16).map_err(|_| "json: \\u".to_string())
    }
    fn string(&mut self) -> R<String> {
        self.i += 1;
        let mut out = String::new();
        loop {
            let st = self.i;
            while self.i < self.b.len() && self.b[self.i] != b'"' && self.b[self.i] != b'\\' {
                self.i += 1;
            }
            out.push_str(&self.s[st..self.i]);
            match self.b.get(self.i) {
                None => return self.err("unterminated string"),
                Some(b'"') => {
                    self.i += 1;
                    return Ok(out);
                }
                _ => {
                    self.i += 1;
                    let c = *self.b.get(self.i).ok_or_else(|| "json: escape".to_string())?;
                    self.i += 1;
                    match c {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let mut u = self.hex4()?;
                            if (0xD800..0xDC00).contains(&u) && self.s[self.i..].starts_with("\\u") {
                                self.i += 2;
                                let lo = self.hex4()?;
                                if (0xDC00..0xE000).contains(&lo) {
                                    u = 0x10000 + ((u - 0xD800) << 10) + (lo - 0xDC00);
                                } else {
                                    return self.err("lone surrogate");
                                }
                            }
                            out.push(char::from_u32(u).ok_or_else(|| "json: lone surrogate (파이썬 str 은 받지만 여기서는 거부)".to_string())?);
                        }
                        _ => return self.err("escape"),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn divmod_floor() {
        assert_eq!(divmod1000("2001"), ("2".into(), 1));
        assert_eq!(divmod1000("5"), ("0".into(), 5));
        assert_eq!(divmod1000("-1"), ("-1".into(), 999));
        assert_eq!(divmod1000("-1000"), ("-1".into(), 0));
        assert_eq!(divmod1000("-1999"), ("-2".into(), 1));
        assert_eq!(int_mod("-1", 24), 23);
        assert_eq!(int_mod("123456789012345678901234567890", 24), (123456789012345678901234567890u128 % 24) as u64);
    }
    #[test]
    fn cmp_ints() {
        assert_eq!(int_cmp("-5", "3"), Ordering::Less);
        assert_eq!(int_cmp("-5", "-30"), Ordering::Greater);
        assert_eq!(int_cmp("100000000000000000000", "99"), Ordering::Greater);
    }
}
