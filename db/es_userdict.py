#!/usr/bin/env python3
"""Elasticsearch nori 사용자 사전 결정적 생성기 (#147 3a).

사람이나 LLM이 고르지 않고, 코퍼스(스냅샷 catalog.jsonl 및 원문 XML 정의 조항)에서
법령명·약칭·정의어를 결정적으로 뽑아 userdict_ko.txt 를 만든다.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sys
from typing import Iterable, Sequence

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
KSEM_DIR = os.path.join(REPO_ROOT, "ksem")
if KSEM_DIR not in sys.path:
    sys.path.insert(0, KSEM_DIR)

import klawc

# 가운뎃점 제거(ES dot_fold char_filter 와 일관성 유지)
_DOTS_STRIP = str.maketrans("", "", "·ㆍ‧・")
# 정의 조항의 따옴표 안 용어: 1. "용어"란 ... / "용어"라 함은 ...
_DEF_TERM_RX = re.compile(r'["“]([가-힣A-Za-z0-9·ㆍ‧・ ]{2,30})["”](?:이?란|이?라\s*함은)')
# 약칭 선언: (이하 "약칭"이라 한다)
_ABBR_RX = re.compile(r'이하\s*["“]([가-힣A-Za-z0-9·ㆍ‧・ ]{2,30})["”](?:이?라\s*한다)')
_HANGUL_RX = re.compile(r"[가-힣]")
_VALID_TOKEN_RX = re.compile(r"^[가-힣A-Za-z0-9]{2,30}$")


def normalize_dict_term(term: str) -> str:
    """공백과 가운뎃점을 정리해 nori 사용자 사전 엔트리로 만든다."""
    cleaned = re.sub(r"\s+", "", term.strip().translate(_DOTS_STRIP))
    if not _HANGUL_RX.search(cleaned):
        return ""
    if not _VALID_TOKEN_RX.match(cleaned):
        return ""
    return cleaned


def extract_terms_from_text(text: str) -> set[str]:
    """원문 조문 텍스트에서 정의어와 약칭을 결정적으로 추출한다."""
    terms: set[str] = set()
    for rx in (_DEF_TERM_RX, _ABBR_RX):
        for m in rx.finditer(text):
            t = normalize_dict_term(m.group(1))
            if t:
                terms.add(t)
    return terms


def extract_terms_from_catalog(
    catalog_path: str,
    allowed_levels: set[str] | None = None,
) -> set[str]:
    """catalog.jsonl 에서 법령명을 추출한다. allowed_levels 로 법률·대통령령만 추릴 수 있다."""
    terms: set[str] = set()
    if not os.path.isfile(catalog_path):
        return terms
    with open(catalog_path, encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            row = json.loads(line)
            kind = row.get("kind", "")
            if allowed_levels and kind not in allowed_levels:
                continue
            name = row.get("name", "")
            t = normalize_dict_term(name)
            if t:
                terms.add(t)
    return terms


def extract_terms_from_xml_dir(
    xml_dir: str,
    allowed_levels: set[str] | None = None,
    limit: int = 0,
) -> set[str]:
    """XML 디렉터리에서 법령명·정의어·약칭을 추출한다."""
    terms: set[str] = set()
    if not os.path.isdir(xml_dir):
        return terms
    files = sorted(f for f in os.listdir(xml_dir) if f.endswith(".xml"))
    if limit > 0:
        files = files[:limit]
    for f in files:
        p = os.path.join(xml_dir, f)
        parsed = klawc.parse_law_xml(p)
        if allowed_levels and parsed.get("kind", "") not in allowed_levels:
            continue
        t = normalize_dict_term(parsed.get("name", ""))
        if t:
            terms.add(t)
        for art in parsed.get("articles", []):
            chunks = [art.get("text", "")]
            for para in art.get("paras", []):
                chunks.append(para.get("text", ""))
                for it in para.get("items", []):
                    chunks.append(it.get("text", ""))
                    for sub in it.get("subs", []):
                        chunks.append(sub.get("text", ""))
            terms.update(extract_terms_from_text("\n".join(chunks)))
    return terms


def build_userdict(
    raw_dir: str,
    kinds: Sequence[str] = ("law",),
    allowed_levels: set[str] | None = None,
    scan_xml: bool = True,
    limit: int = 0,
) -> list[str]:
    """결정적으로 정렬된 nori 사용자 사전 줄 목록을 반환한다."""
    terms: set[str] = set()
    for kind in kinds:
        cat = os.path.join(raw_dir, kind, "catalog.jsonl")
        terms.update(extract_terms_from_catalog(cat, allowed_levels=allowed_levels))
        if scan_xml:
            body_dir = os.path.join(raw_dir, kind, "body")
            if not os.path.isdir(body_dir):
                body_dir = os.path.join(raw_dir, kind) if os.path.isdir(os.path.join(raw_dir, kind)) else raw_dir
            terms.update(extract_terms_from_xml_dir(body_dir, allowed_levels=allowed_levels, limit=limit))
    return sorted(terms)


def write_userdict(terms: Iterable[str], out_path: str) -> int:
    os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
    sorted_terms = sorted(set(terms))
    with open(out_path, "w", encoding="utf-8", newline="\n") as fh:
        fh.write("# klaw-lean4 nori user dictionary (auto-generated deterministically)\n")
        for t in sorted_terms:
            fh.write(t + "\n")
    return len(sorted_terms)


def main(argv: Sequence[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="nori 사용자 사전 결정적 생성기 (#147 3a)")
    ap.add_argument("--raw", required=True, help="스냅샷 디렉터리 또는 XML 디렉터리")
    ap.add_argument("--kinds", default="law", help="대상 종류(쉼표 구분: law,admrul,ordin)")
    ap.add_argument("--levels", default="", help="법종구분 필터(예: '법률,대통령령', 비우면 전체)")
    ap.add_argument("--no-xml", action="store_true", help="catalog.jsonl 만 읽고 XML 본문 정의어는 생략")
    ap.add_argument("--limit", type=int, default=0, help="종류별 최대 XML 수(0=전체)")
    ap.add_argument("--out", required=True, help="출력 사전 파일 경로(예: userdict_ko.txt)")
    args = ap.parse_args(argv)

    kinds = [k.strip() for k in args.kinds.split(",") if k.strip()]
    levels = {x.strip() for x in args.levels.split(",") if x.strip()} or None

    terms = build_userdict(
        args.raw,
        kinds=kinds,
        allowed_levels=levels,
        scan_xml=not args.no_xml,
        limit=args.limit,
    )
    n = write_userdict(terms, args.out)
    print(f"사용자 사전 생성 완료: {args.out} ({n}건)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
