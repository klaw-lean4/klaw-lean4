//! `_stats(law, res, lv)` 와 `def_flow(res)`.
//!
//! JSON 형: new_stats() 의 키 순서 그대로. Counter 는 `[[열쇠, 수], …]`(처음 센 순서, 튜플 열쇠는 배열),
//! examples 는 `{사유: [예, …]}` (처음 쓴 순서). compare.py 의 `st_json` 이 파이썬 쪽을 같은 형으로 바꾼다.

use crate::text::{ksem_label, rx};
use crate::util::*;
use aho_corasick::{AhoCorasick, MatchKind};
use indexmap::IndexMap;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub struct Counter {
    m: IndexMap<String, (Value, i64)>,
}
impl Counter {
    pub fn add(&mut self, k: Value) {
        let key = k.to_string();
        self.m.entry(key).or_insert((k, 0)).1 += 1;
    }
    pub fn to_json(&self) -> Value {
        Value::Array(self.m.values().map(|(k, n)| json!([k, n])).collect())
    }
}

/// `def_flow(res)` → (unused, early)
pub fn def_flow(res: &[Value]) -> R<(i64, i64)> {
    let x = rx();
    let mut terms: HashMap<usize, String> = HashMap::new();
    for (k, r) in res.iter().enumerate() {
        let ir = match r.get("ir") {
            Some(Value::Array(a)) if !a.is_empty() => a,
            _ => continue,
        };
        if truthy(r.get("ok")) && ir[0].get("mod").and_then(|v| v.as_str()) == Some("DEF") {
            if let Some(qt) = x.def_qt.captures(gs(r, "text")?) {
                terms.entry(k).or_insert_with(|| norm(qt.get(1).unwrap().as_str()));
            }
        }
    }
    if terms.is_empty() {
        return Ok((0, 0));
    }
    // 정규식 `|`.join(길이 내림차순) 의 findall = 가장 왼쪽에서 가장 긴 것 (같은 길이의 서로 다른 글은 한 자리에서 함께 맞지 않는다)
    let uniq: Vec<String> = sorted_set(terms.values().cloned().collect());
    let has_empty = uniq.iter().any(|t| t.is_empty());
    let pats: Vec<&String> = uniq.iter().filter(|t| !t.is_empty()).collect();
    let ac = if pats.is_empty() {
        None
    } else {
        Some(AhoCorasick::builder().match_kind(MatchKind::LeftmostLongest).build(&pats).map_err(|e| e.to_string())?)
    };
    let mut uses: HashMap<usize, HashSet<String>> = HashMap::new();
    for (k, r) in res.iter().enumerate() {
        let body = norm(gs(r, "text")?);
        let mut found: HashSet<String> = HashSet::new();
        if let Some(ac) = &ac {
            for m in ac.find_iter(&body) {
                found.insert(body[m.start()..m.end()].to_string());
            }
        }
        if has_empty {
            // 빈 대안은 어느 자리에서든(끝 포함) 맞으므로 늘 나온다
            found.insert(String::new());
        }
        if let Some(t) = terms.get(&k) {
            found.remove(t);
        }
        if !found.is_empty() {
            uses.insert(k, found);
        }
    }
    let mut unused = 0;
    let mut live: HashSet<&String> = HashSet::new();
    for k in (0..res.len()).rev() {
        if let Some(t) = terms.get(&k) {
            if !live.contains(t) {
                unused += 1;
            }
            live.remove(t);
        }
        if let Some(u) = uses.get(&k) {
            live.extend(u.iter());
        }
    }
    let mut early = 0;
    let mut defined: HashSet<&String> = HashSet::new();
    for k in 0..res.len() {
        if let Some(u) = uses.get(&k) {
            for t in u {
                if !defined.contains(t) {
                    early += 1;
                }
            }
        }
        if let Some(t) = terms.get(&k) {
            defined.insert(t);
        }
    }
    Ok((unused, early))
}

