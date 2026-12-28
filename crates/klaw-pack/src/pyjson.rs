//! 파이썬 `json.dumps` 바이트 꼴 (klaw-sem 의 pyjson 을 옮겨 씀).
//!
//! - `std_line`: `json.dumps(obj, ensure_ascii=False)` (구분자 `, `·`: `) + 줄바꿈.
//! - `indent1`: `json.dump(obj, f, ensure_ascii=False, indent=1)` (끝 줄바꿈 없음).
//!
//! 글 이스케이프는 `"`·`\`·제어 문자(< 0x20)만이고 serde_json 과 같다. 수는 `arbitrary_precision` 이라
//! 읽은 글 그대로 다시 쓴다. 새로 만드는 실수는 `py_float` 로 파이썬 `repr` 꼴을 만든다.

use serde::Serialize;
use serde_json::ser::{Formatter, PrettyFormatter, Serializer};
use serde_json::Value;
use std::io;

struct StdFmt;

impl Formatter for StdFmt {
    fn begin_array_value<W: ?Sized + io::Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_key<W: ?Sized + io::Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_value<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        w.write_all(b": ")
    }
}

pub fn write_std(buf: &mut Vec<u8>, v: &Value) {
    let mut ser = Serializer::with_formatter(&mut *buf, StdFmt);
    v.serialize(&mut ser).expect("json");
}

/// `json.dumps(v, ensure_ascii=False) + "\n"`
pub fn std_line(v: &Value) -> Vec<u8> {
    let mut b = Vec::with_capacity(256);
    write_std(&mut b, v);
    b.push(b'\n');
    b
}

pub fn std_string(v: &Value) -> String {
    let mut b = Vec::new();
    write_std(&mut b, v);
    String::from_utf8(b).expect("utf8")
}

/// `json.dump(v, f, ensure_ascii=False, indent=1)`
pub fn indent1(v: &Value) -> Vec<u8> {
    let mut b = Vec::new();
    let mut ser = Serializer::with_formatter(&mut b, PrettyFormatter::with_indent(b" "));
    v.serialize(&mut ser).expect("json");
    b
}

/// 파이썬 `repr(float)` (가장 짧은 왕복 자릿수, 지수는 -4 미만 또는 16 이상일 때 `e±XX`).
pub fn py_float_repr(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let e = format!("{:e}", f); // 예: "-1.2345e-5"
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let n = digits.len() as i32;
    let mut s = String::new();
    if neg {
        s.push('-');
    }
    if (-4..16).contains(&exp) {
        if exp >= 0 {
            if n <= exp + 1 {
                s.push_str(&digits);
                for _ in 0..(exp + 1 - n) {
                    s.push('0');
                }
                s.push_str(".0");
            } else {
                s.push_str(&digits[..(exp + 1) as usize]);
                s.push('.');
                s.push_str(&digits[(exp + 1) as usize..]);
            }
        } else {
            s.push_str("0.");
            for _ in 0..(-exp - 1) {
                s.push('0');
            }
            s.push_str(&digits);
        }
    } else {
        s.push_str(&digits[..1]);
        if n > 1 {
            s.push('.');
            s.push_str(&digits[1..]);
        }
        s.push('e');
        s.push(if exp < 0 { '-' } else { '+' });
        s.push_str(&format!("{:02}", exp.abs()));
    }
    s
}

pub fn py_float(f: f64) -> Value {
    // NaN·무한대는 JSON 숫자가 될 수 없어 패닉 대신 null 로 적는다 (#768).
    if !f.is_finite() {
        return Value::Null;
    }
    Value::Number(serde_json::from_str(&py_float_repr(f)).expect("float"))
}

/// 값의 파이썬 `str()` 꼴 (로그 줄용): 글은 그대로, 나머지는 json.
pub fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        _ => std_string(v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn floats() {
        for (f, s) in [(0.003, "0.003"), (1.0, "1.0"), (1e-5, "1e-05"), (1e16, "1e+16"), (123456.5, "123456.5"),
                       (0.0001, "0.0001"), (1.5e300, "1.5e+300"), (-2.25, "-2.25"), (12345678901234567.0, "1.2345678901234568e+16")] {
            assert_eq!(py_float_repr(f), s);
        }
    }

    #[test]
    fn styles() {
        let v = json!({"a": [1, "가\n\u{1c}\"", {}], "b": [], "c": {"d": null, "e": true}});
        assert_eq!(std_string(&v), "{\"a\": [1, \"가\\n\\u001c\\\"\", {}], \"b\": [], \"c\": {\"d\": null, \"e\": true}}");
        assert_eq!(String::from_utf8(indent1(&json!({"a": [1, 2], "b": {}, "c": []}))).unwrap(), "{\n \"a\": [\n  1,\n  2\n ],\n \"b\": {},\n \"c\": []\n}");
    }
}
