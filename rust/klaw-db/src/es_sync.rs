//! PostgreSQL es_outbox → Elasticsearch 동기화기 및 전체 재색인기 (`db/es_sync.py` Rust 포팅, #147, #366).

use anyhow::Result;
use serde_json::{json, Value};

use crate::es_index::{article_row_to_es_doc, EsClient};
use crate::pg_client::{sql_quote_str, PgClient};

fn articles_by_mst_sql(mst: &str) -> String {
    format!(
        "SELECT a.mst, a.law_id, l.kind, l.level, v.name AS law_name, \
         a.part, a.jo, a.jo_br, a.ord, \
         to_char(v.promulgated, 'YYYY-MM-DD') AS promulgated, \
         to_char(v.effective, 'YYYY-MM-DD') AS effective, \
         a.valid::text AS valid, a.title, a.body, a.text \
         FROM article a JOIN law_version v ON v.mst = a.mst JOIN law l ON l.law_id = a.law_id \
         WHERE a.mst = {} ORDER BY a.part, a.jo, a.jo_br, a.ord",
        sql_quote_str(mst)
    )
}

fn all_articles_page_sql(mst: &str, part: &str, jo: i64, jo_br: i64, ord: i64, limit: usize) -> String {
    format!(
        "SELECT a.mst, a.law_id, l.kind, l.level, v.name AS law_name, \
         a.part, a.jo, a.jo_br, a.ord, \
         to_char(v.promulgated, 'YYYY-MM-DD') AS promulgated, \
         to_char(v.effective, 'YYYY-MM-DD') AS effective, \
         a.valid::text AS valid, a.title, a.body, a.text \
         FROM article a JOIN law_version v ON v.mst = a.mst JOIN law l ON l.law_id = a.law_id \
         WHERE (a.mst, a.part, a.jo, a.jo_br, a.ord) > ({}, {}, {jo}, {jo_br}, {ord}) \
         ORDER BY a.mst, a.part, a.jo, a.jo_br, a.ord LIMIT {limit}",
        sql_quote_str(mst),
        sql_quote_str(part)
    )
}

pub fn get_last_seq(pg: &PgClient, consumer: &str) -> Result<i64> {
    let val = pg.query_scalar(&format!(
        "SELECT last_seq FROM sync_state WHERE consumer = {}",
        sql_quote_str(consumer)
    ))?;
    Ok(val.and_then(|v| v.as_i64()).unwrap_or(0))
}

pub fn set_sync_state(pg: &PgClient, consumer: &str, last_seq: i64, index_name: &str) -> Result<()> {
    pg.execute_script(&format!(
        "INSERT INTO sync_state (consumer, last_seq, index_name, updated_at) VALUES ({}, {last_seq}, {}, now()) \
         ON CONFLICT (consumer) DO UPDATE SET last_seq = EXCLUDED.last_seq, \
         index_name = CASE WHEN EXCLUDED.index_name <> '' THEN EXCLUDED.index_name ELSE sync_state.index_name END, \
         updated_at = now();",
        sql_quote_str(consumer),
        sql_quote_str(index_name)
    ))
}

pub fn sync_outbox(
    pg: &PgClient,
    es: &EsClient,
    target_index: &str,
    consumer: &str,
    batch_size: usize,
    bulk_chunk: usize,
) -> Result<Value> {
    if batch_size == 0 {
        anyhow::bail!("batch_size는 1 이상이어야 함");
    }
    let mut last_seq = get_last_seq(pg, consumer)?;
    let mut events_processed = 0usize;
    let mut docs_upserted = 0usize;
    let mut docs_deleted = 0usize;

    loop {
        let rows = pg.query_json(&format!(
            "SELECT seq, mst, op FROM es_outbox WHERE seq > {last_seq} ORDER BY seq ASC LIMIT {batch_size}"
        ))?;
        if rows.is_empty() {
            break;
        }
        for ev in rows {
            let seq = ev.get("seq").and_then(Value::as_i64).unwrap_or(0);
            let mst = ev.get("mst").and_then(Value::as_str).unwrap_or("");
            let op = ev.get("op").and_then(Value::as_str).unwrap_or("upsert");
            if op == "delete" {
                docs_deleted += es.delete_by_mst(target_index, mst)?;
            } else {
                es.delete_by_mst(target_index, mst)?;
                let art_rows = pg.query_json(&articles_by_mst_sql(mst))?;
                let mut docs = Vec::with_capacity(art_rows.len());
                for r in &art_rows {
                    docs.push(article_row_to_es_doc(r, seq)?);
                }
                for chunk in docs.chunks(bulk_chunk.max(1)) {
                    docs_upserted += es.bulk_upsert(target_index, chunk)?;
                }
            }
            last_seq = seq;
            events_processed += 1;
            set_sync_state(pg, consumer, last_seq, target_index)?;
        }
    }
    Ok(json!({
        "events": events_processed,
        "upserted": docs_upserted,
        "deleted": docs_deleted,
        "last_seq": last_seq,
    }))
}

