//! PostgreSQL es_outbox → Elasticsearch 동기화기 및 전체 재색인기 (`db/es_sync.py` Rust 포팅, #147, #366).

use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::collections::HashMap;

use crate::es_index::{article_row_to_es_doc, EsClient};
use crate::pg_client::{sql_quote_str, PgClient};

fn articles_by_mst_sql(mst: &str) -> String {
    format!(
        "SELECT a.mst, a.law_id, l.kind, l.level, v.name AS law_name, \
         a.part, a.jo, a.jo_br, a.ord, \
         to_char(v.promulgated, 'YYYY-MM-DD') AS promulgated, \
         to_char(v.effective, 'YYYY-MM-DD') AS effective, \
         a.valid::text AS valid, a.title, a.body, a.text \
         FROM public.article a JOIN public.law_version v ON v.mst = a.mst JOIN public.law l ON l.law_id = a.law_id \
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
         FROM public.article a JOIN public.law_version v ON v.mst = a.mst JOIN public.law l ON l.law_id = a.law_id \
         WHERE (a.mst, a.part, a.jo, a.jo_br, a.ord) > ({}, {}, {jo}, {jo_br}, {ord}) \
         ORDER BY a.mst, a.part, a.jo, a.jo_br, a.ord LIMIT {limit}",
        sql_quote_str(mst),
        sql_quote_str(part)
    )
}

pub fn get_last_seq(pg: &PgClient, consumer: &str) -> Result<i64> {
    let val = pg.query_scalar(&format!(
        "SELECT last_seq FROM public.sync_state WHERE consumer = {}",
        sql_quote_str(consumer)
    ))?;
    Ok(val.and_then(|v| v.as_i64()).unwrap_or(0))
}

/// 동기화 워터마크를 기록한다. `last_seq` 는 단조 증가만 한다 (#695).
/// 같은 consumer 를 두 과정이 돌려 늦게 끝난 쪽이 뒤처진 값으로 덮어써도 이벤트를 건너뛰지 않는다.
pub fn set_sync_state(pg: &PgClient, consumer: &str, last_seq: i64, index_name: &str) -> Result<()> {
    pg.execute_script(&format!(
        "INSERT INTO public.sync_state (consumer, last_seq, index_name, updated_at) VALUES ({}, {last_seq}, {}, now()) \
         ON CONFLICT (consumer) DO UPDATE SET last_seq = GREATEST(public.sync_state.last_seq, EXCLUDED.last_seq), \
         index_name = CASE WHEN EXCLUDED.index_name <> '' THEN EXCLUDED.index_name ELSE public.sync_state.index_name END, \
         updated_at = now();",
        sql_quote_str(consumer),
        sql_quote_str(index_name)
    ))
}

