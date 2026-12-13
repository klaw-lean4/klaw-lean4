#!/usr/bin/env python3
"""Elasticsearch 색인 생성·문서 변환·별칭 무중단 갈아타기 (#147 3a).

외부 의존성 없이 Python 표준 라이브러리(urllib.request)만 사용한다.
앱은 실제 색인(articles_v<판>)이 아니라 별칭(articles)만 조회한다.
"""
from __future__ import annotations

import argparse
import copy
import json
import os
import re
import urllib.error
import urllib.request
from typing import Any, Sequence

TEMPLATE_PATH = os.path.join(os.path.dirname(os.path.abspath(__file__)), "es_index_template.json")
GANADA = "가나다라마바사아자차카타파하"
_RANGE_RX = re.compile(r"^([\[\(])([^,]*),([^\]\)]*)([\]\)])$")


def load_index_template(
    user_dictionary: str | None = None,
    refresh_interval: str = "30s",
) -> dict[str, Any]:
    """es_index_template.json 을 읽어 옵션에 맞게 조정한다."""
    with open(TEMPLATE_PATH, encoding="utf-8") as fh:
        tpl = json.load(fh)
    body = copy.deepcopy(tpl)
    body["settings"]["index"]["refresh_interval"] = refresh_interval
    tok = body["settings"]["analysis"]["tokenizer"]["ko_tok"]
    if user_dictionary is None:
        pass
    elif user_dictionary == "":
        tok.pop("user_dictionary", None)
    else:
        tok["user_dictionary"] = user_dictionary
    return body


def pg_daterange_to_es(pg_range: str) -> dict[str, str]:
    """PostgreSQL daterange 문자열('[2025-01-01,2026-01-01)')을 ES date_range 객체로 변환한다."""
    m = _RANGE_RX.match((pg_range or "").strip())
    if not m:
        raise ValueError(f"유효하지 않은 daterange 형식: {pg_range!r}")
    lo_inc, lo, hi, hi_inc = m.groups()
    out: dict[str, str] = {}
    if lo:
        out["gte" if lo_inc == "[" else "gt"] = lo
    if hi:
        out["lte" if hi_inc == "]" else "lt"] = hi
    return out


def make_doc_id(mst: str, part: str, jo: int, jo_br: int, ord_idx: int = 0) -> str:
    return f"{mst}:{part}:{jo}:{jo_br}:{ord_idx}"


def extract_paras_and_items(body: dict[str, Any]) -> tuple[list[int], list[str]]:
    """조문 body jsonb에서 항 번호 목록(paras)과 항.호.목 경로 목록(items)을 추출한다."""
    paras: list[int] = []
    items: list[str] = []
    for p in body.get("paras", []):
        pno = int(p.get("no", 0))
        if pno > 0:
            paras.append(pno)
        for it in p.get("items", []):
            code = int(it.get("no", 0))
            in_n, in_b = divmod(code, 1000)
            i_str = f"{in_n}의{in_b}" if in_b else str(in_n)
            path = f"{pno}.{i_str}" if pno > 0 else i_str
            items.append(path)
            for sub in it.get("subs", []):
                sno = int(sub.get("no", 0))
                if sno <= 0:
                    continue
                if sno <= len(GANADA):
                    items.append(f"{path}.{GANADA[sno - 1]}")
                else:
                    # GANADA(14개)를 넘는 목 번호는 숫자 경로로 남긴다
                    items.append(f"{path}.{sno}")
    return paras, items


def article_row_to_es_doc(row: dict[str, Any], sync_seq: int = 0) -> tuple[str, dict[str, Any]]:
    """PG 조인 행을 ES (_id, source_doc) 쌍으로 변환한다."""
    jo = int(row["jo"])
    jo_br = int(row.get("jo_br", 0))
    ord_idx = int(row.get("ord", 0))
    jo_label = f"제{jo}조" + (f"의{jo_br}" if jo_br else "")

    body = row.get("body") or {}
    if isinstance(body, str):
        body = json.loads(body)
    paras, items = extract_paras_and_items(body)

    doc_id = make_doc_id(row["mst"], row["part"], jo, jo_br, ord_idx)
    doc: dict[str, Any] = {
        "mst": row["mst"],
        "law_id": row["law_id"],
        "kind": row["kind"],
        "level": row["level"],
        "law_name": row["law_name"],
        "part": row["part"],
        "jo": jo,
        "jo_br": jo_br,
        "ord": ord_idx,
        "jo_label": jo_label,
        "paras": paras,
        "items": items,
        "effective": row["effective"],
        "valid": pg_daterange_to_es(row["valid"]),
        "title": row.get("title") or "",
        "text": row.get("text") or "",
        "sync_seq": int(sync_seq),
    }
    if row.get("promulgated"):
        doc["promulgated"] = row["promulgated"]
    return doc_id, doc


