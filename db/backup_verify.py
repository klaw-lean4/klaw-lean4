#!/usr/bin/env python3
"""PostgreSQL 백업 복원 무결성 검증 스크립트 (#147 2b).

살아 있는 원본 DB와 백업에서 복원한 임시 인스턴스를 비교한다:
1. 표별 행 수 (raw_doc, law, law_version, article, es_outbox)
2. 복원 DB의 raw_doc 표본 N개에서 sha256(xml) == hash 일치 여부
3. 시점 질의 K개의 결과 해시 일치 여부
"""
from __future__ import annotations

import argparse
import hashlib
import json
from typing import Any, Sequence

from pg_client import PgClient

TABLES = ("raw_doc", "law", "law_version", "article", "es_outbox")


def table_counts(pg: PgClient) -> dict[str, int]:
    out: dict[str, int] = {}
    for t in TABLES:
        out[t] = int(pg.query_scalar(f"SELECT count(*) FROM {t}") or 0)
    return out


def verify_raw_doc_hashes(pg: PgClient, sample_size: int = 1000) -> dict[str, Any]:
    """복원 DB에서 표본 raw_doc 의 sha256(xml) == hash 를 PostgreSQL 내장 sha256() 으로 확인한다."""
    rows = pg.query_json(
        "SELECT hash, encode(sha256(xml), 'hex') AS computed "
        f"FROM (SELECT hash, xml FROM raw_doc ORDER BY hash LIMIT {int(sample_size)}) s"
    )
    mismatches = [r["hash"] for r in rows if r["hash"] != r["computed"]]
    return {"checked": len(rows), "mismatches": len(mismatches), "bad_hashes": mismatches[:10]}


def point_in_time_digest(pg: PgClient, sample_laws: int = 10) -> dict[str, str]:
    """상위 sample_laws 개 법령의 대표 시행일 시점 질의 결과를 해시한다."""
    targets = pg.query_json(
        "SELECT law_id, to_char(effective, 'YYYY-MM-DD') AS eff "
        f"FROM law_version ORDER BY law_id, effective LIMIT {int(sample_laws)}"
    )
    digests: dict[str, str] = {}
    for t in targets:
        law_id = t["law_id"]
        eff = t["eff"]
        rows = pg.query_json(
            "SELECT mst, part, jo, jo_br, ord, md5(text) AS text_md5 "
            "FROM article "
            f"WHERE law_id = '{law_id.replace(chr(39), chr(39)*2)}' "
            f"AND valid @> date '{eff}' "
            "ORDER BY mst, part, jo, jo_br, ord"
        )
        payload = json.dumps(rows, sort_keys=True, ensure_ascii=False).encode("utf-8")
        digests[f"{law_id}@{eff}"] = hashlib.sha256(payload).hexdigest()
    return digests


def compare_instances(
    live_pg: PgClient,
    restored_pg: PgClient,
    hash_sample: int = 1000,
    pit_sample: int = 10,
) -> dict[str, Any]:
    live_counts = table_counts(live_pg)
    restored_counts = table_counts(restored_pg)
    counts_ok = live_counts == restored_counts

    hash_res = verify_raw_doc_hashes(restored_pg, sample_size=hash_sample)
    hashes_ok = hash_res["mismatches"] == 0

    live_pit = point_in_time_digest(live_pg, sample_laws=pit_sample)
    restored_pit = point_in_time_digest(restored_pg, sample_laws=pit_sample)
    pit_ok = live_pit == restored_pit

    ok = counts_ok and hashes_ok and pit_ok
    return {
        "ok": ok,
        "counts_ok": counts_ok,
        "live_counts": live_counts,
        "restored_counts": restored_counts,
        "hashes_ok": hashes_ok,
        "hash_check": hash_res,
        "pit_ok": pit_ok,
        "pit_checked": len(live_pit),
    }


def main(argv: Sequence[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="PostgreSQL 백업 복원 검증 (#147 2b)")
    ap.add_argument("--live-dsn", default="", help="원본 DB DSN")
    ap.add_argument("--live-psql", default="", help="원본 DB psql 명령")
    ap.add_argument("--restored-dsn", default="", help="복원 DB DSN")
    ap.add_argument("--restored-psql", default="", help="복원 DB psql 명령")
    ap.add_argument("--hash-sample", type=int, default=1000)
    ap.add_argument("--pit-sample", type=int, default=10)
    args = ap.parse_args(argv)

    with PgClient(dsn=args.live_dsn, psql_cmd=args.live_psql) as live_pg, PgClient(
        dsn=args.restored_dsn, psql_cmd=args.restored_psql
    ) as restored_pg:
        report = compare_instances(
            live_pg,
            restored_pg,
            hash_sample=args.hash_sample,
            pit_sample=args.pit_sample,
        )
    print(json.dumps(report, ensure_ascii=False))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