/// 처리된 outbox 행을 정리한다. 자기 consumer 만이 아니라 모든 consumer 가 지나간 지점까지만 지운다 (#695).
pub fn prune_outbox(pg: &PgClient, keep_seq: Option<i64>) -> Result<Value> {
    let keep = match keep_seq {
        Some(v) => v.to_string(),
        None => "NULL::bigint".to_string(),
    };
    let deleted = pg
        .query_scalar(&format!("SELECT public.klaw_outbox_prune({keep}) AS deleted"))?
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let last_seq = pg
        .query_scalar("SELECT COALESCE(min(last_seq), 0) AS up_to FROM public.sync_state")?
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    Ok(json!({"deleted": deleted, "kept_from_seq": last_seq + 1}))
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
        bail!("batch_size는 1 이상이어야 함");
    }
    let mut last_seq = get_last_seq(pg, consumer)?;
    let mut events_processed = 0usize;
    let mut docs_upserted = 0usize;
    let mut docs_deleted = 0usize;
    // 이전 실행이나 직전 배치의 미-refresh 버퍼 문서를 _delete_by_query 가 놓치지 않도록 배치 시작 전 1회 refresh 를 보장한다 (#620).
    let mut dirty_since_refresh = true;

    loop {
        let rows = pg.query_json(&format!(
            "SELECT seq, mst, op FROM public.es_outbox WHERE seq > {last_seq} ORDER BY seq ASC LIMIT {batch_size}"
        ))?;
        if rows.is_empty() {
            break;
        }
        let batch_events = rows.len();
        let batch_max_seq = rows
            .last()
            .and_then(|ev| ev.get("seq"))
            .and_then(Value::as_i64)
            .unwrap_or(last_seq);

        // 같은 배치 내 동일 mst 에 대한 중간 이벤트(예: upsert 직후 delete 또는 재-upsert)는 최신 seq 최종 상태 1건으로 접는다 (#620).
        let mut latest_idx_by_mst: HashMap<String, usize> = HashMap::with_capacity(rows.len());
        for (idx, ev) in rows.iter().enumerate() {
            let mst = ev.get("mst").and_then(Value::as_str).unwrap_or("").to_string();
            latest_idx_by_mst.insert(mst, idx);
        }
        let mut coalesced: Vec<&Value> = rows
            .iter()
            .enumerate()
            .filter_map(|(idx, ev)| {
                let mst = ev.get("mst").and_then(Value::as_str).unwrap_or("");
                (latest_idx_by_mst.get(mst) == Some(&idx)).then_some(ev)
            })
            .collect();
        coalesced.sort_by_key(|ev| ev.get("seq").and_then(Value::as_i64).unwrap_or(0));

        if !coalesced.is_empty() && dirty_since_refresh {
            es.refresh(target_index)?;
            dirty_since_refresh = false;
        }

        for ev in coalesced {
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
                    let n = es.bulk_upsert(target_index, chunk)?;
                    if n > 0 {
                        dirty_since_refresh = true;
                    }
                    docs_upserted += n;
                }
            }
            set_sync_state(pg, consumer, seq, target_index)?;
        }
        last_seq = batch_max_seq;
        events_processed += batch_events;
        set_sync_state(pg, consumer, last_seq, target_index)?;
    }
    if dirty_since_refresh && events_processed > 0 {
        es.refresh(target_index)?;
    }
    Ok(json!({
        "events": events_processed,
        "upserted": docs_upserted,
        "deleted": docs_deleted,
        "last_seq": last_seq,
    }))
}

/// 색인·별칭 이름 하나인지 검사한다. Elasticsearch 이름 규칙(소문자·숫자·`.`, `_`, `-`,
/// `_`·`-`·`+` 로 시작 불가)을 강제해 `articles_v1,articles_v2` 나 `articles_v1*` 같은
/// 목록·와일드카드가 활성 색인 보호를 비껴가지 못하게 한다 (#620).
pub fn check_index_name(what: &str, name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("{what} 가 비어 있습니다");
    }
    if name.len() > 255 {
        bail!("{what} ({name}) 가 255바이트를 넘습니다");
    }
    if name == "." || name == ".." {
        bail!("{what} ({name}) 는 색인 이름으로 쓸 수 없습니다");
    }
    if name.starts_with('_') || name.starts_with('-') || name.starts_with('+') {
        bail!("{what} ({name}) 는 '_'·'-'·'+' 로 시작할 수 없습니다");
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
    {
        bail!("{what} ({name}) 에는 소문자·숫자·'.'·'_'·'-' 만 쓸 수 있습니다");
    }
    Ok(())
}

