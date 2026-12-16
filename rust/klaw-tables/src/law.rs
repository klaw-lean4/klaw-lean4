//! 입력 법령 AST (klawc.parse_law_xml 이 만드는 dict 중 이 단계가 읽는 칸만).

use crate::py::is_space;
use crate::re::rx;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::sync::OnceLock;

#[derive(Deserialize, Debug, Clone)]
pub struct Sub {
    pub no: i64,
    pub text: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Item {
    pub no: i64,
    pub text: String,
    #[serde(default)]
    pub subs: Vec<Sub>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Para {
    pub no: i64,
    pub text: String,
    #[serde(default)]
    pub deleted: Value,
    pub items: Vec<Item>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Article {
    pub code: i64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub deleted: Value,
    #[serde(default)]
    pub effective: Value,
    #[serde(default)]
    pub future: Value,
    pub paras: Vec<Para>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Annex {
    pub kind: i64,
    pub code: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Law {
    pub id: Value,
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub plain_text: Option<String>,
    #[serde(default)]
    pub annexes: Vec<Annex>,
    #[serde(default)]
    pub context: Value,
    #[serde(default)]
    pub effective: Value,
    /// 마지막 개정문 (kamend_impact 만 읽는다)
    #[serde(default)]
    pub amendment: String,
    pub articles: Vec<Article>,
}

#[derive(Deserialize)]
struct Wrapped {
    law: Option<Law>,
}

/// 파이썬 참 거짓 (None, False, 0, "", [], {} 는 거짓).
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map_or(true, |f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

impl Law {
    /// JSONL 한 줄: 법령 dict, 또는 klaw-xml 의 {"file","law","err"} (law 가 null 이면 None).
    pub fn from_line(line: &str) -> Result<Option<Law>, String> {
        match serde_json::from_str::<Law>(line) {
            Ok(l) => Ok(Some(l)),
            Err(e1) => match serde_json::from_str::<Wrapped>(line) {
                Ok(w) => Ok(w.law),
                Err(_) => Err(format!("법령 JSON 을 읽지 못함: {e1}")),
            },
        }
    }
    pub fn is_context(&self) -> bool {
        truthy(&self.context)
    }
    /// str(l["id"])
    pub fn id_str(&self) -> String {
        match &self.id {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            v => panic!("법령 id 가 문자열도 수도 아님: {v}"),
        }
    }
    /// re.sub(r"\s+", "", name)
    pub fn lname(&self) -> String {
        self.name.chars().filter(|&c| !is_space(c)).collect()
    }
}

fn heading() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"^\s*제\d+조(?:의\d+)?(?:\([^)]*\))?"))
}

/// klawc.units: (조코드, 항번호, 호번호, 텍스트)
pub fn units(law: &Law) -> Vec<(i64, i64, i64, String)> {
    let mut out = Vec::new();
    for a in &law.articles {
        if truthy(&a.deleted) {
            continue;
        }
        out.push((a.code, 0, 0, heading().replacen(&a.text, 1, "").into_owned()));
        for p in &a.paras {
            if truthy(&p.deleted) {
                continue;
            }
            out.push((a.code, p.no, 0, p.text.clone()));
            for it in &p.items {
                let subs: Vec<&str> = it.subs.iter().map(|s| s.text.as_str()).collect();
                out.push((a.code, p.no, it.no, format!("{} {}", it.text, subs.join(" "))));
            }
        }
    }
    out
}
