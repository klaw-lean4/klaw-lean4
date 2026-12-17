//! klaw-num: ksem 의 수치·과태료 추출(karith, kfine, kcap)을 Rust 로 옮긴 것 (#180).
//! 파이썬과 같은 입력에서 같은 값(키, 키 순서, 형, 원소 순서)을 낸다. 결정적 코드만 쓴다.

pub mod pyre;
pub mod frac;
pub mod json;
pub mod laws;
pub mod karith;
pub mod kfine;
pub mod kcap;
pub mod calls;

use std::io::BufRead;

/// 법령 JSONL 읽기: 한 줄에 법령 dict 하나, 또는 klaw-xml 출력 꼴 {"file", "law", "err"} (law 가 null 이면 건너뜀)
pub fn read_laws(path: &str) -> Vec<laws::Law> {
    let rd: Box<dyn BufRead> = if path == "-" {
        Box::new(std::io::BufReader::new(std::io::stdin()))
    } else {
        Box::new(std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(path).unwrap_or_else(|e| panic!("{}: {}", path, e))))
    };
    let mut out = Vec::new();
    for line in rd.lines() {
        let line = line.unwrap();
        if line.trim().is_empty() {
            continue;
        }
        let v: serde_json::Value = serde_json::from_str(&line).expect("JSON");
        let law_v = if v.get("articles").is_none() {
            match v.get("law") {
                Some(inner) => inner,
                None => &v,
            }
        } else {
            &v
        };
        if law_v.is_null() {
            continue;
        }
        out.push(laws::Law::from_value(law_v));
    }
    out
}
