//! `klawc.penalty_targets(sem_dir, laws)` (#141, develop 의 klawc.py).
//!
//! 벌칙·과태료 문장이 `⟦Rk⟧를 위반한 자` 로 가리키는 같은 법의 제N조(제M항)의 모든 단위·모든 읽기에
//! 의무·금지가 없으면 후보. 법령마다 디스크의 sem 줄을 읽는다(문맥 전용 법령과 파일이 없는 법령은 건너뜀).

use crate::pyjson;
use crate::total::Counter;
use klaw_rec::pyre::PyRe;
use klaw_rec::util::{py_int_small, truthy, R};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::OnceLock;

struct Rx {
    viol: PyRe,
    art: PyRe,
    para: PyRe,
}

fn rx() -> &'static Rx {
    static R_: OnceLock<Rx> = OnceLock::new();
    R_.get_or_init(|| Rx {
        viol: PyRe::new(r"⟦R(\d+)⟧(?:의\s*규정)?(?:을|를)\s*위반"),
        // re.match(r"^…$"): lab 에는 공백(줄바꿈 포함)이 없으므로 `$` 는 끝
        art: PyRe::full(r"제(\d+)조(?:의(\d+))?(?:제(\d+)항)?"),
        para: PyRe::full(r"제(\d+)항"),
    })
}

const PEN_MODS: [&str; 2] = ["PENALTY", "SANCTION"];
const NONDUTY: [&str; 9] = ["DEF", "DELEG", "DELEG_PERM", "PURPOSE", "ENUM", "EFFECTIVE", "NOAPPLY", "DEEM", "PRESUME"];

fn artlabel(code: i64) -> String {
    let (n, b) = (code.div_euclid(1000), code.rem_euclid(1000));
    if b != 0 {
        format!("제{n}조의{b}")
    } else {
        format!("제{n}조")
    }
}

