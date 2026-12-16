//! check_qty_shard, check_def_shard, check_dl_shard 포팅.
use crate::difflib::Sm;
use crate::py::{arr, dumps, pyre, Obj};
use crate::rec::{dumps_get, field, get_truthy, i, int_of, ksem_label, s};
use crate::shard::{Grouped, Kind};
use num_bigint::BigInt;
use num_rational::BigRational;
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::OnceLock;

struct Rx {
    scoped: Regex,
    body: Regex,
    norm_def: Regex,
}

fn rx() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| Rx {
        scoped: pyre(r"^\s*(?:이|그)\s?경우|불구하고|준용되는|준용하는"),
        body: pyre(r"([가-힣·ㆍ]{2,}(?:위원회|심의회|협의회|심의위원회|조정위원회))"),
        norm_def: pyre(r"(?:을|를|의|및|또는|·|,|\.)"),
    })
}

fn big(v: &Value) -> BigInt {
    match v {
        Value::Number(n) => n.to_string().parse::<BigInt>().unwrap_or_else(|_| panic!("정수가 아니다: {n}")),
        Value::Bool(b) => BigInt::from(*b as i32),
        x => panic!("정수가 아니다: {x}"),
    }
}

/// frac(x) = Fraction(x[0], x[1])
fn frac(v: &Value) -> Option<BigRational> {
    match v {
        Value::Null => None,
        Value::Array(a) => Some(BigRational::new(big(&a[0]), big(&a[1]))),
        x => panic!("구간 끝이 [분자, 분모] 가 아니다: {x}"),
    }
}

struct Q {
    v: Value,
    full: String,
    law: String,
    art: String,
    para: String,
    conds: String,
    modal: Option<String>,
    subj: String,
    act: String,
    qqual: String,
    defin: bool,
    anaph: bool,
    scoped: bool,
    readings_one: bool,
    lo: BigRational,
    hi: Option<BigRational>,
    lo_o: bool,
    hi_o: bool,
    ext: bool,
    art_num: i128,
}

impl Q {
    fn new(v: Value) -> Q {
        let r = rx();
        Q {
            full: dumps(&v),
            law: dumps(field(&v, "law")),
            art: dumps(field(&v, "art")),
            art_num: i(&v, "art"),
            para: dumps(field(&v, "para")),
            conds: dumps_get(&v, "conds", "[]"),
            modal: v.get("mod").and_then(|m| m.as_str()).map(|x| x.to_string()),
            subj: s(&v, "subj").to_string(),
            act: s(&v, "act").to_string(),
            qqual: dumps_get(&v, "qqual", "null"),
            defin: get_truthy(&v, "defin"),
            anaph: get_truthy(&v, "anaph"),
            scoped: r.scoped.is_match(s(&v, "text")),
            readings_one: int_of(field(&v, "readings"), "readings") == 1,
            lo: frac(field(&v, "lo")).expect("lo 가 None"),
            hi: frac(field(&v, "hi")),
            lo_o: get_truthy(&v, "lo_open"),
            hi_o: get_truthy(&v, "hi_open"),
            ext: get_truthy(&v, "ext"),
            v,
        }
    }
}

fn hangul_count(s: &str) -> usize {
    s.chars().filter(|c| ('가'..='힣').contains(c)).count()
}

fn last_seg(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or(s)
}

