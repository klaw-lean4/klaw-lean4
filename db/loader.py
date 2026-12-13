#!/usr/bin/env python3
"""법령 XML 스냅샷 → PostgreSQL 적재기 (#147 2a).

ksem/klawc.py 의 parse_law_xml 을 그대로 사용해 파서를 중복하지 않는다.
같은 스냅샷을 몇 번 적재해도 같은 행이 나오는 멱등(idempotent) 적재를 보장한다.
"""
from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import os
import re
import sys
from collections import defaultdict
from dataclasses import dataclass, field
from typing import Any, Iterable, Sequence

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
KSEM_DIR = os.path.join(REPO_ROOT, "ksem")
if KSEM_DIR not in sys.path:
    sys.path.insert(0, KSEM_DIR)

try:
    from lxml import etree as ET
except ImportError:
    import xml.etree.ElementTree as ET  # type: ignore

import klawc
from pg_client import PgClient, sql_array_text, sql_quote

_DATE8_RX = re.compile(r"(\d{4})\D?(\d{2})\D?(\d{2})")
_PROMUL_DATE_TAGS = ("공포일자", "발령일자")
_PROMUL_NO_TAGS = ("공포번호", "발령번호")
_SERIAL_TAGS = ("법령일련번호", "행정규칙일련번호", "자치법규일련번호")


def parse_date(raw: str | None) -> dt.date | None:
    if not raw:
        return None
    m = _DATE8_RX.search(raw.strip())
    if not m:
        return None
    try:
        y, mo, d = int(m.group(1)), int(m.group(2)), int(m.group(3))
        if y < 1900 or y > 2200:
            return None
        return dt.date(y, mo, d)
    except ValueError:
        return None


def normalize_level(kind: str, raw_kind: str) -> str:
    """법종구분 문자열을 7단계 위계 이름으로 정규화한다."""
    rk = (raw_kind or "").strip()
    if kind == "admrul":
        return "행정규칙"
    if kind == "ordin":
        if "규칙" in rk:
            return "규칙"
        return "조례"
    # kind == "law"
    if "헌법" in rk:
        return "헌법"
    if "법률" in rk:
        return "법률"
    if "대통령령" in rk or "긴급명령" in rk or "긴급재정" in rk:
        return "대통령령"
    if "총리령" in rk or "부령" in rk or "규칙" in rk:
        return "총리령·부령"
    return rk or "법률"


def article_plain_text(art: dict[str, Any]) -> str:
    """조문 AST에서 검색용 평문을 결정적으로 조립한다."""
    parts: list[str] = []
    if art.get("text"):
        parts.append(art["text"].strip())
    for p in art.get("paras", []):
        if p.get("text"):
            parts.append(p["text"].strip())
        for it in p.get("items", []):
            if it.get("text"):
                parts.append(it["text"].strip())
            for sub in it.get("subs", []):
                if sub.get("text"):
                    parts.append(sub["text"].strip())
    return "\n".join(x for x in parts if x)


def format_daterange(start: dt.date, end: dt.date | None) -> str:
    if end is None:
        return f"[{start.isoformat()},)"
    return f"[{start.isoformat()},{end.isoformat()})"


@dataclass
class ArticleRow:
    mst: str
    law_id: str
    part: str
    jo: int
    jo_br: int
    ord: int
    effective: dt.date | None
    valid: str
    title: str
    body: dict[str, Any]
    text: str


@dataclass
class VersionRecord:
    mst: str
    law_id: str
    kind: str
    level: str
    name: str
    promulgated: dt.date | None
    promul_no: str
    effective: dt.date
    valid: str
    raw_hash: str
    fetched_on: dt.date
    raw_xml: bytes
    articles: list[ArticleRow] = field(default_factory=list)
    dup_articles: int = 0


def _first_text(el: Any, tags: Sequence[str]) -> str:
    for t in tags:
        x = el.find(t)
        if x is not None and x.text and x.text.strip():
            return x.text.strip()
    return ""


