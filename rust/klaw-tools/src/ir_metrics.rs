//! IR 보고서의 빌드별 지표 (`scripts/ir_metrics.py` Rust 포팅, #284, #366).
//!
//! 사용:
//!   klaw-tools ir-metrics pack OUT --commit SHA --to DIR [--snap SNAP] [--peak-bytes N] [--findings FILE]
//!   klaw-tools ir-metrics fail --commit SHA --to DIR [--snap-date YYYY-MM-DD]
//!   klaw-tools ir-metrics check metrics.jsonl

use chrono::{DateTime, FixedOffset, TimeZone, Utc};
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

use crate::ir_findings;

pub const SCHEMA: i64 = 1;
pub const CORPUS_KEYS: &[&str] = &[
    "laws",
    "refs",
    "refs_ok",
    "roundtrip_checked",
    "roundtrip_ok",
    "units",
    "parsed",
    "grade_a",
    "grade_b",
    "grade_c",
    "grade_m",
    "conflicts",
    "resolved",
    "quantity_conflicts",
    "definition_conflicts",
    "audit_declarations",
    "audit_runs",
];
const NOT_ADDITIVE: &[&str] = &["laws", "roundtrip_checked", "roundtrip_ok"];

pub fn kst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).unwrap()
}

pub fn is_sha40(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn iso_date(text: &str) -> Option<String> {
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| Regex::new(r"(\d{4})-?(\d{2})-?(\d{2})").unwrap());
    let caps = rx.captures(text)?;
    Some(format!("{}-{}-{}", &caps[1], &caps[2], &caps[3]))
}

pub fn load_obj(path: &Path) -> Option<Map<String, Value>> {
    let text = fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    v.as_object().cloned()
}

pub fn records(path: &Path) -> Option<Vec<Value>> {
    let text = fs::read_to_string(path).ok()?;
    let mut out = Vec::new();
    for ln in text.lines() {
        if ln.trim().is_empty() {
            continue;
        }
        out.push(serde_json::from_str::<Value>(ln).ok()?);
    }
    Some(out)
}

pub fn parts(out: &Path) -> BTreeMap<String, Vec<PathBuf>> {
    let mut found = BTreeMap::new();
    let Ok(rd) = fs::read_dir(out) else {
        return found;
    };
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for d in dirs {
        let Some(name) = d.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
            continue;
        };
        if name.ends_with("-stage") {
            continue;
        }
        // 병합된 최상위 summary.json 이 있더라도 p00.. 샤드가 있으면 샤드별 conflicts.jsonl·lake.log 를 수집한다.
        let mut shards = Vec::new();
        if let Ok(sub) = fs::read_dir(&d) {
            for e in sub.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if let Some(sn) = p.file_name().and_then(|s| s.to_str()) {
                        let b = sn.as_bytes();
                        if b.len() >= 2 && b[0] == b'p' && b[1..].iter().all(u8::is_ascii_digit) {
                            shards.push(p);
                        }
                    }
                }
            }
        }
        shards.sort();
        if !shards.is_empty() {
            found.insert(name, shards);
            continue;
        }
        if d.join("summary.json").is_file() || d.join("coverage.json").is_file() {
            found.insert(name, vec![d]);
        }
    }
    found
}

fn audit_count(d: &Path) -> Option<i64> {
    static RX: OnceLock<Regex> = OnceLock::new();
    let rx = RX.get_or_init(|| {
        Regex::new(r"(?:(\S+\.lean):\d+:\d+:\s*)?axiom audit ok:\s*(\d+)\s*declarations").unwrap()
    });
    for rel in [
        "lake.log",
        "lean/lake.log",
        "lean/audit.log",
        "audit.log",
        "lean/.lake/check.log",
    ] {
        let p = d.join(rel);
        if let Ok(txt) = fs::read_to_string(&p) {
            let mut by_file: BTreeMap<String, i64> = BTreeMap::new();
            let mut fallback: Option<i64> = None;
            for cap in rx.captures_iter(&txt) {
                if let Ok(n) = cap[2].parse::<i64>() {
                    if let Some(m) = cap.get(1) {
                        by_file.insert(m.as_str().to_string(), n);
                    } else {
                        fallback = Some(n);
                    }
                }
            }
            if !by_file.is_empty() {
                return Some(by_file.values().sum());
            }
            if let Some(n) = fallback {
                return Some(n);
            }
        }
    }
    None
}

