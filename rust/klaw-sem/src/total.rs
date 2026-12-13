//! `run_sem.absorb` 의 통계 합치기(`total`)와 `coverage(total, errors)`.
//!
//! 법령별 통계(klaw-rec `stats` 의 꼴: Counter 는 `[[열쇠, 수], …]`, 처음 센 순서)를 법령 순서대로 더한다.
//! 파이썬 `Counter.update` 는 없는 열쇠를 끝에 붙이므로 삽입 순서 표로 같은 순서가 나온다.

use indexmap::IndexMap;
use klaw_rec::util::R;
use serde_json::{json, Map, Number, Value};

#[derive(Default, Clone)]
pub struct Counter {
    /// 열쇠의 JSON 글 → (열쇠 값, 수)
    pub m: IndexMap<String, (Value, i64)>,
}

impl Counter {
    pub fn add(&mut self, k: &Value, n: i64) {
        self.m.entry(k.to_string()).or_insert_with(|| (k.clone(), 0)).1 += n;
    }
    pub fn incr(&mut self, k: &str) {
        self.add(&Value::String(k.into()), 1);
    }
    /// `Counter.update(pairs)`
    pub fn update(&mut self, pairs: &Value) -> R<()> {
        for p in pairs.as_array().ok_or("counter is not a list")? {
            let k = p.get(0).ok_or("bad counter pair")?;
            let n = p.get(1).and_then(|x| x.as_i64()).ok_or("bad counter pair")?;
            self.add(k, n);
        }
        Ok(())
    }
    /// `most_common(n)`: 수 내림차순, 같은 수는 삽입 순서(파이썬 sorted·heapq.nlargest 는 안정적)
    pub fn most_common(&self, n: Option<usize>) -> Vec<(&Value, i64)> {
        let mut v: Vec<(&Value, i64)> = self.m.values().map(|(k, c)| (k, *c)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        if let Some(n) = n {
            v.truncate(n);
        }
        v
    }
}

/// json.dumps 가 dict 열쇠로 바꾸는 글 (None → "null", True → "true")
pub fn key_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

const CKEYS: [&str; 8] = ["unit", "level", "mod", "rule", "fail", "tail", "at", "tags"];

#[derive(Default)]
pub struct Total {
    pub c: [Counter; 8],
    pub ambiguous: i64,
    pub trunc: i64,
    pub unused_defs: i64,
    pub use_before_def: i64,
    pub qty_drop: i64,
    pub local_reserve: std::collections::BTreeMap<String, i64>,
    pub expired: std::collections::BTreeMap<String, i64>,
    pub examples: IndexMap<String, Vec<Value>>,
}

impl Total {
    fn ci(&self, k: &str) -> &Counter {
        &self.c[CKEYS.iter().position(|x| *x == k).unwrap()]
    }
    /// absorb 의 통계 부분
    pub fn absorb(&mut self, st: &Value) -> R<()> {
        for (i, k) in CKEYS.iter().enumerate() {
            self.c[i].update(st.get(*k).ok_or("st key")?)?;
        }
        let gi = |k: &str| st.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
        self.ambiguous += gi("ambiguous");
        self.trunc += gi("trunc");
        self.unused_defs += gi("unused_defs");
        self.use_before_def += gi("use_before_def");
        self.qty_drop += gi("qty_drop");
        if let Some(Value::Object(lr)) = st.get("local_reserve") {
            for (k, v) in lr {
                if let Some(n) = v.as_i64() {
                    *self.local_reserve.entry(k.clone()).or_insert(0) += n;
                }
            }
        }
        if let Some(Value::Object(ex)) = st.get("examples") {
            for (k, v) in ex {
                let e = self.examples.entry(k.clone()).or_default();
                if e.len() < 40 {
                    if let Value::Array(a) = v {
                        e.extend(a.iter().cloned());
                    }
                }
            }
        }
        Ok(())
    }
}

/// 파이썬 `round(x, 4)` 의 결과를 담은 float. 10진 4자리로 정확히 반올림(같은 거리는 짝수 쪽, Rust 의 `{:.4}` 와 같음)한 뒤
/// 다시 읽는다. JSON 에는 가장 짧은 표현(repr 과 같음: 1.0, 0.9876)으로 나간다.
pub fn round4(x: f64) -> Value {
    let s = format!("{x:.4}");
    let y: f64 = s.parse().unwrap();
    Value::Number(Number::from_f64(y).unwrap())
}

fn ok_fail_map(it: Vec<(String, i64, i64)>) -> Value {
    let mut m: IndexMap<String, (i64, i64)> = IndexMap::new();
    for (k, ok, fail) in it {
        let e = m.entry(k).or_insert((0, 0));
        e.0 += ok;
        e.1 += fail;
    }
    let mut o = Map::new();
    for (k, (ok, fail)) in m {
        let rate = if ok + fail != 0 { round4(ok as f64 / (ok + fail) as f64) } else { json!(0) };
        o.insert(k, json!({"ok": ok, "fail": fail, "rate": rate}));
    }
    Value::Object(o)
}

fn split_key(k: &Value) -> R<(&Value, bool)> {
    let a = k.as_array().ok_or("unit key is not a pair")?;
    let ok = match a.get(1).and_then(|x| x.as_str()) {
        Some("ok") => true,
        Some("fail") => false,
        _ => return Err("unit key: ok/fail".into()),
    };
    Ok((&a[0], ok))
}

fn mc_dict(c: &Counter) -> Value {
    let mut o = Map::new();
    for (k, n) in c.most_common(None) {
        o.insert(key_str(k), json!(n));
    }
    Value::Object(o)
}

fn mc_list(c: &Counter, n: usize) -> Value {
    Value::Array(c.most_common(Some(n)).into_iter().map(|(k, n)| json!([k, n])).collect())
}

/// `coverage(total, errors)`. `errors` 는 법령 순서의 (id, 메시지).
pub fn coverage(t: &Total, errors: &IndexMap<String, String>, version: &str, np_layer: bool) -> R<Value> {
    let mut unit = vec![];
    for (k, n) in t.ci("unit").m.values() {
        let (u, ok) = split_key(k)?;
        let u = u.as_str().ok_or("unit is not a str")?.to_string();
        unit.push(if ok { (u, *n, 0) } else { (u, 0, *n) });
    }
    let mut level = vec![];
    for (k, n) in t.ci("level").m.values() {
        let (lv, ok) = split_key(k)?;
        let lv = klaw_rec::text::py_str(lv);
        level.push(if ok { (lv, *n, 0) } else { (lv, 0, *n) });
    }
    let unit = ok_fail_map(unit);
    let level = ok_fail_map(level);
    let (mut ok, mut fail) = (0i64, 0i64);
    for d in unit.as_object().unwrap().values() {
        ok += d["ok"].as_i64().unwrap();
        fail += d["fail"].as_i64().unwrap();
    }
    let tot = ok + fail;
    let mut o = Map::new();
    o.insert("grammar_version".into(), json!(version));
    o.insert("units".into(), json!(tot));
    o.insert("parsed".into(), json!(ok));
    o.insert("coverage".into(), if tot != 0 { round4(ok as f64 / tot as f64) } else { json!(0) });
    o.insert("by_unit".into(), unit);
    o.insert("by_level".into(), level);
    o.insert("by_mod".into(), mc_dict(t.ci("mod")));
    o.insert("by_rule".into(), mc_dict(t.ci("rule")));
    o.insert("ambiguous".into(), json!(t.ambiguous));
    o.insert("readings_truncated".into(), json!(t.trunc));
    o.insert("unused_definitions".into(), json!(t.unused_defs));
    o.insert("use_before_definition".into(), json!(t.use_before_def));
    o.insert("qty_intervals_dropped".into(), json!(t.qty_drop));
    o.insert("local_reserve".into(), Value::Object(t.local_reserve.iter().map(|(k, &v)| (k.clone(), json!(v))).collect()));
    o.insert("expired_records".into(), Value::Object(t.expired.iter().map(|(k, &v)| (k.clone(), json!(v))).collect()));
    o.insert("np_layer".into(), json!(np_layer));
    o.insert("fail_reason".into(), mc_dict(t.ci("fail")));
    o.insert(
        "next_grammar_work".into(),
        json!({"unknown_predicate_tails": mc_list(t.ci("tail"), 60), "grammar_stuck_words": mc_list(t.ci("at"), 60),
               "grammar_stuck_tags": mc_list(t.ci("tags"), 30)}),
    );
    o.insert("law_errors".into(), Value::Object(errors.iter().map(|(k, v)| (k.clone(), json!(v))).collect()));
    o.insert("examples".into(), Value::Object(t.examples.iter().map(|(k, v)| (k.clone(), Value::Array(v.clone()))).collect()));
    Ok(Value::Object(o))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_like_python() {
        // round(1/32, 4) == 0.0312 (같은 거리는 짝수), round(2/3, 4) == 0.6667, round(1.0, 4) == 1.0
        assert_eq!(round4(1.0 / 32.0).to_string(), "0.0312");
        assert_eq!(round4(3.0 / 32.0).to_string(), "0.0938");
        assert_eq!(round4(2.0 / 3.0).to_string(), "0.6667");
        assert_eq!(round4(1.0).to_string(), "1.0");
        assert_eq!(round4(0.0).to_string(), "0.0");
        assert_eq!(round4(1.0 / 8000.0).to_string(), "0.0001");
    }
}
