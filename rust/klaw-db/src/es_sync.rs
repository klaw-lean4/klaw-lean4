//! PostgreSQL es_outbox → Elasticsearch 동기화기 및 전체 재색인기 (`db/es_sync.py` Rust 포팅, #147, #366).

use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::collections::HashMap;

use crate::es_index::{article_row_to_es_doc, EsClient};
use crate::pg_client::{sql_quote_str, PgClient};

/// 같은 consumer 로 동기화·재색인을 돌리는 과정끼리 직렬화하는 잠금 (#911).
/// 잠금이 없으면 한쪽이 옛 조문을 읽고 멈춘 사이 다른 쪽이 삭제·교체를 반영해 워터마크를 올린 뒤,
/// 먼저 쪽이 늦게 bulk 를 써서 삭제됐거나 교체된 문서를 되살리고 워터마크는 지나가 재처리되지 않는다.
/// 내부 `File` 이 닫힐 때 커널이 `flock` 잠금을 자동 해제한다.
pub struct SyncRunLock(#[allow(dead_code)] Option<std::fs::File>);

#[cfg(unix)]
fn libc_free_flock(fd: i32, op: i32) -> i32 {
    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    unsafe { flock(fd, op) }
}

#[cfg(unix)]
fn current_euid() -> u32 {
    extern "C" {
        fn geteuid() -> u32;
    }
    unsafe { geteuid() }
}

fn default_es_sync_lock_dir() -> Result<std::path::PathBuf> {
    if let Some(dir) = std::env::var("KLAW_ES_SYNC_LOCK_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(std::path::PathBuf::from)
    {
        std::fs::create_dir_all(&dir).map_err(|e| anyhow::anyhow!("{}: {e}", dir.display()))?;
        return Ok(dir);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        let uid = current_euid();
        let dir = std::env::temp_dir().join(format!("klaw-es-sync-uid-{uid}"));
        if std::fs::symlink_metadata(&dir).is_err() {
            let mut db = std::fs::DirBuilder::new();
            db.recursive(true).mode(0o700);
            db.create(&dir).map_err(|e| anyhow::anyhow!("{}: {e}", dir.display()))?;
        }
        let md = std::fs::symlink_metadata(&dir)
            .map_err(|e| anyhow::anyhow!("{}: {e}", dir.display()))?;
        if md.file_type().is_symlink() || !md.is_dir() {
            bail!("잠금 디렉터리 {} 가 정규 디렉터리가 아닙니다", dir.display());
        }
        if md.uid() != uid {
            bail!("잠금 디렉터리 {} 소유자가 현재 사용자({uid})가 아닙니다", dir.display());
        }
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        Ok(dir)
    }
    #[cfg(not(unix))]
    {
        Ok(std::env::temp_dir())
    }
}

fn consumer_lock_path_in(dir: &std::path::Path, consumer: &str) -> std::path::PathBuf {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(consumer.as_bytes());
    let mut hex = String::new();
    for b in h.iter().take(12) {
        hex.push_str(&format!("{b:02x}"));
    }
    // 기본 임시 디렉터리는 다중 UID 가 공유한다. 파일 이름에 UID 를 넣지 않으면
    // 먼저 만든 다른 UID 의 파일 때문에 fs.protected_regular 로 영구 EACCES 가 된다.
    // UID 가 다르면 잠금도 갈리므로, 계정을 넘나드는 직렬화가 필요하면
    // KLAW_ES_SYNC_LOCK_DIR 을 공유 디렉터리로 지정해야 한다(네임스페이스 간도 마찬가지).
    #[cfg(unix)]
    let uid = unsafe { libc_getuid() };
    #[cfg(not(unix))]
    let uid = 0u32;
    dir.join(format!("klaw-es-sync-{uid}-{hex}.lock"))
}

fn consumer_lock_path(consumer: &str) -> Result<std::path::PathBuf> {
    let dir = default_es_sync_lock_dir()?;
    Ok(consumer_lock_path_in(&dir, consumer))
}

/// 심볼릭 링크를 따라가지 않고 정규 잠금 파일을 연다 (#911).
fn open_lock_file_no_follow(path: &std::path::Path) -> Result<std::fs::File> {
    for _ in 0..8 {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
        {
            Ok(f) => return Ok(f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let sm = match std::fs::symlink_metadata(path) {
                    Ok(m) => m,
                    Err(e2) if e2.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e2) => {
                        return Err(anyhow::anyhow!("잠금 파일 {} 확인 실패: {e2}", path.display()))
                    }
                };
                if sm.file_type().is_symlink() || !sm.file_type().is_file() {
                    bail!("잠금 파일 {} 자리에 심볼릭 링크 또는 비정규 항목이 있습니다", path.display());
                }
                let f = match std::fs::OpenOptions::new().read(true).write(true).open(path) {
                    Ok(f) => f,
                    Err(e2) if e2.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e2) => {
                        return Err(anyhow::anyhow!("잠금 파일 {} 열기 실패: {e2}", path.display()))
                    }
                };
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    let fm = f
                        .metadata()
                        .map_err(|e2| anyhow::anyhow!("잠금 파일 {} 메타데이터 실패: {e2}", path.display()))?;
                    if !fm.file_type().is_file() || fm.dev() != sm.dev() || fm.ino() != sm.ino() {
                        continue;
                    }
                }
                return Ok(f);
            }
            Err(e) => return Err(anyhow::anyhow!("잠금 파일 {} 열기 실패: {e}", path.display())),
        }
    }
    bail!("잠금 파일 {} 를 안전하게 열지 못했습니다", path.display())
}

#[cfg(unix)]
fn libc_getuid() -> u32 {
    extern "C" {
        fn getuid() -> u32;
    }
    unsafe { getuid() }
}

