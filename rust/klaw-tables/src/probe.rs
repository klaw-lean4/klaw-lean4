//! `klaw-tables probe`: 함수 하나씩 파이썬과 견주는 시험 입구 (compare.py --probe 가 쓴다).
//! 한 줄에 {"f": 이름, "a": [인자...]} 를 받아 결과 JSON 한 줄을 낸다. ValueError 는 "ValueError".

use crate::frac::{q_int, Q};
use crate::json::J;
use crate::{kmirror, ktax};
use num_bigint::BigInt;
use serde_json::Value;
use std::io::{BufRead, Write};

fn s(v: &Value) -> &str {
    v.as_str().unwrap()
}
fn big(v: &Value) -> BigInt {
    match v {
        Value::String(t) => t.parse().unwrap(),
        v => v.to_string().parse().unwrap(),
    }
}
const VE: &str = "ValueError";

fn one(f: &str, a: &[Value]) -> J {
    match f {
        "krw" => ktax::krw(s(&a[0])).map_or(J::s(VE), J::Int),
        "norm_formula" => J::Str(ktax::norm_formula(s(&a[0]))),
        "parse_range" => match ktax::parse_range(s(&a[0])) {
            Err(_) => J::s(VE),
            Ok(None) => J::Null,
            Ok(Some(r)) => J::Obj(vec![
                ("lo", J::Int(r.lo)),
                ("lo_kind", J::Str(r.lo_kind)),
                ("hi", r.hi.map_or(J::Null, J::Int)),
                ("hi_kind", J::Str(r.hi_kind)),
            ]),
        },
        "parse_formula" => match ktax::parse_formula(s(&a[0]), s(&a[1]), &big(&a[2])) {
            Err(_) => J::s(VE),
            Ok(Err(why)) => J::s(why),
            Ok(Ok((b, t, n, d))) => J::Arr(vec![J::Int(b), J::Int(t), J::Int(n), J::Int(d)]),
        },
        "read_table" => match ktax::read_table(s(&a[0])) {
            Err(_) => J::s(VE),
            Ok(None) => J::Null,
            Ok(Some((h, rows, failed))) => {
                let faults = if !rows.is_empty() && failed.is_empty() {
                    ktax::check(&rows, false).iter().map(|f| J::Arr(vec![J::s(f.kind), J::I(f.row as i64), J::s(&f.msg)])).collect()
                } else {
                    vec![]
                };
                J::Obj(vec![
                    ("header", J::Str(h)),
                    ("rows", J::Arr(rows.iter().map(ktax::row_json).collect())),
                    (
                        "failed",
                        J::Arr(failed.iter().map(|f| J::Arr(vec![J::I(f.row), J::s(&f.reason), J::s(&f.text)])).collect()),
                    ),
                    ("faults", J::Arr(faults)),
                ])
            }
        },
        "lead" => J::Str(ktax::lead(s(&a[0]))),
        "boxes" => J::Arr(ktax::boxes(s(&a[0])).into_iter().map(J::s).collect()),
        "extract" => match kmirror::extract_numbers(1, 0, 0, 0, s(&a[0]), true) {
            Err(_) => J::s(VE),
            Ok(ns) => J::Arr(
                ns.iter()
                    .map(|n| {
                        J::Arr(vec![
                            J::s(n.unit),
                            J::Arr(vec![J::Int(n.val.numer().clone()), J::Int(n.val.denom().clone())]),
                            J::s(n.role),
                            J::s(&n.text),
                            J::I(n.ordinal as i64),
                            J::I(n.role_count as i64),
                        ])
                    })
                    .collect(),
            ),
        },
        "title_key" => J::Str(kmirror::title_key(&Some(s(&a[0]).to_string()))),
        "context_key" => J::Str(kmirror::context_key(s(&a[0]))),
        "fmt_tax" => J::Str(ktax::fmt(&Q::new(big(&a[0]), big(&a[1])))),
        "fmt_g" => J::Str(crate::frac::f64_g(crate::frac::q_f64(&(Q::new(big(&a[0]), big(&a[1])) * q_int(BigInt::from(100)))))),
        "normalize_form" => J::Str(crate::kequiv::normalize_form(s(&a[0]))),
        _ => panic!("모르는 함수 {f}"),
    }
}

pub fn run() {
    let stdin = std::io::stdin();
    let mut out = std::io::BufWriter::new(std::io::stdout());
    for line in stdin.lock().lines() {
        let v: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let r = one(v["f"].as_str().unwrap(), v["a"].as_array().unwrap());
        writeln!(out, "{}", r.dumps()).unwrap();
    }
}
