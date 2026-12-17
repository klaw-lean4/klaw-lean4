//! PostgreSQL 백업 복원 무결성 검증기 (`db/backup_verify.py` Rust 포팅, #147, #366).

use anyhow::{bail, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

use crate::pg_client::{sql_quote_str, PgClient};

const TABLES: &[&str] = &["raw_doc", "law", "law_version", "article", "es_outbox"];
const CORE_TABLES: &[&str] = &["raw_doc", "law", "law_version"];

pub fn table_counts(pg: &PgClient) -> Result<BTreeMap<String, i64>> {
    let mut out = BTreeMap::new();
    for t in TABLES {
        let v = pg
            .query_scalar(&format!("SELECT count(*) FROM public.{t}"))?
            .and_then(|x| x.as_i64())
            .unwrap_or(0);
        out.insert((*t).to_string(), v);
    }
    Ok(out)
}

pub fn verify_raw_doc_hashes(pg: &PgClient, sample_size: usize) -> Result<Value> {
    if sample_size == 0 {
        bail!("hash_sample must be >= 1");
    }
    let rows = pg.query_json(&format!(
        "SELECT hash, encode(sha256(xml), 'hex') AS computed \
         FROM (SELECT hash, xml FROM public.raw_doc ORDER BY hash, kind LIMIT {sample_size}) s"
    ))?;
    let mut bad = Vec::new();
    for r in &rows {
        let h = r.get("hash").and_then(Value::as_str).unwrap_or("");
        let c = r.get("computed").and_then(Value::as_str).unwrap_or("");
        if h != c {
            bad.push(h.to_string());
        }
    }
    Ok(json!({
        "checked": rows.len(),
        "mismatches": bad.len(),
        "bad_hashes": &bad[..bad.len().min(10)],
    }))
}

fn pit_digest_key(law_id: &str, eff: &str, mst: &str) -> String {
    format!("{law_id}@{eff}#{mst}")
}

pub fn point_in_time_digest(pg: &PgClient, sample_laws: usize) -> Result<BTreeMap<String, String>> {
    if sample_laws == 0 {
        bail!("pit_sample must be >= 1");
    }
    let targets = pg.query_json(&format!(
        "SELECT mst::text AS mst, law_id, to_char(effective, 'YYYY-MM-DD') AS eff \
         FROM public.law_version \
         WHERE effective IS NOT NULL \
         ORDER BY md5(mst::text), law_id, effective, mst \
         LIMIT {sample_laws}"
    ))?;
    let mut digests = BTreeMap::new();
    for t in targets {
        let mst = t.get("mst").and_then(Value::as_str).unwrap_or("");
        let law_id = t.get("law_id").and_then(Value::as_str).unwrap_or("");
        let eff = t.get("eff").and_then(Value::as_str).unwrap_or("");
        let rows = pg.query_json(&format!(
            "SELECT mst, part, jo, jo_br, ord, md5(text) AS text_md5 FROM public.article \
             WHERE law_id = {} AND valid @> date {} ORDER BY mst, part, jo, jo_br, ord",
            sql_quote_str(law_id),
            sql_quote_str(eff)
        ))?;
        let payload = serde_json::to_string(&rows)?;
        digests.insert(
            pit_digest_key(law_id, eff, mst),
            hex::encode(Sha256::digest(payload.as_bytes())),
        );
    }
    Ok(digests)
}

fn evaluate_pit_digests(
    live_pit: &BTreeMap<String, String>,
    restored_pit: &BTreeMap<String, String>,
    allow_empty: bool,
) -> bool {
    live_pit == restored_pit && (allow_empty || (!live_pit.is_empty() && !restored_pit.is_empty()))
}

fn evaluate_non_empty(counts: &BTreeMap<String, i64>, allow_empty: bool) -> (bool, Vec<String>) {
    if allow_empty {
        return (true, Vec::new());
    }
    let empty: Vec<String> = CORE_TABLES
        .iter()
        .filter(|&&t| counts.get(t).copied().unwrap_or(0) <= 0)
        .map(|&t| t.to_string())
        .collect();
    (empty.is_empty(), empty)
}

#[allow(dead_code)]
pub fn compare_instances(
    live_pg: &PgClient,
    restored_pg: &PgClient,
    hash_sample: usize,
    pit_sample: usize,
) -> Result<Value> {
    compare_instances_with_options(live_pg, restored_pg, hash_sample, pit_sample, false)
}

pub fn compare_instances_with_options(
    live_pg: &PgClient,
    restored_pg: &PgClient,
    hash_sample: usize,
    pit_sample: usize,
    allow_empty: bool,
) -> Result<Value> {
    if hash_sample == 0 {
        bail!("hash_sample must be >= 1");
    }
    if pit_sample == 0 {
        bail!("pit_sample must be >= 1");
    }
    let live_counts = table_counts(live_pg)?;
    let restored_counts = table_counts(restored_pg)?;
    let counts_match = live_counts == restored_counts;
    let (live_non_empty, live_empty_tables) = evaluate_non_empty(&live_counts, allow_empty);
    let (restored_non_empty, restored_empty_tables) =
        evaluate_non_empty(&restored_counts, allow_empty);
    let non_empty_ok = live_non_empty && restored_non_empty;
    let counts_ok = counts_match && non_empty_ok;
    let hash_res = verify_raw_doc_hashes(restored_pg, hash_sample)?;
    let hashes_ok = hash_res.get("mismatches").and_then(Value::as_u64) == Some(0);
    let live_pit = point_in_time_digest(live_pg, pit_sample)?;
    let restored_pit = point_in_time_digest(restored_pg, pit_sample)?;
    let pit_ok = evaluate_pit_digests(&live_pit, &restored_pit, allow_empty);
    let ok = counts_ok && non_empty_ok && hashes_ok && pit_ok;
    Ok(json!({
        "ok": ok,
        "counts_ok": counts_ok,
        "counts_match": counts_match,
        "non_empty_ok": non_empty_ok,
        "empty_core_tables": {
            "live": live_empty_tables,
            "restored": restored_empty_tables,
        },
        "live_counts": live_counts,
        "restored_counts": restored_counts,
        "hashes_ok": hashes_ok,
        "hash_check": hash_res,
        "pit_ok": pit_ok,
        "pit_checked": live_pit.len(),
    }))
}

fn parse_positive_usize(flag: &str, raw: &str) -> std::result::Result<usize, String> {
    match raw.parse::<usize>() {
        Ok(v) if v >= 1 => Ok(v),
        _ => Err(format!("backup-verify: {flag} 는 1 이상의 정수여야 합니다: {raw}")),
    }
}

pub fn run(args: &[String]) -> i32 {
    let mut live_dsn = String::new();
    let mut live_psql = String::new();
    let mut restored_dsn = String::new();
    let mut restored_psql = String::new();
    let mut hash_sample = 1000usize;
    let mut pit_sample = 10usize;
    let mut allow_empty = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--live-dsn" if i + 1 < args.len() => { live_dsn = args[i + 1].clone(); i += 2; }
            "--live-psql" if i + 1 < args.len() => { live_psql = args[i + 1].clone(); i += 2; }
            "--restored-dsn" if i + 1 < args.len() => { restored_dsn = args[i + 1].clone(); i += 2; }
            "--restored-psql" if i + 1 < args.len() => { restored_psql = args[i + 1].clone(); i += 2; }
            "--hash-sample" if i + 1 < args.len() => {
                match super::parse_positive_usize("--hash-sample", &args[i + 1]) {
                    Ok(v) => hash_sample = v,
                    Err(e) => { eprintln!("backup-verify: {e}"); return 2; }
                }
                i += 2;
            }
            "--pit-sample" if i + 1 < args.len() => {
                match super::parse_positive_usize("--pit-sample", &args[i + 1]) {
                    Ok(v) => pit_sample = v,
                    Err(e) => { eprintln!("backup-verify: {e}"); return 2; }
                }
                i += 2;
            }
            "--allow-empty" => { allow_empty = true; i += 1; }
            "-h" | "--help" => {
                eprintln!("usage: klaw-db backup-verify [--live-dsn ...] [--live-psql ...] [--restored-dsn ...] [--restored-psql ...] [--hash-sample 1000] [--pit-sample 10] [--allow-empty]");
                return 0;
            }
            other => { eprintln!("backup-verify: 알 수 없는 인자: {other}"); return 2; }
        }
    }
    let live_pg = PgClient::new(&live_dsn, &live_psql);
    let restored_pg = PgClient::new(&restored_dsn, &restored_psql);
    match compare_instances_with_options(&live_pg, &restored_pg, hash_sample, pit_sample, allow_empty) {
        Ok(report) => {
            println!("{report}");
            if report.get("ok").and_then(Value::as_bool) == Some(true) { 0 } else { 1 }
        }
        Err(e) => { eprintln!("{e}"); 1 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_or_zero_sample_sizes_are_rejected() {
        for flag in ["--hash-sample", "--pit-sample"] {
            for bad in ["abc", "0", "-5", "2.5"] {
                let rc = run(&[flag.into(), bad.into()]);
                assert_eq!(rc, 2, "backup-verify {flag} {bad} 손상값은 거부해야 함");
            }
        }
    }

    #[test]
    fn evaluate_non_empty_rejects_zero_core_tables_unless_allowed() {
        let empty: BTreeMap<String, i64> = TABLES.iter().map(|&t| (t.to_string(), 0)).collect();
        let (ok, missing) = evaluate_non_empty(&empty, false);
        assert!(!ok);
        assert_eq!(missing, vec!["raw_doc", "law", "law_version"]);

        let (ok_allowed, missing_allowed) = evaluate_non_empty(&empty, true);
        assert!(ok_allowed);
        assert!(missing_allowed.is_empty());

        let populated: BTreeMap<String, i64> = [
            ("raw_doc".into(), 10),
            ("law".into(), 5),
            ("law_version".into(), 5),
            ("article".into(), 50),
            ("es_outbox".into(), 0),
        ]
        .into_iter()
        .collect();
        let (ok_pop, missing_pop) = evaluate_non_empty(&populated, false);
        assert!(ok_pop);
        assert!(missing_pop.is_empty());
    }

    #[test]
    fn pit_digest_key_distishes_or_zero_pit_samples_rejected_unless_allow_empty_708() {
        let k1 = pit_digest_key("001234", "2025-01-01", "100001");
        let k2 = pit_digest_key("001234", "2025-01-01", "100002");
        assert_ne!(k1, k2);

        let empty_pit = BTreeMap::new();
        assert!(
            !evaluate_pit_digests(&empty_pit, &empty_pit, false),
            "--allow-empty가 아니면 PIT 표본 0건은 실패로 처리되어야 함 (#708)"
        );
        assert!(evaluate_pit_digests(&empty_pit, &empty_pit, true));

        let non_empty_pit = BTreeMap::from([(k1, "abc".to_string())]);
        assert!(evaluate_pit_digests(&non_empty_pit, &non_empty_pit, false));
    }
}
