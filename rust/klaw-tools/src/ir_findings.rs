//! 원문 대조가 끝난 발견 목록 docs/ir-report/findings.jsonl 검사·대조 (`scripts/ir_findings.py` Rust 포팅, #286, #366).
//!
//! 사용:
//!   klaw-tools ir-findings check [--file PATH]
//!   klaw-tools ir-findings verify --snap SNAP [--file PATH]
//!   klaw-tools ir-findings status OUT [--file PATH]

use chrono::NaiveDate;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::ir_metrics;

const GRADES: &[&str] = &["A", "B", "C", "M"];
const VERDICTS: &[&str] = &["확인", "거짓", "보류"];
const NEED: &[&str] = &[
    "id",
    "kind",
    "grade",
    "places",
    "fact",
    "verdict",
    "checked_by",
    "checked",
    "snapshot",
];
const CONFLICT_FILES: &[&str] = &[
    "conflicts",
    "quantity_conflicts",
    "definition_conflicts",
    "farkas_conflicts",
];

pub fn squash(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_whitespace() {
            continue;
        }
        let mapped = match c {
            'ㆍ' | '・' => '·',
            '“' | '”' => '"',
            '‘' | '’' => '\'',
            _ => c,
        };
        out.push(mapped);
    }
    out
}

pub fn art_code(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_i64() {
        return Some(n);
    }
    let s = v.as_str()?.replace(' ', "");
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| Regex::new(r"제(\d+)조(?:의(\d+))?").unwrap());
    let caps = rx.captures(&s)?;
    let main: i64 = caps[1].parse().ok()?;
    let sub: i64 = caps.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
    Some(main * 1000 + sub)
}

fn art_match_str(s: &str) -> Option<String> {
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| Regex::new(r"제(\d+)조(?:의(\d+))?").unwrap());
    let compact = s.replace(' ', "");
    rx.find(&compact).map(|m| m.as_str().to_string())
}

pub fn make_id(f: &Value) -> Option<String> {
    let p = f.get("places")?.as_array()?.first()?;
    let art = art_match_str(p.get("art")?.as_str()?)?;
    let kind = squash(f.get("kind")?.as_str()?);
    let law_id = p.get("law_id")?.as_str()?;
    let mut id = format!("{kind}:{law_id}:{art}");
    if let Some(term) = f.get("term").and_then(Value::as_str).filter(|t| !t.is_empty()) {
        id.push(':');
        id.push_str(&squash(term));
    }
    Some(id)
}

pub fn load(path: &Path) -> Result<Vec<Value>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    for (i, ln) in text.lines().enumerate() {
        if ln.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(ln)
            .map_err(|_| format!("{}:{}: JSON 이 아님", path.display(), i + 1))?;
        out.push(v);
    }
    Ok(out)
}

fn is_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(m)) => !m.is_empty(),
    }
}

pub fn check(items: &[Value]) -> Vec<String> {
    let mut errs = Vec::new();
    let mut seen = HashSet::new();
    for (idx, f) in items.iter().enumerate() {
        let id_str = f.get("id").and_then(Value::as_str).unwrap_or("?");
        let who = format!("{}번째({id_str})", idx + 1);
        let miss: Vec<&str> = NEED
            .iter()
            .copied()
            .filter(|k| !is_truthy(f.get(*k)))
            .collect();
        if !miss.is_empty() {
            errs.push(format!("{who}: 빈 칸: {}", miss.join(", ")));
            continue;
        }
        if !seen.insert(id_str.to_string()) {
            errs.push(format!("{who}: 발견 ID 가 두 번 있음"));
        }
        let grade = f.get("grade").and_then(Value::as_str).unwrap_or("");
        if !GRADES.contains(&grade) {
            errs.push(format!("{who}: 등급은 {}", GRADES.join("/")));
        }
        let verdict = f.get("verdict").and_then(Value::as_str).unwrap_or("");
        if !VERDICTS.contains(&verdict) {
            errs.push(format!("{who}: 대조 결과는 {}", VERDICTS.join("/")));
        }
        for k in ["checked", "snapshot"] {
            let s = f.get(k).and_then(Value::as_str).unwrap_or("");
            if NaiveDate::parse_from_str(s, "%Y-%m-%d").is_err() {
                errs.push(format!("{who}: {k} 는 YYYY-MM-DD"));
            }
        }
        let places = f.get("places").and_then(Value::as_array).cloned().unwrap_or_default();
        let bad_place = places.iter().any(|p| {
            !(is_truthy(p.get("law"))
                && is_truthy(p.get("law_id"))
                && p.get("art").and_then(art_code).is_some())
        });
        if bad_place {
            errs.push(format!("{who}: 조문에는 law, law_id, art(제N조…)가 있어야 함"));
            continue;
        }
        if let Some(expected) = make_id(f) {
            if id_str != expected {
                errs.push(format!("{who}: ID 는 {expected} 이어야 함"));
            }
        }
        if verdict == "확인"
            && !places
                .iter()
                .all(|p| !p.get("quote").and_then(Value::as_str).unwrap_or("").trim().is_empty())
        {
            errs.push(format!("{who}: '확인' 인데 원문 인용이 비어 있음"));
        }
        if verdict == "거짓" && !(is_truthy(f.get("regression")) || is_truthy(f.get("issue"))) {
            errs.push(format!(
                "{who}: '거짓' 은 회귀 시험 번호(regression), 고치기 전이면 이슈 번호(issue)가 있어야 함"
            ));
        }
    }
    errs
}

