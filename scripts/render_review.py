#!/usr/bin/env python3
"""법령 컴파일러 결과를 검토 카드와 스냅샷 차이로 변환하는 스크립트."""

import argparse
import hashlib
import json
import os
import sys
import urllib.parse
from pathlib import Path
try:
    import orjson as _orjson
    _loads = _orjson.loads
except ImportError:
    _loads = json.loads


def art_label(code: int) -> str:
    """정수 조항 코드를 한국어 조항 라벨로 변환한다. 예: 3002 -> 제3조의2"""
    if code == 0:
        return "부칙"
    base = code // 1000
    sub = code % 1000
    if sub == 0:
        return f"제{base}조"
    return f"제{base}조의{sub}"


def law_url(name: str) -> str:
    """법령 이름에 대한 국가법령정보센터 URL을 생성한다."""
    return "https://www.law.go.kr/법령/" + urllib.parse.quote(name.replace(" ", ""))


def load(dirpath: str, name: str) -> list[dict]:
    """JSONL 파일을 읽어 목록으로 반환한다. 파일이 없으면 빈 목록."""
    path = Path(dirpath) / name
    if not path.exists():
        return []
    results = []
    with open(path, "rb") as fh:
        for line in fh:
            line = line.strip()
            if line:
                results.append(_loads(line))
    return results


def _fingerprint(source: str, kind: str, law: str, art: str, quote: str, summary: str = "", lean: str = "") -> str:
    """고유 식별 키를 생성한다. 같은 조문에서 앞 60자가 같은 발견이 겹치지 않도록 요약·정리 이름까지 해시에 넣는다."""
    digest = hashlib.sha1(f"{quote}\0{summary}\0{lean}".encode("utf-8")).hexdigest()[:12]
    return f"{source}|{kind}|{law}|{art}|{quote[:60]}|{digest}"


def _law(d: dict) -> str:
    """법령 이름: 파일마다 law_name 또는 law 로 나온다."""
    return str(d.get("law_name") or d.get("law") or "")


def _art(d: dict) -> str:
    """조문 라벨: 정수 코드면 제N조로, 문자열이면 그대로."""
    v = d.get("art", "")
    return art_label(v) if isinstance(v, int) else str(v)


def findings(dirpath: str) -> list[dict]:
    """다섯 가지 파일에서 모든 발견 항목을 정규화된 딕셔너리 목록으로 반환한다."""
    items: list[dict] = []

    for rec in load(dirpath, "faults.jsonl"):
        law = _law(rec)
        art = _art(rec)
        quote = str(rec.get("quote", ""))[:200]
        msg = rec.get("msg", "")
        items.append({
            "source": "faults.jsonl",
            "grade": rec.get("grade", ""),
            "kind": rec.get("kind", ""),
            "law": law,
            "art": art,
            "quote": quote,
            "lean": rec.get("lean", ""),
            "summary": msg,
            "key": _fingerprint("faults.jsonl", rec.get("kind", ""), law, art, quote, msg, rec.get("lean", "")),
        })

    for rec in load(dirpath, "conflicts.jsonl"):
        side_a = rec.get("a", {})
        side_b = rec.get("b", {})
        law = _law(side_a)
        art = _art(side_a)
        quote = str(side_a.get("text", ""))[:200]
        other = f"{side_b.get('law', '')} {side_b.get('art', '')}"
        summary = f"두 규범이 같은 행위에 반대 양상을 준다 (상대측: {other})"
        items.append({
            "source": "conflicts.jsonl",
            "grade": rec.get("grade", ""),
            "kind": rec.get("kind", ""),
            "law": law,
            "art": art,
            "quote": quote,
            "lean": rec.get("lean", ""),
            "summary": summary,
            "key": _fingerprint("conflicts.jsonl", rec.get("kind", ""), law, art, quote, summary, rec.get("lean", "")),
        })

    for rec in load(dirpath, "quantity_conflicts.jsonl"):
        side_a = rec.get("a", {})
        law = _law(side_a)
        art = _art(side_a)
        quote = str(side_a.get("text", ""))[:200]
        summary = "두 수치 조건이 겹치지 않는다"
        items.append({
            "source": "quantity_conflicts.jsonl",
            "grade": rec.get("grade", ""),
            "kind": rec.get("kind", ""),
            "law": law,
            "art": art,
            "quote": quote,
            "lean": rec.get("lean", ""),
            "summary": summary,
            "key": _fingerprint("quantity_conflicts.jsonl", rec.get("kind", ""), law, art, quote, summary, rec.get("lean", "")),
        })

    for rec in load(dirpath, "fines.jsonl"):
        amount = rec.get("amount", 0)
        cap = rec.get("cap", 0)
        if amount <= cap:
            continue
        law = _law(rec)
        art = _art(rec)
        quote = str(rec.get("text", ""))[:200]
        summary = f"금액 {amount}원이 상한 {cap}원보다 크다"
        items.append({
            "source": "fines.jsonl",
            "grade": "C",
            "kind": rec.get("kind", "fine"),
            "law": law,
            "art": art,
            "quote": quote,
            "lean": rec.get("lean", ""),
            "summary": summary,
            "key": _fingerprint("fines.jsonl", rec.get("kind", "fine"), law, art, quote, summary, rec.get("lean", "")),
        })

    for rec in load(dirpath, "farkas_conflicts.jsonl"):
        constraints = rec.get("constraints", [])
        first = constraints[0] if constraints else {}
        law = _law(first)
        art = _art(first)
        quote = str(first.get("text", ""))[:200]
        summary = "기한 제약이 함께 성립할 수 없다"
        items.append({
            "source": "farkas_conflicts.jsonl",
            "grade": rec.get("grade", ""),
            "kind": rec.get("kind", ""),
            "law": law,
            "art": art,
            "quote": quote,
            "lean": rec.get("lean", ""),
            "summary": summary,
            "key": _fingerprint("farkas_conflicts.jsonl", rec.get("kind", ""), law, art, quote, summary, rec.get("lean", "")),
        })

    return items


