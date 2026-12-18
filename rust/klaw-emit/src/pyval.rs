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
                if f.is_nan() {
                    // 파이썬은 NaN 키를 서로 다른 객체로 보지만, JSON 에서 온 NaN 을
                    // 하나의 키로 접으면 서로 다른 값이 같은 번호·식별자가 된다 (#875).
                    return Err("ValueError: NaN 은 사전 키가 될 수 없다".into());
                }
                if f.is_finite() && f.fract() == 0.0 {
                    // 정수형 실수는 크기와 무관하게 같은 값의 정수와 같은 키다.
                    // {:.0} 은 f64 가 실제로 나타내는 정수를 정확히 찍는다(-0.0 은 0 으로).
                    if f == 0.0 {
                        "i0".into()
                    } else {
                        format!("i{:.0}", f)
                    }
                } else {
                    // 1.50 과 1.5, 1e999 와 Infinity 처럼 표기가 달라도 같은 값이면 같은 키다.
                    format!("f{:016x}", f.to_bits())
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

/// 파이썬 `repr(float)` 와 `json.dumps(float)` 의 글자.
/// json.loads 는 실수 리터럴을 f64 로 읽으므로 `1.50` 은 `1.5`, `1e999` 는 `Infinity` 가 된다.
/// 심볼 JSON·결함 키가 원문 표기에 따라 갈리지 않도록 여기서 한 번에 정규화한다 (#875).
fn py_float_repr(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    // Rust 의 {:e} 는 왕복 가능한 최단 가수를 내고, 파이썬 repr 도 같은 최단 가수를 쓴다.
    // 다른 것은 지수 표기 조건(-4 이하 또는 16 이상만 지수)과 지수 꼴(+ 부호, 두 자리)뿐이다.
    let e = format!("{:e}", f);
    let (mant, exp_s) = e.split_once('e').expect("{:e} 형식");
    let neg = mant.starts_with('-');
    let mant = mant.strip_prefix('-').unwrap_or(mant);
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let exp: i32 = exp_s.parse().expect("지수");
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if exp < -4 || exp >= 16 {
        out.push(digits.as_bytes()[0] as char);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        if exp < 0 {
            out.push('-');
        } else {
            out.push('+');
        }
        let ae = exp.unsigned_abs();
        if ae < 10 {
            out.push('0');
        }
        out.push_str(&ae.to_string());
    } else if exp >= 0 {
        let int_len = exp as usize + 1;
        if digits.len() <= int_len {
            out.push_str(&digits);
            for _ in digits.len()..int_len {
                out.push('0');
            }
            out.push_str(".0");
        } else {
            out.push_str(&digits[..int_len]);
            out.push('.');
            out.push_str(&digits[int_len..]);
        }
    } else {
        out.push_str("0.");
        for _ in 0..(-exp - 1) {
            out.push('0');
        }
        out.push_str(&digits);
    }
    out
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

/// 정수 글자와 실수의 정확한 비교. 둘 다 f64 로 바꾸면 2^53+1 이 9007199254740992.0 과 같아진다.
fn int_float_cmp(x: &str, f: f64) -> R<Ordering> {
    if f.is_nan() {
        return Err("ValueError: NaN 은 순서 비교를 할 수 없다".into());
    }
    if f.is_infinite() {
        return Ok(if f > 0.0 { Ordering::Less } else { Ordering::Greater });
    }
    if f.fract() == 0.0 {
        let t = if f == 0.0 { "0".to_string() } else { format!("{:.0}", f) };
        return Ok(int_cmp(x, &t));
    }
    // 비정수 실수는 |f| < 2^52 라 버림이 i128 에 정확히 들어간다.
    let t = f.trunc() as i128;
    Ok(match int_cmp(x, &t.to_string()) {
        Ordering::Equal => {
            if f > 0.0 {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        o => o,
    })
}

/// 파이썬 `<` 비교 (sorted 가 쓰는 것). 비교할 수 없는 형이면 TypeError, NaN 이 끼면 ValueError.
pub fn py_cmp(a: &V, b: &V) -> R<Ordering> {
    if let (Some(x), Some(y)) = (num_text(a), num_text(b)) {
        return Ok(int_cmp(x, y));
    }
    match (a, b) {
        (V::Float(s), V::Float(t)) => {
            let (x, y) = (float_of(s), float_of(t));
            if x.is_nan() || y.is_nan() {
                return Err("ValueError: NaN 은 순서 비교를 할 수 없다".into());
            }
            return Ok(x.partial_cmp(&y).unwrap());
        }
        (V::Float(s), _) if num_text(b).is_some() => {
            return Ok(int_float_cmp(num_text(b).unwrap(), float_of(s))?.reverse());
        }
        (_, V::Float(t)) if num_text(a).is_some() => {
            return int_float_cmp(num_text(a).unwrap(), float_of(t));
        }
        _ => {}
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
    let mut p = P { b: s.as_bytes(), s, i: 0, skip, depth: 0 };
    p.ws();
    let v = p.val()?;
    p.ws();
    if p.i != p.b.len() {
        return Err(format!("json: extra data at {}", p.i));
    }
    Ok(v)
}

/// 컨테이너 중첩 상한. 정상 레코드의 깊이는 10 남짓이고, 상한이 없으면 깊게 중첩된 입력이
/// 재귀(`val`·`skip_val`)로 스택을 소진한다.
const MAX_DEPTH: usize = 128;

struct P<'a> {
    b: &'a [u8],
    s: &'a str,
    i: usize,
    skip: &'a [&'a str],
    depth: usize,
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
    /// 컨테이너에 들어간다. 상한을 넘으면 조용히 받지 않고 오류로 끝낸다.
    fn enter(&mut self) -> R<()> {
        if self.depth >= MAX_DEPTH {
            return self.err("nesting too deep");
        }
        self.depth += 1;
        Ok(())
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
                self.enter()?;
                self.i += 1;
                let mut kv: Vec<(String, V)> = Vec::new();
                self.ws();
                if self.b.get(self.i) == Some(&b'}') {
                    self.i += 1;
                    self.depth -= 1;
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
                            self.depth -= 1;
                            return Ok(V::Dict(kv));
                        }
                        _ => return self.err("object"),
                    }
                }
            }
            b'[' => {
                self.enter()?;
                self.i += 1;
                let mut v = Vec::new();
                self.ws();
                if self.b.get(self.i) == Some(&b']') {
                    self.i += 1;
                    self.depth -= 1;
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
                            self.depth -= 1;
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
    /// 값 하나를 만들지 않고 건너뛴다. 구조·문자열·숫자 문법은 정상 값과 똑같이 검사한다.
    fn skip_val(&mut self) -> R<()> {
        self.ws();
        if self.i >= self.b.len() {
            return self.err("eof");
        }
        match self.b[self.i] {
            b'{' => {
                self.enter()?;
                self.i += 1;
                self.ws();
                if self.b.get(self.i) == Some(&b'}') {
                    self.i += 1;
                    self.depth -= 1;
                    return Ok(());
                }
                loop {
                    self.ws();
                    self.skip_string()?;
                    self.ws();
                    if self.b.get(self.i) != Some(&b':') {
                        return self.err("colon");
                    }
                    self.i += 1;
                    self.skip_val()?;
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            self.depth -= 1;
                            return Ok(());
                        }
                        _ => return self.err("object"),
                    }
                }
            }
            b'[' => {
                self.enter()?;
                self.i += 1;
                self.ws();
                if self.b.get(self.i) == Some(&b']') {
                    self.i += 1;
                    self.depth -= 1;
                    return Ok(());
                }
                loop {
                    self.skip_val()?;
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            self.depth -= 1;
                            return Ok(());
                        }
                        _ => return self.err("array"),
                    }
                }
            }
            b'"' => self.skip_string(),
            b'n' => self.skip_lit("null"),
            b't' => self.skip_lit("true"),
            b'f' => self.skip_lit("false"),
            b'N' => self.skip_lit("NaN"),
            b'I' => self.skip_lit("Infinity"),
            _ => {
                self.scan_number()?;
                Ok(())
            }
        }
    }
    fn skip_lit(&mut self, w: &str) -> R<()> {
        if self.s[self.i..].starts_with(w) {
            self.i += w.len();
            Ok(())
        } else {
            self.err("bad literal")
        }
    }
    /// 건너뛸 문자열: 이스케이프·제어문자 문법만 검사하고 만들지 않는다.
    fn skip_string(&mut self) -> R<()> {
        if self.b.get(self.i) != Some(&b'"') {
            return self.err("string");
        }
        self.i += 1;
        loop {
            let c = *self.b.get(self.i).ok_or_else(|| "json: unterminated string".to_string())?;
            match c {
                b'"' => {
                    self.i += 1;
                    return Ok(());
                }
                b'\\' => {
                    self.i += 1;
                    let e = *self.b.get(self.i).ok_or_else(|| "json: escape".to_string())?;
                    self.i += 1;
                    match e {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                        b'u' => {
                            // 정상 파싱과 같은 규칙(짝 없는 서로게이트 거부)으로 검사한다.
                            self.unicode_escape()?;
                        }
                        _ => return self.err("escape"),
                    }
                }
                c if c < 0x20 => return self.err("control character in string"),
                _ => self.i += 1,
            }
        }
    }
    /// JSON 수 문법을 검사한다: `-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?` 또는 `-Infinity`.
    /// 돌려주는 것은 (시작 위치, 실수인가). 끝은 반드시 구분자나 끝이어야 한다.
    fn scan_number(&mut self) -> R<(usize, bool)> {
        let st = self.i;
        if self.s[self.i..].starts_with("-Infinity") {
            self.i += 9;
            return Ok((st, true));
        }
        let b = self.b;
        if self.i < b.len() && b[self.i] == b'-' {
            self.i += 1;
        }
        if self.i >= b.len() {
            return self.err("number");
        }
        match b[self.i] {
            b'0' => {
                self.i += 1;
                if self.i < b.len() && b[self.i].is_ascii_digit() {
                    return self.err("number leading zero");
                }
            }
            b'1'..=b'9' => {
                self.i += 1;
                while self.i < b.len() && b[self.i].is_ascii_digit() {
                    self.i += 1;
                }
            }
            _ => return self.err("number"),
        }
        let mut is_float = false;
        if self.i < b.len() && b[self.i] == b'.' {
            is_float = true;
            self.i += 1;
            let ds = self.i;
            while self.i < b.len() && b[self.i].is_ascii_digit() {
                self.i += 1;
            }
            if self.i == ds {
                return self.err("number fraction");
            }
        }
        if self.i < b.len() && matches!(b[self.i], b'e' | b'E') {
            is_float = true;
            self.i += 1;
            if self.i < b.len() && matches!(b[self.i], b'+' | b'-') {
                self.i += 1;
            }
            let ds = self.i;
            while self.i < b.len() && b[self.i].is_ascii_digit() {
                self.i += 1;
            }
            if self.i == ds {
                return self.err("number exponent");
            }
        }
        if self.i < b.len() && !matches!(b[self.i], b' ' | b'\t' | b'\n' | b'\r' | b',' | b']' | b'}') {
            return self.err("number trailing");
        }
        Ok((st, is_float))
    }
    fn number(&mut self) -> R<V> {
        let (st, is_float) = self.scan_number()?;
        let t = &self.s[st..self.i];
        if is_float {
            Ok(V::Float(py_float_repr(t.parse::<f64>().unwrap_or(f64::NAN))))
        } else if t == "-0" {
            // 파이썬 json 은 -0 을 정수 0으로 읽는다.
            Ok(V::Int("0".into()))
        } else {
            Ok(V::Int(t.to_string()))
        }
    }
    fn hex4(&mut self) -> R<u32> {
        let h = self.s.get(self.i..self.i + 4).ok_or_else(|| "json: \\u".to_string())?;
        if !h.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err("json: \\u".to_string());
        }
        self.i += 4;
        u32::from_str_radix(h, 16).map_err(|_| "json: \\u".to_string())
    }
    /// `\uXXXX` 이스케이프를 읽어 문자 하나를 낸다. 짝을 이루는 서로게이트만 받고
    /// 짝 없는 서로게이트는 거부한다(정상 파싱과 건너뛰기가 같은 규칙을 쓴다).
    fn unicode_escape(&mut self) -> R<char> {
        let mut u = self.hex4()?;
        if (0xD800..0xDC00).contains(&u) {
            if !self.s[self.i..].starts_with("\\u") {
                return self.err("lone surrogate");
            }
            self.i += 2;
            let lo = self.hex4()?;
            if !(0xDC00..0xE000).contains(&lo) {
                return self.err("lone surrogate");
            }
            u = 0x10000 + ((u - 0xD800) << 10) + (lo - 0xDC00);
        }
        char::from_u32(u).ok_or_else(|| "json: lone surrogate (파이썬 str 은 받지만 여기서는 거부)".to_string())
    }
    fn string(&mut self) -> R<String> {
        self.i += 1;
        let mut out = String::new();
        loop {
            let st = self.i;
            while self.i < self.b.len() && self.b[self.i] != b'"' && self.b[self.i] != b'\\' {
                if self.b[self.i] < 0x20 {
                    return self.err("control character in string");
                }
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
                        b'u' => out.push(self.unicode_escape()?),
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
    #[test]
    fn float_key_and_cmp_use_python_numeric_equality() {
        let k = |s: &str| parse_json(s).unwrap().key().unwrap();
        assert_eq!(k("1000000000000000"), k("1000000000000000.0"));
        assert_eq!(k("1.50"), k("1.5"));
        assert_eq!(k("1e999"), k("Infinity"));
        assert_eq!(k("-0.0"), k("0"));
        assert_ne!(k("9007199254740993"), k("9007199254740992.0"));
        let c = |a: &str, b: &str| py_cmp(&parse_json(a).unwrap(), &parse_json(b).unwrap());
        assert_eq!(c("9007199254740993", "9007199254740992.0").unwrap(), Ordering::Greater);
        assert_eq!(c("1", "1.5").unwrap(), Ordering::Less);
        assert_eq!(c("-1", "-1.5").unwrap(), Ordering::Greater);
        assert_eq!(c("-2", "-1.5").unwrap(), Ordering::Less);
        assert!(c("1", "NaN").is_err(), "NaN 상한이 같다고 판정되면 안 된다");
        assert!(c("NaN", "NaN").is_err());
        assert!(!py_eq(&parse_json("NaN").unwrap(), &parse_json("NaN").unwrap()));
    }
    #[test]
    fn rejects_malformed_numbers_and_strings() {
        // 무효한 수: 앞자리 0, 소수점·지수 꼴 오류, 부호 오류
        for bad in [
            "01000", "-01", "00", "1.", ".5", "1e", "1e+", "+1", "--1", "1.2.3", "[01000]", "{\"a\":01000}",
            "\"raw\nnewline\"", "\"bad\\xescape\"", "\"bad\\u12\"",
        ] {
            assert!(parse_json(bad).is_err(), "malformed JSON accepted: {bad:?}");
        }
        for ok in ["0", "-0", "123", "-45", "1.5", "-2E-3", "1e10", "Infinity", "-Infinity", "NaN", r#""\u0041""#] {
            assert!(parse_json(ok).is_ok(), "valid JSON rejected: {ok:?}");
        }
        assert!(matches!(parse_json("-0").unwrap(), V::Int(ref s) if s == "0"));
    }
    #[test]
    fn deep_nesting_is_rejected_instead_of_exhausting_the_stack() {
        // 정상 레코드의 깊이는 10 남짓이다. 상한을 넘는 입력은 조용히 받지 않고 거부한다.
        let ok = format!("{}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert!(parse_json(&ok).is_ok(), "상한 길이의 중첩은 받아야 함");
        let deep = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert!(parse_json(&deep).is_err(), "상한을 넘는 중첩을 받아들임");
        // 건너뛰는 필드도 같은 상한을 지킨다.
        let skip: &[&str] = &["text"];
        let deep_skip = format!(r#"{{"text":{},"id":"1"}}"#, format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1)));
        assert!(parse_json_skip(&deep_skip, skip).is_err(), "건너뛰는 필드의 깊은 중첩을 받아들임");
    }
    #[test]
    fn float_literals_are_canonicalized_like_python_json_and_repr() {
        // json.loads 는 실수 리터럴을 f64 로 읽고 json.dumps 는 repr 로 내므로,
        // 표기만 다른 같은 값이 심볼 JSON·결함 키에서 갈리지 않는다(#875).
        let j = |s: &str| {
            let v = parse_json(s).unwrap();
            let mut o = String::new();
            v.json(&mut o);
            o
        };
        assert_eq!(j("1.50"), "1.5");
        assert_eq!(j("1.5"), "1.5");
        assert_eq!(j("1e999"), "Infinity");
        assert_eq!(j("Infinity"), "Infinity");
        assert_eq!(j("-1e999"), "-Infinity");
        assert_eq!(j("-0.0"), "-0.0");
        assert_eq!(j("1e16"), "1e+16");
        assert_eq!(j("1234567890123456.0"), "1234567890123456.0");
        assert_eq!(j("0.00001"), "1e-05");
        // NaN 은 파이썬 사전에서 서로 다른 키인데 하나로 접히면 안 된다.
        assert!(parse_json("NaN").unwrap().key().is_err());
        assert_ne!(parse_json("1.50").unwrap().key().unwrap(), parse_json("2").unwrap().key().unwrap());
        assert_eq!(parse_json("1.50").unwrap().key().unwrap(), parse_json("1.5").unwrap().key().unwrap());
    }

    #[test]
    fn skipped_strings_use_the_same_surrogate_rules_as_parsed_strings() {
        let skip: &[&str] = &["text"];
        // 짝 없는 서로게이트는 정상 파싱 경로와 똑같이 거부한다.
        for bad in [r#""\ud800""#, r#""\udc00""#, r#""\ud800\u0041""#] {
            assert!(parse_json(bad).is_err(), "정상 경로가 받아들임: {bad}");
            let doc = format!(r#"{{"text":{bad},"id":"1"}}"#);
            assert!(parse_json_skip(&doc, skip).is_err(), "건너뛰는 필드가 받아들임: {bad}");
        }
        // 올바른 짝과 BMP 문자는 양쪽 경로가 모두 받는다.
        for good in [r#""\ud83d\ude00""#, r#""\u0041""#] {
            assert!(parse_json(good).is_ok(), "정상 경로가 거부: {good}");
            let doc = format!(r#"{{"text":{good},"id":"1"}}"#);
            assert!(parse_json_skip(&doc, skip).is_ok(), "건너뛰는 필드가 거부: {good}");
        }
    }
    #[test]
    fn skipped_fields_are_still_validated_as_json() {
        let skip: &[&str] = &["text"];
        for bad in [
            r#"{"text":@@@,"id":"1"}"#,
            r#"{"text":01000,"id":"1"}"#,
            r#"{"text":{"a":[1,2,]},"id":"1"}"#,
            r#"{"text":[1,2,"id":"1"}"#,
            r#"{"text":tru,"id":"1"}"#,
            r#"{"text":"bad\x","id":"1"}"#,
            r#"{"text":{"k" 1},"id":"1"}"#,
        ] {
            assert!(parse_json_skip(bad, skip).is_err(), "malformed skipped value accepted: {bad:?}");
        }
        let ok = parse_json_skip(r#"{"text":{"a":[1,"x",{"y":null}],"b":"c\n"},"id":"1"}"#, skip).unwrap();
        assert!(ok.get("text").is_none());
        assert_eq!(ok.at("id").unwrap().as_str(), Some("1"));
        assert_eq!(parse_json_skip(r#"{"text":[],"id":2}"#, skip).unwrap().at("id").unwrap().as_str(), None);
    }
}