fn one(d: &Path) -> Map<String, Value> {
    let mut m: Map<String, Value> = CORPUS_KEYS
        .iter()
        .map(|k| ((*k).to_string(), Value::Null))
        .collect();
    let s = load_obj(&d.join("summary.json"));
    let c = load_obj(&d.join("coverage.json"));
    if let Some(ref so) = s {
        for k in ["laws", "refs", "refs_ok", "roundtrip_checked", "roundtrip_ok"] {
            if let Some(v) = so.get(k).and_then(Value::as_i64) {
                m.insert(k.into(), json!(v));
            }
        }
    }
    if let Some(ref co) = c {
        for k in ["units", "parsed"] {
            if let Some(v) = co.get(k).and_then(Value::as_i64) {
                m.insert(k.into(), json!(v));
            }
        }
    }
    let recs: HashMap<&str, Option<Vec<Value>>> = [
        "conflicts",
        "quantity_conflicts",
        "definition_conflicts",
        "resolved",
    ]
    .into_iter()
    .map(|k| (k, records(&d.join(format!("{k}.jsonl")))))
    .collect();
    for (k, v) in &recs {
        if let Some(arr) = v {
            m.insert((*k).into(), json!(arr.len() as i64));
        }
    }
    let graded_ok = ["conflicts", "quantity_conflicts", "definition_conflicts"]
        .iter()
        .all(|k| recs.get(k).and_then(|o| o.as_ref()).is_some());
    if let Some(faults) = s.as_ref().and_then(|so| so.get("faults")).and_then(Value::as_object) {
        let mut g: HashMap<String, i64> = HashMap::new();
        for (k, v) in faults {
            if let Some(n) = v.as_i64() {
                let gr = k.split('/').next().unwrap_or("");
                *g.entry(gr.to_string()).or_insert(0) += n;
            }
        }
        if graded_ok {
            for k in ["conflicts", "quantity_conflicts", "definition_conflicts"] {
                if let Some(Some(arr)) = recs.get(k) {
                    for r in arr {
                        if let Some(gr) = r.get("grade").and_then(Value::as_str) {
                            *g.entry(gr.to_string()).or_insert(0) += 1;
                        }
                    }
                }
            }
            for x in ["A", "B", "C", "M"] {
                m.insert(format!("grade_{}", x.to_lowercase()), json!(*g.get(x).unwrap_or(&0)));
            }
        } else {
            // --no-sem 등으로 충돌 파일이 없어도 summary.json의 구조 결함 A는 확정된다.
            // 의미층(coverage.json) 자체를 실행하지 않은 경우 구조 결함 M도 함께 확정한다.
            m.insert("grade_a".into(), json!(*g.get("A").unwrap_or(&0)));
            if c.is_none() {
                m.insert("grade_m".into(), json!(*g.get("M").unwrap_or(&0)));
            }
        }
    }
    if let Some(ad) = audit_count(d) {
        m.insert("audit_declarations".into(), json!(ad));
        m.insert("audit_runs".into(), json!(1));
    }
    m
}

fn merge(rows: &[Map<String, Value>]) -> Map<String, Value> {
    let mut out = Map::new();
    for &k in CORPUS_KEYS {
        let vals: Vec<Option<i64>> = rows
            .iter()
            .map(|r| r.get(k).and_then(Value::as_i64))
            .collect();
        if vals.iter().any(Option::is_none) || vals.is_empty() {
            out.insert(k.into(), Value::Null);
        } else if NOT_ADDITIVE.contains(&k) {
            out.insert(k.into(), json!(vals[0].unwrap()));
        } else {
            let sum: i64 = vals.into_iter().flatten().sum();
            out.insert(k.into(), json!(sum));
        }
    }
    out
}

