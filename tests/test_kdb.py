#!/usr/bin/env python3
"""법령 DB (PostgreSQL 원본 + Elasticsearch 검색) 단위·회귀 시험 (#147)."""
from __future__ import annotations

import datetime as dt
import http.server
import json
import os
import re
import sys
import tempfile
import threading
from typing import Any

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DB_DIR = os.path.join(REPO_ROOT, "db")
if DB_DIR not in sys.path:
    sys.path.insert(0, DB_DIR)

import backup_verify
import es_index
import es_sync
import es_userdict
import loader


def test_schema_sql() -> None:
    schema_path = os.path.join(DB_DIR, "schema.sql")
    with open(schema_path, encoding="utf-8") as fh:
        sql = fh.read()
    for token in (
        "CREATE EXTENSION IF NOT EXISTS btree_gist",
        "CREATE TABLE IF NOT EXISTS load_log",
        "CREATE TABLE IF NOT EXISTS raw_doc",
        "CREATE TABLE IF NOT EXISTS law",
        "CREATE TABLE IF NOT EXISTS law_version",
        "CREATE TABLE IF NOT EXISTS article",
        "CREATE TABLE IF NOT EXISTS es_outbox",
        "CREATE TABLE IF NOT EXISTS sync_state",
        "EXCLUDE USING gist (law_id WITH =, valid WITH &&)",
        "UNIQUE (mst, law_id)",
        "FOREIGN KEY (mst, law_id) REFERENCES law_version (mst, law_id)",
        "ord      int  NOT NULL DEFAULT 0",
        "PRIMARY KEY (mst, part, jo, jo_br, ord)",
    ):
        assert token in sql, f"schema.sql 누락: {token}"


def test_loader_samples_and_ranges() -> None:
    sample_dir = os.path.join(REPO_ROOT, "tests", "samples", "sample")
    recs = loader.load_directory(sample_dir, ["law"], dt.date(2026, 12, 9))
    assert len(recs) == 5, f"expected 5 laws, got {len(recs)}"
    assert all(r.law_id.startswith("law:") for r in recs)
    assert all(r.raw_hash and len(r.raw_hash) == 64 for r in recs)

    # 같은 law_id의 두 판본(시행일 다름) -> 겹치지 않는 [eff1, eff2), [eff2,)
    v1 = loader.VersionRecord(
        mst="law:1001",
        law_id="law:000001",
        kind="law",
        level="법률",
        name="시험법",
        promulgated=dt.date(2025, 1, 1),
        promul_no="20001",
        effective=dt.date(2025, 1, 1),
        valid="",
        raw_hash="a" * 64,
        fetched_on=dt.date(2026, 12, 9),
        raw_xml=b"<law/>",
        articles=[
            loader.ArticleRow("law:1001", "law:000001", "본칙", 1, 0, 0, None, "", "목적", {}, "제1조 목적"),
        ],
    )
    v2 = loader.VersionRecord(
        mst="law:1002",
        law_id="law:000001",
        kind="law",
        level="법률",
        name="시험법",
        promulgated=dt.date(2026, 1, 1),
        promul_no="21001",
        effective=dt.date(2026, 1, 1),
        valid="",
        raw_hash="b" * 64,
        fetched_on=dt.date(2026, 12, 9),
        raw_xml=b"<law2/>",
        articles=[
            loader.ArticleRow(
                "law:1002", "law:000001", "본칙", 1, 0, 0, dt.date(2026, 3, 1), "", "목적", {}, "제1조 개정"
            ),
        ],
    )
    resolved = loader.assign_valid_ranges([v2, v1])
    assert resolved[0].mst == "law:1001"
    assert resolved[0].valid == "[2025-01-01,2026-01-01)"
    assert resolved[0].articles[0].valid == "[2025-01-01,2026-01-01)"
    assert resolved[1].mst == "law:1002"
    assert resolved[1].valid == "[2026-01-01,)"
    # 조문시행일자가 판 시행일보다 늦으면 조문시행일자 사용
    assert resolved[1].articles[0].valid == "[2026-03-01,)"

    sql = loader.build_load_sql(resolved, dt.date(2026, 12, 9), ["law"], note="unit")
    assert "BEGIN;" in sql and "COMMIT;" in sql
    assert "INSERT INTO load_log" in sql
    assert "INSERT INTO raw_doc" in sql
    assert "INSERT INTO law_version" in sql
    assert "INSERT INTO article" in sql
    assert "INSERT INTO es_outbox" in sql