def extract_version_record(xml_path: str, kind: str, fetched_on: dt.date) -> VersionRecord:
    """XML 파일 하나를 klawc.parse_law_xml 로 읽어 VersionRecord 로 변환한다."""
    with open(xml_path, "rb") as fh:
        raw_xml = fh.read()
    raw_hash = hashlib.sha256(raw_xml).hexdigest()

    parsed = klawc.parse_law_xml(xml_path)
    root = ET.fromstring(raw_xml)
    info = None
    for t in klawc.INFO_TAGS:
        info = root.find(t)
        if info is not None:
            break
    if info is None:
        info = root

    stem = os.path.splitext(os.path.basename(xml_path))[0]
    serial = _first_text(info, _SERIAL_TAGS) or stem
    law_id = f"{kind}:{parsed['id']}"
    mst = f"{kind}:{serial}"
    promulgated = parse_date(_first_text(info, _PROMUL_DATE_TAGS))
    promul_no = _first_text(info, _PROMUL_NO_TAGS)
    effective = parse_date(parsed.get("effective")) or promulgated or fetched_on
    level = normalize_level(kind, parsed.get("kind", ""))
    name = parsed.get("name") or stem

    seen_counts: dict[tuple[str, int, int], int] = defaultdict(int)
    articles: list[ArticleRow] = []
    dup_count = 0

    for art in parsed.get("articles", []):
        code = int(art.get("code", 0))
        jo, jo_br = divmod(code, 1000)
        part = "본칙"
        key = (part, jo, jo_br)
        ord_idx = seen_counts[key]
        seen_counts[key] = ord_idx + 1
        if ord_idx > 0:
            dup_count += 1

        art_eff = parse_date(art.get("effective"))
        body_payload = {
            "code": code,
            "title": art.get("title", ""),
            "text": art.get("text", ""),
            "deleted": bool(art.get("deleted", False)),
            "paras": art.get("paras", []),
        }
        articles.append(
            ArticleRow(
                mst=mst,
                law_id=law_id,
                part=part,
                jo=jo,
                jo_br=jo_br,
                ord=ord_idx,
                effective=art_eff,
                valid=format_daterange(art_eff or effective, None),
                title=art.get("title", ""),
                body=body_payload,
                text=article_plain_text(art),
            )
        )

    return VersionRecord(
        mst=mst,
        law_id=law_id,
        kind=kind,
        level=level,
        name=name,
        promulgated=promulgated,
        promul_no=promul_no,
        effective=effective,
        valid=format_daterange(effective, None),
        raw_hash=raw_hash,
        fetched_on=fetched_on,
        raw_xml=raw_xml,
        articles=articles,
        dup_articles=dup_count,
    )


def assign_valid_ranges(records: list[VersionRecord]) -> list[VersionRecord]:
    """같은 law_id의 판본들을 시행일 순으로 정렬해 겹치지 않는 [eff_i, eff_{i+1}) 구간을 부여한다."""
    by_law: dict[str, list[VersionRecord]] = defaultdict(list)
    for rec in records:
        by_law[rec.law_id].append(rec)

    resolved: list[VersionRecord] = []
    for law_id in sorted(by_law):
        # 같은 시행일 판본이 둘 이상이면 공포일이 늦은 판을 이긴다(공포일 NULL 은 가장 앞으로).
        # mst 문자열 대결은 결정적이지 않으므로 최후 수단으로만 둔다.
        vers = sorted(by_law[law_id], key=lambda r: (r.effective, r.promulgated or dt.date.min, r.mst))
        # 같은 시행일 판본이 둘 이상이면 마지막 mst만 남긴다(EXCLUDE 위반 방지)
        deduped: list[VersionRecord] = []
        for v in vers:
            if deduped and deduped[-1].effective == v.effective:
                deduped[-1] = v
            else:
                deduped.append(v)

        for idx, v in enumerate(deduped):
            next_eff = deduped[idx + 1].effective if idx + 1 < len(deduped) else None
            v.valid = format_daterange(v.effective, next_eff)
            for a in v.articles:
                a_start = a.effective if (a.effective and a.effective >= v.effective) else v.effective
                if next_eff is not None and a_start >= next_eff:
                    a_start = v.effective
                a.valid = format_daterange(a_start, next_eff)
            resolved.append(v)
    return resolved


def discover_xml_files(raw_dir: str, kind: str) -> list[str]:
    """스냅샷 구조(<raw>/<kind>/body/*.xml) 또는 단순 디렉터리(<raw>/*.xml)에서 XML 목록을 결정적으로 찾는다."""
    candidates = [
        os.path.join(raw_dir, kind, "body"),
        os.path.join(raw_dir, kind),
        raw_dir,
    ]
    for d in candidates:
        if os.path.isdir(d):
            xmls = sorted(
                os.path.join(d, f)
                for f in os.listdir(d)
                if f.endswith(".xml") and os.path.isfile(os.path.join(d, f))
            )
            if xmls:
                return xmls
    return []


