//! PostgreSQL 백업 복원 무결성 검증기 (`db/backup_verify.py` Rust 포팅, #147, #366).

use anyhow::Result;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

use crate::pg_client::{sql_quote_str, PgClient};

const TABLES: &[&str] = &["raw_doc", "law", "law_version", "article", "es_outbox"];

pub fn table_counts(pg: &PgClient) -> Result<BTreeMap<String, i64>> {
    let mut out = BTreeMap::new();
    for t in TABLES {
        let v = pg
            .query_scalar(&format!("SELECT count(*) FROM {t}"))?
            .and_then(|x| x.as_i64())
            .unwrap_or(0);
        out.insert((*t).to_string(), v);
    }
    Ok(out)
}

pub fn verify_raw_doc_hashes(pg: &PgClient, sample_size: usize) -> Result<Value> {
    let rows = pg.query_json(&format!(
        "SELECT hash, encode(sha256(xml), 'hex') AS computed \
         FROM (SELECT hash, xml FROM raw_doc ORDER BY hash LIMIT {sample_size}) s"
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

pub fn point_in_time_digest(pg: &PgClient, sample_laws: usize) -> Result<BTreeMap<String, String>> {
    let targets = pg.query_json(&format!(
        "SELECT law_id, to_char(effective, 'YYYY-MM-DD') AS eff \
         FROM law_version ORDER BY law_id, effective LIMIT {sample_laws}"
    ))?;
    let mut digests = BTreeMap::new();
    for t in targets {
        let law_id = t.get("law_id").and_then(Value::as_str).unwrap_or("");
        let eff = t.get("eff").and_then(Value::as_str).unwrap_or("");
        let rows = pg.query_json(&format!(
            "SELECT mst, part, jo, jo_br, ord, md5(text) AS text_md5 FROM article \
             WHERE law_id = {} AND valid @> date {} ORDER BY mst, part, jo, jo_br, ord",
            sql_quote_str(law_id),
            sql_quote_str(eff)
        ))?;
        let payload = serde_json::to_string(&rows)?;
        digests.insert(
            format!("{law_id}@{eff}"),
            hex::encode(Sha256::digest(payload.as_bytes())),
        );
    }
    Ok(digests)
}

pub fn compare_instances(
    live_pg: &PgClient,
    restored_pg: &PgClient,
    hash_sample: usize,
    pit_sample: usize,
) -> Result<Value> {
    let live_counts = table_counts(live_pg)?;
    let restored_counts = table_counts(restored_pg)?;
    let counts_ok = live_counts == restored_counts;
    let hash_res = verify_raw_doc_hashes(restored_pg, hash_sample)?;
    let hashes_ok = hash_res.get("mismatches").and_then(Value::as_u64) == Some(0);
    let live_pit = point_in_time_digest(live_pg, pit_sample)?;
    let restored_pit = point_in_time_digest(restored_pg, pit_sample)?;
    let pit_ok = live_pit == restored_pit;
    let ok = counts_ok && hashes_ok && pit_ok;
    Ok(json!({
        "ok": ok,
        "counts_ok": counts_ok,
        "live_counts": live_counts,
        "restored_counts": restored_counts,
        "hashes_ok": hashes_ok,
        "hash_check": hash_res,
        "pit_ok": pit_ok,
        "pit_checked": live_pit.len(),
    }))
}

pub fn run(args: &[String]) -> i32 {
    let mut live_dsn = String::new();
    let mut live_psql = String::new();
    let mut restored_dsn = String::new();
    let mut restored_psql = String::new();
    let mut hash_sample = 1000usize;
    let mut pit_sample = 10usize;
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
            "-h" | "--help" => {
                eprintln!("usage: klaw-db backup-verify [--live-dsn ...] [--live-psql ...] [--restored-dsn ...] [--restored-psql ...] [--hash-sample 1000] [--pit-sample 10]");
                return 0;
            }
            other => { eprintln!("backup-verify: 알 수 없는 인자: {other}"); return 2; }
        }
    }
    let live_pg = PgClient::new(&live_dsn, &live_psql);
    let restored_pg = PgClient::new(&restored_dsn, &restored_psql);
    match compare_instances(&live_pg, &restored_pg, hash_sample, pit_sample) {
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
}