def render_cards(items: list[dict], reviewed: set[str]) -> str:
    """검토 카드 마크다운을 생성한다."""
    lines: list[str] = ["# 검토 카드", ""]

    # 등급별 집계 테이블
    counts: dict[tuple[str, str], int] = {}
    for it in items:
        key = (it["source"], it["grade"])
        counts[key] = counts.get(key, 0) + 1

    if counts:
        lines.append("| 출처 | 등급 | 건수 |")
        lines.append("|------|------|------|")
        for (src, grade), cnt in sorted(counts.items()):
            lines.append(f"| {src} | {grade} | {cnt} |")
        lines.append("")

    # 검토되지 않은 항목만 카드 출력
    pending = [it for it in items if it["key"] not in reviewed]
    pending.sort(key=lambda x: (x["grade"], x["source"], x["law"], x["art"]))

    for it in pending:
        lines.append(f"## {it['grade']} {it['kind']}: {it['law']} {it['art']}")
        lines.append("")
        lines.append(f"- **요약**: {it['summary']}")
        lines.append(f"- **원문 발췌**:")
        lines.append("  > " + it["quote"].replace("\n", " "))
        if it.get("lean"):
            lines.append(f"- **Lean 정리**: `{it['lean']}`")
        lines.append(f"- **출처**: [{it['law']}]({law_url(it['law'])})")
        lines.append("- [ ] 원문과 같은 뜻인가 (예 / 아니오 / 잘 모르겠음)")
        lines.append("")

    return "\n".join(lines)


def render_diff(old_dir: str, new_dir: str) -> str:
    """두 빌드 디렉터리 간 차이를 마크다운으로 반환한다."""
    old_items = findings(old_dir)
    new_items = findings(new_dir)
    old_keys = {it["key"]: it for it in old_items}
    new_keys = {it["key"]: it for it in new_items}

    lines: list[str] = []

    added = [it for k, it in new_keys.items() if k not in old_keys]
    removed = [it for k, it in old_keys.items() if k not in new_keys]

    lines.append(f"## 새로 생긴 항목 ({len(added)})")
    lines.append("")
    for it in sorted(added, key=lambda x: (x["grade"], x["source"], x["law"], x["art"])):
        lines.append(f"- {it['grade']} {it['kind']} {it['law']} {it['art']}")
    lines.append("")

    lines.append(f"## 사라진 항목 ({len(removed)})")
    lines.append("")
    for it in sorted(removed, key=lambda x: (x["grade"], x["source"], x["law"], x["art"])):
        lines.append(f"- {it['grade']} {it['kind']} {it['law']} {it['art']}")
    lines.append("")

    # 범위 변화: coverage.json 비교
    lines.append("## 범위 변화")
    lines.append("")
    old_cov_path = Path(old_dir) / "coverage.json"
    new_cov_path = Path(new_dir) / "coverage.json"
    if old_cov_path.exists() and new_cov_path.exists():
        with open(old_cov_path, encoding="utf-8") as f:
            old_cov = json.load(f)
        with open(new_cov_path, encoding="utf-8") as f:
            new_cov = json.load(f)
        for metric in ("units", "parsed", "coverage"):
            old_val = old_cov.get(metric, 0)
            new_val = new_cov.get(metric, 0)
            diff = new_val - old_val
            sign = "+" if diff > 0 else ""
            lines.append(f"- {metric}: {sign}{diff}")
    else:
        lines.append("- coverage.json이 양쪽 모두 없거나 한쪽에만 존재하여 비교 불가")
    lines.append("")

    return "\n".join(lines)


def main() -> None:
    """커맨드라인 인자를 파싱하고 카드 또는 차이를 생성한다."""
    parser = argparse.ArgumentParser(description="법령 검토 카드 생성기")
    parser.add_argument("--build", metavar="DIR", help="빌드 디렉터리 경로")
    parser.add_argument("--diff", nargs=2, metavar=("OLD", "NEW"), help="이전/이후 빌드 디렉터리")
    parser.add_argument("--out", metavar="FILE", required=True, help="출력 파일 경로")
    parser.add_argument("--reviewed", metavar="JSON", help="검토 완료 키 목록 JSON 파일")
    args = parser.parse_args()

    if bool(args.build) == bool(args.diff):
        parser.error("--build 또는 --diff 중 하나를 지정해야 합니다")

    if args.build:
        reviewed: set[str] = set()
        if args.reviewed:
            with open(args.reviewed, encoding="utf-8") as f:
                reviewed = set(json.load(f))
        all_items = findings(args.build)
        output = render_cards(all_items, reviewed)
        pending_count = sum(1 for it in all_items if it["key"] not in reviewed)
        summary_msg = f"검토 카드 생성 완료: 전체 {len(all_items)}건 중 미검토 {pending_count}건"
    else:
        old_dir, new_dir = args.diff
        output = render_diff(old_dir, new_dir)
        summary_msg = "빌드 간 차이 분석 완료"

    with open(args.out, "w", encoding="utf-8") as f:
        f.write(output)

    print(summary_msg)


if __name__ == "__main__":
    main()