def _valid_range_sql(valid: str, law_id: str, mst: str) -> str:
    """daterange 리터럴을 INSERT 표현식으로 바꾼다.

    열린 구간([시행일,))은 그대로 넣으면 더 최신 판과 겹쳐 EXCLUDE 위반이 나므로,
    DB 안의 다음 판 시행일로 상한을 닫는 서브쿼리를 붙인다.
    다음 판이 없으면 서브쿼리는 NULL 이고 daterange(x, NULL) = [x,) 로 열린 구간이 유지된다.
    """
    v = (valid or "").strip()
    if v.startswith("[") and v.endswith(",)"):
        lower = v[1:-2].strip()
        return (
            f"daterange({sql_quote(lower)}::date, (SELECT effective FROM law_version "
            f"WHERE law_id = {sql_quote(law_id)} AND mst <> {sql_quote(mst)} "
            f"AND effective > {sql_quote(lower)}::date ORDER BY effective ASC LIMIT 1))"
        )
    return f"{sql_quote(v)}::daterange"


def build_load_sql(
    records: Sequence[VersionRecord],
    fetched_on: dt.date,
    kinds: Sequence[str],
    note: str = "",
) -> str:
    """VersionRecord 목록을 단일 트랜잭션 SQL로 직렬화한다."""
    lines: list[str] = ["BEGIN;"]

    total_files = len(records)
    total_laws = len({r.law_id for r in records})
    total_articles = sum(len(r.articles) for r in records)
    total_dups = sum(r.dup_articles for r in records)

    # 1. load_log 시작 기록 (PITR 목표 시각)
    lines.append(
        "WITH _log AS ("
        "INSERT INTO load_log (snap_date, kinds, status, note) "
        f"VALUES ({sql_quote(fetched_on.isoformat())}::date, {sql_array_text(kinds)}, 'running', {sql_quote(note)}) "
        "RETURNING id) SELECT id FROM _log;"
    )

    # 2. raw_doc (sha256 중복 제거)
    seen_hashes: set[str] = set()
    for r in records:
        if r.raw_hash in seen_hashes:
            continue
        seen_hashes.add(r.raw_hash)
        lines.append(
            "INSERT INTO raw_doc (hash, kind, fetched_on, xml) VALUES ("
            f"{sql_quote(r.raw_hash)}, {sql_quote(r.kind)}, "
            f"{sql_quote(r.fetched_on.isoformat())}::date, {sql_quote(r.raw_xml)}) "
            "ON CONFLICT (hash) DO NOTHING;"
        )

    # 3. law
    seen_laws: set[str] = set()
    for r in records:
        if r.law_id in seen_laws:
            continue
        seen_laws.add(r.law_id)
        lines.append(
            "INSERT INTO law (law_id, kind, level) VALUES ("
            f"{sql_quote(r.law_id)}, {sql_quote(r.kind)}, {sql_quote(r.level)}) "
            "ON CONFLICT (law_id) DO UPDATE SET level = EXCLUDED.level;"
        )

    # 4. law_version + 이전 열린 판 닫기 + article + es_outbox
    for r in records:
        eff_sql = f"{sql_quote(r.effective.isoformat())}::date"
        prom_sql = f"{sql_quote(r.promulgated.isoformat())}::date" if r.promulgated else "NULL"

        # 기존 DB에 같은 law_id의 이전 열린 판(effective < 새 effective)이 있으면 상한을 닫는다.
        lines.append(
            "UPDATE article SET valid = daterange(lower(valid), "
            f"{eff_sql}, '[)') "
            f"WHERE law_id = {sql_quote(r.law_id)} AND mst <> {sql_quote(r.mst)} "
            f"AND upper_inf(valid) AND lower(valid) < {eff_sql};"
        )
        lines.append(
            "UPDATE law_version SET valid = daterange(lower(valid), "
            f"{eff_sql}, '[)') "
            f"WHERE law_id = {sql_quote(r.law_id)} AND mst <> {sql_quote(r.mst)} "
            f"AND upper_inf(valid) AND effective < {eff_sql};"
        )

        lines.append(
            "INSERT INTO law_version (mst, law_id, name, promulgated, promul_no, effective, valid, raw_hash) VALUES ("
            f"{sql_quote(r.mst)}, {sql_quote(r.law_id)}, {sql_quote(r.name)}, "
            f"{prom_sql}, {sql_quote(r.promul_no)}, {eff_sql}, "
            f"{_valid_range_sql(r.valid, r.law_id, r.mst)}, {sql_quote(r.raw_hash)}) "
            "ON CONFLICT (mst) DO UPDATE SET "
            "name = EXCLUDED.name, promulgated = EXCLUDED.promulgated, "
            "promul_no = EXCLUDED.promul_no, effective = EXCLUDED.effective, "
            "valid = EXCLUDED.valid, raw_hash = EXCLUDED.raw_hash;"
        )

        # 같은 mst를 재적재할 때 옛 조문을 지우고 새 조문을 넣는다(멱등성)
        lines.append(f"DELETE FROM article WHERE mst = {sql_quote(r.mst)};")

        for a in r.articles:
            body_json = json.dumps(a.body, ensure_ascii=False, separators=(",", ":"))
            lines.append(
                "INSERT INTO article (mst, law_id, part, jo, jo_br, ord, valid, title, body, text) VALUES ("
                f"{sql_quote(a.mst)}, {sql_quote(a.law_id)}, {sql_quote(a.part)}, "
                f"{a.jo}, {a.jo_br}, {a.ord}, {_valid_range_sql(a.valid, a.law_id, a.mst)}, "
                f"{sql_quote(a.title)}, {sql_quote(body_json)}::jsonb, {sql_quote(a.text)});"
            )

        lines.append(
            f"INSERT INTO es_outbox (mst, op) VALUES ({sql_quote(r.mst)}, 'upsert');"
        )

    # 5. load_log 완료 갱신
    lines.append(
        "UPDATE load_log SET "
        f"finished_at = now(), files_loaded = {total_files}, laws_loaded = {total_laws}, "
        f"articles_loaded = {total_articles}, dup_articles = {total_dups}, status = 'ok' "
        "WHERE id = (SELECT max(id) FROM load_log);"
    )
    lines.append("COMMIT;")
    return "\n".join(lines) + "\n"