class EsClient:
    """표준 라이브러리 기반 최소 Elasticsearch REST 클라이언트."""

    def __init__(self, base_url: str, timeout: int = 60):
        self.base_url = base_url.rstrip("/")
        self.timeout = timeout

    def request(
        self,
        method: str,
        path: str,
        body: Any = None,
        content_type: str = "application/json",
    ) -> tuple[int, dict[str, Any]]:
        url = self.base_url + "/" + path.lstrip("/")
        data: bytes | None = None
        if body is not None:
            if isinstance(body, (bytes, bytearray)):
                data = bytes(body)
            elif isinstance(body, str):
                data = body.encode("utf-8")
            else:
                data = json.dumps(body, ensure_ascii=False).encode("utf-8")
        req = urllib.request.Request(url, data=data, method=method)
        if data is not None:
            req.add_header("Content-Type", content_type)
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                raw = resp.read().decode("utf-8")
                return resp.status, json.loads(raw) if raw else {}
        except urllib.error.HTTPError as e:
            raw = e.read().decode("utf-8", errors="replace")
            try:
                parsed = json.loads(raw)
            except json.JSONDecodeError:
                parsed = {"error": raw}
            return e.code, parsed

    def index_exists(self, index: str) -> bool:
        code, _ = self.request("HEAD", f"/{index}")
        return code == 200

    def create_index(
        self,
        index: str,
        user_dictionary: str | None = None,
        refresh_interval: str = "-1",
    ) -> dict[str, Any]:
        tpl = load_index_template(user_dictionary=user_dictionary, refresh_interval=refresh_interval)
        code, res = self.request("PUT", f"/{index}", tpl)
        if code not in (200, 201):
            raise RuntimeError(f"색인 생성 실패 ({index}, HTTP {code}): {res}")
        return res

    def set_refresh_interval(self, index: str, interval: str = "30s") -> dict[str, Any]:
        code, res = self.request("PUT", f"/{index}/_settings", {"index": {"refresh_interval": interval}})
        if code != 200:
            raise RuntimeError(f"refresh_interval 변경 실패 ({index}, HTTP {code}): {res}")
        return res

    def refresh(self, index: str) -> dict[str, Any]:
        code, res = self.request("POST", f"/{index}/_refresh")
        if code != 200:
            raise RuntimeError(f"refresh 실패 ({index}, HTTP {code}): {res}")
        return res

    def count(self, index: str) -> int:
        code, res = self.request("GET", f"/{index}/_count")
        if code != 200:
            raise RuntimeError(f"count 조회 실패 ({index}, HTTP {code}): {res}")
        return int(res.get("count", 0))

    def bulk_upsert(self, index: str, docs: Sequence[tuple[str, dict[str, Any]]]) -> int:
        if not docs:
            return 0
        lines: list[str] = []
        for doc_id, doc in docs:
            lines.append(json.dumps({"index": {"_index": index, "_id": doc_id}}, ensure_ascii=False))
            lines.append(json.dumps(doc, ensure_ascii=False))
        payload = "\n".join(lines) + "\n"
        code, res = self.request("POST", "/_bulk", payload, content_type="application/x-ndjson")
        if code != 200 or res.get("errors"):
            raise RuntimeError(f"bulk 색인 실패 (HTTP {code}): {str(res)[:500]}")
        return len(docs)

    def delete_by_mst(self, index: str, mst: str) -> int:
        code, res = self.request(
            "POST",
            f"/{index}/_delete_by_query",
            {"query": {"term": {"mst": mst}}},
        )
        if code != 200:
            raise RuntimeError(f"delete_by_query 실패 ({mst}, HTTP {code}): {res}")
        return int(res.get("deleted", 0))

    def get_alias_targets(self, alias: str) -> list[str]:
        code, res = self.request("GET", f"/_alias/{alias}")
        if code == 404:
            return []
        if code != 200:
            raise RuntimeError(f"별칭 조회 실패 ({alias}, HTTP {code}): {res}")
        return sorted(res.keys())

    def switch_alias(self, alias: str, new_index: str, drop_old: bool = False) -> dict[str, Any]:
        """단일 원자적 _aliases 요청으로 기존 별칭 대상에서 new_index 로 갈아탄다."""
        old_targets = [idx for idx in self.get_alias_targets(alias) if idx != new_index]
        actions: list[dict[str, Any]] = [
            {"remove": {"index": old, "alias": alias}} for old in old_targets
        ]
        actions.append({"add": {"index": new_index, "alias": alias}})
        code, res = self.request("POST", "/_aliases", {"actions": actions})
        if code != 200:
            raise RuntimeError(f"별칭 전환 실패 ({alias} -> {new_index}, HTTP {code}): {res}")
        if drop_old:
            for old in old_targets:
                self.request("DELETE", f"/{old}")
        return {"alias": alias, "removed": old_targets, "added": new_index, "response": res}

    def search(self, index_or_alias: str, query: dict[str, Any]) -> dict[str, Any]:
        code, res = self.request("POST", f"/{index_or_alias}/_search", query)
        if code != 200:
            raise RuntimeError(f"검색 실패 ({index_or_alias}, HTTP {code}): {res}")
        return res


def main(argv: Sequence[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="Elasticsearch 색인 생성 및 별칭 전환 도구 (#147 3a)")
    ap.add_argument("--es-url", default="http://127.0.0.1:9200", help="Elasticsearch URL")
    sub = ap.add_subparsers(dest="cmd", required=True)

    p_create = sub.add_parser("create", help="새 색인 생성")
    p_create.add_argument("--index", required=True, help="색인 이름(예: articles_v1)")
    p_create.add_argument("--userdict", default=None, help="사용자 사전 경로(빈 문자열이면 미사용)")
    p_create.add_argument("--refresh-interval", default="30s")

    p_switch = sub.add_parser("switch-alias", help="별칭 무중단 갈아타기")
    p_switch.add_argument("--alias", default="articles")
    p_switch.add_argument("--index", required=True, help="새 색인 이름")
    p_switch.add_argument("--drop-old", action="store_true", help="갈아탄 뒤 옛 색인 삭제")

    args = ap.parse_args(argv)
    es = EsClient(args.es_url)
    if args.cmd == "create":
        res = es.create_index(args.index, user_dictionary=args.userdict, refresh_interval=args.refresh_interval)
        print(json.dumps(res, ensure_ascii=False))
        return 0
    if args.cmd == "switch-alias":
        res = es.switch_alias(args.alias, args.index, drop_old=args.drop_old)
        print(json.dumps(res, ensure_ascii=False))
        return 0
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
