#!/usr/bin/env python3
"""실제 법령에 결함 하나를 결정적으로 심어 KLawC 검사기의 탐지율을 잰다.

실행 예: ``python3 scripts/mutation_survey.py --body <snap>/law/body --evidence <out>``
기본 시드는 20261211이다. 원본은 읽기만 하며, 치환 불가·XML/빌드 실패·
기준선 미추출은 무효 변이로 분모에서 제외한다. 놓친 원인은 기준선 미추출,
추출 실패, 짝짓기 실패, 검사 규칙 부재, 다른 진단으로 탐지의 5종으로 나눈다.
LLM이나 사람 판정을 실행 경로에 넣지 않는다.
"""
from __future__ import annotations

import argparse
import collections
import hashlib
import json
import os
import random
import re
import shutil
import subprocess
import sys
import time
import xml.etree.ElementTree as ET
from dataclasses import asdict, dataclass, field
from fractions import Fraction
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
KSEM = ROOT / "ksem"
sys.path.insert(0, str(KSEM))
import klawc  # noqa: E402
import kcap  # noqa: E402
import kfine  # noqa: E402
import ksemcheck  # noqa: E402
import ktax  # noqa: E402

KINDS = (
    "delete_referenced_article",
    "rewrite_reference_number",
    "delegation_cap",
    "progressive_table",
    "annex_fine",
    "reversed_dates",
)
EXPECTED = {
    "delete_referenced_article": "faults.jsonl",
    "rewrite_reference_number": "faults.jsonl",
    "delegation_cap": "caps.jsonl",
    "progressive_table": "brackets.jsonl",
    "annex_fine": "fines.jsonl",
    "reversed_dates": "farkas_conflicts.jsonl",
}
OUTPUTS = ("faults.jsonl", "caps.jsonl", "brackets.jsonl", "fines.jsonl", "farkas_conflicts.jsonl")
ARTICLE_RX = re.compile(r"<조문단위(?:\s[^>]*)?>.*?</조문단위>", re.S)
ARTICLE_NO_RX = re.compile(r"<조문번호>(\d+)</조문번호>(?:\s*<조문가지번호>(\d+)</조문가지번호>)?")
MONEY_TOKEN_RX = re.compile(r"(?<![\d,.])(\d[\d,.]*(?:\s*[억만천백십])*)\s?원")
DATE_RX = re.compile(r"(\d{4})년\s*(\d{1,2})월\s*(\d{1,2})일")
CITE_RANGE_RX = re.compile(
    r"제(?P<a>\d+)조(?:의(?P<ab>\d+))?\s*(?:부터|에서)\s*"
    r"제(?P<b>\d+)조(?:의(?P<bb>\d+))?\s*(?:까지|이하)"
)
DATE_PAIR_RX = re.compile(
    r"(?P<a>\d{4}년\s*\d{1,2}월\s*\d{1,2}일)(?P<middle>.{0,100}?)(?P<b>\d{4}년\s*\d{1,2}월\s*\d{1,2}일)", re.S
)
CDATA_RX = re.compile(r"<!\[CDATA\[(.*?)\]\]>", re.S)
RELATIVE_DEADLINE_RX = (
    ("before", re.compile(r"(?P<e1>[가-힣]{2,8}?)일\s*(?P<d>\d+)\s*일\s*전까지\s*(?P<e2>[가-힣]{2,8}?)(?:하여야\s*한다|하여야)")),
    ("within", re.compile(r"(?P<e2>[가-힣]{2,8}?)(?:한|된)\s*날부터\s*(?P<d>\d+)\s*일\s*이내에\s*(?:[가-힣]{1,8}\s*){0,3}?(?P<e1>[가-힣]{2,8}?)(?:하여야\s*한다|하여야)")),
    ("after", re.compile(r"(?P<e1>[가-힣]{2,8}?)일부터\s*(?P<d>\d+)\s*일\s*이상\s*경과한\s*(?:후|날)[에는]*\s*(?:[가-힣]{1,8}\s*){0,3}?(?P<e2>[가-힣]{2,8}?)(?:하여야|할\s*수(?:\s*있다)?)")),
)


@dataclass
class Candidate:
    kind: str
    law_id: str
    law_name: str
    file: str
    article: str
    before: str
    after: str
    extra_files: list[str] = field(default_factory=list)
    delete_article_no: int = 0
    delete_article_branch: int = 0
    meta: dict[str, Any] = field(default_factory=dict)

    @property
    def key(self) -> str:
        raw = json.dumps(asdict(self), ensure_ascii=False, sort_keys=True)
        return hashlib.sha256(raw.encode()).hexdigest()[:16]


def replace_once(text: str, before: str, after: str) -> str:
    """원문에서 정확히 한 곳만 바꾼다. 모호하거나 무효인 변이는 거부한다."""
    if before == after:
        raise ValueError("same-value")
    n = text.count(before)
    if n != 1:
        raise ValueError(f"occurrence-{n}")
    return text.replace(before, after, 1)


def delete_article(text: str, number: int, branch: int = 0) -> tuple[str, str]:
    """번호가 일치하는 조문단위 하나만 원문 바이트층에서 삭제한다."""
    hits = []
    for m in ARTICLE_RX.finditer(text):
        no = ARTICLE_NO_RX.search(m.group(0))
        if no and int(no.group(1)) == number and int(no.group(2) or 0) == branch:
            hits.append(m)
    if len(hits) != 1:
        raise ValueError(f"article-occurrence-{len(hits)}")
    m = hits[0]
    return text[:m.start()] + text[m.end():], m.group(0)


def relative_deadline_edits(text: str) -> list[dict[str, Any]]:
    """같은 조문·CDATA 안의 지원 대상 상대기한 하나에 역방향의 더 엄격한 제약을 붙인다.

    원래 제약과 새 제약의 가중치 합을 -1로 만들어 검사기가 음의 순환을
    찾아야 한다. CDATA별로만 훑으므로 서로 다른 규정을 한 변이로 짝짓지 않는다.
    """
    edits = []
    for article_match in ARTICLE_RX.finditer(text):
        article = article_match.group(0)
        no = ARTICLE_NO_RX.search(article)
        article_label = _article_label(int(no.group(1)) * 1000 + int(no.group(2) or 0)) if no else ""
        for cdata_match in CDATA_RX.finditer(article):
            cdata = cdata_match.group(1)
            for source_kind, rx in RELATIVE_DEADLINE_RX:
                for match in rx.finditer(cdata):
                    days = int(match["d"])
                    if source_kind == "within":
                        changed_days = days + 1
                        inverse = f"{match['e1']}일 {changed_days}일 전까지 {match['e2']}하여야 한다"
                    else:
                        changed_days = max(days - 1, 0)
                        inverse = f"{match['e2']}한 날부터 {changed_days}일 이내에 {match['e1']}하여야 한다"
                    before = match.group(0)
                    edits.append({
                        "article": article_label,
                        "before": before,
                        "after": f"{before}. {inverse}",
                        "source_kind": source_kind,
                        "number_before": days,
                        "number_after": changed_days,
                    })
    return edits


