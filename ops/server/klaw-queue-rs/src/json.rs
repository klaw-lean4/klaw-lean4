//! 경량 RFC 8259 JSON 파서·직렬화기 (외부 의존성 없음).

use std::collections::BTreeMap;
use std::fmt;

/// 파서가 허용하는 최대 컨테이너 중첩 깊이.
/// 파싱된 값은 이 깊이 안에서만 만들어지므로 직렬화·Drop의 재귀도 함께 상한이 걸린다.
pub const MAX_DEPTH: usize = 128;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Num(f64),
    Int(i64),
    Str(String),
    Arr(Vec<Value>),
    Obj(BTreeMap<String, Value>),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(i) => Some(*i),
            // f64는 정수이고 i64 범위 안일 때만 정수로 받아들인다.
            // 범위 밖 포화·소수 절삭을 하지 않는다.
            Value::Num(f)
                if f.is_finite()
                    && f.fract() == 0.0
                    && *f >= -9223372036854775808.0
                    && *f < 9223372036854775808.0 =>
            {
                Some(*f as i64)
            }
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Value::Int(i) if *i >= 0 => Some(*i as u64),
            // f64는 정수이고 u64 범위 안일 때만 받아들인다.
            Value::Num(f)
                if f.is_finite()
                    && f.fract() == 0.0
                    && *f >= 0.0
                    && *f < 18446744073709551616.0 =>
            {
                Some(*f as u64)
            }
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Num(f) => Some(*f),
            Value::Int(i) => Some(*i as f64),
            _ => None,
        }
    }

    pub fn as_obj(&self) -> Option<&BTreeMap<String, Value>> {
        match self {
            Value::Obj(m) => Some(m),
            _ => None,
        }
    }

    pub fn as_obj_mut(&mut self) -> Option<&mut BTreeMap<String, Value>> {
        match self {
            Value::Obj(m) => Some(m),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_obj()?.get(key)
    }

    pub fn to_json_string(&self) -> String {
        let mut out = String::with_capacity(256);
        self.write_json(&mut out);
        out
    }

    fn write_json(&self, out: &mut String) {
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Int(i) => out.push_str(&i.to_string()),
            Value::Num(f) => {
                if f.is_finite() {
                    let s = format!("{}", f);
                    out.push_str(&s);
                    if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                        out.push_str(".0");
                    }
                } else {
                    out.push_str("null");
                }
            }
            Value::Str(s) => write_escaped_str(s, out),
            Value::Arr(a) => {
                out.push('[');
                for (idx, v) in a.iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    v.write_json(out);
                }
                out.push(']');
            }
            Value::Obj(m) => {
                out.push('{');
                for (idx, (k, v)) in m.iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    write_escaped_str(k, out);
                    out.push(':');
                    v.write_json(out);
                }
                out.push('}');
            }
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_json_string())
    }
}

fn write_escaped_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn obj(pairs: Vec<(&str, Value)>) -> Value {
    let mut m = BTreeMap::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    Value::Obj(m)
}