/// 법령 하나: (후보 행, 집계)
pub fn law_targets(sem_path: &Path, id: &Value, name: &Value) -> R<(Vec<Value>, Counter)> {
    let mut out = vec![];
    let mut st = Counter::default();
    let f = match std::fs::File::open(sem_path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((out, st)),
        Err(e) => return Err(e.to_string()),
    };
    let mut recs: Vec<Value> = vec![];
    for line in BufReader::new(f).lines() {
        let line = line.map_err(|e| e.to_string())?;
        let r: Value = serde_json::from_str(&line).map_err(|e| format!("JSONDecodeError: {e}"))?;
        if !truthy(r.get("_meta")) {
            recs.push(r);
        }
    }
    let x = rx();
    for r in &recs {
        let m = r.get("mod").and_then(|v| v.as_str());
        if !m.map(|m| PEN_MODS.contains(&m)).unwrap_or(false) || !truthy(r.get("ok")) {
            continue;
        }
        let mut idxs: BTreeSet<i64> = BTreeSet::new();
        let mut big = false;
        if let Some(Value::Array(irs)) = r.get("ir") {
            for rd in irs {
                let mut flds: Vec<String> = vec![match rd.get("subj") {
                    Some(Value::String(s)) => s.clone(),
                    v if !truthy(v) => String::new(),
                    Some(v) => return Err(format!("TypeError: subj {v}")),
                    None => unreachable!(),
                }];
                if let Some(Value::Array(cs)) = rd.get("conds") {
                    for c in cs {
                        flds.push(match c {
                            Value::String(s) => s.clone(),
                            other => pyjson::std_string(other),
                        });
                    }
                }
                for fld in &flds {
                    for c in x.viol.captures_all(fld) {
                        match py_int_small(c.get(1).unwrap().as_str()) {
                            Some(k) => {
                                idxs.insert(k);
                            }
                            None => big = true,
                        }
                    }
                }
            }
        }
        let _ = big; // 64비트를 넘는 번호는 refs 길이보다 커서 늘 건너뛴다
        let refs: Vec<&Value> = match r.get("refs") {
            Some(Value::Array(a)) => a.iter().collect(),
            _ => vec![],
        };
        let r_art = r.get("art").and_then(|v| v.as_i64()).ok_or("KeyError: 'art'")?;
        for k in idxs {
            if k < 0 || k as usize >= refs.len() {
                continue;
            }
            let lab: String = refs[k as usize].as_str().ok_or("ref is not a str")?.split(klaw_xml::py::is_space).collect();
            st.incr("penalty_refs");
            let (ta, tp): (Option<i64>, Option<i64>);
            if let Some(m) = x.art.captures(&lab) {
                let n = py_int_small(m.get(1).unwrap().as_str());
                let b = m.get(2).map(|g| py_int_small(g.as_str())).unwrap_or(Some(0));
                ta = match (n, b) {
                    (Some(n), Some(b)) => n.checked_mul(1000).and_then(|v| v.checked_add(b)),
                    _ => None,
                };
                tp = m.get(3).map(|g| py_int_small(g.as_str())).unwrap_or(Some(0));
            } else if let Some(m) = x.para.captures(&lab) {
                ta = Some(r_art);
                tp = py_int_small(m.get(1).unwrap().as_str());
            } else {
                st.incr("out_of_scope");
                continue;
            }
            // 64비트를 넘는 조·항 번호는 어느 줄과도 같지 않다 (파이썬도 tg 가 빈다)
            let tg: Vec<&Value> = match (ta, tp) {
                (Some(ta), Some(tp)) => recs
                    .iter()
                    .filter(|x| x.get("art").and_then(|v| v.as_i64()) == Some(ta) && (tp == 0 || x.get("para").and_then(|v| v.as_i64()) == Some(tp)))
                    .collect(),
                _ => vec![],
            };
            if tg.is_empty() {
                st.incr("no_target");
                continue;
            }
            let (ta, tp) = (ta.unwrap(), tp.unwrap());
            if !tg.iter().all(|x| truthy(x.get("ok"))) {
                st.incr("held_failed");
                continue;
            }
            let mut mods: BTreeSet<String> = BTreeSet::new();
            for t in &tg {
                if truthy(t.get("mod")) {
                    mods.insert(t["mod"].as_str().ok_or("mod is not a str")?.to_string());
                }
            }
            for t in &tg {
                if let Some(Value::Array(irs)) = t.get("ir") {
                    for rd in irs {
                        if truthy(rd.get("mod")) {
                            mods.insert(rd["mod"].as_str().ok_or("mod is not a str")?.to_string());
                        }
                    }
                }
            }
            if mods.is_empty() {
                st.incr("held_failed");
                continue;
            }
            if !mods.iter().all(|m| NONDUTY.contains(&m.as_str())) {
                st.incr("has_duty_or_other");
                continue;
            }
            st.incr("candidates");
            let label = artlabel(ta) + &(if tp != 0 { format!("제{tp}항") } else { String::new() });
            let mods: Vec<String> = mods.into_iter().collect();
            let quote: String = r.get("text").and_then(|v| v.as_str()).unwrap_or("").chars().take(160).collect();
            let msg = format!("벌칙 조문이 인용한 {label}의 IR에 의무·금지 양상이 없다 (양상: {})", mods.join(", "));
            let mut o = Map::new();
            o.insert("grade".into(), json!("M"));
            o.insert("kind".into(), json!("penaltyTargetNoDuty"));
            o.insert("law".into(), id.clone());
            o.insert("law_name".into(), name.clone());
            o.insert("art".into(), r["art"].clone());
            o.insert("para".into(), r.get("para").cloned().ok_or("KeyError: 'para'")?);
            o.insert("item".into(), r.get("item").cloned().ok_or("KeyError: 'item'")?);
            o.insert("target_art".into(), json!(ta));
            o.insert("target_para".into(), json!(tp));
            o.insert("target_units".into(), json!(tg.len()));
            o.insert("target_mods".into(), json!(mods));
            o.insert("quote".into(), json!(quote));
            o.insert("msg".into(), json!(msg));
            out.push(Value::Object(o));
        }
    }
    Ok((out, st))
}