#[cfg(test)]
fn try_acquire_consumer_lock(consumer: &str) -> Result<Option<SyncRunLock>> {
    check_consumer(consumer)?;
    let path = consumer_lock_path(consumer)?;
    let f = open_lock_file_no_follow(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        loop {
            if libc_free_flock(f.as_raw_fd(), 2 | 4) == 0 {
                return Ok(Some(SyncRunLock(Some(f))));
            }
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            if e.kind() == std::io::ErrorKind::WouldBlock {
                return Ok(None);
            }
            return Err(anyhow::anyhow!("flock {}: {e}", path.display()));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = f;
        Ok(Some(SyncRunLock(None)))
    }
}

pub fn acquire_consumer_lock(consumer: &str) -> Result<SyncRunLock> {
    check_consumer(consumer)?;
    let path = consumer_lock_path(consumer)?;
    let f = open_lock_file_no_follow(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        loop {
            if libc_free_flock(f.as_raw_fd(), 2) == 0 {
                return Ok(SyncRunLock(Some(f)));
            }
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(anyhow::anyhow!("flock {}: {e}", path.display()));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = f;
        Ok(SyncRunLock(None))
    }
}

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

fn all_articles_page_sql(
    mst: &str,
    part: &str,
    jo: i64,
    jo_br: i64,
    ord: i64,
    limit: usize,
) -> String {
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

/// consumer 이름이 비어 있으면 거부한다. 빈 consumer 는 워터마크 행을
/// 의도한 consumer 와 분리해 같은 이벤트를 다시 처리하거나 건너뛰게 만든다 (#740).
fn check_consumer(consumer: &str) -> Result<()> {
    if consumer.trim().is_empty() {
        bail!("--consumer 가 비어 있습니다");
    }
    Ok(())
}

/// JSON 값이 0 이상의 정수인지 검사한다. null·실수·문자열을 0 으로 접지 않는다 (#740).
fn parse_nonnegative_i64(value: &Value, what: &str) -> Result<i64> {
    let Some(v) = value.as_i64() else {
        bail!("{what} 가 정수가 아닙니다: {value}");
    };
    if v < 0 {
        bail!("{what} 가 음수입니다: {v}");
    }
    Ok(v)
}

/// `sync_state` 조회 결과를 해석한다. 행이 없는 것만 정상 초기 상태(0)이고,
/// 행은 있는데 `last_seq` 가 null·비정수·음수이면 손상으로 보고 오류를 낸다 (#740).
fn parse_last_seq_value(val: Option<&Value>) -> Result<i64> {
    match val {
        None => Ok(0),
        Some(v) => parse_nonnegative_i64(v, "sync_state.last_seq"),
    }
}

pub fn get_last_seq(pg: &PgClient, consumer: &str) -> Result<i64> {
    check_consumer(consumer)?;
    let val = pg.query_scalar(&format!(
        "SELECT last_seq FROM public.sync_state WHERE consumer = {}",
        sql_quote_str(consumer)
    ))?;
    parse_last_seq_value(val.as_ref())
}

/// 워터마크 기록 SQL. `index_name` 은 이 기록의 `last_seq` 가 기존 값 이상일 때만
/// 갱신한다. 늦게 끝난 옛 과정이 뒤처진 `last_seq` 로 새 색인 이름을 되돌리지
/// 못하게 하기 위함이다 (#740).
fn set_sync_state_sql(consumer: &str, last_seq: i64, index_name: &str) -> String {
    format!(
        "INSERT INTO public.sync_state (consumer, last_seq, index_name, updated_at) VALUES ({}, {last_seq}, {}, now()) \
         ON CONFLICT (consumer) DO UPDATE SET last_seq = GREATEST(public.sync_state.last_seq, EXCLUDED.last_seq), \
         index_name = CASE WHEN EXCLUDED.index_name <> '' AND EXCLUDED.last_seq >= public.sync_state.last_seq \
         THEN EXCLUDED.index_name ELSE public.sync_state.index_name END, \
         updated_at = now();",
        sql_quote_str(consumer),
        sql_quote_str(index_name)
    )
}

/// 동기화 워터마크를 기록한다. `last_seq` 는 단조 증가만 한다 (#695).
/// 같은 consumer 를 두 과정이 돌려 늦게 끝난 쪽이 뒤처진 값으로 덮어써도 이벤트를 건너뛰지 않는다.
pub fn set_sync_state(
    pg: &PgClient,
    consumer: &str,
    last_seq: i64,
    index_name: &str,
) -> Result<()> {
    check_consumer(consumer)?;
    if last_seq < 0 {
        bail!("last_seq 가 음수입니다: {last_seq}");
    }
    if !index_name.is_empty() {
        check_index_name("index_name", index_name)?;
    }
    pg.execute_script(&set_sync_state_sql(consumer, last_seq, index_name))
}

/// 정리 결과를 해석한다. 삭제 건수가 null·비정수·음수이면 0 으로 보고하지 않고
/// 오류를 내며, `kept_from_seq` 는 넘침을 검사한다. `i64::MAX` 다음 값은
/// 표현할 수 없으므로 포화시켜 거짓 값을 보고하지 않는다 (#740).
fn parse_prune_counts(deleted: Option<&Value>, up_to: Option<&Value>) -> Result<(i64, i64)> {
    let Some(deleted) = deleted else {
        bail!("klaw_outbox_prune 결과가 없습니다");
    };
    let deleted = parse_nonnegative_i64(deleted, "klaw_outbox_prune 삭제 건수")?;
    let Some(up_to) = up_to else {
        bail!("sync_state 최소 last_seq 조회 결과가 없습니다");
    };
    let up_to = parse_nonnegative_i64(up_to, "sync_state 최소 last_seq")?;
    let kept_from_seq = up_to
        .checked_add(1)
        .ok_or_else(|| anyhow::anyhow!("kept_from_seq 가 i64 범위를 넘습니다: last_seq={up_to}"))?;
    Ok((deleted, kept_from_seq))
}

/// 처리된 outbox 행을 정리한다. 자기 consumer 만이 아니라 모든 consumer 가 지나간 지점까지만 지운다 (#695).
pub fn prune_outbox(pg: &PgClient, keep_seq: Option<i64>) -> Result<Value> {
    if let Some(v) = keep_seq {
        if v < 0 {
            bail!("--keep-seq 는 0 이상의 정수여야 함: {v}");
        }
    }
    let keep = match keep_seq {
        Some(v) => v.to_string(),
        None => "NULL::bigint".to_string(),
    };
    let deleted = pg.query_scalar(&format!(
        "SELECT public.klaw_outbox_prune({keep}) AS deleted"
    ))?;
    let last_seq =
        pg.query_scalar("SELECT COALESCE(min(last_seq), 0) AS up_to FROM public.sync_state")?;
    let (deleted, kept_from_seq) = parse_prune_counts(deleted.as_ref(), last_seq.as_ref())?;
    Ok(json!({"deleted": deleted, "kept_from_seq": kept_from_seq}))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutboxOp {
    Upsert,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OutboxEvent {
    seq: i64,
    mst: String,
    op: OutboxOp,
}

/// outbox 행 하나를 검증한다. 알 수 없는 `op` 를 upsert 로, 비거나 없는 `mst` 를
/// 빈 문자열로, 없거나 비정수인 `seq` 를 0 으로 접으면 워터마크만 전진하고
/// 실제 변경은 사라지므로 모두 오류로 낸다 (#740).
fn parse_outbox_event(ev: &Value) -> Result<OutboxEvent> {
    let Some(seq_value) = ev.get("seq") else {
        bail!("es_outbox 행에 seq 가 없습니다: {ev}");
    };
    let seq = parse_nonnegative_i64(seq_value, "es_outbox.seq")?;
    let mst = match ev.get("mst").and_then(Value::as_str) {
        Some(mst) if !mst.trim().is_empty() => mst.to_string(),
        _ => bail!("es_outbox 행(seq={seq})의 mst 가 비었거나 문자열이 아닙니다: {ev}"),
    };
    let op = match ev.get("op").and_then(Value::as_str) {
        Some("upsert") => OutboxOp::Upsert,
        Some("delete") => OutboxOp::Delete,
        other => bail!("es_outbox 행(seq={seq})의 op 를 알 수 없습니다: {other:?}"),
    };
    Ok(OutboxEvent { seq, mst, op })
}

/// 배치 전체를 부수효과 전에 검증한다. 접혀 사라지는 중간 이벤트라도 손상이면
/// 오류를 내 워터마크가 그 seq 를 지나가지 못하게 하고, seq 가 워터마크보다
/// 크고 엄격히 증가하는지도 확인한다 (#740).
fn parse_outbox_batch(rows: &[Value], last_seq: i64) -> Result<Vec<OutboxEvent>> {
    let mut events = Vec::with_capacity(rows.len());
    let mut prev_seq = last_seq;
    for row in rows {
        let ev = parse_outbox_event(row)?;
        if ev.seq <= prev_seq {
            bail!(
                "es_outbox seq 가 워터마크·이전 행보다 크지 않습니다: seq={}, prev={prev_seq}",
                ev.seq
            );
        }
        prev_seq = ev.seq;
        events.push(ev);
    }
    Ok(events)
}

/// 문서 수 순변화를 누적한다. upsert 전 선삭제 건수까지 빼야 전체 재색인 뒤
/// `es_count` 와 정확히 대조할 수 있다 (#740).
fn add_doc_delta(net: &mut i64, added: usize, removed: usize) -> Result<()> {
    let added = i64::try_from(added)
        .map_err(|_| anyhow::anyhow!("문서 수가 i64 범위를 넘습니다: {added}"))?;
    let removed = i64::try_from(removed)
        .map_err(|_| anyhow::anyhow!("문서 수가 i64 범위를 넘습니다: {removed}"))?;
    *net = net
        .checked_add(added)
        .and_then(|v| v.checked_sub(removed))
        .ok_or_else(|| anyhow::anyhow!("문서 수 순변화가 i64 범위를 넘습니다"))?;
    Ok(())
}

pub fn sync_outbox(
    pg: &PgClient,
    es: &EsClient,
    target_index: &str,
    consumer: &str,
    batch_size: usize,
    bulk_chunk: usize,
) -> Result<Value> {
    Ok(sync_outbox_inner(pg, es, target_index, consumer, batch_size, bulk_chunk)?.report)
}

struct SyncOutcome {
    report: Value,
    net_docs_delta: i64,
    last_seq: i64,
}

/// 동기화 결과와 대상 색인 문서 수 순변화·최종 워터마크를 함께 돌려준다.
/// 순변화는 전체 재색인의 별칭 전환 전 건수 대조에만 쓰고 공개 출력 모양은 바꾸지 않는다.
fn sync_outbox_inner(
    pg: &PgClient,
    es: &EsClient,
    target_index: &str,
    consumer: &str,
    batch_size: usize,
    bulk_chunk: usize,
) -> Result<SyncOutcome> {
    let _lock = acquire_consumer_lock(consumer)?;
    sync_outbox_inner_unlocked(pg, es, target_index, consumer, batch_size, bulk_chunk)
}

fn sync_outbox_inner_unlocked(
    pg: &PgClient,
    es: &EsClient,
    target_index: &str,
    consumer: &str,
    batch_size: usize,
    bulk_chunk: usize,
) -> Result<SyncOutcome> {
    // 쉼표 목록·와일드카드·상위 경로 형태가 색인 이름 하나로 둔갑하지 못하게 한다 (#740).
    check_index_name("--target", target_index)?;
    check_consumer(consumer)?;
    if batch_size == 0 {
        bail!("batch_size는 1 이상이어야 함");
    }
    let mut last_seq = get_last_seq(pg, consumer)?;
    let mut events_processed = 0usize;
    let mut docs_upserted = 0usize;
    let mut docs_deleted = 0usize;
    let mut net_docs_delta = 0i64;
    // 이전 실행이나 직전 배치의 미-refresh 버퍼 문서를 _delete_by_query 가 놓치지 않도록 배치 시작 전 1회 refresh 를 보장한다 (#620).
    let mut dirty_since_refresh = true;

    loop {
        let rows = pg.query_json(&format!(
            "SELECT seq, mst, op FROM public.es_outbox WHERE seq > {last_seq} ORDER BY seq ASC LIMIT {batch_size}"
        ))?;
        if rows.is_empty() {
            break;
        }
        // 검증이 끝나기 전에는 refresh·삭제·워터마크 전진 어느 것도 하지 않는다.
        let events = parse_outbox_batch(&rows, last_seq)?;
        let batch_events = events.len();
        let batch_max_seq = events.last().map(|ev| ev.seq).unwrap_or(last_seq);

        // 같은 배치 내 동일 mst 에 대한 중간 이벤트(예: upsert 직후 delete 또는 재-upsert)는 최신 seq 최종 상태 1건으로 접는다 (#620).
        // 검증에서 seq 증가를 확인했으므로 접은 뒤에도 seq 순서는 유지된다.
        let mut latest_idx_by_mst: HashMap<&str, usize> = HashMap::with_capacity(events.len());
        for (idx, ev) in events.iter().enumerate() {
            latest_idx_by_mst.insert(ev.mst.as_str(), idx);
        }
        let coalesced: Vec<&OutboxEvent> = events
            .iter()
            .enumerate()
            .filter_map(|(idx, ev)| {
                (latest_idx_by_mst.get(ev.mst.as_str()) == Some(&idx)).then_some(ev)
            })
            .collect();

        if !coalesced.is_empty() && dirty_since_refresh {
            es.refresh(target_index)?;
            dirty_since_refresh = false;
        }

        for ev in coalesced {
            match ev.op {
                OutboxOp::Delete => {
                    let deleted = es.delete_by_mst(target_index, &ev.mst)?;
                    docs_deleted += deleted;
                    add_doc_delta(&mut net_docs_delta, 0, deleted)?;
                }
                OutboxOp::Upsert => {
                    let replaced = es.delete_by_mst(target_index, &ev.mst)?;
                    add_doc_delta(&mut net_docs_delta, 0, replaced)?;
                    let art_rows = pg.query_json(&articles_by_mst_sql(&ev.mst))?;
                    let mut docs = Vec::with_capacity(art_rows.len());
                    for r in &art_rows {
                        docs.push(article_row_to_es_doc(r, ev.seq)?);
                    }
                    for chunk in docs.chunks(bulk_chunk.max(1)) {
                        let n = es.bulk_upsert(target_index, chunk)?;
                        if n > 0 {
                            dirty_since_refresh = true;
                        }
                        docs_upserted += n;
                        add_doc_delta(&mut net_docs_delta, n, 0)?;
                    }
                }
            }
            set_sync_state(pg, consumer, ev.seq, target_index)?;
        }
        last_seq = batch_max_seq;
        events_processed += batch_events;
        set_sync_state(pg, consumer, last_seq, target_index)?;
    }
    if dirty_since_refresh && events_processed > 0 {
        es.refresh(target_index)?;
    }
    Ok(SyncOutcome {
        report: json!({
            "events": events_processed,
            "upserted": docs_upserted,
            "deleted": docs_deleted,
            "last_seq": last_seq,
        }),
        net_docs_delta,
        last_seq,
    })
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

/// 전체 재색인 시작 워터마크를 해석한다. 행 없음·null·비정수·음수를 0 으로 접으면
/// 따라잡기 동기화가 이미 반영된 이벤트를 다시 처리하거나, 반대로 시작점을
/// 잃은 채 별칭을 전환할 수 있으므로 모두 오류로 낸다 (#740).
fn parse_start_seq_value(val: Option<&Value>) -> Result<i64> {
    let Some(val) = val else {
        bail!("klaw_outbox_start_seq 결과가 없습니다");
    };
    parse_nonnegative_i64(val, "klaw_outbox_start_seq")
}

/// 별칭 전환 전에 새 색인의 실제 문서 수가 재색인 건수에 따라잡기 순변화를
/// 더한 값과 같은지 대조한다. 어긋나면 기대 건수를 오류로 돌려 전환을 막는다 (#740).
fn check_reindex_count(
    reindexed_docs: usize,
    catchup_net_delta: i64,
    es_count: i64,
) -> Result<i64> {
    if es_count < 0 {
        bail!("새 색인 문서 수가 음수입니다: {es_count}");
    }
    let reindexed = i64::try_from(reindexed_docs)
        .map_err(|_| anyhow::anyhow!("재색인 문서 수가 i64 범위를 넘습니다: {reindexed_docs}"))?;
    let expected = reindexed
        .checked_add(catchup_net_delta)
        .ok_or_else(|| anyhow::anyhow!("기대 문서 수가 i64 범위를 넘습니다"))?;
    if expected < 0 || es_count != expected {
        bail!(
            "새 색인 문서 수가 재색인·따라잡기 건수와 어긋납니다: es_count={es_count}, \
             reindexed_docs={reindexed_docs}, catchup_net_delta={catchup_net_delta}, expected={expected}"
        );
    }
    Ok(expected)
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
    check_consumer(consumer)?;
    // 이름 하나가 아니면 아래 활성 색인 보호(문자열 동등 비교)를 비껴갈 수 있으므로 먼저 거부한다.
    check_index_name("--new-index", new_index)?;
    check_index_name("--alias", alias)?;
    if new_index == alias {
        bail!("--new-index ({new_index}) 는 --alias ({alias}) 와 같을 수 없습니다");
    }
    let _lock = acquire_consumer_lock(consumer)?;
    let active_targets = es.get_alias_targets(alias)?;
    if active_targets.iter().any(|idx| idx == new_index) {
        bail!("--new-index ({new_index}) 가 활성 별칭 ({alias}) 대상이므로 선삭제할 수 없습니다");
    }
    let start_seq_value = pg.query_scalar(start_seq_sql())?;
    let start_seq = parse_start_seq_value(start_seq_value.as_ref())?;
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
        cur_mst = last
            .get("mst")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        cur_part = last
            .get("part")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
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
    let catchup_outcome = sync_outbox_inner_unlocked(pg, es, new_index, consumer, 200, 500)?;
    let catchup = catchup_outcome.report;
    // 별칭을 전환하기 전에 실제 문서 수를 대조한다. 어긋나면 전환도,
    // refresh 간격 복원도 하지 않은 채 오류를 내 재실행할 수 있게 둔다 (#740).
    es.refresh(new_index)?;
    let es_count = es.count(new_index)?;
    check_reindex_count(total_docs, catchup_outcome.net_docs_delta, es_count)?;
    // 따라잡기 이벤트가 없어도 최종 워터마크와 같은 값으로 새 색인 이름을 확정한다.
    // 시작 워터마크 기록만으로는 기존 워터마크가 더 클 때 index_name 이 옛 색인에 남는다.
    set_sync_state(pg, consumer, catchup_outcome.last_seq, new_index)?;
    es.set_refresh_interval(new_index, "30s")?;
    es.refresh(new_index)?;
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

struct GlobalArgs {
    dsn: String,
    psql_cmd: String,
    es_url: String,
    consumer: String,
    rest: Vec<String>,
}

struct SyncArgs {
    target: String,
    batch_size: usize,
}

struct ReindexArgs {
    new_index: String,
    alias: String,
    userdict: Option<String>,
    drop_old: bool,
}

/// 옵션 값을 꺼낸다. 값이 없거나 다음 토큰이 다른 옵션이면, 그 옵션을 값으로
/// 흡수하지 않고 오류를 낸다 (#740).
fn option_value(args: &[String], i: usize, opt: &str) -> Result<String, String> {
    match args.get(i + 1) {
        None => Err(format!("{opt} 값이 필요합니다")),
        Some(v) if v.starts_with("--") => {
            Err(format!("{opt} 값이 다음 옵션을 흡수할 수 없습니다: {v}"))
        }
        Some(v) => Ok(v.clone()),
    }
}

/// 같은 옵션을 두 번 주면 뒤의 값이 앞의 값을 조용히 덮지 않도록 거부한다 (#740).
fn claim_option(seen: &mut Vec<&'static str>, opt: &'static str) -> Result<(), String> {
    if seen.contains(&opt) {
        return Err(format!("{opt} 옵션이 중복됐습니다"));
    }
    seen.push(opt);
    Ok(())
}

fn parse_global_args(args: &[String]) -> Result<GlobalArgs, String> {
    let mut parsed = GlobalArgs {
        dsn: String::new(),
        psql_cmd: String::new(),
        es_url: "http://127.0.0.1:9200".to_string(),
        consumer: "es-articles".to_string(),
        rest: Vec::new(),
    };
    let mut seen: Vec<&'static str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let opt: &'static str = match args[i].as_str() {
            "--dsn" => "--dsn",
            "--psql-cmd" => "--psql-cmd",
            "--es-url" => "--es-url",
            "--consumer" => "--consumer",
            _ => {
                parsed.rest.push(args[i].clone());
                i += 1;
                continue;
            }
        };
        claim_option(&mut seen, opt)?;
        let value = option_value(args, i, opt)?;
        match opt {
            "--dsn" => parsed.dsn = value,
            "--psql-cmd" => parsed.psql_cmd = value,
            "--es-url" => parsed.es_url = value,
            _ => parsed.consumer = value,
        }
        i += 2;
    }
    check_consumer(&parsed.consumer).map_err(|e| e.to_string())?;
    Ok(parsed)
}

fn parse_sync_args(args: &[String]) -> Result<SyncArgs, String> {
    let mut parsed = SyncArgs {
        target: "articles".to_string(),
        batch_size: 200,
    };
    let mut seen: Vec<&'static str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let opt: &'static str = match args[i].as_str() {
            "--target" => "--target",
            "--batch-size" => "--batch-size",
            other => return Err(format!("알 수 없는 인자: {other}")),
        };
        claim_option(&mut seen, opt)?;
        let value = option_value(args, i, opt)?;
        match opt {
            "--target" => parsed.target = value,
            _ => parsed.batch_size = super::parse_positive_usize("--batch-size", &value)?,
        }
        i += 2;
    }
    check_index_name("--target", &parsed.target).map_err(|e| e.to_string())?;
    Ok(parsed)
}

fn parse_reindex_args(args: &[String]) -> Result<ReindexArgs, String> {
    let mut new_index: Option<String> = None;
    let mut parsed = ReindexArgs {
        new_index: String::new(),
        alias: "articles".to_string(),
        userdict: None,
        drop_old: false,
    };
    let mut seen: Vec<&'static str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--drop-old" {
            claim_option(&mut seen, "--drop-old")?;
            parsed.drop_old = true;
            i += 1;
            continue;
        }
        let opt: &'static str = match args[i].as_str() {
            "--new-index" => "--new-index",
            "--alias" => "--alias",
            "--userdict" => "--userdict",
            other => return Err(format!("알 수 없는 인자: {other}")),
        };
        claim_option(&mut seen, opt)?;
        let value = option_value(args, i, opt)?;
        match opt {
            "--new-index" => new_index = Some(value),
            "--alias" => parsed.alias = value,
            _ => parsed.userdict = Some(value),
        }
        i += 2;
    }
    let Some(new_index) = new_index else {
        return Err("--new-index 필요".to_string());
    };
    check_index_name("--new-index", &new_index).map_err(|e| e.to_string())?;
    check_index_name("--alias", &parsed.alias).map_err(|e| e.to_string())?;
    if new_index == parsed.alias {
        return Err(format!(
            "--new-index ({new_index}) 는 --alias ({}) 와 같을 수 없습니다",
            parsed.alias
        ));
    }
    parsed.new_index = new_index;
    Ok(parsed)
}

fn parse_prune_args(args: &[String]) -> Result<Option<i64>, String> {
    let mut keep: Option<i64> = None;
    let mut seen: Vec<&'static str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] != "--keep-seq" {
            return Err(format!("알 수 없는 인자: {}", args[i]));
        }
        claim_option(&mut seen, "--keep-seq")?;
        let value = option_value(args, i, "--keep-seq")?;
        match value.trim().parse::<i64>() {
            Ok(v) if v >= 0 => keep = Some(v),
            _ => {
                return Err(format!("--keep-seq 는 0 이상의 정수여야 함: {value:?}"));
            }
        }
        i += 2;
    }
    Ok(keep)
}

