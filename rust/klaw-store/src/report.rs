//! `klaw-store export-report` (`#950` 구현 단위 1).
//!
//! 스토어(단일 진실)에서 보고서 번들을 직접 뽑는다. 기본 빌드 출력
//! 디렉터리는 입력이 아니다.
//!
//! - `report.json`: 스토어 세대·스냅샷·지문과 건수 요약.
//! - `findings.jsonl`: conflicts 세대 파일의 정규화 행(종류·등급·양쪽 위치).
//! - `metrics.json`: 종류별 건수(conflicts 종류/등급, 규범 rec_kind/양상,
//!   coverage 절/버킷 합계).
//!
//! export 전에 스토어 전체 검증(`verify_store`)을 통과해야 하고, 파일에서
//! 다시 센 건수가 매니페스트 건수와 어긋나면 아무것도 쓰지 않고 실패한다.
//! 수치 정의는 스토어 스키마 기준이며 기본 산출물과 바이트 동치를 요구하지
//! 않는다.

use crate::coverage;
use crate::manifest::{load_current_manifest_raw, validate_rel_filename, verify_store};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

pub const REPORT_SCHEMA_VERSION: u64 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportReportSummary {
    pub store_version: u64,
    pub snap_date: String,
    pub findings_count: usize,
    pub norms_count: usize,
    pub coverage_present: bool,
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn read_store_file(store_dir: &Path, name: &str) -> Result<Vec<u8>, String> {
    validate_rel_filename(name)?;
    fs::read(store_dir.join(name)).map_err(|e| format!("{name} 읽기 실패: {e}"))
}

fn jsonl_values(bytes: &[u8], label: &str) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for (i, line) in bytes.split(|b| *b == b'\n').enumerate() {
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        out.push(
            serde_json::from_slice(line)
                .map_err(|e| format!("{label} {}행 파싱 실패: {e}", i + 1))?,
        );
    }
    Ok(out)
}

fn check_count(label: &str, counted: usize, manifest: usize) -> Result<(), String> {
    if counted != manifest {
        return Err(format!(
            "{label} 건수 불일치: 파일 {counted} != 매니페스트 {manifest}"
        ));
    }
    Ok(())
}

fn tally<'a>(values: impl Iterator<Item = &'a Value>, key: &str) -> BTreeMap<String, u64> {
    let mut out: BTreeMap<String, u64> = BTreeMap::new();
    for v in values {
        let k = v
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("(none)");
        *out.entry(k.to_string()).or_default() += 1;
    }
    out
}

fn write_atomic(out_dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let tmp = out_dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let dst = out_dir.join(name);
    {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        if let Err(e) = f.write_all(bytes).and_then(|_| f.sync_all()) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("{}: {e}", tmp.display()));
        }
    }
    fs::rename(&tmp, &dst).map_err(|e| format!("{} 교체 실패: {e}", dst.display()))
}

