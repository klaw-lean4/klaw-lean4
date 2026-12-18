//! `ksem/knorm.py` + `ksem/norm_rules.json` 의 Rust 포팅 (#273).
//! 문장층이 읽지 못한 문장에만 적용하는 표기 바로잡기 규칙 표.
use crate::py::{self, re};
use fancy_regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

const NORM_RULES_JSON: &str = include_str!("../norm_rules.json");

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
        // `…외에` 띄어쓰기 규칙은 어간마다 코퍼스에서 본 꼬리(`는`/`도`)만 열거돼 있어
        // 같은 어간의 다른 꼬리 조합이 샌다 (#835). 표에 있는 어간에 한해
        // `외에`/`이외에` × (없음/`는`/`도`) 여섯 형태를 모두 닫아 넣는다.
        // 어간을 일반화하지 않으므로 `해외에` 같은 다른 낱말은 건드리지 않는다.
        const TAILS: &[&str] = &["외에", "외에는", "외에도", "이외에", "이외에는", "이외에도"];
        let stems: Vec<String> = to
            .iter()
            .filter_map(|(f, t)| {
                TAILS.iter().find_map(|tail| {
                    let stem = f.strip_suffix(tail)?;
                    (t == &format!("{stem} {tail}") && !stem.is_empty())
                        .then(|| stem.to_string())
                })
            })
            .collect();
        for stem in stems {
            for tail in TAILS {
                to.entry(format!("{stem}{tail}"))
                    .or_insert_with(|| format!("{stem} {tail}"));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oe_tail_variants_close_over_known_stems() {
        // #835: 표에 없는 꼬리 조합도 같은 어간이면 띄어 쓴다.
        for (input, want) in [
            ("경우외에도", "경우 외에도"),
            ("규정외에도", "규정 외에도"),
            ("사항외에도", "사항 외에도"),
            ("목적외에는", "목적 외에는"),
            ("비용외에도", "비용 외에도"),
            ("지역외에는", "지역 외에는"),
            ("사항이외에도", "사항 이외에도"),
            ("경우이외에는", "경우 이외에는"),
        ] {
            let (out, used) = TABLE.apply(input);
            assert_eq!(out, want, "{input}");
            assert_eq!(used, vec![input.to_string()], "{input}");
        }
    }

    #[test]
    fn oe_closure_does_not_touch_unknown_stems() {
        // 어간 일반화가 아니므로 다른 낱말의 `외에`는 그대로 둔다.
        for input in ["해외에", "실외에", "국내외에"] {
            let (out, used) = TABLE.apply(input);
            assert_eq!(out, input, "{input}");
            assert!(used.is_empty(), "{input}");
        }
    }
}