pub fn check_qty_shard<W: Write>(path: &str, out: &mut W) -> u64 {
    let g = Grouped::open(path, Kind::Qty);
    let r = rx();
    let mut n_out = 0;
    for gi in 0..g.groups.len() {
        let vs = g.read(gi);
        let key = (dumps(field(&vs[0], "fam")), dumps(field(&vs[0], "subj")), dumps(field(&vs[0], "act")), dumps(field(&vs[0], "kind")));
        // 같은 구간이라도 법령·조건·한정어·양상·문맥 플래그가 다르면 별도 대표로 유지한다 (#552)
        let mut seen: HashSet<String> = HashSet::new();
        let mut reps: Vec<Q> = Vec::new();
        for v in vs {
            let hi = if get_truthy(&v, "hi") { dumps(&v["hi"]) } else { "None".into() };
            let lo_s = dumps(field(&v, "lo"));
            let q = Q::new(v);
            let k = format!(
                "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
                lo_s,
                hi,
                q.lo_o,
                q.hi_o,
                q.law,
                q.conds,
                q.qqual,
                q.modal.as_deref().unwrap_or(""),
                q.scoped,
                q.anaph,
                q.defin,
                q.ext,
                q.readings_one,
            );
            if seen.insert(k) {
                reps.push(q);
            }
        }
        for i in 0..reps.len() {
            for j in i + 1..reps.len() {
                let (a, b) = (&reps[i], &reps[j]);
                if a.ext && b.ext {
                    continue;
                }
                if a.law == b.law && a.art == b.art && a.para == b.para {
                    continue;
                }
                if a.conds != b.conds {
                    continue;
                }
                let m = |x: &Q, t: &str| x.modal.as_deref() == Some(t);
                if m(a, "PENALTY") || m(b, "PENALTY") || m(a, "DEEM") || m(b, "DEEM") {
                    continue;
                }
                if a.subj.contains("다음각호") && !(a.law == b.law && a.art == b.art) {
                    continue;
                }
                if a.scoped || b.scoped {
                    continue;
                }
                if hangul_count(last_seg(&a.subj)) < 2 {
                    continue;
                }
                let same_art = a.law == b.law && a.art == b.art && a.art_num < 600_000_000;
                if !same_art && (a.anaph || b.anaph || a.subj.starts_with("?/")) {
                    continue;
                }
                if a.qqual != b.qqual {
                    continue;
                }
                if a.act.starts_with('|') && !(a.defin && b.defin) {
                    continue;
                }
                let (lo, lo_o) = if a.lo > b.lo {
                    (&a.lo, a.lo_o)
                } else if b.lo > a.lo {
                    (&b.lo, b.lo_o)
                } else {
                    (&a.lo, a.lo_o || b.lo_o)
                };
                let (hi, hi_o) = match (&a.hi, &b.hi) {
                    (None, _) => (b.hi.as_ref(), b.hi_o),
                    (_, None) => (a.hi.as_ref(), a.hi_o),
                    (Some(ah), Some(bh)) => {
                        if ah < bh {
                            (Some(ah), a.hi_o)
                        } else if bh < ah {
                            (Some(bh), b.hi_o)
                        } else {
                            (Some(ah), a.hi_o || b.hi_o)
                        }
                    }
                };
                if let Some(hi) = hi {
                    if hi < lo || (hi == lo && (lo_o || hi_o)) {
                        let strict = a.defin && b.defin && a.readings_one && b.readings_one && a.subj == b.subj
                            && last_seg(&a.subj).contains('의')
                            && (same_art || (!a.subj.starts_with("?/") && r.body.is_match(&a.subj) && !a.subj.contains('⟦')));
                        let o = Obj::new()
                            .s("grade", if strict { "B" } else { "C" })
                            .s("kind", "수치 불일치")
                            .raw("unit", &key.3)
                            .raw("subj", &key.1)
                            .raw("act", &key.2)
                            .raw("a", &a.full)
                            .raw("b", &b.full)
                            .end();
                        writeln!(out, "{o}").unwrap();
                        n_out += 1;
                    }
                }
                let _ = &a.v;
            }
        }
    }
    n_out
}

pub fn check_def_shard<W: Write>(path: &str, out: &mut W) -> u64 {
    let g = Grouped::open(path, Kind::Def);
    let r = rx();
    let mut n_out = 0;
    for gi in 0..g.groups.len() {
        if g.groups[gi].len() < 2 {
            continue;
        }
        let ds = g.read(gi);
        // bodies: 정규화 본문 → 정의 목록 (처음 나온 순서)
        let mut keys: Vec<(String, Vec<char>, Vec<usize>)> = Vec::new();
        let mut kidx: HashMap<String, usize> = HashMap::new();
        for (di, d) in ds.iter().enumerate() {
            let nb = r.norm_def.replace_all(s(d, "body"), "").into_owned();
            if let Some(&k) = kidx.get(&nb) {
                keys[k].2.push(di);
                continue;
            }
            let nbc: Vec<char> = nb.chars().collect();
            let lnb = nbc.len();
            let mut hit = None;
            for (ki, (_, kc, _)) in keys.iter().enumerate() {
                let lk = kc.len();
                if ((2 * lk.min(lnb)) as f64) < 0.9 * ((lk + lnb) as f64) {
                    continue;
                }
                let mut sm = Sm::new(kc, &nbc);
                if sm.real_quick_ratio() >= 0.9 && sm.quick_ratio() >= 0.9 && sm.ratio() >= 0.9 {
                    hit = Some(ki);
                    break;
                }
            }
            match hit {
                Some(k) => keys[k].2.push(di),
                None => {
                    kidx.insert(nb.clone(), keys.len());
                    keys.push((nb, nbc, vec![di]));
                }
            }
        }
        if keys.len() > 1 && !keys.iter().all(|(_, _, v)| v.iter().any(|&di| get_truthy(&ds[di], "ext"))) {
            let variants = arr(keys.iter().take(6).map(|(_, _, v)| {
                let d0 = &ds[v[0]];
                Obj::new()
                    .raw("law", &dumps(field(d0, "law_name")))
                    .s("art", &ksem_label(d0))
                    .raw("text", &dumps(field(d0, "text")))
                    .n("count", v.len())
                    .end()
            }));
            let o = Obj::new()
                .s("grade", "M")
                .s("kind", "정의 불일치")
                .raw("term", &dumps(field(&ds[0], "term")))
                .raw("family", &dumps(field(&ds[0], "fam")))
                .raw("variants", &variants)
                .end();
            writeln!(out, "{o}").unwrap();
            n_out += 1;
        }
    }
    n_out
}