fn detail(corpora: &BTreeMap<String, Vec<PathBuf>>, out: &Path) -> Value {
    let mut d_levels = Map::new();
    let mut d_reasons = Map::new();
    let mut d_tails = Map::new();
    let mut d_faults = Map::new();
    let mut d_sources = Map::new();

    for (name, dirs) in corpora {
        let mut levels: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        let mut reasons: BTreeMap<String, i64> = BTreeMap::new();
        let mut tails: HashMap<String, i64> = HashMap::new();
        let mut faults: BTreeMap<String, i64> = BTreeMap::new();
        for p in dirs {
            if let Some(c) = load_obj(&p.join("coverage.json")) {
                if let Some(bl) = c.get("by_level").and_then(Value::as_object) {
                    for (lv, v) in bl {
                        let ok = v.get("ok").and_then(Value::as_i64).unwrap_or(0);
                        let fail = v.get("fail").and_then(Value::as_i64).unwrap_or(0);
                        let e = levels.entry(lv.clone()).or_insert((0, 0));
                        e.0 += ok;
                        e.1 += fail;
                    }
                }
                if let Some(fr) = c.get("fail_reason").and_then(Value::as_object) {
                    for (k, v) in fr {
                        *reasons.entry(k.clone()).or_insert(0) += v.as_i64().unwrap_or(0);
                    }
                }
                if let Some(arr) = c
                    .get("next_grammar_work")
                    .and_then(|x| x.get("unknown_predicate_tails"))
                    .and_then(Value::as_array)
                {
                    for pair in arr {
                        if let Some(pa) = pair.as_array() {
                            if let (Some(k), Some(n)) =
                                (pa.first().and_then(Value::as_str), pa.get(1).and_then(Value::as_i64))
                            {
                                *tails.entry(k.to_string()).or_insert(0) += n;
                            }
                        }
                    }
                }
            }
            if let Some(s) = load_obj(&p.join("summary.json")) {
                if let Some(fs_map) = s.get("faults").and_then(Value::as_object) {
                    for (k, v) in fs_map {
                        *faults.entry(k.clone()).or_insert(0) += v.as_i64().unwrap_or(0);
                    }
                }
            }
        }
        let mut lv_obj = Map::new();
        for (lv, (ok, fail)) in levels {
            lv_obj.insert(lv, json!({"ok": ok, "fail": fail}));
        }
        d_levels.insert(name.clone(), Value::Object(lv_obj));
        d_reasons.insert(
            name.clone(),
            Value::Object(reasons.into_iter().map(|(k, v)| (k, json!(v))).collect()),
        );
        let mut top: Vec<(String, i64)> = tails
            .into_iter()
            .filter(|(k, _)| k.chars().any(|c| ('가'..='힣').contains(&c)))
            .collect();
        top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        top.truncate(5);
        d_tails.insert(
            name.clone(),
            Value::Array(top.into_iter().map(|(k, n)| json!([k, n])).collect()),
        );
        d_faults.insert(
            name.clone(),
            Value::Object(faults.into_iter().map(|(k, v)| (k, json!(v))).collect()),
        );
    }

    if let Some(sa) = load_obj(&out.join("source_audit.json")) {
        if let Some(cats) = sa.get("categories").and_then(Value::as_object) {
            for (code, e) in cats {
                let body = e.get("body").unwrap_or(&Value::Null);
                d_sources.insert(
                    code.clone(),
                    json!({
                        "catalog": e.get("catalog_records").cloned().unwrap_or(Value::Null),
                        "files": body.get("files").cloned().unwrap_or(Value::Null),
                        "valid": body.get("xml_valid").cloned().unwrap_or(Value::Null),
                    }),
                );
            }
        }
    }

    json!({
        "levels": d_levels,
        "fail_reason": d_reasons,
        "unknown_tails": d_tails,
        "faults": d_faults,
        "sources": d_sources,
    })
}

fn snapshot_hash(snap: Option<&Path>) -> Option<String> {
    let snap = snap?;
    let mut files = Vec::new();
    for ent in fs::read_dir(snap).ok()?.flatten() {
        let mf = ent.path().join("manifest.jsonl");
        if mf.is_file() {
            files.push((ent.file_name().to_string_lossy().to_string(), mf));
        }
    }
    if files.is_empty() {
        return None;
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut h = Sha256::new();
    for (dir_name, mf) in files {
        let mut rows: Vec<(String, String)> = records(&mf)
            .unwrap_or_default()
            .into_iter()
            .map(|r| {
                let serial = r
                    .get("serial")
                    .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))
                    .unwrap_or_default();
                let sha = r
                    .get("sha256")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                (serial, sha)
            })
            .collect();
        rows.sort();
        let payload = serde_json::to_string(&json!([dir_name, rows])).unwrap_or_default();
        h.update(payload.as_bytes());
    }
    Some(format!("{:x}", h.finalize()))
}