enum EsSyncCommand {
    Sync(SyncArgs),
    Reindex(ReindexArgs),
    Prune(Option<i64>),
}

pub fn run(args: &[String]) -> i32 {
    let global = match parse_global_args(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("es-sync: {e}");
            return 2;
        }
    };
    let Some(cmd) = global.rest.first().map(String::as_str) else {
        eprintln!("usage: klaw-db es-sync [opts] <sync|reindex|prune> [args]");
        return 2;
    };
    // 인자 오류는 접속 시도 전에 2 로 끝낸다.
    let command = match cmd {
        "sync" => parse_sync_args(&global.rest[1..]).map(EsSyncCommand::Sync),
        "reindex" => parse_reindex_args(&global.rest[1..]).map(EsSyncCommand::Reindex),
        "prune" => parse_prune_args(&global.rest[1..]).map(EsSyncCommand::Prune),
        other => {
            eprintln!("es-sync: 알 수 없는 명령: {other}");
            return 2;
        }
    };
    let command = match command {
        Ok(v) => v,
        Err(e) => {
            eprintln!("es-sync {cmd}: {e}");
            return 2;
        }
    };
    let es = match EsClient::new(&global.es_url, 60) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let pg = PgClient::new(&global.dsn, &global.psql_cmd);
    let res = match command {
        EsSyncCommand::Sync(sync) => sync_outbox(
            &pg,
            &es,
            &sync.target,
            &global.consumer,
            sync.batch_size,
            500,
        ),
        EsSyncCommand::Reindex(reindex) => full_reindex(
            &pg,
            &es,
            &reindex.new_index,
            &reindex.alias,
            &global.consumer,
            reindex.userdict.as_deref(),
            1000,
            reindex.drop_old,
        ),
        EsSyncCommand::Prune(keep) => prune_outbox(&pg, keep),
    };
    match res {
        Ok(v) => {
            println!("{v}");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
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

    fn spawn_mock_es(
        state: Arc<Mutex<MockEsState>>,
    ) -> (
        String,
        Arc<std::sync::atomic::AtomicBool>,
        std::thread::JoinHandle<()>,
    ) {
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
                                if let Some(rest) =
                                    line.to_ascii_lowercase().strip_prefix("content-length:")
                                {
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
                let req_line = String::from_utf8_lossy(&buf[..h])
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string();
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
                        if st.indices.contains_key(idx) {
                            (200, String::new())
                        } else {
                            (404, String::new())
                        }
                    }
                    ("PUT", p) if !p.ends_with("/_settings") => {
                        let idx = p.trim_start_matches('/').to_string();
                        st.indices.insert(idx, (BTreeMap::new(), BTreeMap::new()));
                        (200, "{\"acknowledged\":true}".into())
                    }
                    ("PUT", p) if p.ends_with("/_settings") => {
                        (200, "{\"acknowledged\":true}".into())
                    }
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
                        let lines: Vec<&str> =
                            body.lines().filter(|l| !l.trim().is_empty()).collect();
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
                        let idx = p
                            .trim_start_matches('/')
                            .trim_end_matches("/_delete_by_query");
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
            st.indices
                .insert("articles_v1".into(), (BTreeMap::new(), BTreeMap::new()));
            st.aliases
                .insert("articles".into(), vec!["articles_v1".into()]);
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
        assert!(full_reindex(
            &pg,
            &es,
            "articles",
            "articles",
            "es-articles",
            None,
            100,
            false
        )
        .is_err());
        assert!(full_reindex(
            &pg,
            &es,
            "articles_v1",
            "articles",
            "es-articles",
            None,
            100,
            false
        )
        .is_err());
        assert!(es.index_exists("articles_v1").unwrap());

        // 2b) 색인 이름 하나가 아닌 --new-index(쉼표 목록·와일드카드·대문자·공백)도 선삭제 전에 거부되어야 함 (#620)
        for bad in [
            "articles_v1,articles_v2",
            "articles_v1*",
            "*",
            "_all",
            "Articles_V3",
            "articles v3",
            "-articles_v3",
        ] {
            assert!(
                full_reindex(&pg, &es, bad, "articles", "es-articles", None, 100, false).is_err(),
                "--new-index {bad:?} 를 받아들임"
            );
        }
        assert!(es.index_exists("articles_v1").unwrap());
        assert!(es
            .switch_alias("articles", "articles_v1,articles_v2", true)
            .is_err());

        // 2c) _delete_by_query 가 version_conflicts 를 돌려주면 문서가 남은 채 last_seq 만 전진하지 않도록 오류
        es_state.lock().unwrap().conflict_mst = Some("M2".into());
        assert!(
            es.delete_by_mst("articles_v1", "M2").is_err(),
            "version_conflicts 를 무시함"
        );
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
    fn spawn_sql_recorder(
        dir: &std::path::Path,
        responses: &[(&str, &str)],
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        let sql_log = dir.join("sql.log");
        let script = dir.join("mock_psql.py");
        let mut body =
            String::from("#!/usr/bin/env python3\nimport pathlib, sys\nsql = sys.stdin.read()\n");
        body.push_str(&format!(
            "pathlib.Path({:?}).open('a').write(sql + '\\n---\\n')\n",
            sql_log.to_string_lossy()
        ));
        for (needle, value) in responses {
            body.push_str(&format!(
                "if {needle:?} in sql:\n    print({value:?})\n    sys.exit(0)\n"
            ));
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
        assert_eq!(
            start_seq_sql(),
            "SELECT public.klaw_outbox_start_seq() AS start_seq"
        );
        assert!(
            !start_seq_sql().contains("max(seq)"),
            "잠금 없는 max(seq) 조회는 낮은 seq 를 놓침"
        );

        // 처리분 정리는 consumer 들이 모두 지나간 지점까지만 지운다.
        let pruned = prune_outbox(&pg, None).unwrap();
        assert_eq!(pruned["deleted"], 4);
        assert_eq!(pruned["kept_from_seq"], 14);
        let captured = fs::read_to_string(&sql_log).unwrap();
        assert!(captured.contains("SELECT public.klaw_outbox_prune(NULL::bigint) AS deleted"));

        // --keep-seq 는 0 이상 정수만 받는다.
        for bad in ["-1", "abc", "1.5"] {
            let rc = run(&[
                "--es-url".into(),
                "http://127.0.0.1:1".into(),
                "prune".into(),
                "--keep-seq".into(),
                bad.into(),
            ]);
            assert_eq!(rc, 2, "es-sync prune --keep-seq {bad} 손상값은 거부해야 함");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_rejects_malformed_or_zero_batch_size() {
        for bad in ["abc", "0", "-1", "1.5"] {
            let rc = run(&[
                "--es-url".into(),
                "http://127.0.0.1:1".into(),
                "sync".into(),
                "--batch-size".into(),
                bad.into(),
            ]);
            assert_eq!(
                rc, 2,
                "es-sync sync --batch-size {bad} 손상값은 거부해야 함"
            );
        }
    }

    fn string_args(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn sync_target_name_is_validated_740() {
        for bad in [
            "articles_v1,articles_v2",
            "articles_v1*",
            "*",
            "../articles",
            "..",
            "Articles",
            "articles v2",
            "",
        ] {
            assert!(
                parse_sync_args(&string_args(&["--target", bad])).is_err(),
                "--target {bad:?} 를 받아들임"
            );
            let pg = PgClient::new("", "false");
            let es = EsClient::new("http://127.0.0.1:1", 1).unwrap();
            assert!(
                sync_outbox(&pg, &es, bad, "es-articles", 200, 500).is_err(),
                "sync_outbox 가 --target {bad:?} 를 받아들임"
            );
        }
        let ok = parse_sync_args(&string_args(&["--target", "articles_v2"])).unwrap();
        assert_eq!(ok.target, "articles_v2");
        assert_eq!(
            run(&string_args(&[
                "sync",
                "--target",
                "articles_v1,articles_v2"
            ])),
            2
        );
    }

    #[test]
    fn outbox_event_validation_740() {
        let upsert = parse_outbox_event(&json!({"seq": 11, "mst": "M1", "op": "upsert"})).unwrap();
        assert_eq!(
            upsert,
            OutboxEvent {
                seq: 11,
                mst: "M1".into(),
                op: OutboxOp::Upsert
            }
        );
        let delete = parse_outbox_event(&json!({"seq": 12, "mst": "M1", "op": "delete"})).unwrap();
        assert_eq!(delete.op, OutboxOp::Delete);

        for bad in [
            json!({"seq": 11, "mst": "M1", "op": "replace"}),
            json!({"seq": 11, "mst": "M1", "op": ""}),
            json!({"seq": 11, "mst": "M1"}),
            json!({"seq": 11, "mst": "M1", "op": null}),
            json!({"seq": 11, "mst": "", "op": "upsert"}),
            json!({"seq": 11, "mst": "  ", "op": "upsert"}),
            json!({"seq": 11, "op": "delete"}),
            json!({"seq": 11, "mst": null, "op": "delete"}),
            json!({"seq": 11, "mst": 7, "op": "delete"}),
            json!({"mst": "M1", "op": "upsert"}),
            json!({"seq": null, "mst": "M1", "op": "upsert"}),
            json!({"seq": "11", "mst": "M1", "op": "upsert"}),
            json!({"seq": 11.5, "mst": "M1", "op": "upsert"}),
            json!({"seq": -1, "mst": "M1", "op": "upsert"}),
        ] {
            assert!(
                parse_outbox_event(&bad).is_err(),
                "손상 outbox 행을 받아들임: {bad}"
            );
        }

        // 접혀 사라질 중간 이벤트의 손상도 배치 검증에서 잡아야 워터마크가 지나가지 않는다.
        let folded_bad = vec![
            json!({"seq": 11, "mst": "M1", "op": "replace"}),
            json!({"seq": 12, "mst": "M1", "op": "delete"}),
        ];
        assert!(parse_outbox_batch(&folded_bad, 10).is_err());
        // 워터마크 이하·중복·역행 seq 도 거부한다.
        for rows in [
            vec![json!({"seq": 10, "mst": "M1", "op": "upsert"})],
            vec![
                json!({"seq": 11, "mst": "M1", "op": "upsert"}),
                json!({"seq": 11, "mst": "M2", "op": "upsert"}),
            ],
            vec![
                json!({"seq": 12, "mst": "M1", "op": "upsert"}),
                json!({"seq": 11, "mst": "M2", "op": "upsert"}),
            ],
        ] {
            assert!(
                parse_outbox_batch(&rows, 10).is_err(),
                "seq 순서를 받아들임: {rows:?}"
            );
        }
        let ok = parse_outbox_batch(
            &[
                json!({"seq": 11, "mst": "M1", "op": "upsert"}),
                json!({"seq": 12, "mst": "M1", "op": "delete"}),
            ],
            10,
        )
        .unwrap();
        assert_eq!(ok.len(), 2);
    }

    #[test]
    fn last_seq_and_start_seq_parsing_740() {
        // 행 없음만 초기 상태 0 이다.
        assert_eq!(parse_last_seq_value(None).unwrap(), 0);
        assert_eq!(parse_last_seq_value(Some(&json!(0))).unwrap(), 0);
        assert_eq!(parse_last_seq_value(Some(&json!(42))).unwrap(), 42);
        for bad in [
            json!(null),
            json!("42"),
            json!(42.5),
            json!(-1),
            json!(true),
        ] {
            assert!(
                parse_last_seq_value(Some(&bad)).is_err(),
                "last_seq {bad} 를 받아들임"
            );
            assert!(
                parse_start_seq_value(Some(&bad)).is_err(),
                "start_seq {bad} 를 받아들임"
            );
        }
        // 시작 워터마크는 행 없음도 오류다.
        assert!(parse_start_seq_value(None).is_err());
        assert_eq!(parse_start_seq_value(Some(&json!(0))).unwrap(), 0);
        assert_eq!(parse_start_seq_value(Some(&json!(42))).unwrap(), 42);
    }

    #[test]
    fn set_sync_state_sql_index_name_guard_740() {
        let sql = set_sync_state_sql("es-articles", 42, "articles_v2");
        assert!(sql.contains("last_seq = GREATEST(public.sync_state.last_seq, EXCLUDED.last_seq)"));
        assert!(
            sql.contains("EXCLUDED.last_seq >= public.sync_state.last_seq"),
            "index_name 갱신에 last_seq 전진·동일 조건이 없음: {sql}"
        );
        assert!(sql.contains("ELSE public.sync_state.index_name END"));
    }

    #[test]
    fn reindex_count_reconciliation_740() {
        // 재색인 10건에서 따라잡기가 3건 지우고 2건 넣으면 9건이어야 한다.
        let mut net = 0i64;
        add_doc_delta(&mut net, 0, 3).unwrap();
        add_doc_delta(&mut net, 2, 0).unwrap();
        assert_eq!(net, -1);
        assert_eq!(check_reindex_count(10, net, 9).unwrap(), 9);
        assert_eq!(check_reindex_count(10, 5, 15).unwrap(), 15);
        assert_eq!(check_reindex_count(0, 0, 0).unwrap(), 0);
        for (reindexed, delta, es_count) in [(10, -1, 10), (10, -1, 8), (10, 0, -1), (1, -2, 0)] {
            assert!(
                check_reindex_count(reindexed, delta, es_count).is_err(),
                "건수 어긋남을 받아들임: reindexed={reindexed} delta={delta} es_count={es_count}"
            );
        }
        assert!(check_reindex_count(1, i64::MAX, i64::MAX).is_err());
    }

    #[test]
    fn prune_counts_740() {
        assert_eq!(
            parse_prune_counts(Some(&json!(4)), Some(&json!(13))).unwrap(),
            (4, 14)
        );
        assert_eq!(
            parse_prune_counts(Some(&json!(0)), Some(&json!(0))).unwrap(),
            (0, 1)
        );
        assert_eq!(
            parse_prune_counts(Some(&json!(1)), Some(&json!(i64::MAX - 1))).unwrap(),
            (1, i64::MAX)
        );
        for (deleted, up_to) in [
            (None, Some(json!(13))),
            (Some(json!(null)), Some(json!(13))),
            (Some(json!("4")), Some(json!(13))),
            (Some(json!(-1)), Some(json!(13))),
            (Some(json!(4)), None),
            (Some(json!(4)), Some(json!(null))),
            (Some(json!(4)), Some(json!("13"))),
            (Some(json!(4)), Some(json!(-1))),
            // kept_from_seq 넘침은 포화시키지 않고 오류로 낸다.
            (Some(json!(4)), Some(json!(i64::MAX))),
        ] {
            assert!(
                parse_prune_counts(deleted.as_ref(), up_to.as_ref()).is_err(),
                "정리 결과를 받아들임: deleted={deleted:?} up_to={up_to:?}"
            );
        }
    }

    #[test]
    fn arg_parsing_rejects_empty_duplicate_and_absorbed_options_740() {
        // 빈 consumer 와 중복·흡수·값 없음 (전역 옵션).
        for bad in [
            vec!["--consumer", "", "sync"],
            vec!["--consumer", "  ", "sync"],
            vec!["--consumer", "a", "--consumer", "b", "sync"],
            vec!["--es-url", "http://a", "--es-url", "http://b", "sync"],
            vec!["--consumer", "--es-url", "http://a", "sync"],
            vec!["sync", "--consumer"],
        ] {
            assert!(
                parse_global_args(&string_args(&bad)).is_err(),
                "전역 인자를 받아들임: {bad:?}"
            );
        }
        let global = parse_global_args(&string_args(&["--consumer", "c1", "sync"])).unwrap();
        assert_eq!(global.consumer, "c1");
        assert_eq!(global.rest, string_args(&["sync"]));
        let global = parse_global_args(&string_args(&["prune"])).unwrap();
        assert_eq!(global.consumer, "es-articles");

        // sync 옵션.
        for bad in [
            vec!["--target", "a", "--target", "b"],
            vec!["--batch-size", "10", "--batch-size", "20"],
            vec!["--target", "--batch-size", "10"],
            vec!["--batch-size", "--target", "articles"],
            vec!["--target"],
        ] {
            assert!(
                parse_sync_args(&string_args(&bad)).is_err(),
                "sync 인자를 받아들임: {bad:?}"
            );
        }
        let sync = parse_sync_args(&string_args(&[
            "--target",
            "articles_v2",
            "--batch-size",
            "50",
        ]))
        .unwrap();
        assert_eq!(sync.target, "articles_v2");
        assert_eq!(sync.batch_size, 50);

        // reindex 옵션.
        for bad in [
            vec!["--new-index", "articles_v2", "--new-index", "articles_v3"],
            vec!["--new-index", "articles_v2", "--drop-old", "--drop-old"],
            vec!["--new-index", "--alias", "articles"],
            vec!["--alias", "articles"],
            vec!["--new-index", "articles", "--alias", "articles"],
        ] {
            assert!(
                parse_reindex_args(&string_args(&bad)).is_err(),
                "reindex 인자를 받아들임: {bad:?}"
            );
        }
        let reindex = parse_reindex_args(&string_args(&[
            "--new-index",
            "articles_v2",
            "--alias",
            "articles",
            "--drop-old",
        ]))
        .unwrap();
        assert_eq!(reindex.new_index, "articles_v2");
        assert!(reindex.drop_old);

        // prune 옵션.
        for bad in [
            vec!["--keep-seq", "10", "--keep-seq", "20"],
            vec!["--keep-seq", "--keep-seq", "10"],
            vec!["--keep-seq"],
        ] {
            assert!(
                parse_prune_args(&string_args(&bad)).is_err(),
                "prune 인자를 받아들임: {bad:?}"
            );
        }
        assert_eq!(
            parse_prune_args(&string_args(&["--keep-seq", "10"])).unwrap(),
            Some(10)
        );
        assert_eq!(parse_prune_args(&[]).unwrap(), None);

        // 실행 진입점에서도 접속 전에 2 로 거부한다.
        assert_eq!(run(&string_args(&["--consumer", "", "sync"])), 2);
        assert_eq!(
            run(&string_args(&[
                "--consumer",
                "a",
                "--consumer",
                "b",
                "sync"
            ])),
            2
        );
        assert_eq!(
            run(&string_args(&["sync", "--target", "--batch-size", "10"])),
            2
        );
        assert_eq!(
            run(&string_args(&[
                "sync",
                "--target",
                "articles",
                "--target",
                "articles_v2"
            ])),
            2
        );
    }

    /// #911: 같은 consumer 로 두 과정이 겹쳐 돌면 한쪽의 늦은 bulk 가 삭제·교체된 문서를 되살린다.
    #[test]
    fn issue_911_sync_consumer_lock_excludes_second_process() {
        let c = format!("es-lock-test-911-{}", std::process::id());
        let l1 = try_acquire_consumer_lock(&c).unwrap().expect("첫 잠금");
        assert!(
            try_acquire_consumer_lock(&c).unwrap().is_none(),
            "다른 과정이 같은 consumer 동기화에 동시에 들어갈 수 있다"
        );
        drop(l1);
        assert!(try_acquire_consumer_lock(&c).unwrap().is_some());

        #[cfg(unix)]
        {
            let dir = std::env::temp_dir().join(format!("klaw_es_lock_sym_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let victim = dir.join("victim.txt");
            std::fs::write(&victim, b"keep").unwrap();
            let lock_p = consumer_lock_path_in(&dir, "sym-consumer");
            std::os::unix::fs::symlink(&victim, &lock_p).unwrap();
            assert!(open_lock_file_no_follow(&lock_p).is_err(), "심볼릭 링크 잠금 파일은 거부해야 함");
            assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