pub fn parse(input: &str) -> Result<Value, String> {
    let mut p = Parser {
        bytes: input.as_bytes(),
        pos: 0,
    };
    p.skip_ws();
    let v = p.parse_value(0)?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(format!("trailing bytes at {}", p.pos));
    }
    Ok(v)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<Value, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'n') => self.parse_lit(b"null", Value::Null),
            Some(b't') => self.parse_lit(b"true", Value::Bool(true)),
            Some(b'f') => self.parse_lit(b"false", Value::Bool(false)),
            Some(b'"') => self.parse_string().map(Value::Str),
            Some(b'[') => self.parse_array(depth),
            Some(b'{') => self.parse_object(depth),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number(),
            Some(c) => Err(format!("unexpected byte '{}' at {}", c as char, self.pos)),
            None => Err("unexpected EOF".to_string()),
        }
    }

    fn parse_lit(&mut self, lit: &[u8], val: Value) -> Result<Value, String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(format!("expected literal at {}", self.pos))
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    if self.pos >= self.bytes.len() {
                        return Err("unterminated escape".to_string());
                    }
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\x08'),
                        b'f' => out.push('\x0c'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            match code {
                                0xD800..=0xDBFF => {
                                    // 상위 서로게이트는 반드시 짝이 맞는 하위 서로게이트가 이어져야 한다.
                                    if !self.bytes[self.pos..].starts_with(b"\\u") {
                                        return Err(format!(
                                            "unpaired high surrogate at {}",
                                            self.pos
                                        ));
                                    }
                                    self.pos += 2;
                                    let low = self.parse_hex4()?;
                                    if !(0xDC00..=0xDFFF).contains(&low) {
                                        return Err(format!(
                                            "invalid low surrogate at {}",
                                            self.pos
                                        ));
                                    }
                                    let cp = 0x10000
                                        + (((code as u32 - 0xD800) << 10)
                                            | (low as u32 - 0xDC00));
                                    let ch = char::from_u32(cp).ok_or_else(|| {
                                        format!("invalid surrogate pair at {}", self.pos)
                                    })?;
                                    out.push(ch);
                                }
                                0xDC00..=0xDFFF => {
                                    return Err(format!(
                                        "unpaired low surrogate at {}",
                                        self.pos
                                    ));
                                }
                                _ => {
                                    let ch = char::from_u32(code as u32).ok_or_else(|| {
                                        format!("invalid unicode escape at {}", self.pos)
                                    })?;
                                    out.push(ch);
                                }
                            }
                        }
                        _ => return Err(format!("invalid escape at {}", self.pos)),
                    }
                }
                // RFC 8259는 문자열 안의 원시 제어문자(U+0000..U+001F)를 금지한다.
                b if b < 0x20 => {
                    return Err(format!(
                        "unescaped control character 0x{:02x} at {}",
                        b, self.pos
                    ));
                }
                b if b < 0x80 => {
                    out.push(b as char);
                    self.pos += 1;
                }
                _ => {
                    let rest = std::str::from_utf8(&self.bytes[self.pos..])
                        .map_err(|e| format!("utf8 error: {}", e))?;
                    let ch = rest.chars().next().ok_or("eof in string")?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        Err("unterminated string".to_string())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("truncated \\u escape".to_string());
        }
        let hex = &self.bytes[self.pos..self.pos + 4];
        if !hex.iter().all(|b| b.is_ascii_hexdigit()) {
            return Err("invalid hex digits".to_string());
        }
        let s = std::str::from_utf8(hex).map_err(|_| "invalid hex".to_string())?;
        self.pos += 4;
        u16::from_str_radix(s, 16).map_err(|_| "invalid hex digits".to_string())
    }

    fn parse_number(&mut self) -> Result<Value, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        // RFC 8259 정수부: 선행 0은 단독으로만 허용하고, 그 밖에는 [1-9][0-9]*
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(format!("leading zero in number at {}", start));
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(format!("expected digit in number at {}", self.pos)),
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(format!("expected digit after '.' at {}", self.pos));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(format!("expected exponent digit at {}", self.pos));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| "bad num")?;
        if !is_float {
            if let Ok(i) = s.parse::<i64>() {
                return Ok(Value::Int(i));
            }
            // i64 범위 밖 정수는 f64로 떨어뜨려 정밀도를 잃는 대신 거부한다.
            return Err(format!("integer out of range: {}", s));
        }
        let f = s
            .parse::<f64>()
            .map_err(|_| format!("invalid number '{}'", s))?;
        if !f.is_finite() {
            return Err(format!("number out of range: {}", s));
        }
        Ok(Value::Num(f))
    }

    fn parse_array(&mut self, depth: usize) -> Result<Value, String> {
        let depth = depth + 1;
        if depth > MAX_DEPTH {
            return Err(format!("nesting too deep at {}", self.pos));
        }
        self.pos += 1;
        let mut arr = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Value::Arr(arr));
        }
        loop {
            arr.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Value::Arr(arr));
                }
                _ => return Err(format!("expected ',' or ']' at {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<Value, String> {
        let depth = depth + 1;
        if depth > MAX_DEPTH {
            return Err(format!("nesting too deep at {}", self.pos));
        }
        self.pos += 1;
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Value::Obj(map));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(format!("expected string key at {}", self.pos));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' at {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            map.insert(key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Value::Obj(map));
                }
                _ => return Err(format!("expected ',' or '}}' at {}", self.pos)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_valid_numbers_and_grammar() {
        assert_eq!(parse("0").unwrap(), Value::Int(0));
        assert_eq!(parse("-0").unwrap(), Value::Int(0));
        assert_eq!(parse("1").unwrap(), Value::Int(1));
        assert_eq!(parse("-42").unwrap(), Value::Int(-42));
        assert_eq!(parse("1.5").unwrap(), Value::Num(1.5));
        assert_eq!(parse("1e3").unwrap(), Value::Num(1000.0));
        assert_eq!(parse("1E-3").unwrap(), Value::Num(0.001));
        assert_eq!(
            parse("9223372036854775807").unwrap(),
            Value::Int(i64::MAX)
        );
        assert_eq!(
            parse("-9223372036854775808").unwrap(),
            Value::Int(i64::MIN)
        );

        // RFC 8259 숫자 문법 위반
        for bad in [
            "01",
            "-01",
            "00",
            "1.",
            "1.e2",
            "1e",
            "1e+",
            "1e-",
            "+1",
            ".5",
            "-",
            "--1",
            "1e999",
            "-1e999",
            "9223372036854775808",
            "-9223372036854775809",
        ] {
            assert!(parse(bad).is_err(), "should reject {}", bad);
        }
    }

    #[test]
    fn test_string_control_chars_and_surrogates() {
        // 이스케이프된 제어문자는 허용
        assert_eq!(parse(r#""\u0001\n\t""#).unwrap(), Value::Str("\u{1}\n\t".into()));
        // 원시 제어문자는 금지
        assert!(parse("\"a\u{0001}b\"").is_err());
        assert!(parse("\"a\nb\"").is_err());
        assert!(parse("\"a\tb\"").is_err());

        // 유효한 서로게이트 짝
        assert_eq!(
            parse(r#""\ud83d\ude00""#).unwrap(),
            Value::Str("\u{1F600}".into())
        );
        assert_eq!(
            parse(r#""\ud834\udd1e""#).unwrap(),
            Value::Str("\u{1D11E}".into())
        );
        // 짝 없는 서로게이트·잘못된 짝은 오류
        for bad in [
            r#""\ud800""#,
            r#""\udc00""#,
            r#""\ud800A""#,
            r#""\ud800\u0041""#,
            r#""\ud800\ud800""#,
            r#""\udc00\ud800""#,
            r#""\u+123""#,
            r#""\u12""#,
        ] {
            assert!(parse(bad).is_err(), "should reject {}", bad);
        }
    }

    #[test]
    fn test_nesting_depth_limit() {
        let ok = format!(
            "{}{}",
            "[".repeat(MAX_DEPTH),
            "]".repeat(MAX_DEPTH)
        );
        assert!(parse(&ok).is_ok());
        let too_deep = format!(
            "{}{}",
            "[".repeat(MAX_DEPTH + 1),
            "]".repeat(MAX_DEPTH + 1)
        );
        assert!(parse(&too_deep).is_err());

        let mut deep_obj = String::new();
        for _ in 0..=MAX_DEPTH {
            deep_obj.push_str("{\"a\":");
        }
        deep_obj.push('1');
        for _ in 0..=MAX_DEPTH {
            deep_obj.push('}');
        }
        assert!(parse(&deep_obj).is_err());

        // 훨씬 깊은 입력도 스택 오버플로 없이 오류로 끝난다
        let huge = format!("{}{}", "[".repeat(50_000), "]".repeat(50_000));
        assert!(parse(&huge).is_err());
    }

    #[test]
    fn test_as_int_rejects_non_integral_and_out_of_range() {
        assert_eq!(parse("1e30").unwrap().as_u64(), None);
        assert_eq!(parse("1e30").unwrap().as_i64(), None);
        assert_eq!(parse("-1.9").unwrap().as_i64(), None);
        assert_eq!(parse("-1.9").unwrap().as_u64(), None);
        assert_eq!(parse("42.0").unwrap().as_u64(), Some(42));
        assert_eq!(parse("42.0").unwrap().as_i64(), Some(42));
        assert_eq!(parse("-42").unwrap().as_i64(), Some(-42));
        assert_eq!(parse("-42").unwrap().as_u64(), None);
        assert_eq!(Value::Num(18446744073709551616.0).as_u64(), None);
        assert_eq!(Value::Num(9223372036854775808.0).as_i64(), None);
        assert_eq!(Value::Num(f64::INFINITY).as_u64(), None);
        assert_eq!(Value::Int(i64::MAX).as_u64(), Some(i64::MAX as u64));
    }
}