pub fn check_row(r: &Value) -> Vec<String> {
    let Some(obj) = r.as_object() else {
        return vec!["객체가 아님".into()];
    };
    let mut errs = Vec::new();
    if obj.get("schema").and_then(Value::as_i64).is_none() {
        errs.push("schema 가 정수가 아님".into());
    }
    if !is_sha40(obj.get("commit").and_then(Value::as_str).unwrap_or("")) {
        errs.push("commit 이 40자 해시가 아님".into());
    }
    match obj.get("finished").and_then(Value::as_str) {
        Some(fin) => {
            if DateTime::parse_from_rfc3339(fin).is_err() {
                errs.push("finished 가 시간대 포함 시각이 아님".into());
            }
        }
        None => errs.push("finished 가 시각이 아님".into()),
    }
    if !obj.get("snapshot").map(Value::is_object).unwrap_or(false) {
        errs.push("snapshot 이 객체가 아님".into());
    }
    match obj.get("corpora").and_then(Value::as_object) {
        Some(corps) if !corps.is_empty() => {
            for (n, m) in corps {
                let bad: Vec<&str> = CORPUS_KEYS
                    .iter()
                    .copied()
                    .filter(|k| {
                        let v = m.get(*k);
                        !matches!(v, None | Some(Value::Null))
                            && !v.and_then(Value::as_i64).map(|x| x >= 0).unwrap_or(false)
                    })
                    .collect();
                if !bad.is_empty() {
                    errs.push(format!("{n}: 0 이상의 정수나 null 이어야 함: {}", bad.join(", ")));
                }
            }
        }
        _ => errs.push("corpora 가 비어 있음".into()),
    }
    errs
}

pub fn row_key(r: &Value) -> (String, Option<String>) {
    let commit = r.get("commit").and_then(Value::as_str).unwrap_or("").to_string();
    let date = r
        .get("snapshot")
        .and_then(|s| s.get("date"))
        .and_then(Value::as_str)
        .map(str::to_string);
    (commit, date)
}

pub fn read_rows(path: &Path) -> Result<Vec<Value>, String> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut rows = Vec::new();
    for (i, ln) in text.lines().enumerate() {
        if ln.trim().is_empty() {
            continue;
        }
        let mut r: Value = serde_json::from_str(ln)
            .map_err(|_| format!("{}:{}: JSON 이 아님", path.display(), i + 1))?;
        let errs = check_row(&r);
        if !errs.is_empty() {
            return Err(format!("{}:{}: {}", path.display(), i + 1, errs.join("; ")));
        }
        if let Some(corps) = r.get_mut("corpora").and_then(Value::as_object_mut) {
            for m in corps.values_mut() {
                if let Some(mo) = m.as_object_mut() {
                    for &k in CORPUS_KEYS {
                        mo.entry(k.to_string()).or_insert(Value::Null);
                    }
                }
            }
        }
        if let Some(o) = r.as_object_mut() {
            o.entry("build".to_string()).or_insert_with(|| json!({}));
        }
        rows.push(r);
    }
    rows.sort_by_key(|r| {
        r.get("finished")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.timestamp())
            .unwrap_or(0)
    });
    Ok(rows)
}

pub fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let tmp = path.with_file_name(format!(".{fname}.{}.tmp", std::process::id()));
    fs::write(&tmp, text.as_bytes()).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn upsert(path: &Path, row: &Value) -> Result<(), String> {
    let _ = read_rows(path)?;
    let old = if path.is_file() {
        fs::read_to_string(path).map_err(|e| e.to_string())?
    } else {
        String::new()
    };
    let target_k = row_key(row);
    let mut keep: Vec<String> = old
        .lines()
        .filter(|ln| !ln.trim().is_empty())
        .filter(|ln| {
            serde_json::from_str::<Value>(ln)
                .map(|v| row_key(&v) != target_k)
                .unwrap_or(true)
        })
        .map(str::to_string)
        .collect();
    keep.push(serde_json::to_string(row).map_err(|e| e.to_string())?);
    write_atomic(path, &(keep.join("\n") + "\n"))
}