/// 검증된 스토어에서 보고서 번들을 `out_dir`에 쓴다.
pub fn export_report(store_dir: &Path, out_dir: &Path) -> Result<ExportReportSummary, String> {
    // 1. 스토어 전체 검증(SHA-256·구조 불변식) 통과 후에만 export한다.
    let (m, _graph) = verify_store(store_dir)?;
    let (_m2, manifest_file, manifest_bytes) = load_current_manifest_raw(store_dir)?;

    // 2. 세대 파일에서 건수를 다시 세어 매니페스트와 대조한다.
    let laws = jsonl_values(
        &read_store_file(store_dir, &m.laws_manifest_file)?,
        "laws_manifest",
    )?;
    check_count("laws", laws.len(), m.laws_count)?;

    let conflicts = match &m.conflicts_file {
        Some(f) => jsonl_values(&read_store_file(store_dir, f)?, "conflicts")?,
        None => Vec::new(),
    };
    check_count("conflicts", conflicts.len(), m.conflicts_count)?;

    let norms = match &m.norms_file {
        Some(f) => jsonl_values(&read_store_file(store_dir, f)?, "norms")?,
        None => Vec::new(),
    };
    check_count("norms", norms.len(), m.norms_count)?;

    let cases = match &m.cases_file {
        Some(f) => jsonl_values(&read_store_file(store_dir, f)?, "cases")?,
        None => Vec::new(),
    };
    check_count("cases", cases.len(), m.cases_count)?;

    let (coverage_present, coverage_summary) = match &m.coverage_file {
        Some(f) => {
            let bytes = read_store_file(store_dir, f)?;
            let (n, summary) = coverage::summarize_bytes(&bytes)?;
            check_count("coverage", n, m.coverage_count)?;
            if !m.coverage_summary.is_empty() && summary != m.coverage_summary {
                return Err("coverage 합계가 매니페스트 coverage_summary와 불일치".into());
            }
            (true, summary)
        }
        None => (false, Default::default()),
    };

    // 3. findings.jsonl: conflicts 정규화 행. finding_id는 행 내용 해시다.
    let mut findings = Vec::new();
    for c in &conflicts {
        let get = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or("");
        let mut row = Map::new();
        row.insert("kind".into(), json!(get("conflict_kind")));
        row.insert("grade".into(), json!(get("grade")));
        row.insert("law_a".into(), json!(get("law_a")));
        row.insert("art_a".into(), json!(get("art_a")));
        row.insert("law_b".into(), json!(get("law_b")));
        row.insert("art_b".into(), json!(get("art_b")));
        row.insert("summary".into(), json!(get("summary")));
        row.insert("lean_theorem".into(), json!(get("lean_theorem")));
        row.insert("source".into(), json!("conflicts"));
        let canonical =
            serde_json::to_vec(&Value::Object(row.clone())).map_err(|e| e.to_string())?;
        row.insert("finding_id".into(), json!(&sha256_hex(&canonical)[..16]));
        serde_json::to_writer(&mut findings, &Value::Object(row)).map_err(|e| e.to_string())?;
        findings.push(b'\n');
    }

    let counts = json!({
        "laws": m.laws_count,
        "arts": m.arts_count,
        "edges": m.edges_count,
        "ext_sentinels": m.ext_sentinels_count,
        "units_total": m.total_units_count,
        "units_unique": m.unique_units_count,
        "norms": m.norms_count,
        "conflicts": m.conflicts_count,
        "cases": m.cases_count,
        "coverage_records": m.coverage_count,
    });

    let metrics = json!({
        "schema_version": REPORT_SCHEMA_VERSION,
        "store_version": m.version,
        "snap_date": m.snap_date,
        "counts": counts,
        "conflicts_by_kind": tally(conflicts.iter(), "conflict_kind"),
        "conflicts_by_grade": tally(conflicts.iter(), "grade"),
        "norms_by_rec_kind": tally(norms.iter(), "rec_kind"),
        "norms_by_modality": tally(norms.iter(), "modality"),
        "coverage": coverage_summary,
    });
    let mut metrics_bytes = serde_json::to_vec_pretty(&metrics).map_err(|e| e.to_string())?;
    metrics_bytes.push(b'\n');

    let report = json!({
        "schema_version": REPORT_SCHEMA_VERSION,
        "store": {
            "version": m.version,
            "schema_version": m.schema_version,
            "snap_date": m.snap_date,
            "manifest_file": manifest_file,
            "manifest_sha256": sha256_hex(&manifest_bytes),
            "ingest_fingerprint": m.ingest_fingerprint,
        },
        "counts": counts,
        "coverage_present": coverage_present,
        "files": {
            "findings.jsonl": {
                "count": conflicts.len(),
                "sha256": sha256_hex(&findings),
            },
            "metrics.json": {
                "sha256": sha256_hex(&metrics_bytes),
            },
        },
    });
    let mut report_bytes = serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?;
    report_bytes.push(b'\n');

    // 4. 대조를 모두 통과한 뒤에만 쓴다.
    fs::create_dir_all(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    write_atomic(out_dir, "findings.jsonl", &findings)?;
    write_atomic(out_dir, "metrics.json", &metrics_bytes)?;
    write_atomic(out_dir, "report.json", &report_bytes)?;

    Ok(ExportReportSummary {
        store_version: m.version,
        snap_date: m.snap_date.clone(),
        findings_count: conflicts.len(),
        norms_count: norms.len(),
        coverage_present,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coverage::{encode_records, CoverageRecord};
    use crate::graph::{ArtNode, EdgeInput, EdgeKind, KlawGraph, LawNode};
    use crate::manifest::{commit_generation_full, ExtraStoreFiles, LawManifestRow};

    fn fixture_store(dir: &Path, conflicts_count_override: Option<usize>) {
        let laws = vec![LawNode {
            law_id: "law:001".into(),
            name: "시험법".into(),
            kind: "law".into(),
            mst: "100".into(),
            effective: "20260101".into(),
        }];
        let arts = vec![ArtNode {
            law_idx: 0,
            jo: 1,
            jo_br: 0,
            ord: 0,
        }];
        let edges = vec![EdgeInput {
            src_law: "law:001".into(),
            dst_law: "외부법".into(),
            kind: EdgeKind::Cite,
            src_art_jo: 1,
            dst_art_jo: 0,
            is_external: true,
        }];
        let g = KlawGraph::build("2026-12-18", laws, arts, edges);
        let rows = vec![LawManifestRow {
            kind: "law".into(),
            bare_id: "001".into(),
            law_id: "law:001".into(),
            mst: "100".into(),
            effective: "20260101".into(),
            promulgated: "20250101".into(),
            sha256: "aa".into(),
            ordin_shard: None,
            superseded: false,
        }];
        let norms = concat!(
            "{\"norm_key\":\"k1\",\"law_id\":\"law:001\",\"law_name\":\"시험법\",\"jo\":1,\"jo_br\":0,\"para\":1,\"item\":0,\"rec_kind\":\"norm\",\"modality\":\"OBL\",\"subj\":\"관리자\",\"act\":\"기록\",\"text\":\"기록하여야 한다.\"}\n",
            "{\"norm_key\":\"k2\",\"law_id\":\"law:001\",\"law_name\":\"시험법\",\"jo\":1,\"jo_br\":0,\"para\":1,\"item\":0,\"rec_kind\":\"typing\",\"modality\":\"PER\",\"subj\":\"관리자\",\"act\":\"열람\",\"text\":\"열람할 수 있다.\"}\n",
        );
        let conflicts = "{\"conflict_kind\":\"conflict\",\"grade\":\"C\",\"law_a\":\"law:001\",\"art_a\":\"제1조\",\"law_b\":\"law:002\",\"art_b\":\"제2조\",\"summary\":\"기록\",\"lean_theorem\":\"\"}\n";
        let cov = encode_records(vec![CoverageRecord {
            section: "parse".into(),
            bucket: "parsed".into(),
            law_id: String::new(),
            art: String::new(),
            value: json!({"count": 7}),
        }])
        .unwrap()
        .unwrap();
        commit_generation_full(
            dir,
            1,
            &g,
            &rows,
            None,
            ExtraStoreFiles {
                norms_bytes: Some((2, norms.as_bytes())),
                conflicts_bytes: Some((
                    conflicts_count_override.unwrap_or(1),
                    conflicts.as_bytes(),
                )),
                coverage: Some(cov),
                ingest_fingerprint: Some("fp-test".into()),
                ..Default::default()
            },
        )
        .unwrap();
    }

    #[test]
    fn export_report_writes_bundle_with_manifest_counts() {
        let root = std::env::temp_dir().join(format!("klaw_report_ok_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let store = root.join("store");
        let out = root.join("out");
        fixture_store(&store, None);

        let s = export_report(&store, &out).unwrap();
        assert_eq!(s.findings_count, 1);
        assert_eq!(s.norms_count, 2);
        assert!(s.coverage_present);

        let report: Value =
            serde_json::from_slice(&fs::read(out.join("report.json")).unwrap()).unwrap();
        assert_eq!(report["counts"]["laws"], 1);
        assert_eq!(report["counts"]["conflicts"], 1);
        assert_eq!(report["store"]["snap_date"], "2026-12-18");
        assert_eq!(report["store"]["schema_version"], 2);
        assert_eq!(report["files"]["findings.jsonl"]["count"], 1);

        let metrics: Value =
            serde_json::from_slice(&fs::read(out.join("metrics.json")).unwrap()).unwrap();
        assert_eq!(metrics["conflicts_by_grade"]["C"], 1);
        assert_eq!(metrics["norms_by_rec_kind"]["typing"], 1);
        assert_eq!(metrics["coverage"]["parse"]["parsed"], 7);

        let findings = fs::read_to_string(out.join("findings.jsonl")).unwrap();
        let row: Value = serde_json::from_str(findings.trim()).unwrap();
        assert_eq!(row["kind"], "conflict");
        assert_eq!(row["law_a"], "law:001");
        assert_eq!(row["finding_id"].as_str().unwrap().len(), 16);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn export_report_rejects_count_mismatch_without_writing() {
        let root = std::env::temp_dir().join(format!("klaw_report_bad_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let store = root.join("store");
        let out = root.join("out");
        fixture_store(&store, Some(2)); // 매니페스트 건수만 부풀린 세대

        let err = export_report(&store, &out).unwrap_err();
        assert!(err.contains("conflicts 건수 불일치"), "{err}");
        assert!(!out.join("report.json").exists());
        let _ = fs::remove_dir_all(&root);
    }
}