def test_loader_duplicate_articles_preserved() -> None:
    """원문 안에 같은 조문번호가 중복 출현해도 ord 순번으로 유실 없이 보존한다(#147 원문 대조)."""
    xml_text = """<?xml version="1.0" encoding="UTF-8"?>
<법령>
<기본정보><법령ID>999999</법령ID><법령명_한글>중복시험법</법령명_한글><법종구분>법률</법종구분><시행일자>20260101</시행일자></기본정보>
<조문>
<조문단위><조문번호>1</조문번호><조문여부>조문</조문여부><조문제목>목적</조문제목><조문내용>제1조(목적) 첫 번째.</조문내용></조문단위>
<조문단위><조문번호>1</조문번호><조문여부>조문</조문여부><조문제목>시행일</조문제목><조문내용>제1조(시행일) 두 번째.</조문내용></조문단위>
</조문>
</법령>
"""
    with tempfile.TemporaryDirectory() as td:
        p = os.path.join(td, "999999.xml")
        with open(p, "w", encoding="utf-8") as fh:
            fh.write(xml_text)
        rec = loader.extract_version_record(p, "law", dt.date(2026, 12, 9))
        assert len(rec.articles) == 2
        assert rec.dup_articles == 1
        assert [a.ord for a in rec.articles] == [0, 1]
        assert rec.articles[0].title == "목적"
        assert rec.articles[1].title == "시행일"


def test_es_userdict_deterministic() -> None:
    text = (
        '이 법에서 사용하는 용어의 뜻은 다음과 같다. '
        '1. "영업정지"란 허가를 정지하는 것을 말한다. '
        '2. "개인ㆍ법인사업자"라 함은 사업자를 말한다. '
        '「시험기본법」(이하 "시험법"이라 한다)에 따른다.'
    )
    terms = es_userdict.extract_terms_from_text(text)
    assert "영업정지" in terms
    assert "개인법인사업자" in terms  # 가운뎃점 제거
    assert "시험법" in terms

    with tempfile.TemporaryDirectory() as td:
        law_dir = os.path.join(td, "law")
        os.makedirs(law_dir)
        cat = os.path.join(law_dir, "catalog.jsonl")
        with open(cat, "w", encoding="utf-8") as fh:
            fh.write(json.dumps({"name": "10ㆍ27법난 피해자 지원법", "kind": "법률"}, ensure_ascii=False) + "\n")
            fh.write(json.dumps({"name": "시험시행규칙", "kind": "부령"}, ensure_ascii=False) + "\n")
        t1 = es_userdict.build_userdict(td, kinds=["law"], allowed_levels={"법률"}, scan_xml=False)
        t2 = es_userdict.build_userdict(td, kinds=["law"], allowed_levels={"법률"}, scan_xml=False)
        assert t1 == t2 == ["1027법난피해자지원법"]


def test_es_doc_conversion() -> None:
    assert es_index.pg_daterange_to_es("[2025-01-01,2026-01-01)") == {"gte": "2025-01-01", "lt": "2026-01-01"}
    assert es_index.pg_daterange_to_es("[2026-01-01,)") == {"gte": "2026-01-01"}
    assert es_index.pg_daterange_to_es("(2025-01-01,2025-12-31]") == {"gt": "2025-01-01", "lte": "2025-12-31"}

    row = {
        "mst": "law:1001",
        "law_id": "law:000001",
        "kind": "law",
        "level": "법률",
        "law_name": "시험법",
        "part": "본칙",
        "jo": 3,
        "jo_br": 2,
        "ord": 0,
        "promulgated": "2025-12-01",
        "effective": "2026-01-01",
        "valid": "[2026-01-01,)",
        "title": "신청",
        "body": {
            "paras": [
                {"no": 1, "text": "① 신청", "items": []},
                {
                    "no": 2,
                    "text": "② 예외",
                    "items": [{"no": 1000, "text": "1. 호", "subs": [{"no": 1, "text": "가. 목"}]}],
                },
            ]
        },
        "text": "제3조의2 신청",
    }
    doc_id, doc = es_index.article_row_to_es_doc(row, sync_seq=42)
    assert doc_id == "law:1001:본칙:3:2:0"
    assert doc["jo_label"] == "제3조의2"
    assert doc["paras"] == [1, 2]
    assert doc["items"] == ["2.1", "2.1.가"]
    assert doc["valid"] == {"gte": "2026-01-01"}
    assert doc["sync_seq"] == 42


