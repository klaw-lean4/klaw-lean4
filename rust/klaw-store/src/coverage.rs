//! coverage 재료의 스토어 직접 기록 스키마 (`#950` 구현 단위 2).
//!
//! 보고서가 기본 빌드 출력 디렉터리를 다시 읽지 않도록, parse 성공/실패
//! 버킷·typing·resolved·farkas·penalty·expiry 재료를 세대 파일
//! `coverage.v{N}.jsonl` 한 벌로 스토어에 남긴다. 매니페스트에는 파일
//! 해시·레코드 수와 절/버킷별 합계(`coverage_summary`)가 함께 들어간다.
//!
//! 레코드 계약(한 줄 = 한 레코드):
//! - `section`: `parse` | `typing` | `resolved` | `farkas` | `penalty` | `expiry`
//! - `bucket`: 절 안의 분류. parse는 `parsed`/`failed`/`ambiguous`/`fail:<사유>`,
//!   나머지는 원본 행의 `kind`/`status`/`result`/`reason` 값(없으면 `row`).
//! - `law_id`/`art`: 원본 행에서 꺼낸 위치(집계 레코드는 빈 문자열).
//! - `value`: 집계 레코드는 `{"count": n}`, 상세 레코드는 원본 행 그대로.
//!
//! parse·typing은 집계만 남긴다. typing 상세 행은 이미 규범 파일에
//! `rec_kind="typing"`으로 들어가 있어 중복 기록하지 않는다. resolved·
//! farkas·penalty·expiry는 상세 행을 그대로 남긴다.
//!
//! 남은 범위: parse 단계가 스토어에 직접 쓰는 경로는 아직 없다. 지금은
//! 적재(ingest/merge) 시점의 기록 경로까지이며, 입력 파일이 없는 절은
//! 조용히 비운다(없는 재료를 지어내지 않는다).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// 절 이름 → 버킷 이름 → 합계(집계 레코드는 `count` 합, 상세는 행 수).
pub type CoverageSummary = BTreeMap<String, BTreeMap<String, u64>>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoverageRecord {
    pub section: String,
    pub bucket: String,
    #[serde(default)]
    pub law_id: String,
    #[serde(default)]
    pub art: String,
    pub value: Value,
}

impl CoverageRecord {
    fn aggregate(section: &str, bucket: String, count: u64) -> Self {
        Self {
            section: section.into(),
            bucket,
            law_id: String::new(),
            art: String::new(),
            value: json!({ "count": count }),
        }
    }

    /// 집계 레코드면 그 건수, 상세 레코드면 `None`.
    fn aggregate_count(&self) -> Option<u64> {
        if self.law_id.is_empty() && self.art.is_empty() {
            self.value.get("count").and_then(Value::as_u64)
        } else {
            None
        }
    }
}

/// 인코딩된 coverage 세대 파일 재료: 바이트·레코드 수·절/버킷 합계.
#[derive(Debug, Clone, PartialEq)]
pub struct CoverageArtifact {
    pub bytes: Vec<u8>,
    pub count: usize,
    pub summary: CoverageSummary,
}

fn summarize(records: &[CoverageRecord]) -> CoverageSummary {
    let mut out: CoverageSummary = BTreeMap::new();
    for r in records {
        let n = r.aggregate_count().unwrap_or(1);
        *out.entry(r.section.clone())
            .or_default()
            .entry(r.bucket.clone())
            .or_default() += n;
    }
    out
}

/// 집계 레코드를 (절, 버킷)별로 합치고 상세 레코드는 완전 중복만 제거한다.
/// 샤드마다 같은 집계값이 반복돼도 합계가 줄지 않게 하기 위함이다.
pub fn normalize_records(records: Vec<CoverageRecord>) -> Vec<CoverageRecord> {
    let mut agg: BTreeMap<(String, String), u64> = BTreeMap::new();
    let mut details: Vec<CoverageRecord> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for r in records {
        if let Some(n) = r.aggregate_count() {
            *agg.entry((r.section, r.bucket)).or_default() += n;
        } else {
            let key = serde_json::to_string(&r).unwrap_or_default();
            if seen.insert(key) {
                details.push(r);
            }
        }
    }
    let mut out: Vec<CoverageRecord> = agg
        .into_iter()
        .map(|((section, bucket), n)| CoverageRecord::aggregate(&section, bucket, n))
        .collect();
    out.extend(details);
    out
}

