//! `ksem/knorm.py` + `ksem/norm_rules.json` 의 Rust 포팅 (#273).
//! 문장층이 읽지 못한 문장에만 적용하는 표기 바로잡기 규칙 표.
use crate::py::{self, re};
use fancy_regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

const NORM_RULES_JSON: &str = include_str!("../../../ksem/norm_rules.json");

pub struct Table {
    pub nouns: HashSet<String>,
    to: HashMap<String, String>,
    rx: Option<Regex>,
}

fn is_han(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

impl Table {
    fn from_json(raw: &str) -> Self {
        let v: serde_json::Value = serde_json::from_str(raw).expect("ksem/norm_rules.json 파싱 실패");
        let mut nouns = HashSet::new();
        if let Some(arr) = v.get("nouns").and_then(|x| x.as_array()) {
            for item in arr {
                if let Some(n) = item.get("noun").and_then(|x| x.as_str()) {
                    nouns.insert(n.to_string());
                }
            }
        }
        let mut to = HashMap::new();
        if let Some(arr) = v.get("rules").and_then(|x| x.as_array()) {
            for item in arr {
                if let (Some(f), Some(t)) = (
                    item.get("find").and_then(|x| x.as_str()),
                    item.get("to").and_then(|x| x.as_str()),
                ) {
                    to.insert(f.to_string(), t.to_string());
                }
            }
        }
        let mut keys: Vec<String> = to.keys().cloned().collect();
        keys.sort_by(|a, b| b.chars().count().cmp(&a.chars().count()).then_with(|| a.cmp(b)));
        let rx = if keys.is_empty() {
            None
        } else {
            let pats: Vec<String> = keys
                .iter()
                .map(|f| {
                    let prefix = if f.chars().count() == 1 { "(?<=[가-힣])" } else { "" };
                    let suffix = if f.chars().last().map_or(false, is_han) { "(?![가-힣])" } else { "" };
                    format!("{prefix}{}{suffix}", fancy_regex::escape(f))
                })
                .collect();
            Some(re(&pats.join("|")))
        };
        Self { nouns, to, rx }
    }

    /// `(바꾼 글, 쓴 규칙의 find 목록)`. 걸리는 것이 없으면 `(s, [])`.
    pub fn apply(&self, s: &str) -> (String, Vec<String>) {
        let Some(rx) = &self.rx else {
            return (s.to_string(), Vec::new());
        };
        let mut out = String::with_capacity(s.len());
        let mut last = 0usize;
        let mut used: BTreeSet<String> = BTreeSet::new();
        for m in rx.find_iter(s) {
            let m = m.expect("knorm 정규식 실행");
            out.push_str(&s[last..m.start()]);
            let matched = m.as_str();
            used.insert(matched.to_string());
            out.push_str(&self.to[matched]);
            last = m.end();
        }
        if used.is_empty() {
            return (s.to_string(), Vec::new());
        }
        out.push_str(&s[last..]);
        (py::join_ws(&out), used.into_iter().collect())
    }
}

pub static TABLE: LazyLock<Table> = LazyLock::new(|| Table::from_json(NORM_RULES_JSON));