class _MockEsState:
    def __init__(self) -> None:
        self.requests: list[tuple[str, str, Any]] = []
        self.aliases: dict[str, set[str]] = {"articles": {"articles_v1"}}
        self.indices: set[str] = {"articles_v1"}
        self.docs: dict[str, dict[str, dict[str, Any]]] = {"articles_v1": {}}
        self.fail_bulk = False


def _start_mock_es(state: _MockEsState):
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, fmt, *args):
            pass

        def _send(self, code: int, payload: Any) -> None:
            raw = json.dumps(payload).encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def do_HEAD(self):
            idx = self.path.lstrip("/")
            self.send_response(200 if idx in state.indices else 404)
            self.end_headers()

        def do_GET(self):
            if self.path.startswith("/_alias/"):
                alias = self.path.split("/_alias/", 1)[1]
                targets = state.aliases.get(alias, set())
                if not targets:
                    self._send(404, {"error": "not found"})
                else:
                    self._send(200, {t: {"aliases": {alias: {}}} for t in targets})
                return
            if self.path.endswith("/_count"):
                idx = self.path.lstrip("/").split("/")[0]
                self._send(200, {"count": len(state.docs.get(idx, {}))})
                return
            self._send(404, {})

        def do_PUT(self):
            length = int(self.headers.get("Content-Length", 0))
            body = json.loads(self.rfile.read(length).decode("utf-8")) if length else {}
            state.requests.append(("PUT", self.path, body))
            if self.path.endswith("/_settings"):
                self._send(200, {"acknowledged": True})
                return
            idx = self.path.lstrip("/")
            state.indices.add(idx)
            state.docs.setdefault(idx, {})
            self._send(200, {"acknowledged": True, "index": idx})

        def do_DELETE(self):
            idx = self.path.lstrip("/")
            state.indices.discard(idx)
            state.docs.pop(idx, None)
            self._send(200, {"acknowledged": True})

        def do_POST(self):
            length = int(self.headers.get("Content-Length", 0))
            raw = self.rfile.read(length).decode("utf-8") if length else ""
            if self.path == "/_bulk":
                state.requests.append(("POST", self.path, raw))
                if state.fail_bulk:
                    self._send(500, {"error": "injected failure"})
                    return
                lines = [ln for ln in raw.splitlines() if ln.strip()]
                for i in range(0, len(lines), 2):
                    meta = json.loads(lines[i])["index"]
                    doc = json.loads(lines[i + 1])
                    state.docs.setdefault(meta["_index"], {})[meta["_id"]] = doc
                self._send(200, {"errors": False, "items": []})
                return
            body = json.loads(raw) if raw else {}
            state.requests.append(("POST", self.path, body))
            if self.path == "/_aliases":
                for act in body.get("actions", []):
                    if "remove" in act:
                        a = act["remove"]
                        state.aliases.setdefault(a["alias"], set()).discard(a["index"])
                    if "add" in act:
                        a = act["add"]
                        state.aliases.setdefault(a["alias"], set()).add(a["index"])
                self._send(200, {"acknowledged": True})
                return
            if self.path.endswith("/_delete_by_query"):
                idx = self.path.lstrip("/").split("/")[0]
                mst = body["query"]["term"]["mst"]
                bucket = state.docs.get(idx, {})
                to_del = [k for k, v in bucket.items() if v.get("mst") == mst]
                for k in to_del:
                    del bucket[k]
                self._send(200, {"deleted": len(to_del)})
                return
            if self.path.endswith("/_refresh"):
                self._send(200, {"_shards": {"failed": 0}})
                return
            self._send(200, {"hits": {"total": {"value": 0}, "hits": []}})

    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    th = threading.Thread(target=srv.serve_forever, daemon=True)
    th.start()
    return srv, f"http://127.0.0.1:{srv.server_address[1]}"