pub fn encode_records(records: Vec<CoverageRecord>) -> Result<Option<CoverageArtifact>, String> {
    let records = normalize_records(records);
    if records.is_empty() {
        return Ok(None);
    }
    let summary = summarize(&records);
    let mut bytes = Vec::new();
    for r in &records {
        serde_json::to_writer(&mut bytes, r).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
    }
    Ok(Some(CoverageArtifact {
        bytes,
        count: records.len(),
        summary,
    }))
}

pub fn decode_records(bytes: &[u8]) -> Result<Vec<CoverageRecord>, String> {
    let mut out = Vec::new();
    for (i, line) in bytes.split(|b| *b == b'\n').enumerate() {
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        let r: CoverageRecord = serde_json::from_slice(line)
            .map_err(|e| format!("coverage {}행 파싱 실패: {e}", i + 1))?;
        out.push(r);
    }
    Ok(out)
}

/// 저장된 coverage 파일 바이트에서 합계를 다시 계산한다(보고서 대조용).
pub fn summarize_bytes(bytes: &[u8]) -> Result<(usize, CoverageSummary), String> {
    let records = decode_records(bytes)?;
    Ok((records.len(), summarize(&records)))
}

fn str_field(v: &Value, keys: &[&str]) -> String {
    for k in keys {
        match v.get(k) {
            Some(Value::String(s)) if !s.is_empty() => return s.clone(),
            Some(Value::Number(n)) => return n.to_string(),
            _ => {}
        }
    }
    // 중첩 형태(a.law 등)도 위치로 인정한다.
    for side in ["a", "b"] {
        if let Some(inner) = v.get(side) {
            let s = str_field(inner, keys);
            if !s.is_empty() {
                return s;
            }
        }
    }
    String::new()
}

fn detail_record(section: &str, v: Value) -> CoverageRecord {
    let bucket = {
        let b = str_field(&v, &["kind", "status", "result", "reason"]);
        if b.is_empty() {
            "row".to_string()
        } else {
            b
        }
    };
    CoverageRecord {
        section: section.into(),
        bucket,
        law_id: str_field(&v, &["law_id", "law"]),
        art: str_field(&v, &["art"]),
        value: v,
    }
}

fn read_jsonl_values(path: &Path, mut f: impl FnMut(Value)) -> Result<(), String> {
    let file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|e| format!("{}: {e}", path.display()))?;
        if line.trim().is_empty() {
            continue;
        }
        let v: Value =
            serde_json::from_str(&line).map_err(|e| format!("{}: {e}", path.display()))?;
        f(v);
    }
    Ok(())
}

fn collect_parse_buckets(root: &Path, out: &mut Vec<CoverageRecord>) -> Result<(), String> {
    let p = root.join("coverage.json");
    if !p.is_file() {
        return Ok(());
    }
    let bytes = fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", p.display()))?;
    let Some(obj) = v.as_object() else {
        return Err(format!("{}: 객체가 아닙니다", p.display()));
    };
    let get_u64 = |k: &str| obj.get(k).and_then(Value::as_u64);
    if let Some(parsed) = get_u64("parsed") {
        out.push(CoverageRecord::aggregate("parse", "parsed".into(), parsed));
        if let Some(units) = get_u64("units").or_else(|| get_u64("total")) {
            out.push(CoverageRecord::aggregate(
                "parse",
                "failed".into(),
                units.saturating_sub(parsed),
            ));
        }
    }
    if let Some(amb) = get_u64("ambiguous") {
        out.push(CoverageRecord::aggregate("parse", "ambiguous".into(), amb));
    }
    if let Some(reasons) = obj.get("fail_reason").and_then(Value::as_object) {
        for (reason, n) in reasons {
            if let Some(n) = n.as_u64() {
                out.push(CoverageRecord::aggregate(
                    "parse",
                    format!("fail:{reason}"),
                    n,
                ));
            }
        }
    }
    Ok(())
}