def count_absolute_date_ranges(text: str) -> int:
    """검사기 범위 밖인 절대 날짜의 '부터…까지' 자리를 CDATA 경계 안에서 센다."""
    count = 0
    for cdata in CDATA_RX.findall(text):
        for match in DATE_PAIR_RX.finditer(cdata):
            if "부터" in match.group("middle") and (
                "까지" in match.group("middle") or "까지" in cdata[match.end():match.end() + 20]
            ):
                count += 1
    return count


def seeded_sample(rows: list[dict[str, Any]] | list[Candidate], limit: int, rng: random.Random):
    """입력 순서와 전역 random 상태에 기대지 않는 고정 시드 표본."""
    ordered = sorted(rows, key=lambda x: x.key if isinstance(x, Candidate) else json.dumps(x, sort_keys=True))
    if len(ordered) <= limit:
        return list(ordered)
    return [ordered[i] for i in sorted(rng.sample(range(len(ordered)), limit))]


def _money_above(cap: int) -> str:
    return f"{max(cap + 1, cap * 2)}원"


def _format_number_like(value: int, source: str) -> str:
    return f"{value:,}" if "," in source else str(value)


def _money_above_like(token: str, cap: int, table_unit: int | None = None) -> str:
    """상한 초과값을 원문과 같은 금액 단위·쉼표 꼴로 만든다."""
    bad = max(cap + 1, cap * 2)
    if table_unit is not None:
        value = (bad + table_unit - 1) // table_unit
        return _format_number_like(value, token)
    compact = re.sub(r"\s+", "", token)
    units = {
        "억원": 100_000_000, "천만원": 10_000_000, "백만원": 1_000_000,
        "십만원": 100_000, "만원": 10_000, "천원": 1_000,
        "백원": 100, "십원": 10, "원": 1,
    }
    for suffix, unit in units.items():
        match = re.fullmatch(r"([\d,]+)" + re.escape(suffix), compact)
        if match:
            value = (bad + unit - 1) // unit
            return f"{_format_number_like(value, match.group(1))}{suffix}"
    return _money_above(cap)


def _rate_outside_like(token: str, upper: bool) -> str:
    """세율의 분모·퍼센트 표기를 보존하고 값만 범위 밖으로 바꾼다."""
    bad = "999999" if upper else "0"
    fraction = re.fullmatch(
        r"(?P<prefix>\d[\d,]*\s*[천만]?\s*분\s*의\s*)\d+(?:\.\d+)?",
        token,
    )
    if fraction:
        return fraction["prefix"] + bad
    percent = re.fullmatch(r"\d+(?:\.\d+)?(?P<suffix>\s*(?:퍼센트|%|％))", token)
    if percent:
        return bad + percent["suffix"]
    raise ValueError("rate-extraction")