class _FakePg:
    def __init__(self, outbox: list[dict[str, Any]], articles: list[dict[str, Any]]) -> None:
        self.outbox = outbox
        self.articles = articles
        self.sync_state: dict[str, int] = {}

    def query_scalar(self, sql: str) -> Any:
        if "FROM sync_state" in sql:
            return self.sync_state.get("es-articles")
        if "max(seq)" in sql:
            return max((r["seq"] for r in self.outbox), default=0)
        return 0

    def query_json(self, sql: str) -> list[dict[str, Any]]:
        if "FROM es_outbox" in sql:
            # WHERE seq > N
            after = int(sql.split("WHERE seq > ")[1].split()[0])
            return [r for r in self.outbox if r["seq"] > after]
        if "WHERE a.mst =" in sql:
            mst = sql.split("WHERE a.mst = '")[1].split("'")[0]
            return [a for a in self.articles if a["mst"] == mst]
        if "FROM article a" in sql:
            # keyset 페이지네이션: WHERE (a.mst, a.part, a.jo, a.jo_br, a.ord) > ('...', '...', n, n, n)
            m = re.search(r"\('([^']*)', '([^']*)', (-?\d+), (-?\d+), (-?\d+)\)", sql)
            if m:
                cursor = (m.group(1), m.group(2), int(m.group(3)), int(m.group(4)), int(m.group(5)))
                rows = [
                    a for a in self.articles
                    if (a["mst"], a["part"], int(a["jo"]), int(a["jo_br"]), int(a["ord"])) > cursor
                ]
            else:
                offset = int(sql.split("OFFSET ")[1].split()[0])
                rows = list(self.articles[offset:])
            rows.sort(key=lambda a: (a["mst"], a["part"], int(a["jo"]), int(a["jo_br"]), int(a["ord"])))
            limit = int(sql.split("LIMIT ")[1].split()[0])
            return rows[:limit]
        return []

    def execute_script(self, sql: str) -> None:
        if "INSERT INTO sync_state" in sql:
            # VALUES ('es-articles', 2, ...)
            part = sql.split("VALUES (")[1]
            seq = int(part.split(",")[1].strip())
            self.sync_state["es-articles"] = seq


def test_es_sync_and_alias_switch() -> None:
    state = _MockEsState()
    srv, url = _start_mock_es(state)
    try:
        es = es_index.EsClient(url)
        sample_art = {
            "mst": "law:1001",
            "law_id": "law:000001",
            "kind": "law",
            "level": "법률",
            "law_name": "시험법",
            "part": "본칙",
            "jo": 1,
            "jo_br": 0,
            "ord": 0,
            "promulgated": "2026-01-01",
            "effective": "2026-01-01",
            "valid": "[2026-01-01,)",
            "title": "목적",
            "body": {"paras": []},
            "text": "제1조 목적",
        }
        pg = _FakePg(
            outbox=[
                {"seq": 1, "mst": "law:1001", "op": "upsert"},
                {"seq": 2, "mst": "law:1001", "op": "delete"},
            ],
            articles=[sample_art],
        )

        # 실패 시 last_seq 가 오르지 않는지 확인
        state.fail_bulk = True
        try:
            es_sync.sync_outbox(pg, es, "articles_v1")  # type: ignore[arg-type]
            raise AssertionError("bulk 실패가 예외를 내야 함")
        except RuntimeError:
            pass
        assert pg.sync_state.get("es-articles", 0) == 0

        # 복구 후 정상 동기화(upsert -> delete)
        state.fail_bulk = False
        res = es_sync.sync_outbox(pg, es, "articles_v1")  # type: ignore[arg-type]
        assert res == {"events": 2, "upserted": 1, "deleted": 1, "last_seq": 2}
        assert pg.sync_state["es-articles"] == 2
        assert len(state.docs["articles_v1"]) == 0

        # 전체 재색인 + 별칭 원자적 갈아타기
        re_res = es_sync.full_reindex(pg, es, "articles_v2", alias="articles", user_dictionary="", drop_old=True)  # type: ignore[arg-type]
        assert re_res["reindexed_docs"] == 1
        assert state.aliases["articles"] == {"articles_v2"}
        assert "articles_v1" not in state.indices
    finally:
        srv.shutdown()


class _FakeBackupPg:
    def __init__(self, counts: dict[str, int], bad_hash: bool = False, pit_text: str = "abc") -> None:
        self.counts = counts
        self.bad_hash = bad_hash
        self.pit_text = pit_text

    def query_scalar(self, sql: str) -> Any:
        for t, c in self.counts.items():
            if f"FROM {t}" in sql:
                return c
        return 0

    def query_json(self, sql: str) -> list[dict[str, Any]]:
        if "encode(sha256(xml)" in sql:
            return [{"hash": "aaa", "computed": "bbb" if self.bad_hash else "aaa"}]
        if "FROM law_version" in sql:
            return [{"law_id": "law:1", "eff": "2026-01-01"}]
        if "FROM article" in sql:
            return [{"mst": "law:1", "part": "본칙", "jo": 1, "jo_br": 0, "ord": 0, "text_md5": self.pit_text}]
        return []