/// analysis.negative_cycle (Bellman–Ford)
fn negative_cycle(n: usize, edges: &[(usize, usize, i128)]) -> Option<Vec<usize>> {
    let mut dist = vec![0i128; n];
    let mut parent: Vec<Option<usize>> = vec![None; n];
    let mut x: Option<usize> = None;
    for _ in 0..n {
        x = None;
        for (k, &(u, v, w)) in edges.iter().enumerate() {
            if dist[u] + w < dist[v] {
                dist[v] = dist[u] + w;
                parent[v] = Some(k);
                x = Some(v);
            }
        }
        if x.is_none() {
            return None;
        }
    }
    let mut x = x.unwrap();
    for _ in 0..n {
        x = edges[parent[x].expect("parent None")].0;
    }
    let mut cyc = Vec::new();
    let mut v = x;
    loop {
        let k = parent[v].expect("parent None");
        cyc.push(k);
        v = edges[k].0;
        if v == x {
            break;
        }
    }
    cyc.reverse();
    Some(cyc)
}

pub fn check_dl_shard<W: Write>(path: &str, out: &mut W) -> u64 {
    let g = Grouped::open(path, Kind::Dl);
    let mut n_out = 0;
    for gi in 0..g.groups.len() {
        let ds = g.read(gi);
        let mut ev: HashMap<String, usize> = HashMap::new();
        let mut edges: Vec<(usize, usize, i128)> = Vec::new();
        let mut eset: HashSet<(usize, usize, i128)> = HashSet::new();
        let mut srcs: Vec<&Value> = Vec::new();
        for d in &ds {
            let f = dumps(field(d, "e_from"));
            let u = { let l = ev.len(); *ev.entry(f).or_insert(l) };
            let t = dumps(field(d, "e_to"));
            let v = { let l = ev.len(); *ev.entry(t).or_insert(l) };
            let w = i(d, "w");
            if (u != v || w < 0) && eset.insert((u, v, w)) {
                edges.push((u, v, w));
                srcs.push(d);
            }
        }
        let n = ev.len();
        let cyc = if edges.is_empty() { None } else { negative_cycle(n, &edges) };
        let Some(cyc) = cyc else { continue };
        if cyc.is_empty() {
            continue;
        }
        // diff_to_lin 과 farkas_ok (승수: 순환에 든 간선 1, 나머지 0)
        let lin: Vec<(Vec<i128>, i128)> = edges.iter().map(|&(u, v, w)| {
            let mut a = vec![0i128; n];
            a[v] += 1;
            a[u] -= 1;
            (a, w)
        }).collect();
        let lam: Vec<i128> = (0..edges.len()).map(|k| cyc.contains(&k) as i128).collect();
        let comb_zero = (0..n).all(|j| lin.iter().zip(&lam).map(|((a, _), l)| l * a[j]).sum::<i128>() == 0);
        let rhs: i128 = lin.iter().zip(&lam).map(|((_, b), l)| l * b).sum();
        if !(comb_zero && rhs < 0) {
            continue;
        }
        let used: Vec<usize> = (0..edges.len()).filter(|k| cyc.contains(k)).collect();
        let lin_j = arr(used.iter().map(|&k| format!("[{}, {}]", arr(lin[k].0.iter().map(|x| x.to_string())), lin[k].1)));
        let cons = arr(used.iter().map(|&k| {
            let s = srcs[k];
            Obj::new()
                .raw("law", &dumps(field(s, "law_name")))
                .s("art", &ksem_label(s))
                .n("w", edges[k].2)
                .raw("from", &dumps(field(s, "e_from")))
                .raw("to", &dumps(field(s, "e_to")))
                .raw("text", &dumps(field(s, "text")))
                .end()
        }));
        let o = Obj::new()
            .s("grade", "C")
            .s("kind", "기한 모순")
            .raw("fam", &dumps(field(&ds[0], "fam")))
            .raw("lin", &lin_j)
            .raw("lam", &arr(used.iter().map(|_| "1")))
            .raw("constraints", &cons)
            .end();
        writeln!(out, "{o}").unwrap();
        n_out += 1;
    }
    n_out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definition_conflicts_emit_only_grade_m_mechanical_signal() {
        let dir = std::env::temp_dir().join(format!("klaw_norm_def_grade_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shard_p = dir.join("def-00.jsonl");
        let rows = [
            serde_json::json!({
                "fam": "시험법",
                "term": "공직자",
                "scope": "법",
                "law": "000001",
                "law_name": "시험법",
                "art": 2000,
                "para": 1,
                "item": 1000,
                "body": "소속 공무원 및 무기계약직 근로자 전원을 말한다",
                "text": "\"공직자\"란 소속 공무원 및 무기계약직 근로자 전원을 말한다.",
                "ext": false
            }),
            serde_json::json!({
                "fam": "시험법",
                "term": "공직자",
                "scope": "법",
                "law": "000001",
                "law_name": "시험법",
                "art": 2000,
                "para": 1,
                "item": 2000,
                "body": "선출직 정무직 위원만을 말한다",
                "text": "\"공직자\"란 선출직 정무직 위원만을 말한다.",
                "ext": false
            }),
        ];
        std::fs::write(
            &shard_p,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let mut buf = Vec::new();
        let n = check_def_shard(&shard_p.to_string_lossy(), &mut buf);
        assert_eq!(n, 1);
        let emitted: Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(emitted["grade"], "M");
        assert_eq!(emitted["kind"], "정의 불일치");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn qty_dedup_does_not_drop_unconditional_child_sharing_parent_interval() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_norm_qty_dedup_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let shard_p = dir.join("qty-00.jsonl");
        let rows = [
            // 법률: 조건부(conds 있음) 3년 — 이전에는 같은 구간 [3, 3]이 선행하면 아래 시행령 레코드를 덮어썼음
            serde_json::json!({
                "fam": "임기시험법",
                "subj": "심의위원회 위원",
                "act": "임기",
                "kind": "년",
                "law": "000001",
                "art": 2000,
                "para": 1,
                "lo": [3, 1],
                "hi": [3, 1],
                "lo_open": false,
                "hi_open": false,
                "mod": "OBL",
                "conds": ["재난이 발생한 경우"],
                "qqual": null,
                "anaph": false,
                "defin": false,
                "ext": false,
                "readings": 1,
                "text": "재난이 발생한 경우 심의위원회 위원의 임기는 3년으로 한다."
            }),
            // 시행령: 무조건(conds 비어 있음) 3년 — 이전에는 (lo,hi) 중복 제거로 탈락
            serde_json::json!({
                "fam": "임기시험법",
                "subj": "심의위원회 위원",
                "act": "임기",
                "kind": "년",
                "law": "000002",
                "art": 3000,
                "para": 1,
                "lo": [3, 1],
                "hi": [3, 1],
                "lo_open": false,
                "hi_open": false,
                "mod": "OBL",
                "conds": [],
                "qqual": null,
                "anaph": false,
                "defin": false,
                "ext": false,
                "readings": 1,
                "text": "심의위원회 위원의 임기는 3년으로 한다."
            }),
            // 법률: 무조건 2년 (시행령 3년과 분리 구간)
            serde_json::json!({
                "fam": "임기시험법",
                "subj": "심의위원회 위원",
                "act": "임기",
                "kind": "년",
                "law": "000001",
                "art": 5000,
                "para": 1,
                "lo": [2, 1],
                "hi": [2, 1],
                "lo_open": false,
                "hi_open": false,
                "mod": "OBL",
                "conds": [],
                "qqual": null,
                "anaph": false,
                "defin": false,
                "ext": false,
                "readings": 1,
                "text": "심의위원회 위원의 임기는 2년으로 한다."
            }),
        ];
        std::fs::write(
            &shard_p,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let mut buf = Vec::new();
        let n = check_qty_shard(&shard_p.to_string_lossy(), &mut buf);
        assert!(n >= 1, "시행령 무조건 10일 이내 규범이 법률 조건부 규범에 가려 탈락하지 않아야 한다");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