fn val_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub fn signatures_checked(
    out: &Path,
) -> Result<HashSet<(String, String, Option<i64>, String)>, String> {
    let mut sig = HashSet::new();
    for dirs in ir_metrics::parts(out).values() {
        for d in dirs {
            if let Some(recs) = ir_metrics::records_checked(&d.join("faults.jsonl"))? {
                for r in recs {
                    let kind = squash(&val_str(r.get("kind")));
                    let art = r.get("art").and_then(Value::as_i64);
                    for law in [val_str(r.get("law")), squash(&val_str(r.get("law_name")))] {
                        sig.insert((kind.clone(), law, art, String::new()));
                    }
                }
            }
            for name in CONFLICT_FILES {
                if let Some(recs) = ir_metrics::records_checked(&d.join(format!("{name}.jsonl")))? {
                    for r in recs {
                        let kind = squash(&val_str(r.get("kind")));
                        let term = squash(&val_str(r.get("term")));
                        let sides: Vec<&Value> = if let Some(arr) = r.get("variants").and_then(Value::as_array) {
                            arr.iter().collect()
                        } else if let Some(arr) = r.get("constraints").and_then(Value::as_array) {
                            arr.iter().collect()
                        } else {
                            vec![
                                r.get("a").unwrap_or(&Value::Null),
                                r.get("b").unwrap_or(&Value::Null),
                            ]
                        };
                        for s in sides {
                            let art = s.get("art").and_then(art_code);
                            for law in [
                                val_str(s.get("law")),
                                squash(&val_str(s.get("law"))),
                                squash(&val_str(s.get("law_name"))),
                            ] {
                                sig.insert((kind.clone(), law, art, term.clone()));
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(sig)
}

fn has_hangul(s: &str) -> bool {
    s.chars().any(|c| ('가'..='힣').contains(&c))
}

pub fn in_build_checked(items: &[Value], out: &Path) -> Result<BTreeMap<String, bool>, String> {
    let sig = signatures_checked(out)?;
    let mut res = BTreeMap::new();
    for f in items {
        let id = val_str(f.get("id"));
        let kind_raw = val_str(f.get("kind"));
        let kind = squash(&kind_raw);
        let term = squash(&val_str(f.get("term")));
        let places = f.get("places").and_then(Value::as_array).cloned().unwrap_or_default();
        let need: &[Value] = if has_hangul(&kind_raw) {
            &places
        } else {
            &places[..places.len().min(1)]
        };
        let all_hit = need.iter().all(|p| {
            let art = p.get("art").and_then(art_code);
            let law_id = val_str(p.get("law_id"));
            let law_name = squash(&val_str(p.get("law")));
            sig.contains(&(kind.clone(), law_id, art, term.clone()))
                || sig.contains(&(kind.clone(), law_name, art, term.clone()))
        });
        res.insert(id, all_hit);
    }
    Ok(res)
}

fn xml_text_stripped(xml: &str) -> String {
    static RX_TAG: OnceLock<Regex> = OnceLock::new();
    let rx = RX_TAG.get_or_init(|| Regex::new(r"<[^>]+>").unwrap());
    let no_cdata = xml.replace("<![CDATA[", "").replace("]]>", "");
    squash(&rx.replace_all(&no_cdata, ""))
}

pub fn verify(items: &[Value], snap: &Path) -> Vec<String> {
    let mut want = HashSet::new();
    for f in items {
        if let Some(arr) = f.get("places").and_then(Value::as_array) {
            for p in arr {
                want.insert(val_str(p.get("law_id")));
            }
        }
    }
    let mut files: HashMap<String, Vec<PathBuf>> = HashMap::new();
    if let Ok(rd) = fs::read_dir(snap) {
        for ent in rd.flatten() {
            let cat = ent.path().join("catalog.jsonl");
            if !cat.is_file() {
                continue;
            }
            if let Ok(txt) = fs::read_to_string(&cat) {
                for ln in txt.lines() {
                    if ln.trim().is_empty() {
                        continue;
                    }
                    if let Ok(r) = serde_json::from_str::<Value>(ln) {
                        let lid = val_str(r.get("law_id"));
                        if want.contains(&lid) {
                            let serial = val_str(r.get("serial"));
                            files
                                .entry(lid)
                                .or_default()
                                .push(ent.path().join("body").join(format!("{serial}.xml")));
                        }
                    }
                }
            }
        }
    }
    let mut texts: HashMap<String, Vec<String>> = HashMap::new();
    for (k, v) in files {
        let mut ts = Vec::new();
        for p in v {
            if let Ok(raw) = fs::read_to_string(&p) {
                ts.push(xml_text_stripped(&raw));
            }
        }
        texts.insert(k, ts);
    }
    let mut bad = Vec::new();
    for f in items {
        let id = val_str(f.get("id"));
        if let Some(arr) = f.get("places").and_then(Value::as_array) {
            for p in arr {
                let q = squash(&val_str(p.get("quote")));
                if q.is_empty() {
                    continue;
                }
                let lid = val_str(p.get("law_id"));
                let ok = texts
                    .get(&lid)
                    .map(|ts| ts.iter().any(|t| t.contains(&q)))
                    .unwrap_or(false);
                if !ok {
                    bad.push(format!(
                        "{id}: {} {} 의 인용이 원문에 없음",
                        val_str(p.get("law")),
                        val_str(p.get("art"))
                    ));
                }
            }
        }
    }
    bad
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        eprintln!("usage: klaw-tools ir-findings <check|verify|status> [OUT] [--file PATH] [--snap DIR]");
        return if args.is_empty() { 2 } else { 0 };
    }
    let cmd = args[0].as_str();
    let mut out_dir: Option<PathBuf> = None;
    let mut file = PathBuf::from("docs/ir-report/findings.jsonl");
    let mut snap: Option<PathBuf> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--file" if i + 1 < args.len() => {
                file = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--snap" if i + 1 < args.len() => {
                snap = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            arg if !arg.starts_with('-') && out_dir.is_none() => {
                out_dir = Some(PathBuf::from(arg));
                i += 1;
            }
            other => {
                eprintln!("ir-findings: 알 수 없는 인자: {other}");
                return 2;
            }
        }
    }
    let items = match load(&file) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let mut errs = check(&items);
    if errs.is_empty() && cmd == "verify" {
        let Some(s) = snap else {
            eprintln!("verify 에는 --snap 이 필요함");
            return 2;
        };
        errs = verify(&items, &s);
    }
    if !errs.is_empty() {
        for e in errs {
            eprintln!("{e}");
        }
        return 1;
    }
    if cmd == "status" {
        let Some(od) = out_dir else {
            eprintln!("status 에는 빌드 출력 폴더가 필요함");
            return 2;
        };
        let map = match in_build_checked(&items, &od) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        for (k, v) in map {
            println!("{} {k}", if v { "있음  " } else { "없음  " });
        }
    } else {
        println!(
            "발견 {}건, {} 통과",
            items.len(),
            if cmd == "verify" { "원문 인용 확인" } else { "형식 검사" }
        );
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_finding_item() {
        let item = json!({
            "id": "danglingArticle:001234:제5조의2",
            "kind": "danglingArticle",
            "grade": "A",
            "places": [{"law": "시험법", "law_id": "001234", "art": "제5조의2 제1항", "quote": "제9조에 따라"}],
            "fact": "없는 조 인용",
            "verdict": "확인",
            "checked_by": "tester",
            "checked": "2026-12-10",
            "snapshot": "2026-12-09"
        });
        assert!(check(&[item]).is_empty());
    }
}
