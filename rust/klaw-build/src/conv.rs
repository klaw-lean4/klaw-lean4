//! JSON(serde_json, 키 차례 유지·수 글 그대로) ↔ 피클 값.
//! 법령 dict 에서 파이썬이 튜플로 두는 자리는 둘뿐이다(`_parse_xml_rust`·`skeleton`):
//! `articles[*].fine_text.paras[*]` 와 `add_signals[*]`.

use crate::pickle::PV;
use crate::pyjson::py_float_repr;
use serde_json::{Map, Number, Value};
use std::io;

fn err<T>(m: &str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, m.to_string()))
}

/// 10진 글(부호 가능) → 작은 끝 2의 보수 바이트
fn dec_to_le(s: &str) -> Vec<u8> {
    let (neg, d) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s),
    };
    // 크기(작은 끝 바이트)
    let mut mag: Vec<u8> = vec![0];
    for c in d.bytes() {
        let mut carry = (c - b'0') as u32;
        for b in mag.iter_mut() {
            let x = (*b as u32) * 10 + carry;
            *b = (x & 0xff) as u8;
            carry = x >> 8;
        }
        while carry > 0 {
            mag.push((carry & 0xff) as u8);
            carry >>= 8;
        }
    }
    mag.push(0); // 부호 자리
    if neg {
        let mut c = 1u16;
        for b in mag.iter_mut() {
            let x = (!*b) as u16 + c;
            *b = (x & 0xff) as u8;
            c = x >> 8;
        }
    }
    while mag.len() > 1 {
        let l = mag[mag.len() - 1];
        let p = mag[mag.len() - 2];
        if (l == 0 && p & 0x80 == 0) || (l == 0xff && p & 0x80 != 0) {
            mag.pop();
        } else {
            break;
        }
    }
    mag
}

fn le_to_dec(b: &[u8]) -> String {
    let neg = b.last().map_or(false, |x| x & 0x80 != 0);
    let mut mag: Vec<u8> = b.to_vec();
    if neg {
        let mut c = 1u16;
        for x in mag.iter_mut() {
            let y = (!*x) as u16 + c;
            *x = (y & 0xff) as u8;
            c = y >> 8;
        }
    }
    // 큰 끝 32비트 조각으로 10 나누기 반복
    let mut digits = Vec::new();
    let mut n: Vec<u32> = mag.iter().rev().map(|&x| x as u32).collect();
    while n.iter().any(|&x| x != 0) {
        let mut rem = 0u32;
        for x in n.iter_mut() {
            let cur = rem * 256 + *x;
            *x = cur / 10;
            rem = cur % 10;
        }
        digits.push((b'0' + rem as u8) as char);
    }
    if digits.is_empty() {
        digits.push('0');
    }
    let mut s: String = if neg { "-".into() } else { String::new() };
    s.extend(digits.iter().rev());
    s
}

fn num_to_pv(n: &Number) -> io::Result<PV> {
    if let Some(i) = n.as_i64() {
        return Ok(PV::Int(i));
    }
    let s = n.to_string();
    if s.bytes().all(|c| c.is_ascii_digit() || c == b'-') {
        return Ok(PV::BigInt(dec_to_le(&s)));
    }
    match s.parse::<f64>() {
        Ok(f) => Ok(PV::Float(f)),
        Err(_) => err("number"),
    }
}

pub fn json_to_pv(v: &Value) -> io::Result<PV> {
    Ok(match v {
        Value::Null => PV::None,
        Value::Bool(b) => PV::Bool(*b),
        Value::Number(n) => num_to_pv(n)?,
        Value::String(s) => PV::Str(s.clone()),
        Value::Array(a) => PV::List(a.iter().map(json_to_pv).collect::<io::Result<_>>()?),
        Value::Object(m) => PV::Dict(m.iter().map(|(k, x)| Ok((PV::Str(k.clone()), json_to_pv(x)?))).collect::<io::Result<_>>()?),
    })
}

fn tuple_items(v: &mut PV) {
    if let PV::List(l) = v {
        for x in l.iter_mut() {
            if let PV::List(inner) = x {
                *x = PV::Tuple(std::mem::take(inner));
            }
        }
    }
}

fn dict_get_mut<'a>(d: &'a mut [(PV, PV)], k: &str) -> Option<&'a mut PV> {
    d.iter_mut().find(|(a, _)| matches!(a, PV::Str(s) if s == k)).map(|(_, v)| v)
}

/// 법령 JSON → 파이썬이 캐시에 넣는 꼴(튜플 자리 포함)
pub fn law_to_pv(l: &Value) -> io::Result<PV> {
    let mut p = json_to_pv(l)?;
    if let PV::Dict(d) = &mut p {
        if let Some(PV::List(arts)) = dict_get_mut(d, "articles") {
            for a in arts.iter_mut() {
                if let PV::Dict(ad) = a {
                    if let Some(PV::Dict(ft)) = dict_get_mut(ad, "fine_text") {
                        if let Some(paras) = dict_get_mut(ft, "paras") {
                            tuple_items(paras);
                        }
                    }
                }
            }
        }
        if let Some(s) = dict_get_mut(d, "add_signals") {
            tuple_items(s);
        }
    }
    Ok(p)
}

pub fn pv_to_json(p: &PV) -> io::Result<Value> {
    Ok(match p {
        PV::None => Value::Null,
        PV::Bool(b) => Value::Bool(*b),
        PV::Int(i) => Value::Number((*i).into()),
        PV::BigInt(b) => Value::Number(serde_json::from_str(&le_to_dec(b)).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?),
        PV::Float(f) => {
            if !f.is_finite() {
                return err("non-finite float");
            }
            Value::Number(serde_json::from_str(&py_float_repr(*f)).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?)
        }
        PV::Str(s) => Value::String(s.clone()),
        PV::Bytes(_) => return err("bytes in law"),
        PV::List(l) | PV::Tuple(l) => Value::Array(l.iter().map(pv_to_json).collect::<io::Result<_>>()?),
        PV::Dict(d) => {
            let mut m = Map::new();
            for (k, v) in d {
                match k {
                    PV::Str(s) => {
                        m.insert(s.clone(), pv_to_json(v)?);
                    }
                    _ => return err("non-str key"),
                }
            }
            Value::Object(m)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bigints() {
        for s in ["0", "1", "-1", "255", "256", "-129", "123456789012345678901234567890", "-98765432109876543210987"] {
            assert_eq!(le_to_dec(&dec_to_le(s)), s);
        }
        assert_eq!(dec_to_le("255"), vec![0xff, 0]);
        assert_eq!(dec_to_le("-1"), vec![0xff]);
    }
}