def test_backup_verify() -> None:
    counts = {t: 5 for t in backup_verify.TABLES}
    ok_res = backup_verify.compare_instances(_FakeBackupPg(counts), _FakeBackupPg(counts))  # type: ignore[arg-type]
    assert ok_res["ok"] is True

    bad_cnt = dict(counts, article=4)
    r1 = backup_verify.compare_instances(_FakeBackupPg(counts), _FakeBackupPg(bad_cnt))  # type: ignore[arg-type]
    assert r1["ok"] is False and r1["counts_ok"] is False

    r2 = backup_verify.compare_instances(_FakeBackupPg(counts), _FakeBackupPg(counts, bad_hash=True))  # type: ignore[arg-type]
    assert r2["ok"] is False and r2["hashes_ok"] is False

    r3 = backup_verify.compare_instances(_FakeBackupPg(counts), _FakeBackupPg(counts, pit_text="zzz"))  # type: ignore[arg-type]
    assert r3["ok"] is False and r3["pit_ok"] is False


def _sample_art(mst: str = "law:1001") -> dict[str, Any]:
    return {
        "mst": mst,
        "law_id": "law:000001",
        "kind": "law",
        "level": "법률",
        "law_name": "시험법",
        "part": "본칙",
        "jo": 1,
        "jo_br": 0,
        "ord": 0,
        "promulgated": "2026-01-01",
        "effective": "2026-01-01",
        "valid": "[2026-01-01,)",
        "title": "목적",
        "body": {"paras": []},
        "text": "제1조 목적",
    }


def test_loader_older_reload_closes_upper_bound() -> None:
    """더 오래된 판을 다시 적재할 때 새 판의 구간은 DB의 다음 판 시행일로 닫아야 한다(EXCLUDE 위반 방지)."""
    v_old = loader.VersionRecord(
        mst="law:1001",
        law_id="law:000001",
        kind="law",
        level="법률",
        name="구법",
        promulgated=dt.date(2024, 1, 1),
        promul_no="1",
        effective=dt.date(2025, 1, 1),
        valid="[2025-01-01,)",
        raw_hash="c" * 64,
        fetched_on=dt.date(2026, 12, 9),
        raw_xml=b"<law/>",
        articles=[
            loader.ArticleRow("law:1001", "law:000001", "본칙", 1, 0, 0, None, "[2025-01-01,)", "목적", {}, "제1조 목적"),
        ],
    )
    sql = loader.build_load_sql([v_old], dt.date(2026, 12, 9), ["law"])
    # 다음 판 시행일 서브쿼리로 상한을 닫아야 한다(law_version INSERT + article INSERT 둘 다)
    assert "ORDER BY effective ASC LIMIT 1)" in sql
    assert sql.count("ORDER BY effective ASC LIMIT 1)") >= 2
    assert "daterange('2025-01-01'::date, (SELECT effective FROM law_version" in sql
    # 열린 구간 리터럴을 그대로 INSERT 하면 안 된다
    assert "'[2025-01-01,)::daterange" not in sql


def test_loader_same_effective_prefers_later_promulgated() -> None:
    """같은 시행일 판본은 mst 문자열이 아니라 공포일(뒤에 공포된 판)로 결정적으로 고른다."""
    def mk(mst: str, prom: dt.date | None) -> loader.VersionRecord:
        return loader.VersionRecord(
            mst=mst,
            law_id="law:000002",
            kind="law",
            level="법률",
            name="시험법2",
            promulgated=prom,
            promul_no="1",
            effective=dt.date(2025, 3, 1),
            valid="",
            raw_hash="b" * 64,
            fetched_on=dt.date(2026, 12, 9),
            raw_xml=b"<law/>",
            articles=[],
        )

    # mst는 law:1002 가 크지만 공포일이 더 이르다 -> 공포일이 늦은 law:1001 이겨야 함
    a = mk("law:1002", dt.date(2024, 1, 1))
    b = mk("law:1001", dt.date(2025, 6, 1))
    resolved = loader.assign_valid_ranges([a, b])
    assert len(resolved) == 1
    assert resolved[0].mst == "law:1001", "공포일이 늦은 판이 남아야 함"

    # 공포일 NULL은 가장 앞으로 정렬(날짜 있는 판이 이김)
    c = mk("law:1000", None)
    d = mk("law:1003", dt.date(2020, 1, 1))
    resolved2 = loader.assign_valid_ranges([c, d])
    assert len(resolved2) == 1
    assert resolved2[0].mst == "law:1003"


