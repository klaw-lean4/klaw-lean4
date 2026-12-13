#!/usr/bin/env python3
"""PostgreSQL es_outbox → Elasticsearch 한쪽 동기화기 및 전체 재색인기 (#147 3b).

- 증분 동기화(sync): es_outbox 에서 sync_state.last_seq 이후의 변경을 읽어 ES bulk 로 반영한다.
  실패하면 last_seq 를 올리지 않아 다음 실행 때 같은 자리부터 멱등 재시도한다.
- 전체 재색인(reindex): 새 색인(articles_v<판>)을 만들고 PG 전체 조문을 bulk 색인한 뒤,
  재색인 중 쌓인 outbox 만 따라잡고 별칭(articles)을 원자적으로 갈아탄다.
"""
from __future__ import annotations

import argparse
import json
from typing import Any, Sequence

from es_index import EsClient, article_row_to_es_doc
from pg_client import PgClient, sql_quote

_ARTICLES_BY_MST_SQL = """
SELECT
  a.mst, a.law_id, l.kind, l.level, v.name AS law_name,
  a.part, a.jo, a.jo_br, a.ord,
  to_char(v.promulgated, 'YYYY-MM-DD') AS promulgated,
  to_char(v.effective, 'YYYY-MM-DD') AS effective,
  a.valid::text AS valid,
  a.title, a.body, a.text
FROM article a
JOIN law_version v ON v.mst = a.mst
JOIN law l ON l.law_id = a.law_id
WHERE a.mst = {mst}
ORDER BY a.part, a.jo, a.jo_br, a.ord
"""

_ALL_ARTICLES_PAGE_SQL = """
SELECT
  a.mst, a.law_id, l.kind, l.level, v.name AS law_name,
  a.part, a.jo, a.jo_br, a.ord,
  to_char(v.promulgated, 'YYYY-MM-DD') AS promulgated,
  to_char(v.effective, 'YYYY-MM-DD') AS effective,
  a.valid::text AS valid,
  a.title, a.body, a.text
FROM article a
JOIN law_version v ON v.mst = a.mst
JOIN law l ON l.law_id = a.law_id
WHERE (a.mst, a.part, a.jo, a.jo_br, a.ord) > ({mst}, {part}, {jo}, {jo_br}, {ord})
ORDER BY a.mst, a.part, a.jo, a.jo_br, a.ord
LIMIT {limit}
"""


def _keyset_cursor(mst: str, part: str, jo: int, jo_br: int, ord_idx: int) -> str:
    """keyset 페이지네이션 커서를 SQL 튜플 리터럴로 만든다."""
    return f"({sql_quote(mst)}, {sql_quote(part)}, {int(jo)}, {int(jo_br)}, {int(ord_idx)})"


def _next_cursor(rows: Sequence[dict[str, Any]]) -> tuple[str, str, int, int, int]:
    """마지막 행을 다음 페이지 커서 튜플로 바꾼다."""
    last = rows[-1]
    return (str(last["mst"]), str(last["part"]), int(last["jo"]), int(last["jo_br"]), int(last.get("ord", 0)))


def get_last_seq(pg: PgClient, consumer: str) -> int:
    val = pg.query_scalar(
        f"SELECT last_seq FROM sync_state WHERE consumer = {sql_quote(consumer)}"
    )
    return int(val) if val is not None else 0


def set_sync_state(pg: PgClient, consumer: str, last_seq: int, index_name: str = "") -> None:
    pg.execute_script(
        "INSERT INTO sync_state (consumer, last_seq, index_name, updated_at) VALUES ("
        f"{sql_quote(consumer)}, {int(last_seq)}, {sql_quote(index_name)}, now()) "
        "ON CONFLICT (consumer) DO UPDATE SET "
        "last_seq = EXCLUDED.last_seq, "
        "index_name = CASE WHEN EXCLUDED.index_name <> '' THEN EXCLUDED.index_name ELSE sync_state.index_name END, "
        "updated_at = now();"
    )