/// 빌드 출력 루트들에서 coverage 재료를 모아 세대 파일 재료로 인코딩한다.
/// 없는 입력 파일의 절은 비우며, 재료가 하나도 없으면 `None`이다.
pub fn collect_from_build_roots(roots: &[PathBuf]) -> Result<Option<CoverageArtifact>, String> {
    let mut records: Vec<CoverageRecord> = Vec::new();
    for root in roots {
        collect_parse_buckets(root, &mut records)?;
        // typing: 상세는 규범 파일(rec_kind=typing)에 있으므로 버킷 집계만.
        let typing = root.join("typing.jsonl");
        if typing.is_file() {
            let mut by_bucket: BTreeMap<String, u64> = BTreeMap::new();
            read_jsonl_values(&typing, |v| {
                let b = str_field(&v, &["mod", "kind"]);
                *by_bucket
                    .entry(if b.is_empty() { "row".into() } else { b })
                    .or_default() += 1;
            })?;
            for (bucket, n) in by_bucket {
                records.push(CoverageRecord::aggregate("typing", bucket, n));
            }
        }
        for (section, fname) in [
            ("resolved", "resolved.jsonl"),
            ("farkas", "farkas_conflicts.jsonl"),
            ("penalty", "penalty_targets.jsonl"),
            ("expiry", "expiry.jsonl"),
        ] {
            let p = root.join(fname);
            if p.is_file() {
                read_jsonl_values(&p, |v| records.push(detail_record(section, v)))?;
            }
        }
        let stats = root.join("penalty_stats.json");
        if stats.is_file() {
            let bytes = fs::read(&stats).map_err(|e| format!("{}: {e}", stats.display()))?;
            let v: Value =
                serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", stats.display()))?;
            if let Some(obj) = v.as_object() {
                for (k, val) in obj {
                    if let Some(n) = val.as_u64() {
                        records.push(CoverageRecord::aggregate("penalty", format!("stat:{k}"), n));
                    }
                }
            }
        }
    }
    encode_records(records)
}

/// 하위 스토어들의 coverage 파일을 하나로 합친다(집계 합산·상세 중복 제거).
pub fn merge_store_files(paths: &[PathBuf]) -> Result<Option<CoverageArtifact>, String> {
    let mut records = Vec::new();
    for p in paths {
        let bytes = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        records.extend(decode_records(&bytes)?);
    }
    encode_records(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_aggregates_parse_and_keeps_details() {
        let root = std::env::temp_dir().join(format!("klaw_cov_collect_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("coverage.json"),
            r#"{"units":10,"parsed":7,"ambiguous":1,"fail_reason":{"lex":2,"cfg":1}}"#,
        )
        .unwrap();
        fs::write(
            root.join("typing.jsonl"),
            "{\"law\":\"l1\",\"mod\":\"OBL\"}\n{\"law\":\"l1\",\"mod\":\"OBL\"}\n{\"law\":\"l2\",\"mod\":\"PER\"}\n",
        )
        .unwrap();
        fs::write(
            root.join("resolved.jsonl"),
            "{\"law\":\"l1\",\"art\":\"제1조\",\"kind\":\"cite\"}\n",
        )
        .unwrap();
        fs::write(
            root.join("expiry.jsonl"),
            "{\"law\":\"l2\",\"kind\":\"sunset\"}\n",
        )
        .unwrap();

        let art = collect_from_build_roots(&[root.clone()]).unwrap().unwrap();
        assert_eq!(art.summary["parse"]["parsed"], 7);
        assert_eq!(art.summary["parse"]["failed"], 3);
        assert_eq!(art.summary["parse"]["fail:lex"], 2);
        assert_eq!(art.summary["typing"]["OBL"], 2);
        assert_eq!(art.summary["resolved"]["cite"], 1);
        assert_eq!(art.summary["expiry"]["sunset"], 1);
        let (n, summary) = summarize_bytes(&art.bytes).unwrap();
        assert_eq!(n, art.count);
        assert_eq!(summary, art.summary);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn merge_sums_aggregates_and_dedups_details() {
        let a = encode_records(vec![
            CoverageRecord::aggregate("parse", "parsed".into(), 100),
            detail_record("farkas", json!({"law":"l1","kind":"qty"})),
        ])
        .unwrap()
        .unwrap();
        let b = encode_records(vec![
            CoverageRecord::aggregate("parse", "parsed".into(), 100),
            detail_record("farkas", json!({"law":"l1","kind":"qty"})),
        ])
        .unwrap()
        .unwrap();
        let root = std::env::temp_dir().join(format!("klaw_cov_merge_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.jsonl"), &a.bytes).unwrap();
        fs::write(root.join("b.jsonl"), &b.bytes).unwrap();
        let merged = merge_store_files(&[root.join("a.jsonl"), root.join("b.jsonl")])
            .unwrap()
            .unwrap();
        // 같은 집계값이 샤드마다 반복돼도 합산되고, 상세 중복은 한 번만 남는다.
        assert_eq!(merged.summary["parse"]["parsed"], 200);
        assert_eq!(merged.summary["farkas"]["qty"], 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_roots_yield_none() {
        let root = std::env::temp_dir().join(format!("klaw_cov_empty_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        assert!(collect_from_build_roots(&[root.clone()]).unwrap().is_none());
        let _ = fs::remove_dir_all(&root);
    }
}