pub fn full_reindex(
    pg: &PgClient,
    es: &EsClient,
    new_index: &str,
    alias: &str,
    consumer: &str,
    user_dictionary: Option<&str>,
    page_size: usize,
    drop_old: bool,
) -> Result<Value> {
    let start_seq = pg
        .query_scalar("SELECT COALESCE(max(seq), 0) FROM es_outbox")?
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    // 재실행 시 잔류 문서가 남지 않도록 기존 대상 색인을 비우고 새로 만든다 (#536).
    if es.index_exists(new_index)? {
        es.delete_index(new_index)?;
    }
    es.create_index(new_index, user_dictionary, "-1")?;
    let mut cur_mst = String::new();
    let mut cur_part = String::new();
    let mut cur_jo = -1i64;
    let mut cur_jo_br = -1i64;
    let mut cur_ord = -1i64;
    let mut total_docs = 0usize;

    loop {
        let rows = pg.query_json(&all_articles_page_sql(
            &cur_mst, &cur_part, cur_jo, cur_jo_br, cur_ord, page_size,
        ))?;
        if rows.is_empty() {
            break;
        }
        let mut docs = Vec::with_capacity(rows.len());
        for r in &rows {
            docs.push(article_row_to_es_doc(r, start_seq)?);
        }
        total_docs += es.bulk_upsert(new_index, &docs)?;
        let last = rows.last().unwrap();
        cur_mst = last.get("mst").and_then(Value::as_str).unwrap_or("").to_string();
        cur_part = last.get("part").and_then(Value::as_str).unwrap_or("").to_string();
        cur_jo = last.get("jo").and_then(Value::as_i64).unwrap_or(0);
        cur_jo_br = last.get("jo_br").and_then(Value::as_i64).unwrap_or(0);
        cur_ord = last.get("ord").and_then(Value::as_i64).unwrap_or(0);
        if rows.len() < page_size {
            break;
        }
    }
    // refresh_interval=-1 상태에서 벌크 색인한 문서가 sync_outbox의 _delete_by_query에 보이도록 선행 refresh (#536)
    es.refresh(new_index)?;
    set_sync_state(pg, consumer, start_seq, new_index)?;
    let catchup = sync_outbox(pg, es, new_index, consumer, 200, 500)?;
    es.set_refresh_interval(new_index, "30s")?;
    es.refresh(new_index)?;
    let es_count = es.count(new_index)?;
    let switched = es.switch_alias(alias, new_index, drop_old)?;
    Ok(json!({
        "new_index": new_index,
        "alias": alias,
        "reindexed_docs": total_docs,
        "catchup": catchup,
        "es_count": es_count,
        "switched": switched,
    }))
}

pub fn run(args: &[String]) -> i32 {
    let mut dsn = String::new();
    let mut psql_cmd = String::new();
    let mut es_url = "http://127.0.0.1:9200".to_string();
    let mut consumer = "es-articles".to_string();
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dsn" if i + 1 < args.len() => { dsn = args[i + 1].clone(); i += 2; }
            "--psql-cmd" if i + 1 < args.len() => { psql_cmd = args[i + 1].clone(); i += 2; }
            "--es-url" if i + 1 < args.len() => { es_url = args[i + 1].clone(); i += 2; }
            "--consumer" if i + 1 < args.len() => { consumer = args[i + 1].clone(); i += 2; }
            _ => { rest.push(args[i].clone()); i += 1; }
        }
    }
    let Some(cmd) = rest.first().map(String::as_str) else {
        eprintln!("usage: klaw-db es-sync [opts] <sync|reindex> [args]");
        return 2;
    };
    let es = match EsClient::new(&es_url, 60) {
        Ok(c) => c,
        Err(e) => { eprintln!("{e}"); return 1; }
    };
    let pg = PgClient::new(&dsn, &psql_cmd);
    let res = match cmd {
        "sync" => {
            let mut target = "articles".to_string();
            let mut batch_size = 200usize;
            let mut j = 1;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--target" if j + 1 < rest.len() => { target = rest[j + 1].clone(); j += 2; }
                    "--batch-size" if j + 1 < rest.len() => {
                        match super::parse_positive_usize("--batch-size", &rest[j + 1]) {
                            Ok(v) => batch_size = v,
                            Err(e) => { eprintln!("es-sync sync: {e}"); return 2; }
                        }
                        j += 2;
                    }
                    other => { eprintln!("es-sync sync: 알 수 없는 인자: {other}"); return 2; }
                }
            }
            sync_outbox(&pg, &es, &target, &consumer, batch_size, 500)
        }
        "reindex" => {
            let mut new_index = String::new();
            let mut alias = "articles".to_string();
            let mut userdict: Option<String> = None;
            let mut drop_old = false;
            let mut j = 1;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--new-index" if j + 1 < rest.len() => { new_index = rest[j + 1].clone(); j += 2; }
                    "--alias" if j + 1 < rest.len() => { alias = rest[j + 1].clone(); j += 2; }
                    "--userdict" if j + 1 < rest.len() => { userdict = Some(rest[j + 1].clone()); j += 2; }
                    "--drop-old" => { drop_old = true; j += 1; }
                    other => { eprintln!("es-sync reindex: 알 수 없는 인자: {other}"); return 2; }
                }
            }
            if new_index.is_empty() { eprintln!("--new-index 필요"); return 2; }
            full_reindex(&pg, &es, &new_index, &alias, &consumer, userdict.as_deref(), 1000, drop_old)
        }
        other => { eprintln!("es-sync: 알 수 없는 명령: {other}"); return 2; }
    };
    match res {
        Ok(v) => { println!("{v}"); 0 }
        Err(e) => { eprintln!("{e}"); 1 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_rejects_malformed_or_zero_batch_size() {
        for bad in ["abc", "0", "-1", "1.5"] {
            let rc = run(&[
                "--es-url".into(), "http://127.0.0.1:1".into(),
                "sync".into(),
                "--batch-size".into(), bad.into(),
            ]);
            assert_eq!(rc, 2, "es-sync sync --batch-size {bad} 손상값은 거부해야 함");
        }
    }
}
