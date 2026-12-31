#!/usr/bin/env python3
"""Aggregate structural findings into candidate summary statistics.

Raw detections are unadjudicated candidates, not confirmed problems:
the 2026-12-31 adjudication found a 70.3% false-positive rate, so
these totals must never be published as problem counts. Publish only
adjudicated true positives (see render_readme_results.py, which
refuses legacy totals).

Runs where the corpus data lives (build host), as the analysis step
after corpus promotion loads structural_findings.jsonl into the portal
store. Emits only aggregate counts and public statute examples: no
internal paths, hostnames, or corpus originals.

Deterministic (INV-06): same input -> same output. Representative
examples are the first rows per kind in input order. Empty input is an
error, never a vacuous success (INV-03).

Usage:
  aggregate_findings.py --findings structural_findings.jsonl \
      [--citation-edges citation_edges.jsonl] \
      --out-json findings-summary.json [--out-md findings-summary.md] \
      [--top-laws 15] [--examples-per-kind 1]
"""
import argparse
import json
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

SENSITIVE = [
    re.compile(r"\b(?:10(?:\.\d+){3}|172\.(?:1[6-9]|2\d|3[01])(?:\.\d+){2}"
               r"|192\.168(?:\.\d+){2}|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])"
               r"(?:\.\d+){2})\b"),
    re.compile(r"\.ts\.net\b"),
    re.compile(r"\bgh[pousr]_[A-Za-z0-9_]{20,}\b"),
    re.compile(r"\bgithub_pat_[A-Za-z0-9_]{20,}\b"),
    re.compile(r"/(?:home|data|opt|srv|var)/[A-Za-z0-9_.-]+/"),
    re.compile(r"[\w.+-]+@[\w-]+\.[\w.]+"),
]


def scan_sensitive(text):
    return [m.group(0) for pat in SENSITIVE for m in pat.finditer(text)]


CAVEAT = (
    "오탐 판정 전 탐지 후보 집계다. 범위 인용은 단위별로 펼쳐져 건수가 부풀 수 "
    "있고, 구법·부칙 경과규정 인용처럼 맥락상 정상인 인용도 포함될 수 있다. "
    "판정 전 총건수를 문제 건수로 게시해서는 안 되며, 법률적 판단이 아니라 "
    "탐지 결과의 집계다."
)


def format_article(art, para, item):
    """art/item are x1000-encoded (25000 -> 제25조, 19003 -> 제19조의3,
    item 1002 -> 제1호의2)."""
    if not art:
        return ""
    main, sub = divmod(int(art), 1000)
    text = f"제{main}조"
    if sub:
        text += f"의{sub}"
    if para:
        text += f"제{para}항"
    if item:
        i_main, i_sub = divmod(int(item), 1000)
        text += f"제{i_main}호"
        if i_sub:
            text += f"의{i_sub}"
    return text


def aggregate(rows, top_laws=15, examples_per_kind=1):
    if not rows:
        raise ValueError("no findings rows: refusing vacuous aggregation")
    by_kind = Counter()
    kind_grades = defaultdict(Counter)
    by_grade = Counter()
    by_law = Counter()
    law_names = {}
    examples = defaultdict(list)
    for row in rows:
        kind = row.get("kind") or "unknown"
        grade = row.get("grade") or "unknown"
        law = row.get("law") or ""
        by_kind[kind] += 1
        kind_grades[kind][grade] += 1
        by_grade[grade] += 1
        if law:
            by_law[law] += 1
            if row.get("law_name"):
                law_names.setdefault(law, row["law_name"])
        if len(examples[kind]) < examples_per_kind:
            examples[kind].append({
                "law": row.get("law_name") or law,
                "article": format_article(
                    row.get("art"), row.get("para"), row.get("item")),
                "finding": row.get("msg") or "",
            })
    kinds = [
        {
            "kind": kind,
            "count": count,
            "grades": dict(sorted(kind_grades[kind].items())),
        }
        for kind, count in sorted(
            by_kind.items(), key=lambda kv: (-kv[1], kv[0]))
    ]
    laws = [
        {"law": law_names.get(law, law), "count": count}
        for law, count in sorted(
            by_law.items(), key=lambda kv: (-kv[1], kv[0]))[:top_laws]
    ]
    dangling = sum(c for k, c in by_kind.items() if k.startswith("dangling"))
    deleted = sum(c for k, c in by_kind.items() if k.startswith("deleted"))
    return {
        "adjudication": "unadjudicated",
        "total": len(rows),
        "laws_with_findings": len(by_law),
        "by_grade": dict(sorted(by_grade.items())),
        "dangling_total": dangling,
        "deleted_total": deleted,
        "by_kind": kinds,
        "top_laws": laws,
        "examples": [
            {"kind": kind, **ex}
            for kind in sorted(examples, key=lambda k: (-by_kind[k], k))
            for ex in examples[kind]
        ],
        "caveat": CAVEAT,
    }