def test_es_index_ganada_numeric_fallback() -> None:
    """14(가나다...)를 넘는 목 번호도 유실 없이 숫자 경로로 남긴다."""
    body = {
        "paras": [
            {
                "no": 1,
                "text": "① 본문",
                "items": [
                    {
                        "no": 1000,
                        "text": "1. 호",
                        "subs": [
                            {"no": 1, "text": "가. 목"},
                            {"no": 15, "text": "15. 목"},
                            {"no": 0, "text": "번호 없음"},
                        ],
                    }
                ],
            }
        ]
    }
    paras, items = es_index.extract_paras_and_items(body)
    assert paras == [1]
    # no=1000 은 1의 호로 분해되어 "1.1" 경로가 된다(test_es_doc_conversion 의 기존 계약과 동일)
    assert "1.1" in items
    assert "1.1.가" in items
    assert "1.1.15" in items, "14번째 넘는 목이 유실되면 안 됨"
    assert not any(x.endswith(".0") for x in items)


def test_es_userdict_no_comment_lines() -> None:
    """nori 사용자 사전 출력에 '#' 주석 줄이 있으면 안 된다(nori 가 주석 줄을 거부함)."""
    with tempfile.TemporaryDirectory() as td:
        out = os.path.join(td, "sub", "userdict.txt")
        n = es_userdict.write_userdict(["나라이", "가나다"], out)
        assert n == 2
        with open(out, encoding="utf-8") as fh:
            lines = fh.read().splitlines()
        assert lines == ["가나다", "나라이"]
        assert not any(ln.startswith("#") for ln in lines)


def test_es_sync_upsert_removes_stale_docs() -> None:
    """upsert 전에 같은 mst의 옛 문서를 지워 고아 문서(키 변경·조문 감소)가 남지 않게 한다."""
    state = _MockEsState()
    srv, url = _start_mock_es(state)
    try:
        es = es_index.EsClient(url)
        # 옛 키로 남은 고아 문서 시뮬레이션
        state.docs["articles_v1"]["law:1001:본칙:9:0:0"] = {"mst": "law:1001", "stale": True}
        pg = _FakePg(
            outbox=[{"seq": 1, "mst": "law:1001", "op": "upsert"}],
            articles=[_sample_art()],
        )
        res = es_sync.sync_outbox(pg, es, "articles_v1")  # type: ignore[arg-type]
        assert res["upserted"] == 1
        stale = [k for k, v in state.docs["articles_v1"].items() if v.get("stale")]
        assert not stale, f"고아 문서가 남아 있으면 안 됨: {stale}"
        assert "law:1001:본칙:1:0:0" in state.docs["articles_v1"]
    finally:
        srv.shutdown()


def test_full_reindex_uses_keyset_pagination() -> None:
    """전체 재색인은 OFFSET 대신 (mst, part, jo, jo_br, ord) keyset 페이지네이션을 쓴다."""
    assert "OFFSET" not in es_sync._ALL_ARTICLES_PAGE_SQL
    assert ") > (" in es_sync._ALL_ARTICLES_PAGE_SQL

    state = _MockEsState()
    srv, url = _start_mock_es(state)
    try:
        es = es_index.EsClient(url)
        arts = [_sample_art(mst=f"law:200{i}") for i in range(5)]
        pg = _FakePg(outbox=[], articles=arts)
        res = es_sync.full_reindex(pg, es, "articles_v2", page_size=2)  # type: ignore[arg-type]
        assert res["reindexed_docs"] == 5
        assert len(state.docs.get("articles_v2", {})) == 5
        assert state.docs["articles_v2"]["law:2004:본칙:1:0:0"]["mst"] == "law:2004"
    finally:
        srv.shutdown()


if __name__ == "__main__":
    test_schema_sql()
    test_loader_samples_and_ranges()
    test_loader_duplicate_articles_preserved()
    test_loader_older_reload_closes_upper_bound()
    test_loader_same_effective_prefers_later_promulgated()
    test_es_index_ganada_numeric_fallback()
    test_es_userdict_no_comment_lines()
    test_es_sync_upsert_removes_stale_docs()
    test_full_reindex_uses_keyset_pagination()
    test_es_userdict_deterministic()
    test_es_doc_conversion()
    test_es_sync_and_alias_switch()
    test_backup_verify()
    print("test_kdb: ALL OK")