/// 전체 재색인의 시작 워터마크 조회. 쓰기 잠금을 먼저 잡는 함수를 쓴다 (#695).
/// `max(seq)` 를 직접 읽으면, 그 시점에 아직 커밋되지 않은 낮은 seq 이벤트를
/// 재색인 본문도 따라잡기 동기화도 놓칠 수 있다.
fn start_seq_sql() -> &'static str {
    "SELECT public.klaw_outbox_start_seq() AS start_seq"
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
    if page_size == 0 {
        bail!("page_size 는 1 이상이어야 합니다");
    }
    // 이름 하나가 아니면 아래 활성 색인 보호(문자열 동등 비교)를 비껴갈 수 있으므로 먼저 거부한다.
    check_index_name("--new-index", new_index)?;
    check_index_name("--alias", alias)?;
    if new_index == alias {
        bail!("--new-index ({new_index}) 는 --alias ({alias}) 와 같을 수 없습니다");
    }
    let active_targets = es.get_alias_targets(alias)?;
    if active_targets.iter().any(|idx| idx == new_index) {
        bail!("--new-index ({new_index}) 가 활성 별칭 ({alias}) 대상이므로 선삭제할 수 없습니다");
    }
    let start_seq = pg
        .query_scalar(start_seq_sql())?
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
        eprintln!("usage: klaw-db es-sync [opts] <sync|reindex|prune> [args]");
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
        "prune" => {
            let mut keep: Option<i64> = None;
            let mut j = 1;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--keep-seq" if j + 1 < rest.len() => {
                        match rest[j + 1].trim().parse::<i64>() {
                            Ok(v) if v >= 0 => keep = Some(v),
                            _ => {
                                eprintln!("es-sync prune: --keep-seq 는 0 이상의 정수여야 함: {:?}", rest[j + 1]);
                                return 2;
                            }
                        }
                        j += 2;
                    }
                    other => { eprintln!("es-sync prune: 알 수 없는 인자: {other}"); return 2; }
                }
            }
            prune_outbox(&pg, keep)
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
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct MockEsState {
        // index -> (searchable_docs, pending_buffer_docs)
        indices: BTreeMap<String, (BTreeMap<String, Value>, BTreeMap<String, Value>)>,
        aliases: BTreeMap<String, Vec<String>>,
        fail_delete_index: Option<String>,
        // _delete_by_query 가 version_conflicts 를 돌려주는 mst (충돌 문서는 지워지지 않는다)
        conflict_mst: Option<String>,
    }

    fn spawn_mock_es(state: Arc<Mutex<MockEsState>>) -> (String, Arc<std::sync::atomic::AtomicBool>, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop2 = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let h = pos + 4;
                            header_end = Some(h);
                            let hdr = String::from_utf8_lossy(&buf[..h]);
                            for line in hdr.lines() {
                                if let Some(rest) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                                    content_len = rest.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                    if let Some(h) = header_end {
                        if buf.len() >= h + content_len {
                            break;
                        }
                    }
                }
                let Some(h) = header_end else { continue };
                let req_line = String::from_utf8_lossy(&buf[..h]).lines().next().unwrap_or("").to_string();
                let parts: Vec<&str> = req_line.split_whitespace().collect();
                if parts.len() < 2 {
                    continue;
                }
                let (method, raw_path) = (parts[0], parts[1]);
                let path = raw_path.split('?').next().unwrap_or(raw_path);
                let body = String::from_utf8_lossy(&buf[h..h + content_len]).into_owned();

                let mut st = state.lock().unwrap();
                let (status, resp_body) = match (method, path) {
                    ("HEAD", p) => {
                        let idx = p.trim_start_matches('/');
                        if st.indices.contains_key(idx) { (200, String::new()) } else { (404, String::new()) }
                    }
                    ("PUT", p) if !p.ends_with("/_settings") => {
                        let idx = p.trim_start_matches('/').to_string();
                        st.indices.insert(idx, (BTreeMap::new(), BTreeMap::new()));
                        (200, "{\"acknowledged\":true}".into())
                    }
                    ("PUT", p) if p.ends_with("/_settings") => (200, "{\"acknowledged\":true}".into()),
                    ("DELETE", p) => {
                        let idx = p.trim_start_matches('/');
                        if st.fail_delete_index.as_deref() == Some(idx) {
                            (500, "{\"error\":\"disk_error\"}".into())
                        } else {
                            st.indices.remove(idx);
                            for v in st.aliases.values_mut() {
                                v.retain(|x| x != idx);
                            }
                            (200, "{\"acknowledged\":true}".into())
                        }
                    }
                    ("POST", "/_bulk") => {
                        let lines: Vec<&str> = body.lines().filter(|l| !l.trim().is_empty()).collect();
                        for pair in lines.chunks(2) {
                            if pair.len() == 2 {
                                let meta: Value = serde_json::from_str(pair[0]).unwrap();
                                let doc: Value = serde_json::from_str(pair[1]).unwrap();
                                let idx = meta["index"]["_index"].as_str().unwrap().to_string();
                                let id = meta["index"]["_id"].as_str().unwrap().to_string();
                                let entry = st.indices.entry(idx).or_default();
                                entry.1.insert(id, doc);
                            }
                        }
                        (200, "{\"errors\":false}".into())
                    }
                    ("POST", p) if p.ends_with("/_refresh") => {
                        let idx = p.trim_start_matches('/').trim_end_matches("/_refresh");
                        if let Some((searchable, pending)) = st.indices.get_mut(idx) {
                            for (k, v) in std::mem::take(pending) {
                                searchable.insert(k, v);
                            }
                        }
                        (200, "{\"_shards\":{\"failed\":0}}".into())
                    }
                    ("POST", p) if p.ends_with("/_delete_by_query") => {
                        let idx = p.trim_start_matches('/').trim_end_matches("/_delete_by_query");
                        let q: Value = serde_json::from_str(&body).unwrap();
                        let mst = q["query"]["term"]["mst"].as_str().unwrap_or("");
                        if st.conflict_mst.as_deref() == Some(mst) {
                            // conflicts=proceed: 문서는 남고 version_conflicts 만 올라간다.
                            (200, json!({"deleted": 0, "failures": [], "version_conflicts": 1, "timed_out": false}).to_string())
                        } else {
                            let mut deleted = 0usize;
                            if let Some((searchable, _pending)) = st.indices.get_mut(idx) {
                                let before = searchable.len();
                                searchable.retain(|_, doc| doc["mst"].as_str() != Some(mst));
                                deleted = before - searchable.len();
                            }
                            (200, json!({"deleted": deleted, "failures": [], "version_conflicts": 0, "timed_out": false}).to_string())
                        }
                    }
                    ("GET", p) if p.ends_with("/_count") => {
                        let idx = p.trim_start_matches('/').trim_end_matches("/_count");
                        let c = st.indices.get(idx).map(|(s, _)| s.len()).unwrap_or(0);
                        (200, json!({"count": c}).to_string())
                    }
                    ("GET", p) if p.starts_with("/_alias/") => {
                        let al = p.trim_start_matches("/_alias/");
                        match st.aliases.get(al) {
                            Some(targets) if !targets.is_empty() => {
                                let mut m = serde_json::Map::new();
                                for t in targets {
                                    m.insert(t.clone(), json!({"aliases": {al: {}}}));
                                }
                                (200, Value::Object(m).to_string())
                            }
                            _ => (404, "{\"error\":\"not_found\"}".into()),
                        }
                    }
                    ("POST", "/_aliases") => {
                        let v: Value = serde_json::from_str(&body).unwrap();
                        for act in v["actions"].as_array().unwrap() {
                            if let Some(rem) = act.get("remove") {
                                let idx = rem["index"].as_str().unwrap();
                                let al = rem["alias"].as_str().unwrap();
                                if let Some(ts) = st.aliases.get_mut(al) {
                                    ts.retain(|x| x != idx);
                                }
                            }
                            if let Some(add) = act.get("add") {
                                let idx = add["index"].as_str().unwrap().to_string();
                                let al = add["alias"].as_str().unwrap().to_string();
                                let ts = st.aliases.entry(al).or_default();
                                if !ts.contains(&idx) {
                                    ts.push(idx);
                                }
                            }
                        }
                        (200, "{\"acknowledged\":true}".into())
                    }
                    _ => (404, "{}".into()),
                };
                let resp = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        (addr, stop, handle)
    }

    #[test]
    fn es_sync_prevents_ghost_docs_and_protects_active_alias_and_drop_old_errors() {
        let dir = std::env::temp_dir().join(format!("klaw_es_sync_620_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let state_file = dir.join("last_seq.txt");
        fs::write(&state_file, "10").unwrap();
        let script = dir.join("mock_psql.py");
        fs::write(
            &script,
            format!(
                "#!/usr/bin/env python3\nimport json, pathlib, re, sys\nsql = sys.stdin.read()\nsf = pathlib.Path({:?})\nif 'INSERT INTO public.sync_state' in sql:\n    m = re.search(r\"VALUES \\([^,]+, (\\d+),\", sql)\n    if m: sf.write_text(m.group(1))\n    sys.exit(0)\nif 'SELECT last_seq FROM public.sync_state' in sql:\n    print(json.dumps([{{'last_seq': int(sf.read_text())}}]))\n    sys.exit(0)\nif 'FROM public.es_outbox WHERE seq >' in sql:\n    m = re.search(r'seq > (\\d+).*LIMIT (\\d+)', sql)\n    gt, lim = int(m.group(1)), int(m.group(2))\n    evs = [\n        {{'seq': 11, 'mst': 'M1', 'op': 'upsert'}},\n        {{'seq': 12, 'mst': 'M1', 'op': 'delete'}},\n        {{'seq': 13, 'mst': 'M2', 'op': 'upsert'}},\n    ]\n    print(json.dumps([e for e in evs if e['seq'] > gt][:lim]))\n    sys.exit(0)\nif \"WHERE a.mst = 'M1'\" in sql:\n    print(json.dumps([{{'mst':'M1','law_id':'L1','kind':'law','level':'법률','law_name':'시험법1','part':'본칙','jo':1,'jo_br':0,'ord':1,'promulgated':'2025-01-01','effective':'2025-01-01','valid':'[2025-01-01,)','title':'목적','body':{{}},'text':'본문1'}}]))\n    sys.exit(0)\nif \"WHERE a.mst = 'M2'\" in sql:\n    print(json.dumps([{{'mst':'M2','law_id':'L2','kind':'law','level':'법률','law_name':'시험법2','part':'본칙','jo':1,'jo_br':0,'ord':1,'promulgated':'2025-01-01','effective':'2025-01-01','valid':'[2025-01-01,)','title':'목적','body':{{}},'text':'본문2'}}]))\n    sys.exit(0)\nprint('[]')\n",
                state_file.to_string_lossy()
            ),
        )
        .unwrap();
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();

        let es_state = Arc::new(Mutex::new(MockEsState::default()));
        {
            let mut st = es_state.lock().unwrap();
            st.indices.insert("articles_v1".into(), (BTreeMap::new(), BTreeMap::new()));
            st.aliases.insert("articles".into(), vec!["articles_v1".into()]);
        }
        let (es_url, stop, handle) = spawn_mock_es(Arc::clone(&es_state));
        let es = EsClient::new(&es_url, 5).unwrap();
        let pg = PgClient::new("", &script.to_string_lossy());

        // 1) batch_size=1 (배치 경계를 넘어 미-refresh 버퍼에서 M1 upsert 후 M1 delete 실행) → 유령 문서 0건, M2 1건만 남아야 함
        let res = sync_outbox(&pg, &es, "articles_v1", "es-articles", 1, 500).unwrap();
        assert_eq!(res["events"], 3);
        assert_eq!(res["last_seq"], 13);
        assert_eq!(es.count("articles_v1").unwrap(), 1);
        {
            let st = es_state.lock().unwrap();
            let (searchable, pending) = &st.indices["articles_v1"];
            assert!(pending.is_empty());
            assert!(!searchable.keys().any(|k| k.starts_with("M1:")));
            assert!(searchable.keys().any(|k| k.starts_with("M2:")));
        }

        // 2) 활성 별칭 이름 또는 별칭이 가리키는 활성 색인을 --new-index 로 주면 선삭제 없이 거부되어야 함
        assert!(full_reindex(&pg, &es, "articles", "articles", "es-articles", None, 100, false).is_err());
        assert!(full_reindex(&pg, &es, "articles_v1", "articles", "es-articles", None, 100, false).is_err());
        assert!(es.index_exists("articles_v1").unwrap());

        // 2b) 색인 이름 하나가 아닌 --new-index(쉼표 목록·와일드카드·대문자·공백)도 선삭제 전에 거부되어야 함 (#620)
        for bad in ["articles_v1,articles_v2", "articles_v1*", "*", "_all", "Articles_V3", "articles v3", "-articles_v3"] {
            assert!(
                full_reindex(&pg, &es, bad, "articles", "es-articles", None, 100, false).is_err(),
                "--new-index {bad:?} 를 받아들임"
            );
        }
        assert!(es.index_exists("articles_v1").unwrap());
        assert!(es.switch_alias("articles", "articles_v1,articles_v2", true).is_err());

        // 2c) _delete_by_query 가 version_conflicts 를 돌려주면 문서가 남은 채 last_seq 만 전진하지 않도록 오류
        es_state.lock().unwrap().conflict_mst = Some("M2".into());
        assert!(es.delete_by_mst("articles_v1", "M2").is_err(), "version_conflicts 를 무시함");
        es_state.lock().unwrap().conflict_mst = None;

        // 3) switch_alias --drop-old 에서 구 색인 삭제가 HTTP 500 이면 오류를 전파해야 함
        es.create_index("articles_v2", None, "30s").unwrap();
        es_state.lock().unwrap().fail_delete_index = Some("articles_v1".into());
        assert!(es.switch_alias("articles", "articles_v2", true).is_err());

        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = handle.join();
        let _ = fs::remove_dir_all(&dir);
    }

    /// psql 을 가로채 받은 SQL 을 파일에 남기고 정해진 값을 돌려주는 대역을 만든다.
    fn spawn_sql_recorder(dir: &std::path::Path, responses: &[(&str, &str)]) -> (std::path::PathBuf, std::path::PathBuf) {
        let sql_log = dir.join("sql.log");
        let script = dir.join("mock_psql.py");
        let mut body = String::from(
            "#!/usr/bin/env python3\nimport pathlib, sys\nsql = sys.stdin.read()\n",
        );
        body.push_str(&format!(
            "pathlib.Path({:?}).open('a').write(sql + '\\n---\\n')\n",
            sql_log.to_string_lossy()
        ));
        for (needle, value) in responses {
            body.push_str(&format!("if {needle:?} in sql:\n    print({value:?})\n    sys.exit(0)\n"));
        }
        body.push_str("print('[]')\n");
        fs::write(&script, body).unwrap();
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
        (sql_log, script)
    }

    #[test]
    fn watermark_only_moves_forward_and_reindex_start_seq_takes_writer_lock() {
        let dir = std::env::temp_dir().join(format!("klaw_es_sync_695_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (sql_log, script) = spawn_sql_recorder(
            &dir,
            &[
                ("klaw_outbox_prune", "[{\"deleted\": 4}]"),
                ("min(last_seq)", "[{\"up_to\": 13}]"),
                ("klaw_outbox_start_seq", "[{\"start_seq\": 13}]"),
            ],
        );
        let pg = PgClient::new("", &script.to_string_lossy());

        // 워터마크는 뒤로 가지 않는다 (#695).
        set_sync_state(&pg, "es-articles", 42, "articles_v1").unwrap();
        let captured = fs::read_to_string(&sql_log).unwrap();
        assert!(
            captured.contains("last_seq = GREATEST(public.sync_state.last_seq, EXCLUDED.last_seq)"),
            "동기화 워터마크가 단조 증가를 지키지 않음: {captured}"
        );

        // 재색인 시작 워터마크는 max(seq) 직접 조회가 아니라 쓰기 잠금을 잡는 함수로 읽는다.
        assert_eq!(start_seq_sql(), "SELECT public.klaw_outbox_start_seq() AS start_seq");
        assert!(!start_seq_sql().contains("max(seq)"), "잠금 없는 max(seq) 조회는 낮은 seq 를 놓침");

        // 처리분 정리는 consumer 들이 모두 지나간 지점까지만 지운다.
        let pruned = prune_outbox(&pg, None).unwrap();
        assert_eq!(pruned["deleted"], 4);
        assert_eq!(pruned["kept_from_seq"], 14);
        let captured = fs::read_to_string(&sql_log).unwrap();
        assert!(captured.contains("SELECT public.klaw_outbox_prune(NULL::bigint) AS deleted"));

        // --keep-seq 는 0 이상 정수만 받는다.
        for bad in ["-1", "abc", "1.5"] {
            let rc = run(&[
                "--es-url".into(), "http://127.0.0.1:1".into(),
                "prune".into(),
                "--keep-seq".into(), bad.into(),
            ]);
            assert_eq!(rc, 2, "es-sync prune --keep-seq {bad} 손상값은 거부해야 함");
        }
        let _ = fs::remove_dir_all(&dir);
    }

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