def render_md(summary, snapshot_date=None):
    lines = ["# 코퍼스 findings 후보 분석 (자동 생성, 오탐 판정 전)", ""]
    if snapshot_date:
        lines.append(f"- 스냅샷 기준일: {snapshot_date}")
    lines.append(
        f"- 탐지 후보 전체 {summary['total']:,}건 (오탐 판정 전, 문제 건수 아님), "
        f"후보가 나온 법령 {summary['laws_with_findings']:,}개")
    grades = ", ".join(
        f"grade {g} {c:,}건" for g, c in summary["by_grade"].items())
    lines.append(f"- {grades}")
    lines.append(
        f"- 인용 단절(dangling*) {summary['dangling_total']:,}건, "
        f"삭제 조항 인용(deleted*) {summary['deleted_total']:,}건")
    if "citation_edges" in summary:
        lines.append(f"- 인용 관계 {summary['citation_edges']:,}건")
    lines += ["", "## 유형별 후보 건수 (판정 전)", "", "| 유형 | 후보 건수 | grade |", "|---|---:|---|"]
    for k in summary["by_kind"]:
        g = " / ".join(f"{a} {b:,}" for a, b in k["grades"].items())
        lines.append(f"| {k['kind']} | {k['count']:,} | {g} |")
    lines += ["", "## 법령별 후보 건수 상위 (판정 전)", "", "| 순위 | 법령 | 후보 건수 |",
              "|---:|---|---:|"]
    for i, law in enumerate(summary["top_laws"], 1):
        lines.append(f"| {i} | {law['law']} | {law['count']:,} |")
    lines += ["", "## 유형별 대표 사례", ""]
    for ex in summary["examples"]:
        lines.append(
            f"- [{ex['kind']}] {ex['law']} {ex['article']}: {ex['finding']}")
    lines += ["", "## 해석 주의", "", f"- {summary['caveat']}", ""]
    return "\n".join(lines)


def load_jsonl(path):
    rows = []
    for lineno, line in enumerate(
            Path(path).read_text(encoding="utf-8").splitlines(), 1):
        line = line.strip()
        if not line:
            continue
        try:
            row = json.loads(line)
        except json.JSONDecodeError as exc:
            raise ValueError(f"{path}:{lineno}: invalid JSON: {exc}") from exc
        if not isinstance(row, dict):
            raise ValueError(f"{path}:{lineno}: row is not a JSON object")
        rows.append(row)
    return rows


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--findings", required=True)
    ap.add_argument("--citation-edges")
    ap.add_argument("--snapshot-date")
    ap.add_argument("--top-laws", type=int, default=15)
    ap.add_argument("--examples-per-kind", type=int, default=1)
    ap.add_argument("--out-json", required=True)
    ap.add_argument("--out-md")
    args = ap.parse_args()

    try:
        rows = load_jsonl(args.findings)
        summary = aggregate(rows, args.top_laws, args.examples_per_kind)
        if args.citation_edges:
            edges = load_jsonl(args.citation_edges)
            if not edges:
                raise ValueError(
                    "no citation-edge rows: refusing vacuous count")
            summary["citation_edges"] = len(edges)
    except ValueError as exc:
        print(str(exc), file=sys.stderr)
        return 1
    if args.snapshot_date:
        summary = {"snapshot_date": args.snapshot_date, **summary}
    out_json = json.dumps(summary, ensure_ascii=False, indent=2) + "\n"
    out_md = render_md(summary, args.snapshot_date) if args.out_md else ""
    hits = scan_sensitive(out_json + out_md)
    if hits:
        print(f"sensitive patterns in aggregate output: {hits}",
              file=sys.stderr)
        return 1
    Path(args.out_json).write_text(out_json, encoding="utf-8")
    if args.out_md:
        Path(args.out_md).write_text(out_md, encoding="utf-8")
    print(f"wrote {args.out_json}: total={summary['total']} "
          f"laws={summary['laws_with_findings']} "
          f"kinds={len(summary['by_kind'])}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