def load_directory(
    raw_dir: str,
    kinds: Sequence[str],
    fetched_on: dt.date,
    limit: int = 0,
) -> list[VersionRecord]:
    records: list[VersionRecord] = []
    for kind in kinds:
        files = discover_xml_files(raw_dir, kind)
        if limit > 0:
            files = files[:limit]
        for path in files:
            records.append(extract_version_record(path, kind, fetched_on))
    return assign_valid_ranges(records)


def main(argv: Sequence[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="법령 XML 스냅샷 → PostgreSQL 적재기 (#147)")
    ap.add_argument("--raw", required=True, help="스냅샷 디렉터리 또는 XML 디렉터리")
    ap.add_argument("--kinds", default="law", help="적재할 종류(쉼표 구분: law,admrul,ordin)")
    ap.add_argument("--date", default="", help="스냅샷 날짜(YYYY-MM-DD, 기본값: 디렉터리명 또는 오늘)")
    ap.add_argument("--limit", type=int, default=0, help="종류별 최대 파일 수(0=전체)")
    ap.add_argument("--dsn", default="", help="PostgreSQL DSN")
    ap.add_argument("--psql-cmd", default="", help="psql 실행 명령(예: 'docker exec -i pg psql -U postgres -d klaw')")
    ap.add_argument("--sql-out", default="", help="SQL 파일로만 출력(DB 실행 안 함)")
    ap.add_argument("--note", default="", help="load_log 비고")
    args = ap.parse_args(argv)

    kinds = [k.strip() for k in args.kinds.split(",") if k.strip()]
    fetched_on = parse_date(args.date) or parse_date(os.path.basename(os.path.normpath(args.raw))) or dt.date.today()

    records = load_directory(args.raw, kinds, fetched_on, limit=args.limit)
    sql = build_load_sql(records, fetched_on, kinds, note=args.note)

    if args.sql_out:
        with open(args.sql_out, "w", encoding="utf-8") as fh:
            fh.write(sql)
        print(
            f"SQL 작성 완료: {args.sql_out} "
            f"(files={len(records)}, articles={sum(len(r.articles) for r in records)}, "
            f"dups={sum(r.dup_articles for r in records)})"
        )
        return 0

    with PgClient(dsn=args.dsn, psql_cmd=args.psql_cmd) as pg:
        pg.execute_script(sql)
    print(
        f"적재 완료: files={len(records)}, laws={len({r.law_id for r in records})}, "
        f"articles={sum(len(r.articles) for r in records)}, "
        f"dups={sum(r.dup_articles for r in records)}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