/// json.dumps 가 dict 열쇠로 바꾸는 글
fn key_str(v: &Value) -> String {
    match v {
        Value::String(s_) => s_.clone(),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

/// `_stats(law, res, lv)` (qty_drop 은 부르는 쪽이 넣는다)
pub fn stats(law: &Value, res: &[Value], lv: i64, qty_drop: i64, local_reserve: &indexmap::IndexMap<String, i64>) -> R<Value> {
    let mut unit = Counter::default();
    let mut level = Counter::default();
    let mut md = Counter::default();
    let mut rule = Counter::default();
    let mut fail = Counter::default();
    let mut tail = Counter::default();
    let mut at = Counter::default();
    let mut tags = Counter::default();
    let (mut ambiguous, mut trunc) = (0i64, 0i64);
    let mut examples: IndexMap<String, Vec<Value>> = IndexMap::new();
    let (unused, early) = def_flow(res)?;
    let name = req(law, "name")?;
    for r in res {
        let ok = truthy(Some(req(r, "ok")?));
        let key = if ok { "ok" } else { "fail" };
        unit.add(json!([req(r, "unit")?, key]));
        level.add(json!([lv, key]));
        if ok {
            let m = match r.get("ir") {
                Some(Value::Array(a)) if !a.is_empty() => a[0].get("mod").cloned().unwrap_or(json!("?")),
                Some(v) if truthy(Some(v)) => v.get(0).and_then(|x| x.get("mod")).cloned().unwrap_or(json!("?")),
                _ => json!("?"),
            };
            md.add(m);
            rule.add(r.get("rule").cloned().unwrap_or(json!("?")));
            trunc += truthy(r.get("readings_truncated")) as i64;
            if gi_or(r, "readings", 1)? > 1 {
                ambiguous += 1;
                let ex = examples.entry("ambiguous".into()).or_default();
                if ex.len() < 2 {
                    let readings: Vec<Value> = match req(r, "ir")? {
                        Value::Array(a) => a.iter().map(|x| x.get("subj").cloned().unwrap_or(Value::Null)).collect(),
                        _ => return Err("ir is not a list".into()),
                    };
                    ex.push(json!({"law": name, "art": ksem_label(r)?, "text": prefix(as_s(req(r, "text")?)?, 200),
                                   "readings": readings}));
                }
            }
        } else {
            let reason = r.get("reason").cloned().unwrap_or(json!("?"));
            fail.add(reason.clone());
            if reason.as_str() == Some("unknownPredicate") {
                tail.add(r.get("tail").cloned().unwrap_or(json!("")));
            }
            if reason.as_str() == Some("grammar") {
                at.add(r.get("at").cloned().unwrap_or(json!("")));
                tags.add(json!(gl(r, "tags")?.join(",")));
            }
            let ex = examples.entry(key_str(&reason)).or_default();
            if ex.len() < 2 {
                let at_v = if truthy(r.get("at")) { r.get("at").cloned().unwrap() } else { r.get("tail").cloned().unwrap_or(Value::Null) };
                ex.push(json!({"law": name, "art": ksem_label(r)?, "text": prefix(as_s(req(r, "text")?)?, 200), "at": at_v}));
            }
        }
    }
    let mut o = Obj::new();
    o.insert("unit".into(), unit.to_json());
    o.insert("level".into(), level.to_json());
    o.insert("mod".into(), md.to_json());
    o.insert("rule".into(), rule.to_json());
    o.insert("fail".into(), fail.to_json());
    o.insert("tail".into(), tail.to_json());
    o.insert("at".into(), at.to_json());
    o.insert("tags".into(), tags.to_json());
    o.insert("ambiguous".into(), json!(ambiguous));
    o.insert("trunc".into(), json!(trunc));
    o.insert("unused_defs".into(), json!(unused));
    o.insert("use_before_def".into(), json!(early));
    o.insert("qty_drop".into(), json!(qty_drop));
    o.insert("local_reserve".into(), Value::Object(local_reserve.iter().map(|(k, &v)| (k.clone(), json!(v))).collect()));
    o.insert("expired".into(), Value::Array(vec![]));
    o.insert("examples".into(), Value::Object(examples.into_iter().map(|(k, v)| (k, Value::Array(v))).collect()));
    Ok(Value::Object(o))
}