def sync_outbox(
    pg: PgClient,
    es: EsClient,
    target_index: str,
    consumer: str = "es-articles",
    batch_size: int = 200,
    bulk_chunk: int = 500,
) -> dict[str, int]:
    """es_outbox 의 미반영 변경을 ES 로 동기화한다."""
    last_seq = get_last_seq(pg, consumer)
    events_processed = 0
    docs_upserted = 0
    docs_deleted = 0

    while True:
        rows = pg.query_json(
            "SELECT seq, mst, op FROM es_outbox "
            f"WHERE seq > {last_seq} ORDER BY seq ASC LIMIT {int(batch_size)}"
        )
        if not rows:
            break

        for ev in rows:
            seq = int(ev["seq"])
            mst = ev["mst"]
            op = ev["op"]

            if op == "delete":
                docs_deleted += es.delete_by_mst(target_index, mst)
            else:
                # upsert 전에 같은 mst의 옛 문서를 지워 키 변경·조문 감소로 남은 고아 문서를 막는다
                es.delete_by_mst(target_index, mst)
                art_rows = pg.query_json(_ARTICLES_BY_MST_SQL.format(mst=sql_quote(mst)))
                docs = [article_row_to_es_doc(r, sync_seq=seq) for r in art_rows]
                for i in range(0, len(docs), bulk_chunk):
                    docs_upserted += es.bulk_upsert(target_index, docs[i : i + bulk_chunk])

            last_seq = seq
            events_processed += 1
            set_sync_state(pg, consumer, last_seq, target_index)

    return {
        "events": events_processed,
        "upserted": docs_upserted,
        "deleted": docs_deleted,
        "last_seq": last_seq,
    }


def full_reindex(
    pg: PgClient,
    es: EsClient,
    new_index: str,
    alias: str = "articles",
    consumer: str = "es-articles",
    user_dictionary: str | None = None,
    page_size: int = 1000,
    drop_old: bool = False,
) -> dict[str, Any]:
    """새 색인 생성 → PG 전체 적재 → outbox 따라잡기 → 별칭 원자적 갈아타기."""
    # 시작 시점의 max(seq) 기록(재색인 중 들어온 변경은 뒤에서 따라잡음)
    start_seq = int(pg.query_scalar("SELECT COALESCE(max(seq), 0) FROM es_outbox") or 0)

    if not es.index_exists(new_index):
        es.create_index(new_index, user_dictionary=user_dictionary, refresh_interval="-1")

    # keyset 페이지네이션: 첫 페이지는 모든 행보다 앞선 sentinel 커서로 시작한다
    cursor = ("", "", -1, -1, -1)
    total_docs = 0
    while True:
        rows = pg.query_json(
            _ALL_ARTICLES_PAGE_SQL.format(
                mst=sql_quote(cursor[0]),
                part=sql_quote(cursor[1]),
                jo=cursor[2],
                jo_br=cursor[3],
                ord=cursor[4],
                limit=int(page_size),
            )
        )
        if not rows:
            break
        docs = [article_row_to_es_doc(r, sync_seq=start_seq) for r in rows]
        total_docs += es.bulk_upsert(new_index, docs)
        cursor = _next_cursor(rows)
        if len(rows) < page_size:
            break

    set_sync_state(pg, consumer, start_seq, new_index)
    # 재색인 중 쌓인 outbox 따라잡기
    catchup = sync_outbox(pg, es, new_index, consumer=consumer)

    es.set_refresh_interval(new_index, "30s")
    es.refresh(new_index)
    es_count = es.count(new_index)

    switched = es.switch_alias(alias, new_index, drop_old=drop_old)
    return {
        "new_index": new_index,
        "alias": alias,
        "reindexed_docs": total_docs,
        "catchup": catchup,
        "es_count": es_count,
        "switched": switched,
    }


def main(argv: Sequence[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="PG -> ES 동기화기 (#147 3b)")
    ap.add_argument("--dsn", default="", help="PostgreSQL DSN")
    ap.add_argument("--psql-cmd", default="", help="psql 실행 명령")
    ap.add_argument("--es-url", default="http://127.0.0.1:9200", help="Elasticsearch URL")
    ap.add_argument("--consumer", default="es-articles", help="sync_state consumer 이름")

    sub = ap.add_subparsers(dest="cmd", required=True)
    p_sync = sub.add_parser("sync", help="es_outbox 증분 동기화")
    p_sync.add_argument("--target", default="articles", help="대상 색인 또는 별칭")
    p_sync.add_argument("--batch-size", type=int, default=200)

    p_re = sub.add_parser("reindex", help="무중단 전체 재색인 + 별칭 갈아타기")
    p_re.add_argument("--new-index", required=True, help="새 색인 이름(예: articles_v1)")
    p_re.add_argument("--alias", default="articles")
    p_re.add_argument("--userdict", default=None, help="사용자 사전 경로(빈 문자열이면 미사용)")
    p_re.add_argument("--drop-old", action="store_true")

    args = ap.parse_args(argv)
    es = EsClient(args.es_url)
    with PgClient(dsn=args.dsn, psql_cmd=args.psql_cmd) as pg:
        if args.cmd == "sync":
            res = sync_outbox(pg, es, args.target, consumer=args.consumer, batch_size=args.batch_size)
        else:
            res = full_reindex(
                pg,
                es,
                args.new_index,
                alias=args.alias,
                consumer=args.consumer,
                user_dictionary=args.userdict,
                drop_old=args.drop_old,
            )
    print(json.dumps(res, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