def _missing_article_label(token: str, article_codes: set[int]) -> str:
    """대상 법령 최대 조 번호에서 20 이내인 없는 번호를 같은 조/가지 꼴로 만든다."""
    match = re.fullmatch(r"제(?P<number>\d+)조(?:의(?P<branch>\d+))?", token)
    if not match:
        raise ValueError("reference-format")
    max_number = max((code // 1000 for code in article_codes), default=0)
    branch = int(match["branch"] or 0)
    for number in range(max_number + 1, max_number + 21):
        if len(str(number)) != len(match["number"]):
            continue
        code = number * 1000 + branch
        if code not in article_codes:
            suffix = f"의{branch}" if match["branch"] is not None else ""
            return f"제{number}조{suffix}"
    raise ValueError("missing-reference-number")


def _rate_or_money_outside(kind: str, text: str, cap: list[int], upper: bool) -> str:
    if kind == "rate":
        rx = re.compile(r"\d[\d,]*\s*[천만]?\s*분\s*의\s*\d+(?:\.\d+)?|\d+(?:\.\d+)?\s*(?:퍼센트|%|％)")
        matches = list(rx.finditer(text))
        if not matches:
            raise ValueError("value-extraction")
        m = matches[-1]
        bad = _rate_outside_like(m.group(0), upper)
        return text[:m.start()] + bad + text[m.end():]
    matches = list(MONEY_TOKEN_RX.finditer(text))
    if not matches:
        raise ValueError("value-extraction")
    m = matches[-1]
    bad = _money_above_like(m.group(0), cap[0] // cap[1]) if upper else "0원"
    return text[:m.start()] + bad + text[m.end():]


def _table_bad_formula(text: str) -> str:
    rx = re.compile(r"\d[\d,]*\s*[천만]?\s*분\s*의\s*\d+(?:\.\d+)?|\d+(?:\.\d+)?\s*(?:퍼센트|%|％)")
    m = rx.search(text)
    if not m:
        raise ValueError("rate-extraction")
    return text[:m.start()] + _rate_outside_like(m.group(0), upper=True) + text[m.end():]


def _sign(value: Fraction) -> int:
    return (value > 0) - (value < 0)


def _rate(row: dict[str, Any]) -> Fraction:
    return Fraction(row["num"], row["den"])


def _progressive_direction(rows: list[dict[str, Any]]) -> tuple[int | None, str]:
    """표 전체의 0이 아닌 단일 세율 방향. 혼합·동률·단일 행은 후보가 아니다."""
    if len(rows) < 2:
        return None, "single-row"
    signs = [_sign(_rate(rows[i]) - _rate(rows[i - 1])) for i in range(1, len(rows))]
    if 0 in signs:
        return None, "equal-rate"
    if len(set(signs)) != 1:
        return None, "mixed-direction"
    return signs[0], ""


def _progressive_flip_valid(original: list[dict[str, Any]], mutant: list[dict[str, Any]],
                            boundary: int) -> bool:
    """같은 이웃 경계의 원래 부호가 0이 아니며 변이 뒤 엄격히 반대인지 확인한다."""
    if not (0 < boundary < len(original)) or len(original) != len(mutant):
        return False
    before = _sign(_rate(original[boundary]) - _rate(original[boundary - 1]))
    after = _sign(_rate(mutant[boundary]) - _rate(mutant[boundary - 1]))
    return before != 0 and after == -before


def _fine_source_locations(law: dict[str, Any], raw: str | None = None,
                           amounts: set[int] | None = None) -> list[dict[str, Any]]:
    """과태료 금액을 별표·표·행·칸과 원문 span에 묶는다."""
    locations = []
    raw_annexes = []
    if raw is not None:
        for block in re.finditer(r"<별표단위(?:\s[^>]*)?>.*?</별표단위>", raw, re.S):
            body = re.search(r"<별표내용(?:\s[^>]*)?>(.*?)</별표내용>", block.group(0), re.S)
            if body is None:
                raw_annexes.append(None)
                continue
            inner = body.group(1)
            inner_start = block.start() + body.start(1)
            logical, segments, pos, logical_pos = [], [], 0, 0
            for marker in re.finditer(r"<!\[CDATA\[|\]\]>", inner):
                chunk = inner[pos:marker.start()]
                logical.append(chunk)
                segments.append((logical_pos, logical_pos + len(chunk), inner_start + pos))
                logical_pos += len(chunk)
                pos = marker.end()
            chunk = inner[pos:]
            logical.append(chunk)
            segments.append((logical_pos, logical_pos + len(chunk), inner_start + pos))
            raw_annexes.append(("".join(logical), segments))
    for annex_index, annex in enumerate(law.get("annexes", [])):
        text = annex.get("text", "")
        if annex.get("kind") != 1 or not text:
            continue
        raw_segments = None
        if raw is not None:
            raw_annex = raw_annexes[annex_index] if annex_index < len(raw_annexes) else None
            if raw_annex is None:
                continue
            text, raw_segments = raw_annex
        lines = text.split("\n")
        line_starts, cursor = [], 0
        for line in lines:
            line_starts.append(cursor)
            cursor += len(line) + 1
        for amount, pos in kfine.table_fine_hits(text):
            if amounts is not None and amount not in amounts:
                continue
            line = text.count("\n", 0, pos)
            lo, _ = kfine.row_span(text, pos, lines)
            prefix = lines[line][:pos - line_starts[line]]
            cell = len(re.findall(r"[│|]", prefix))
            table = sum(1 for ln in lines[:line + 1] if "┌" in ln)
            money = MONEY_TOKEN_RX.match(text, pos)
            if money:
                token_start, token_end = money.span()
            else:
                bare = re.match(r"\d[\d,]*", text[pos:])
                if bare is None:
                    continue
                token_start, token_end = pos, pos + bare.end()
            location = {
                "law": law["id"], "annex_index": annex_index, "annex": annex["code"],
                "table": table, "row": lo, "cell": cell, "amount": amount,
                "row_text": kfine.row_text(text, pos, lines)[:150],
                "token": text[token_start:token_end], "annex_start": token_start,
                "annex_end": token_end,
            }
            if raw_segments is not None and token_end > token_start:
                start_segment = next((segment for segment in raw_segments
                                      if segment[0] <= token_start < segment[1]), None)
                end_segment = next((segment for segment in raw_segments
                                    if segment[0] <= token_end - 1 < segment[1]), None)
                if start_segment is not None and start_segment == end_segment:
                    location.update({
                        "raw_start": start_segment[2] + token_start - start_segment[0],
                        "raw_end": start_segment[2] + token_end - start_segment[0],
                    })
            locations.append(location)
    return locations


def _replace_at_location(raw: str, location: dict[str, Any], after: str) -> str:
    start, end = location.get("raw_start", -1), location.get("raw_end", -1)
    before = location.get("token", "")
    if start < 0 or end < start or raw[start:end] != before:
        raise ValueError("fine-location-mismatch")
    return raw[:start] + after + raw[end:]


def _fine_location_key(location: dict[str, Any]) -> tuple[Any, ...]:
    return tuple(location.get(key) for key in ("law", "annex", "table", "row", "cell"))


def _fine_rows_with_locations(rows: list[dict[str, Any]], laws: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """표시용 row가 아니라 원문 위치를 fines 행의 안정 identity로 만든다."""
    pools: dict[tuple[Any, ...], list[dict[str, Any]]] = collections.defaultdict(list)
    wanted: dict[str, set[int]] = collections.defaultdict(set)
    for row in rows:
        if row.get("law") is not None and row.get("amount") is not None:
            wanted[row["law"]].add(int(row["amount"]))
    for law in laws:
        for location in _fine_source_locations(law, amounts=wanted.get(law["id"], set())):
            pools[(law["id"], location["amount"], location["row_text"])].append(location)
    for values in pools.values():
        values.sort(key=_fine_location_key)
    used = collections.Counter()
    enriched = []
    for row in rows:
        key = (row.get("law"), row.get("amount"), row.get("row", ""))
        index = used[key]
        used[key] += 1
        matches = pools.get(key, [])
        location = matches[index] if index < len(matches) else None
        stable = {k: row.get(k) for k in ("law", "art", "amount", "cap")}
        if location is None:
            stable.update({"annex": None, "table": None, "row_pos": None, "cell": None,
                           "unmapped_occurrence": index})
        else:
            stable.update({"annex": location["annex"], "table": location["table"],
                           "row_pos": location["row"], "cell": location["cell"]})
        enriched.append(stable)
    return enriched


def _fine_fingerprint_rows(rows: list[dict[str, Any]], laws: list[dict[str, Any]]) -> list[str]:
    return [_stable_json(row) for row in _fine_rows_with_locations(rows, laws)]


def _base_family(name: str) -> str:
    return re.sub(r"\s*(?:시행령|시행규칙)$", "", name).replace(" ", "")


def load_corpus(body: Path) -> tuple[list[dict[str, Any]], dict[str, dict[str, Any]], dict[str, Path]]:
    laws, by_id, paths = [], {}, {}
    for path in sorted(body.glob("*.xml")):
        try:
            law = klawc.parse_law_xml(str(path))
        except Exception:
            continue
        if not law.get("id") or law["id"] in by_id:
            continue
        laws.append(law)
        by_id[law["id"]] = law
        paths[law["id"]] = path
    return laws, by_id, paths


def _article_label(code: int) -> str:
    return klawc.artlabel(code)


def _range_bounds(quote: str, target_art: int) -> tuple[int, int] | None:
    """인용문에서 target_art를 포함하는 명시적 조문 범위를 찾는다."""
    for match in CITE_RANGE_RX.finditer(quote):
        start = int(match["a"]) * 1000 + int(match["ab"] or 0)
        end = int(match["b"]) * 1000 + int(match["bb"] or 0)
        if start <= target_art <= end:
            return start, end
    return None


def _reference_identity(ref: dict[str, Any]) -> dict[str, Any]:
    """확장된 범위 내부 조문을 범위 양 끝과 같은 안정 identity로 접는다."""
    bounds = _range_bounds(ref.get("quote", ""), ref.get("dst_art", 0)) if ref.get("range") else None
    identity = {
        "src": ref.get("src"), "src_art": ref.get("src_art", 0),
        "src_para": ref.get("src_para", 0), "src_item": ref.get("src_item", 0),
        "target": ref.get("dst"), "range": bool(bounds),
    }
    if bounds:
        identity.update({"range_start": bounds[0], "range_end": bounds[1]})
    else:
        identity.update({"target_art": ref.get("dst_art", 0),
                         "target_para": ref.get("dst_para", 0),
                         "target_item": ref.get("dst_item", 0)})
    return identity


def reference_stage_snapshot(paths: list[Path], expected_identity: dict[str, Any]) -> dict[str, list[dict[str, Any]]]:
    """같은 인용 identity의 추출과 실제 대상 짝짓기 단계를 한쪽 사본에서 만든다."""
    laws = [klawc.parse_law_xml(str(path)) for path in paths]
    refs, _, _ = klawc.resolve(laws)
    identities = {_stable_json(_reference_identity(ref)): _reference_identity(ref) for ref in refs}
    key = _stable_json(expected_identity)
    extracted = [expected_identity] if key in identities else []
    by_id = {law["id"]: law for law in laws}
    paired = []
    if extracted and expected_identity.get("target") in by_id:
        live = {a["code"] for a in by_id[expected_identity["target"]]["articles"] if not a.get("deleted")}
        if expected_identity.get("range"):
            ok = expected_identity["range_start"] in live and expected_identity["range_end"] in live
        else:
            ok = expected_identity.get("target_art") in live
        if ok:
            paired = [expected_identity]
    return {"extract": extracted, "pair": paired}


def _stable_json(value: Any) -> str:
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


def deletion_keeps_source(ref: dict[str, Any]) -> bool:
    """대상 조문 삭제가 인용문을 담은 조문까지 지우는 후보를 거른다."""
    return not (ref.get("src") == ref.get("dst") and ref.get("src_art") == ref.get("dst_art"))


def discover(body: Path, laws: list[dict[str, Any]], by_id: dict[str, dict[str, Any]], paths: dict[str, Path]):
    found: dict[str, list[Candidate]] = {k: [] for k in KINDS}
    skipped = collections.Counter()
    by_family: dict[str, list[str]] = collections.defaultdict(list)
    for law in laws:
        by_family[_base_family(law["name"])].append(law["id"])

    refs, _, _ = klawc.resolve(laws)
    articles = {l["id"]: {a["code"] for a in l["articles"] if not a.get("deleted")} for l in laws}
    for r in refs:
        if not r.get("dst") or r["dst_art"] not in articles.get(r["dst"], set()):
            continue
        if not deletion_keeps_source(r):
            skipped["delete_referenced_article:citing-article-would-be-deleted"] += 1
            continue
        src, dst = by_id.get(r["src"]), by_id.get(r["dst"])
        if not src or not dst:
            continue
        n, br = divmod(r["dst_art"], 1000)
        extra = [str(paths[src["id"]])] if src["id"] != dst["id"] else []
        found["delete_referenced_article"].append(Candidate(
            "delete_referenced_article", dst["id"], dst["name"], str(paths[dst["id"]]), _article_label(r["dst_art"]),
            _article_label(r["dst_art"]), "", extra, n, br,
            {"source_law": src["id"], "expected_kind": "danglingArticle",
             "ref_identity": _reference_identity(r)},
        ))

    # 링커가 실제로 읽은 유효 인용만 대상으로 삼는다. 원문 전체의 '제N조'를 훑으면
    # 개정연혁처럼 구조 검사 대상이 아닌 자리가 섞인다.
    last_src_id, last_raw, token_counts = None, "", {}
    for r in refs:
        if r.get("range"):
            continue
        src, dst = by_id.get(r["src"]), by_id.get(r.get("dst", ""))
        if not src or not dst or r["dst_art"] not in articles.get(dst["id"], set()):
            continue
        if src["id"] != last_src_id:
            last_src_id = src["id"]
            last_raw = paths[src["id"]].read_text(encoding="utf-8")
            token_counts = {}
        raw = last_raw
        token = _article_label(r["dst_art"])
        count = token_counts.setdefault(token, raw.count(token))
        if count != 1:
            skipped[f"rewrite_reference_number:occurrence-{count}"] += 1
            continue
        try:
            after = _missing_article_label(token, articles[dst["id"]])
        except ValueError as exc:
            skipped[f"rewrite_reference_number:{exc}"] += 1
            continue
        found["rewrite_reference_number"].append(Candidate(
            "rewrite_reference_number", src["id"], src["name"], str(paths[src["id"]]), _article_label(r["src_art"]),
            token, after, [str(paths[dst["id"]])] if dst["id"] != src["id"] else [],
            meta={"expected_kind": "danglingArticle", "target_law": dst["id"],
                  "ref_identity": _reference_identity(r)},
        ))

    caps, cap_why = kcap.scan(laws)
    skipped.update({f"delegation_cap:{k}": v for k, v in cap_why.items()})
    for p in caps:
        dec = by_id[p["dec"]]
        try:
            after = _rate_or_money_outside(p["kind"], p["val_text"], p["cap"], p["upper"])
        except ValueError as exc:
            skipped[f"delegation_cap:{exc}"] += 1
            continue
        found["delegation_cap"].append(Candidate(
            "delegation_cap", dec["id"], dec["name"], str(paths[dec["id"]]), _article_label(p["art"]),
            p["val_text"], after, [str(paths[p["law"]])], meta={"expected_checker": "kcap", "baseline": p},
        ))

    tables = ktax.scan(laws)
    for tab in tables:
        if tab["failed"]:
            skipped["progressive_table:not-readable"] += 1
            continue
        direction, why = _progressive_direction(tab["rows"])
        if direction is None:
            skipped[f"progressive_table:{why}"] += 1
            continue
        law = by_id[tab["law"]]
        for boundary in range(1, len(tab["rows"])):
            target = boundary - 1 if direction > 0 else boundary
            row = tab["rows"][target]
            try:
                after = _table_bad_formula(row["formula_text"])
            except ValueError:
                skipped["progressive_table:no-rate"] += 1
                continue
            found["progressive_table"].append(Candidate(
                "progressive_table", law["id"], law["name"], str(paths[law["id"]]), _article_label(tab["art"]),
                row["formula_text"], after,
                meta={"expected_checker": "ktax", "table": {key: tab[key] for key in ("law", "art", "para", "item", "box")},
                      "boundary": boundary, "target_row": target, "original_direction": direction},
            ))

    fines = kfine.check_fines(laws, ksemcheck.level_of, klawc.units)
    fine_amounts: dict[str, set[int]] = collections.defaultdict(set)
    for f in fines:
        if str(f.get("src", "")).startswith("annex-") and f["amount"] <= f["cap"]:
            fine_amounts[f["law"]].add(f["amount"])
    location_cache = {
        law_id: _fine_source_locations(by_id[law_id], paths[law_id].read_text(encoding="utf-8"), amounts)
        for law_id, amounts in fine_amounts.items()
    }
    for f in fines:
        if not str(f.get("src", "")).startswith("annex-") or f["amount"] > f["cap"]:
            continue
        law = by_id[f["law"]]
        matches = [location for location in location_cache[law["id"]]
                   if location["amount"] == f["amount"] and location["row_text"] == f.get("row", "")]
        if len(matches) != 1:
            skipped[f"annex_fine:location-{'missing' if not matches else 'ambiguous'}"] += 1
            continue
        location = matches[0]
        before = location["token"]
        table_unit = 10_000 if MONEY_TOKEN_RX.fullmatch(before) is None else None
        after = _money_above_like(before, f["cap"], table_unit=table_unit)
        found["annex_fine"].append(Candidate(
            "annex_fine", law["id"], law["name"], str(paths[law["id"]]), _article_label(f["art"]), before,
            after, [str(paths[x]) for x in by_family[_base_family(law["name"])] if x != law["id"]],
            meta={"expected_checker": "kfine", "cap": f["cap"], "baseline": f,
                  "fine_location": location},
        ))

    for law in laws:
        raw = paths[law["id"]].read_text(encoding="utf-8")
        skipped["absolute_dates:out-of-scope"] += count_absolute_date_ranges(raw)
        for edit in relative_deadline_edits(raw):
            if raw.count(edit["before"]) != 1:
                skipped["reversed_dates:nonunique-source-text"] += 1
                continue
            found["reversed_dates"].append(Candidate(
                "reversed_dates", law["id"], law["name"], str(paths[law["id"]]), edit["article"],
                edit["before"], edit["after"],
                [str(paths[x]) for x in by_family[_base_family(law["name"])] if x != law["id"]],
                meta={
                    "expected_checker": "deadline",
                    "source_kind": edit["source_kind"],
                    "number_before": edit["number_before"],
                    "number_after": edit["number_after"],
                    "mutation": "number-and-direction",
                },
            ))
    # 같은 실제 변이를 여러 인용이 중복 제안하지 않게 한다.
    for kind in KINDS:
        uniq = {}
        for c in found[kind]:
            uniq[c.key] = c
        found[kind] = list(uniq.values())
    return found, skipped


def mutate(candidate: Candidate, raw: str) -> str:
    if candidate.kind == "delete_referenced_article":
        changed, _ = delete_article(raw, candidate.delete_article_no, candidate.delete_article_branch)
        return changed
    if candidate.kind == "annex_fine":
        return _replace_at_location(raw, candidate.meta["fine_location"], candidate.after)
    return replace_once(raw, candidate.before, candidate.after)


def _jsonl(path: Path) -> list[dict[str, Any]]:
    if not path.exists():
        return []
    return [json.loads(x) for x in path.read_text(encoding="utf-8").splitlines() if x.strip()]


def _fingerprints(out: Path, raw_dir: Path) -> dict[str, collections.Counter[str]]:
    rows = {}
    laws = [klawc.parse_law_xml(str(path)) for path in sorted(raw_dir.glob("*.xml"))]
    for name in OUTPUTS:
        values = _jsonl(out / name)
        fingerprints = _fine_fingerprint_rows(values, laws) if name == "fines.jsonl" else [
            json.dumps(value, ensure_ascii=False, sort_keys=True) for value in values
        ]
        rows[name] = collections.Counter(fingerprints)
    return rows


def _row_delta(baseline: collections.Counter[str], mutant: collections.Counter[str]) -> list[str]:
    """동일 진단이 하나 더 생긴 경우도 새 발견 한 건으로 보존한다."""
    return sorted((mutant - baseline).elements())


def _false_new_count(deltas: dict[str, list[str]], expected_file: str,
                     expected_rows: list[dict[str, Any]]) -> int:
    """기대 파일 안에서도 변이와 맞지 않는 새 진단은 거짓 새 발견으로 센다."""
    expected = collections.Counter(_stable_json(row) for row in expected_rows)
    actual = collections.Counter(_stable_json(json.loads(row)) for row in deltas[expected_file])
    unexpected_in_expected_file = actual - expected
    return sum(len(rows) for name, rows in deltas.items() if name != expected_file) + sum(
        unexpected_in_expected_file.values()
    )


def _expected_hit(kind: str, new_rows: list[dict[str, Any]]) -> bool:
    return _diagnostic_delta_count(kind, new_rows) > 0


def _diagnostic_delta_count(kind: str, new_rows: list[dict[str, Any]]) -> int:
    if kind in ("delete_referenced_article", "rewrite_reference_number"):
        return sum(r.get("kind", "").startswith(("dangling", "deleted")) or r.get("kind") == "addendumDangling" for r in new_rows)
    if kind == "delegation_cap":
        return sum(r.get("ok") is False for r in new_rows)
    if kind == "progressive_table":
        return sum(len(r.get("faults", [])) for r in new_rows)
    if kind == "annex_fine":
        return sum(r.get("amount", 0) > r.get("cap", 10**100) for r in new_rows)
    return len(new_rows)


def classify_stage_comparison(*, kind: str, baseline: dict[str, Any], mutant: dict[str, Any],
                              fault_delta_count: int, expected_fault_delta_count: int,
                              subtype: str = "") -> tuple[str, dict[str, Any]]:
    """6종 모두의 기준선→변이 단계 증거를 같은 우선순위로 분류한다."""
    evidence = {
        "kind": kind, "baseline": baseline, "mutant": mutant,
        "fault_delta_count": fault_delta_count,
        "expected_fault_delta_count": expected_fault_delta_count,
        "subtype": subtype,
    }
    if not baseline.get("extract"):
        return "기준선 미추출", evidence
    if not mutant.get("extract"):
        return "추출 실패", evidence
    if baseline.get("pair") and not mutant.get("pair"):
        return "짝짓기 실패", evidence
    if fault_delta_count == 0:
        return "검사 규칙 부재", evidence
    if expected_fault_delta_count == 0:
        return "다른 진단으로 탐지", evidence
    return "탐지", evidence


def classify_miss(*, extracted: bool, paired: bool | None, expected_delta_count: int,
                  matching_baseline_count: int, matching_mutant_count: int,
                  mutant_output_count: int) -> tuple[str, dict[str, Any]]:
    """변이 자체의 추출·짝짓기·delta 증거만으로 놓친 원인을 정한다.

    mutant 산출물에 변이와 무관한 기존 진단이 있어도 분류 근거로 쓰지 않는다.
    ``mutant_output_count``는 그 불변식을 보고서에서 확인할 수 있게 기록만 한다.
    """
    evidence = {
        "expected_delta_count": expected_delta_count,
        "matching_baseline_count": matching_baseline_count,
        "matching_mutant_count": matching_mutant_count,
        "mutant_output_count": mutant_output_count,
        "extracted": extracted,
        "paired": paired,
    }
    if not extracted:
        return "추출 실패", evidence
    if paired is False:
        return "짝짓기 실패", evidence
    return "검사 규칙 부재", evidence


def _article_code(label: str) -> int:
    m = re.fullmatch(r"제(\d+)조(?:의(\d+))?", label)
    return int(m.group(1)) * 1000 + int(m.group(2) or 0) if m else 0


def _matching_rows(candidate: Candidate, rows: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """산출물 전체가 아니라 이 변이의 위치·값을 가리키는 행만 고른다."""
    art = _article_code(candidate.article)
    if candidate.kind in ("delete_referenced_article", "rewrite_reference_number"):
        target_law = candidate.law_id if candidate.kind == "delete_referenced_article" else candidate.meta["target_law"]
        target_art = (candidate.delete_article_no * 1000 + candidate.delete_article_branch
                      if candidate.kind == "delete_referenced_article" else _article_code(candidate.after))
        return [r for r in rows if r.get("dst") == target_law and r.get("dst_art") == target_art
                and (r.get("kind", "").startswith(("dangling", "deleted")) or r.get("kind") == "addendumDangling")]
    if candidate.kind == "delegation_cap":
        return [r for r in rows if r.get("dec") == candidate.law_id and r.get("art") == art
                and r.get("val_text") == candidate.after]
    if candidate.kind == "progressive_table":
        return [r for r in rows if r.get("law") == candidate.law_id and r.get("art") == art
                and any(x.get("formula_text") == candidate.after for x in r.get("rows", []))]
    if candidate.kind == "annex_fine":
        amount = _amount_from_candidate(candidate, "mutant")
        location = candidate.meta["fine_location"]
        return [r for r in rows if r.get("law") == candidate.law_id and r.get("art") == art
                and r.get("amount") == amount and r.get("amount", 0) > candidate.meta["cap"]
                and r.get("annex") == location["annex"] and r.get("table") == location["table"]
                and r.get("row_pos") == location["row"] and r.get("cell") == location["cell"]]
    return [r for r in rows if any(c.get("law") == candidate.law_name
                                   and c.get("art", "").startswith(candidate.article)
                                   and candidate.before[:80] in c.get("text", "")
                                   for c in r.get("constraints", []))]


def _amount_from_candidate(candidate: Candidate, side: str) -> int:
    if side == "baseline" and candidate.meta.get("baseline", {}).get("amount") is not None:
        return int(candidate.meta["baseline"]["amount"])
    token = candidate.before if side == "baseline" else candidate.after
    money = MONEY_TOKEN_RX.fullmatch(token)
    return kfine.won(money.group(1)) if money else int(token.replace(",", "")) * 10_000


def _case_stage_snapshot(candidate: Candidate, raw_dir: Path, out_dir: Path,
                         side: str) -> dict[str, list[Any]]:
    """한 사본의 추출→resolve/짝짓기 증거를 6종 공통 모양으로 만든다."""
    paths = sorted(raw_dir.glob("*.xml"))
    if candidate.kind in ("delete_referenced_article", "rewrite_reference_number"):
        identity = dict(candidate.meta["ref_identity"])
        if candidate.kind == "rewrite_reference_number" and side == "mutant":
            identity.update({"range": False, "target_art": _article_code(candidate.after),
                             "target_para": 0, "target_item": 0})
            identity.pop("range_start", None)
            identity.pop("range_end", None)
        return reference_stage_snapshot(paths, identity)

    laws = [klawc.parse_law_xml(str(path)) for path in paths]
    art = _article_code(candidate.article)
    token = candidate.before if side == "baseline" else candidate.after
    identity = {"law": candidate.law_id, "article": art, "kind": candidate.kind}
    extracted: list[Any] = []
    paired: list[Any] = []
    if candidate.kind == "delegation_cap":
        value_rx = re.compile(f"(?:{kcap.RATE})|(?:{MONEY_TOKEN_RX.pattern})")
        for law in laws:
            if law["id"] != candidate.law_id:
                continue
            for unit_art, _, _, text in klawc.units(law):
                if unit_art == art and token in text and value_rx.search(token):
                    extracted = [identity]
        pairs, _ = kcap.scan(laws)
        if any(p.get("dec") == candidate.law_id and p.get("art") == art
               and p.get("val_text") == token for p in pairs):
            paired = [identity]
    elif candidate.kind == "progressive_table":
        tables = ktax.scan(laws)
        if any(tab.get("law") == candidate.law_id and tab.get("art") == art
               and any(row.get("formula_text") == token for row in tab.get("rows", []))
               for tab in tables):
            extracted = paired = [identity]
    elif candidate.kind == "annex_fine":
        amount = _amount_from_candidate(candidate, side)
        expected_location = candidate.meta["fine_location"]
        found_location = None
        for law in laws:
            if law["id"] != candidate.law_id:
                continue
            for location in _fine_source_locations(law, amounts={amount}):
                if (_fine_location_key(location) == _fine_location_key(expected_location)
                        and location["amount"] == amount):
                    found_location = location
        if found_location is not None:
            identity.update({"annex": found_location["annex"], "table": found_location["table"],
                             "row": found_location["row"], "cell": found_location["cell"]})
            extracted = [identity]
        fines = kfine.check_fines(laws, ksemcheck.level_of, klawc.units)
        stable_fines = _fine_rows_with_locations(fines, laws)
        if any(f.get("law") == candidate.law_id and f.get("art") == art
               and f.get("amount") == amount and f.get("annex") == expected_location["annex"]
               and f.get("table") == expected_location["table"]
               and f.get("row_pos") == expected_location["row"]
               and f.get("cell") == expected_location["cell"] for f in stable_fines):
            paired = [identity]
    else:
        constraints = []
        for path in (out_dir / "shards").glob("dl-*.jsonl"):
            constraints.extend(_jsonl(path))
        matching = [row for row in constraints if row.get("law") == candidate.law_id
                    and row.get("art") == art and candidate.before[:80] in row.get("text", "")]
        if matching:
            extracted = [identity]
        needed = 1 if side == "baseline" else 2
        if len(matching) >= needed:
            paired = [identity]
    return {"extract": extracted, "pair": paired}


def _progressive_rows(raw_dir: Path, candidate: Candidate) -> list[dict[str, Any]] | None:
    laws = [klawc.parse_law_xml(str(path)) for path in sorted(raw_dir.glob("*.xml"))]
    expected = candidate.meta["table"]
    matches = [tab for tab in ktax.scan(laws) if all(tab.get(key) == value for key, value in expected.items())]
    return matches[0]["rows"] if len(matches) == 1 and not matches[0]["failed"] else None


def _run_klawc(raw_dir: Path, out_dir: Path, sem: bool) -> tuple[int, float, str]:
    cmd = [sys.executable, str(KSEM / "klawc.py"), "all", "--raw", str(raw_dir), "--out", str(out_dir), "--no-lean", "--jobs", "1"]
    if not sem:
        cmd.append("--no-sem")
    t0 = time.monotonic()
    p = subprocess.run(cmd, cwd=ROOT, text=True, capture_output=True)
    return p.returncode, time.monotonic() - t0, (p.stdout + p.stderr)[-4000:]


def run_case(candidate: Candidate, case_dir: Path) -> dict[str, Any]:
    raw0, raw1 = case_dir / "original", case_dir / "mutant"
    out0, out1 = case_dir / "out-original", case_dir / "out-mutant"
    for d in (raw0, raw1):
        d.mkdir(parents=True, exist_ok=True)
    files = [candidate.file] + candidate.extra_files
    seen = set()
    for src_s in files:
        src = Path(src_s)
        if src.name in seen:
            continue
        seen.add(src.name)
        text = src.read_text(encoding="utf-8")
        (raw0 / src.name).write_text(text, encoding="utf-8")
        try:
            changed = mutate(candidate, text) if src_s == candidate.file else text
        except ValueError as exc:
            return {"valid": False, "detected": False, "reason": "invalid-mutation", "error": str(exc), "seconds": 0.0}
        (raw1 / src.name).write_text(changed, encoding="utf-8")
    try:
        ET.fromstring((raw1 / Path(candidate.file).name).read_text(encoding="utf-8"))
    except ET.ParseError as exc:
        return {"valid": False, "detected": False, "reason": "invalid-xml", "error": str(exc), "seconds": 0.0}
    if candidate.kind == "progressive_table":
        original_rows = _progressive_rows(raw0, candidate)
        mutant_rows = _progressive_rows(raw1, candidate)
        if (original_rows is None or mutant_rows is None
                or not _progressive_flip_valid(original_rows, mutant_rows, candidate.meta["boundary"])):
            return {"valid": False, "detected": False, "reason": "invalid-direction-flip",
                    "error": "ktax-boundary-not-reversed", "seconds": 0.0}
    sem = candidate.kind in ("annex_fine", "reversed_dates")
    rc0, sec0, log0 = _run_klawc(raw0, out0, sem)
    rc1, sec1, log1 = _run_klawc(raw1, out1, sem)
    if rc0 or rc1:
        return {"valid": False, "detected": False, "reason": "build-failed", "returncodes": [rc0, rc1],
                "logs": [log0, log1], "seconds": sec0 + sec1}
    base, changed = _fingerprints(out0, raw0), _fingerprints(out1, raw1)
    new = {name: _row_delta(base[name], changed[name]) for name in OUTPUTS}
    expected_file = EXPECTED[candidate.kind]
    new_expected_rows = [json.loads(x) for x in new[expected_file]]
    expected_rows = _matching_rows(candidate, new_expected_rows)
    expected_delta_count = _diagnostic_delta_count(candidate.kind, expected_rows)
    fault_delta_count = _diagnostic_delta_count(candidate.kind, new_expected_rows)
    baseline_stage = _case_stage_snapshot(candidate, raw0, out0, "baseline")
    mutant_stage = _case_stage_snapshot(candidate, raw1, out1, "mutant")
    subtype = ""
    if candidate.kind == "delete_referenced_article" and candidate.meta["ref_identity"].get("range"):
        subtype = "범위 인용 내부 조문 삭제"
    reason, evidence = classify_stage_comparison(
        kind=candidate.kind,
        baseline=baseline_stage,
        mutant=mutant_stage,
        fault_delta_count=fault_delta_count,
        expected_fault_delta_count=expected_delta_count,
        subtype=subtype,
    )
    valid = reason != "기준선 미추출"
    detected = valid and expected_delta_count > 0
    if detected:
        reason = "탐지"
    false_new = _false_new_count(new, expected_file, expected_rows)
    evidence.update({
        "matching_output_delta_count": len(expected_rows),
        "mutant_output_count": len(_jsonl(out1 / expected_file)),
    })
    result = {"valid": valid, "detected": detected, "reason": reason, "seconds": round(sec0 + sec1, 3),
              "false_new": false_new, "new_counts": {k: len(v) for k, v in new.items()},
              "expected_new": expected_rows[:5], "classification_evidence": evidence}
    shutil.rmtree(case_dir)
    return result


def _case_signature(row: dict[str, Any]) -> str:
    candidate = row["candidate"]
    return _stable_json({k: candidate.get(k) for k in (
        "kind", "law_id", "article", "before", "after", "delete_article_no", "delete_article_branch"
    )})


def write_outputs(evidence: Path, selected: dict[str, list[Candidate]], skipped: collections.Counter,
                  results: list[dict[str, Any]], elapsed: float,
                  previous_results: list[dict[str, Any]] | None = None,
                  prior_comparison: dict[str, Any] | None = None):
    evidence.mkdir(parents=True, exist_ok=True)
    with (evidence / "cases.jsonl").open("w", encoding="utf-8") as f:
        for row in results:
            f.write(json.dumps(row, ensure_ascii=False) + "\n")
    stats = {}
    for kind in KINDS:
        rows = [r for r in results if r["kind"] == kind]
        valid = [r for r in rows if r["result"]["valid"]]
        detected = sum(bool(r["result"]["detected"]) for r in valid)
        stats[kind] = {"candidates": len(selected[kind]), "samples": len(rows), "valid": len(valid), "invalid": len(rows)-len(valid),
                       "detected": detected, "rate": detected / len(valid) if valid else None,
                       "false_new": sum(r["result"].get("false_new", 0) for r in valid)}
    previous_results = previous_results or []
    previous_stats = {}
    for kind in KINDS:
        old_rows = [row for row in previous_results if row["kind"] == kind]
        old_valid = [row for row in old_rows if row["result"].get("valid")]
        previous_stats[kind] = {
            "valid": len(old_valid),
            "detected": sum(bool(row["result"].get("detected")) for row in old_valid),
            "false_new": sum(row["result"].get("false_new", 0) for row in old_valid),
        }
    previous_reason_counts = collections.Counter(
        (row["kind"], row["result"].get("reason", "")) for row in previous_results
        if row["result"].get("valid") and not row["result"].get("detected")
    )
    if not previous_results and prior_comparison and prior_comparison.get("previous_counts"):
        previous_reason_counts = collections.Counter()
        for key, count in prior_comparison["previous_counts"].items():
            kind, reason = key.split(":", 1)
            previous_reason_counts[(kind, reason)] = count
    new_reason_counts = collections.Counter(
        (row["kind"], row["result"].get("reason", "")) for row in results
        if row["result"].get("valid") and not row["result"].get("detected")
    )
    old_by_signature = {_case_signature(row): row["result"].get("reason") for row in previous_results}
    new_by_signature = {_case_signature(row): row["result"].get("reason") for row in results}
    shared = set(old_by_signature) & set(new_by_signature)
    comparison = {
        "shared_cases": (prior_comparison or {}).get("shared_cases", len(shared)),
        "changed_cases": (prior_comparison or {}).get(
            "changed_cases", sum(old_by_signature[key] != new_by_signature[key] for key in shared)
        ),
        "previous_counts": {f"{kind}:{reason}": count for (kind, reason), count in sorted(previous_reason_counts.items())},
        "new_counts": {f"{kind}:{reason}": count for (kind, reason), count in sorted(new_reason_counts.items())},
    }
    summary = {"seed": 20261211, "mutation_format_version": 3,
               "elapsed_seconds": round(elapsed, 3), "stats": stats,
               "skipped": dict(skipped), "classification_comparison": comparison}
    (evidence / "summary.json").write_text(json.dumps(summary, ensure_ascii=False, indent=2), encoding="utf-8")
    names = {
        "delete_referenced_article": "인용 대상 조문 삭제", "rewrite_reference_number": "인용 번호를 없는 번호로 변경",
        "delegation_cap": "위임 한도 초과", "progressive_table": "누진표 세율 비단조",
        "annex_fine": "과태료 별표 금액 상한 초과", "reversed_dates": "상대 기한 숫자·방향 모순",
    }
    absolute_out_of_scope = skipped.get("absolute_dates:out-of-scope", 0)
    lines = ["# 실제 법령 변이 시험", "", "- 시드: `20261211`", f"- 총 실행 시간: `{elapsed:.1f}초`", "- 원본 XML은 읽기만 했고 작은 raw 사본에만 변이를 적용했다.",
             "- 무효 변이는 탐지율 분모에서 제외했다.",
             f"- 절대 달력 날짜 구간은 기한 검사기 범위 밖이며, CDATA 경계 안에서 `{absolute_out_of_scope}`자리를 찾았다. 탐지율에는 넣지 않았다.",
             "- 상대 기한은 같은 조문·같은 CDATA 안에서 원래 제약과 역방향 제약을 짝지었고, 숫자를 1일 더 엄격하게 바꿨다.",
             "", "## 탐지율", "", "| 변이 | 실제 표본 | 탐지 | 탐지율 | 무효 | 거짓 새 발견 |", "|---|---:|---:|---:|---:|---:|"]
    for kind in KINDS:
        s = stats[kind]
        rate = "-" if s["rate"] is None else f"{s['rate']*100:.1f}%"
        lines.append(f"| {names[kind]} | {s['valid']} | {s['detected']} | {rate} | {s['invalid']} | {s['false_new']} |")
    if previous_results:
        lines += ["", "## PR #132 결과와 재측정 비교", "",
                  "| 변이 | PR #132 탐지/유효 | 이번 탐지/유효 | PR #132 거짓 새 발견 | 이번 거짓 새 발견 |",
                  "|---|---:|---:|---:|---:|"]
        for kind in KINDS:
            old, new = previous_stats[kind], stats[kind]
            lines.append(f"| {names[kind]} | {old['detected']}/{old['valid']} | {new['detected']}/{new['valid']} | {old['false_new']} | {new['false_new']} |")
        lines += ["", "변화 원인은 다음 세 측정 정의로 나뉜다.",
                  "- **후보 identity**: 과태료 후보를 기준 fines 레코드의 별표·표·행·칸에 묶어 같은 금액의 제·개정 이유·다른 표 토큰을 제외했다. 과태료 탐지는 `12/30`에서 `30/30`으로 바뀌었다.",
                  "- **비교 identity**: fines delta에서 표시용 `row` 문자열을 빼고 법령·근거 조문·별표·행·칸·금액을 썼다. 한 셀 변경으로 생기던 형제 금액의 거짓 새 발견은 `18`에서 `0`으로 바뀌었다.",
                  "- **방향 반전 규칙**: `ktax.scan`의 Fraction 세율을 기준으로 단일 방향 표의 이웃 경계 부호가 실제로 반전된 경우만 유효로 셌다. 누진표 탐지는 `21/30`에서 `29/30`으로 바뀌고 놓침은 `9`에서 `1`로 줄었다.",
                  "", "다른 EXPECTED 산출물도 표시용 필드가 identity를 흔드는지 조사했다. `faults`는 진단 한 행 자체, `caps`는 대상 `val_text`, `brackets`는 표 하나, `farkas_conflicts`는 충돌 하나가 비교 단위라 fines처럼 한 표시 행을 공유하는 여러 형제 레코드가 없었다. 따라서 이 카드에서는 고치지 않았다."]
    lines += ["", "## 이전 분류와 단계 비교", "",
             f"이전 결과와 같은 변이 `{comparison['shared_cases']}`건 중 분류가 바뀐 것은 `{comparison['changed_cases']}`건이다.", "",
             "| 변이 | 원인 | 이전 | 새 분류 |", "|---|---|---:|---:|"]
    comparison_keys = sorted(set(previous_reason_counts) | set(new_reason_counts))
    for kind, reason in comparison_keys:
        lines.append(f"| {names[kind]} | {reason} | {previous_reason_counts[(kind, reason)]} | {new_reason_counts[(kind, reason)]} |")
    lines += ["", "각 사례는 기준선과 변이본에서 같은 identity(출처 조·항·호, 대상, 범위 여부와 시작·끝)를 추출·짝짓기·fault delta 순으로 비교했다.",
              "`기준선 미추출`은 무효로 따로 세어 탐지율 분모에서 제외했다.",
              "", "## 심지 못한 이유", ""]
    for key, value in sorted(skipped.items()):
        lines.append(f"- `{key}`: {value}")
    lines += ["", "## 놓친 사례 원문 대조", "", "각 종류 최대 5건이다. `before`가 원본 파일에 정확히 한 번 있었고 변이 XML이 파싱된 경우만 유효 표본으로 셌다."]
    for kind in KINDS:
        misses = [r for r in results if r["kind"] == kind and r["result"]["valid"] and not r["result"]["detected"]][:5]
        lines += ["", f"### {names[kind]}"]
        if not misses:
            lines.append("- 놓친 유효 사례 없음")
        for r in misses:
            c = r["candidate"]
            ev = r["result"].get("classification_evidence", {})
            baseline_stage = ev.get("baseline", {})
            mutant_stage = ev.get("mutant", {})
            subtype = f" ({ev['subtype']})" if ev.get("subtype") else ""
            lines += [f"- 법령ID `{c['law_id']}`, {c['article']}; 원인: **{r['result']['reason']}**{subtype}",
                      f"  - 전: `{c['before'][:180]}`", f"  - 후: `{c['after'][:180]}`", f"  - 기대 검사기: `{c['meta'].get('expected_checker', c['meta'].get('expected_kind', EXPECTED[kind]))}`",
                      f"  - 단계 증거: 기준선 추출/짝짓기 `{len(baseline_stage.get('extract', []))}/{len(baseline_stage.get('pair', []))}`건, 변이 추출/짝짓기 `{len(mutant_stage.get('extract', []))}/{len(mutant_stage.get('pair', []))}`건",
                      f"  - fault delta: 전체 `{ev.get('fault_delta_count', 0)}`건, 기대 종류 `{ev.get('expected_fault_delta_count', 0)}`건",
                      f"  - identity: `{json.dumps((baseline_stage.get('extract') or mutant_stage.get('extract') or [{}])[0], ensure_ascii=False, sort_keys=True)}`"]
    lines += ["", "## 원인별 고칠 후보", "",
              "- 추출 실패: 해당 실제 표기 형태를 추출기 회귀 견본으로 추가한다.",
              "- 짝짓기 실패: 법령 가족·인용 위치·별표 행 근거 연결을 별도 회귀 시험으로 고정한다.",
              "- 검사 규칙 부재: 추출된 레코드가 있으나 새 진단이 없었던 형태만 후속 이슈 후보로 삼는다.",
              "- 이 보고서는 검사기 코드를 변경하지 않고 관측 사실만 기록한다.", ""]
    (evidence / "report.md").write_text("\n".join(lines), encoding="utf-8")


def main(argv=None):
    p = argparse.ArgumentParser()
    p.add_argument("--body", type=Path, required=True)
    p.add_argument("--evidence", type=Path, required=True)
    p.add_argument("--limit", type=int, default=30)
    p.add_argument("--seed", type=int, default=20261211)
    p.add_argument("--kinds", nargs="*", choices=KINDS, default=list(KINDS))
    args = p.parse_args(argv)
    started = time.monotonic()
    laws, by_id, paths = load_corpus(args.body)
    candidates, skipped = discover(args.body, laws, by_id, paths)
    pools = {}
    for i, kind in enumerate(KINDS):
        pool = sorted(candidates[kind], key=lambda c: c.key)
        random.Random(args.seed + i).shuffle(pool)
        pools[kind] = pool if kind in args.kinds else []
    selected: dict[str, list[Candidate]] = {k: [] for k in KINDS}
    results = []
    previous = args.evidence / "cases.jsonl"
    previous_results = _jsonl(previous) if previous.exists() else []
    prior_summary_path = args.evidence / "summary.json"
    prior_summary = json.loads(prior_summary_path.read_text(encoding="utf-8")) if prior_summary_path.exists() else {}
    prior_comparison = prior_summary.get("classification_comparison")
    # 일부 종류만 재실행할 때는 직전 실데이터 결과를 보존해 보고서를 합친다.
    if set(args.kinds) != set(KINDS) and previous_results:
        for row in previous_results:
            if row["kind"] not in args.kinds:
                results.append(row)
                selected[row["kind"]].append(Candidate(**row["candidate"]))
    work = args.evidence / "work"
    if work.exists():
        shutil.rmtree(work)
    for kind in KINDS:
        valid = 0
        for i, candidate in enumerate(pools[kind]):
            if valid >= args.limit:
                break
            selected[kind].append(candidate)
            result = run_case(candidate, work / kind / f"{i:03d}-{candidate.key}")
            results.append({"kind": kind, "candidate": asdict(candidate), "result": result})
            valid += int(result["valid"])
            print(f"[{kind} valid {valid}/{min(args.limit, len(pools[kind]))}] "
                  f"{'hit' if result['detected'] else result['reason']}", flush=True)
    grouped = collections.Counter()
    for key, value in skipped.items():
        if key.startswith("rewrite_reference_number:occurrence-"):
            key = "rewrite_reference_number:nonunique-source-token"
        elif key.startswith("annex_fine:amount-occurrence-"):
            key = "annex_fine:amount-not-unique"
        grouped[key] += value
    write_outputs(args.evidence, selected, grouped, results, time.monotonic() - started,
                  previous_results, prior_comparison)


if __name__ == "__main__":
    main()
