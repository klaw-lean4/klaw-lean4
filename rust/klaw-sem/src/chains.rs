//! `ksemcheck.delegation_chains(laws, refs)` 와 `analysis.dominators`·`dominated_by`.
//!
//! 파이썬의 그래프 `g` 는 글의 set 이라 DFS 순서(따라서 결과 dict 의 순서)가 PYTHONHASHSEED 에 따라 바뀐다.
//! 직접 지배자는 유일하므로(Cooper-Harvey-Kennedy 반복은 어느 순서로 돌아도 같은 고정점) 사슬의 내용은 같다.
//! 이 판은 이웃을 정렬해 돌므로 dict 순서는 정렬된 DFS 의 역후위 순서다. 값은 열쇠로 찾아 쓰므로 순서는 결과에 닿지 않는다.

use indexmap::IndexMap;
use klaw_rec::text::level_of;
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap};

pub struct LawBrief {
    pub id: String,
    pub name: Option<String>,
    pub kind: Option<String>,
    pub context: bool,
}

const ROOT: &str = "ROOT";

/// refs 는 (src, dst) 들 (dst 가 None/빈 글이면 None)
pub fn delegation_chains<I: IntoIterator<Item = (Option<String>, Option<String>)>>(laws: &[LawBrief], refs: I) -> Map<String, Value> {
    let mut lv: IndexMap<&str, i64> = IndexMap::new();
    let mut names: HashMap<&str, Option<&str>> = HashMap::new();
    for l in laws {
        lv.insert(&l.id, level_of(l.kind.as_deref(), l.name.as_deref()));
        names.insert(&l.id, l.name.as_deref());
    }
    let mut g: HashMap<String, BTreeSet<String>> = HashMap::new();
    for (lid, v) in &lv {
        if *v <= 1 {
            g.entry(ROOT.into()).or_default().insert(lid.to_string());
        }
    }
    for (a, b) in refs {
        let b = match b {
            Some(b) if !b.is_empty() => b,
            _ => continue,
        };
        if a.as_deref() == Some(b.as_str()) {
            continue;
        }
        let lb = lv.get(b.as_str()).copied().unwrap_or(9);
        let la = a.as_deref().and_then(|a| lv.get(a).copied()).unwrap_or(0);
        if lb < la {
            g.entry(b).or_default().insert(a.unwrap());
        }
    }
    let idom = dominators(&g, ROOT);
    let mut out = Map::new();
    for (v, _) in idom.iter() {
        if v == ROOT {
            continue;
        }
        let mut chain = vec![];
        let mut x = v.as_str();
        loop {
            if x != ROOT {
                chain.push(match names.get(x) {
                    Some(Some(n)) => Value::String(n.to_string()),
                    Some(None) => Value::Null,
                    None => Value::String(x.to_string()),
                });
            }
            let p = idom[x].as_str();
            if p == x {
                break;
            }
            x = p;
        }
        chain.reverse();
        out.insert(v.clone(), Value::Array(chain));
    }
    out
}

/// 직접 지배자 (역후위 순서로 넣은 표)
pub fn dominators(g: &HashMap<String, BTreeSet<String>>, entry: &str) -> IndexMap<String, String> {
    let empty = BTreeSet::new();
    let succ = |v: &str| g.get(v).unwrap_or(&empty);
    let mut order: Vec<String> = vec![];
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    seen.insert(entry.to_string());
    let mut stack: Vec<(String, std::collections::btree_set::Iter<String>)> = vec![(entry.to_string(), succ(entry).iter())];
    while let Some((_, it)) = stack.last_mut() {
        let mut next = None;
        for w in it.by_ref() {
            if !seen.contains(w) {
                next = Some(w.clone());
                break;
            }
        }
        match next {
            Some(w) => {
                seen.insert(w.clone());
                let it = succ(&w).iter();
                stack.push((w, it));
            }
            None => {
                let (u, _) = stack.pop().unwrap();
                order.push(u);
            }
        }
    }
    order.reverse();
    let num: HashMap<&str, usize> = order.iter().enumerate().map(|(i, v)| (v.as_str(), i)).collect();
    let mut preds: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, v) in order.iter().enumerate() {
        for w in succ(v) {
            if let Some(&j) = num.get(w.as_str()) {
                preds.entry(j).or_default().push(i);
            }
        }
    }
    let n = order.len();
    let mut idom: Vec<Option<usize>> = vec![None; n];
    if n > 0 {
        idom[0] = Some(0);
    }
    let meet = |idom: &Vec<Option<usize>>, mut a: usize, mut b: usize| {
        while a != b {
            while a > b {
                a = idom[a].unwrap();
            }
            while b > a {
                b = idom[b].unwrap();
            }
        }
        a
    };
    let mut changed = true;
    while changed {
        changed = false;
        for v in 1..n {
            let ps: Vec<usize> = preds.get(&v).map(|p| p.iter().copied().filter(|&p| idom[p].is_some()).collect()).unwrap_or_default();
            let mut new = ps[0];
            for &p in &ps[1..] {
                new = meet(&idom, p, new);
            }
            if idom[v] != Some(new) {
                idom[v] = Some(new);
                changed = true;
            }
        }
    }
    let mut out = IndexMap::new();
    for (i, v) in order.iter().enumerate() {
        if let Some(d) = idom[i] {
            out.insert(v.clone(), order[d].clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diamond() {
        let mut g: HashMap<String, BTreeSet<String>> = HashMap::new();
        for (a, b) in [("R", "a"), ("R", "b"), ("a", "c"), ("b", "c"), ("c", "d")] {
            g.entry(a.into()).or_default().insert(b.into());
        }
        let d = dominators(&g, "R");
        assert_eq!(d["c"], "R");
        assert_eq!(d["d"], "c");
        assert_eq!(d["a"], "R");
    }
}