pub fn collect(
    out: &Path,
    commit: &str,
    snap: Option<&Path>,
    peak: Option<i64>,
) -> Result<(Value, Value), String> {
    let st = load_obj(&out.join("build_status.json")).unwrap_or_default();
    if let Some(res) = st.get("result").and_then(Value::as_str) {
        if res != "ok" {
            return Err(format!("성공한 빌드가 아님: {res}"));
        }
    }
    let corpora = parts(out);
    if corpora.is_empty() {
        return Err("빌드 출력에 코퍼스 결과가 없음".into());
    }
    let want = st
        .get("ordin_shards")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let mut metrics = Map::new();
    for (name, dirs) in &corpora {
        let mut m = if name == "ordin" && want > dirs.len() {
            CORPUS_KEYS.iter().map(|k| ((*k).to_string(), Value::Null)).collect()
        } else {
            let rows: Vec<Map<String, Value>> = dirs.iter().map(|d| one(d)).collect();
            merge(&rows)
        };
        // 샤드 병합 결과에 최상위 summary.json 이 있으면 비가산 필드(laws/roundtrip)를 병합본에서 보정한다.
        if dirs.len() > 1 {
            if let Some(merged_s) = load_obj(&out.join(name).join("summary.json")) {
                for &k in NOT_ADDITIVE {
                    if let Some(v) = merged_s.get(k).and_then(Value::as_i64) {
                        m.insert(k.into(), json!(v));
                    }
                }
            }
            if m.get("audit_declarations").map_or(true, Value::is_null) {
                if let Some(ad) = audit_count(&out.join(name)) {
                    m.insert("audit_declarations".into(), json!(ad));
                    m.insert("audit_runs".into(), json!(1));
                }
            }
        }
        metrics.insert(name.clone(), Value::Object(m));
    }

    let when = if let Some(fin) = st.get("finished").and_then(Value::as_str) {
        DateTime::parse_from_rfc3339(fin)
            .or_else(|_| DateTime::parse_from_str(fin, "%Y-%m-%dT%H:%M:%S%z"))
            .map(|dt| dt.with_timezone(&kst()))
            .ok()
    } else {
        None
    };
    let when = when.unwrap_or_else(|| {
        let mut newest = 0i64;
        for ds in corpora.values() {
            for d in ds {
                if let Ok(rd) = fs::read_dir(d) {
                    for e in rd.flatten() {
                        if e.path().extension().and_then(|s| s.to_str()) == Some("json") {
                            if let Ok(md) = e.metadata() {
                                if let Ok(mt) = md.modified() {
                                    if let Ok(dur) = mt.duration_since(UNIX_EPOCH) {
                                        newest = newest.max(dur.as_secs() as i64);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        kst().timestamp_opt(newest, 0).single().unwrap_or_else(|| Utc::now().with_timezone(&kst()))
    });

    let steps_arr = st.get("steps").and_then(Value::as_array);
    let has_ordin_step = steps_arr
        .map(|arr| {
            arr.iter()
                .any(|s| s.get("name").and_then(Value::as_str).unwrap_or("").starts_with("ordin"))
        })
        .unwrap_or(false);
    let seconds: Option<i64> = if corpora.contains_key("ordin") && !has_ordin_step {
        None
    } else {
        let vals: Vec<f64> = steps_arr
            .map(|arr| {
                arr.iter()
                    .filter_map(|s| s.get("seconds").and_then(Value::as_f64))
                    .collect()
            })
            .unwrap_or_default();
        if vals.is_empty() {
            None
        } else {
            Some(vals.iter().sum::<f64>().round() as i64)
        }
    };

    let snap_date = st
        .get("date")
        .and_then(Value::as_str)
        .and_then(iso_date)
        .or_else(|| snap.and_then(|p| p.file_name()).and_then(|n| n.to_str()).and_then(iso_date));
    let row = json!({
        "schema": SCHEMA,
        "finished": when.to_rfc3339(),
        "commit": commit,
        "snapshot": {"date": snap_date, "sha256": snapshot_hash(snap)},
        "corpora": metrics,
        "build": {"seconds": seconds, "peak_bytes": peak},
    });
    let errs = check_row(&row);
    if !errs.is_empty() {
        return Err(format!("지표 줄이 스키마와 다름: {}", errs.join("; ")));
    }
    Ok((row, detail(&corpora, out)))
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        eprintln!("usage: klaw-tools ir-metrics <pack|fail|check> [options]");
        return if args.is_empty() { 2 } else { 0 };
    }
    let cmd = args[0].as_str();
    if cmd == "check" {
        let Some(f) = args.get(1) else {
            eprintln!("ir-metrics check <metrics.jsonl>");
            return 2;
        };
        return match read_rows(Path::new(f)) {
            Ok(rows) => {
                println!("{}줄, 스키마 검사 통과", rows.len());
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
    }

    let mut out_dir: Option<PathBuf> = None;
    let mut commit = String::new();
    let mut to_dir: Option<PathBuf> = None;
    let mut snap: Option<PathBuf> = None;
    let mut peak: Option<i64> = None;
    let mut findings = PathBuf::from("docs/ir-report/findings.jsonl");
    let mut snap_date = String::new();

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--commit" if i + 1 < args.len() => {
                commit = args[i + 1].clone();
                i += 2;
            }
            "--to" if i + 1 < args.len() => {
                to_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--snap" if i + 1 < args.len() => {
                snap = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--peak-bytes" if i + 1 < args.len() => {
                peak = args[i + 1].parse().ok();
                i += 2;
            }
            "--findings" if i + 1 < args.len() => {
                findings = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--snap-date" if i + 1 < args.len() => {
                snap_date = args[i + 1].clone();
                i += 2;
            }
            arg if !arg.starts_with('-') && out_dir.is_none() => {
                out_dir = Some(PathBuf::from(arg));
                i += 1;
            }
            other => {
                eprintln!("ir-metrics: 알 수 없는 인자: {other}");
                return 2;
            }
        }
    }
    if !is_sha40(&commit) {
        eprintln!("--commit 은 줄이지 않은 40자 커밋 해시");
        return 2;
    }
    let Some(to) = to_dir else {
        eprintln!("--to 폴더가 필요합니다");
        return 2;
    };

    let (item, when, kind) = if cmd == "pack" {
        let Some(od) = out_dir else {
            eprintln!("pack 에는 빌드 출력 폴더가 필요합니다");
            return 2;
        };
        let (row, det) = match collect(&od, &commit, snap.as_deref(), peak) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        let f_items = ir_findings::load(&findings).unwrap_or_default();
        let fib = ir_findings::in_build(&f_items, &od);
        let when = row.get("finished").and_then(Value::as_str).unwrap_or("").to_string();
        (
            json!({"type": "build", "row": row, "detail": det, "findings_in_build": fib}),
            when,
            "build",
        )
    } else if cmd == "fail" {
        let when = Utc::now().with_timezone(&kst()).format("%Y-%m-%dT%H:%M:%S%:z").to_string();
        (
            json!({"type": "failure", "at": when, "commit": commit, "snapshot": iso_date(&snap_date)}),
            when,
            "failure",
        )
    } else {
        eprintln!("알 수 없는 하위 명령: {cmd}");
        return 2;
    };

    let digits: String = when.chars().filter(char::is_ascii_digit).take(14).collect();
    let short_commit: String = commit.chars().take(12).collect();
    let dest = to.join(format!("{digits}-{kind}-{short_commit}.json"));
    let body = serde_json::to_string_pretty(&item).unwrap_or_default() + "\n";
    if let Err(e) = write_atomic(&dest, &body) {
        eprintln!("{e}");
        return 1;
    }
    println!("{}", dest.file_name().unwrap().to_string_lossy());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_row_validates_schema() {
        let row = json!({
            "schema": 1,
            "finished": "2026-12-14T12:00:00+09:00",
            "commit": "0123456789abcdef0123456789abcdef01234567",
            "snapshot": {"date": "2026-12-09", "sha256": null},
            "corpora": {"law": {"laws": 100, "refs": 200, "refs_ok": 190}},
            "build": {"seconds": 60, "peak_bytes": null}
        });
        assert!(check_row(&row).is_empty());
    }

    #[test]
    fn parts_prefers_shards_even_when_merged_summary_exists() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_shards_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("ordin/p00")).unwrap();
        fs::create_dir_all(dir.join("ordin/p01")).unwrap();
        fs::write(dir.join("ordin/summary.json"), r#"{"laws":10,"shards":["p00","p01"]}"#).unwrap();
        for (shard, refs, grade, decls) in [("p00", 3, "B", 10), ("p01", 4, "C", 12)] {
            let sd = dir.join("ordin").join(shard);
            fs::write(sd.join("summary.json"), format!(r#"{{"laws":10,"refs":{refs},"refs_ok":{refs},"faults":{{}}}}"#)).unwrap();
            fs::write(sd.join("conflicts.jsonl"), format!("{{\"grade\":\"{grade}\"}}\n")).unwrap();
            fs::write(sd.join("quantity_conflicts.jsonl"), "").unwrap();
            fs::write(sd.join("definition_conflicts.jsonl"), "").unwrap();
            fs::write(sd.join("lake.log"), format!("info: axiom audit ok: {decls} declarations\n")).unwrap();
        }

        let p = parts(&dir);
        let ord_dirs = p.get("ordin").expect("ordin shards detected");
        assert_eq!(ord_dirs.len(), 2);
        let rows: Vec<_> = ord_dirs.iter().map(|d| one(d)).collect();
        let m = merge(&rows);
        assert_eq!(m["conflicts"], 2);
        assert_eq!(m["grade_b"], 1);
        assert_eq!(m["grade_c"], 1);
        assert_eq!(m["audit_declarations"], 22);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_count_sums_distinct_shards_without_double_counting_replays() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_audit_shards_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("lake.log"),
            "info: KLawC/Shards/S000.lean:405:0: axiom audit ok: 351242 declarations\n\
             info: KLawC/Shards/S001.lean:11:0: axiom audit ok: 7045 declarations\n\
             info: KLawC/Shards/S000.lean:405:0: axiom audit ok: 351242 declarations\n",
        )
        .unwrap();
        assert_eq!(audit_count(&dir), Some(358287));
        fs::write(dir.join("lake.log"), "info: axiom audit ok: 10 declarations\n").unwrap();
        assert_eq!(audit_count(&dir), Some(10));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fail_command_handles_short_and_full_commit_without_panic() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_short_commit_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let rc_short = run(&[
            "fail".into(),
            "--commit".into(),
            "abc1234".into(),
            "--snap-date".into(),
            "20261214".into(),
            "--to".into(),
            dir.display().to_string(),
        ]);
        assert_eq!(rc_short, 2);

        let full = "0123456789abcdef0123456789abcdef01234567";
        let rc_ok = run(&[
            "fail".into(),
            "--commit".into(),
            full.into(),
            "--snap-date".into(),
            "20261214".into(),
            "--to".into(),
            dir.display().to_string(),
        ]);
        assert_eq!(rc_ok, 0);
        let found: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(found.len(), 1);
        assert!(found[0].ends_with("-failure-0123456789ab.json"), "{found:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_preserves_grade_a_and_m_for_no_sem_and_reads_lean_audit_log() {
        let dir = std::env::temp_dir().join(format!("klaw_ir_nosem_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("lean")).unwrap();
        fs::write(
            dir.join("summary.json"),
            r#"{"laws":12,"refs":20,"refs_ok":18,"faults":{"A/danglingArticle":3,"M/danglingAnnex":2}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("lean/audit.log"),
            "info: KLawC/Refs/R000.lean:10:0: axiom audit ok: 42 declarations\n",
        )
        .unwrap();

        let m = one(&dir);
        assert_eq!(m["grade_a"], 3);
        assert_eq!(m["grade_m"], 2);
        assert!(m["grade_b"].is_null());
        assert!(m["grade_c"].is_null());
        assert_eq!(m["audit_declarations"], 42);
        assert_eq!(m["audit_runs"], 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
