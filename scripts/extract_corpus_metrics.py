#!/usr/bin/env python3
"""Extract public corpus metrics JSON from build/analysis outputs.

Runs where the corpus data lives (build host). Reads only aggregate
summary files passed as arguments; emits JSON with no internal paths,
hostnames, or credentials. Unknown values are omitted, never guessed.

Usage:
  extract_corpus_metrics.py --snapshot-date 2026-12-18 \
      --build-status running|completed \
      --summary summary.json [--findings findings.jsonl] \
      --out metrics.json

summary.json shape (all optional):
  {"documents": [{"label": "...", "count": 123, "coverage": 0.99, "note": "..."}],
   "problems_by_type": [{"label": "...", "count": 45}]}
findings.jsonl rows (optional): {"law": "...", "article": "...", "finding": "..."}
Only rows with "confirmed": true are included as confirmed cases.

--structural-findings takes the raw structural_findings.jsonl produced
by corpus promotion. Raw detections are unadjudicated candidates: most
were false positives in the 2026-12-31 adjudication (70.3%), so this
step must NOT publish their totals as problem counts. It only records
that adjudication is pending; problems_by_type / top_laws / totals are
filled in afterwards from adjudicated true positives, never from the
raw aggregation. This is the step that runs at build completion /
promotion time on the build host.
"""
import argparse
import json
import re
import sys
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import aggregate_findings  # noqa: E402


DOCUMENT_KEYS = ("label", "count", "coverage", "note")
PROBLEM_KEYS = ("label", "count")

# Keep in sync with render_readme_results.SENSITIVE: the metrics JSON is
# committed to the repo, so it gets the same leak scan as the README.
SENSITIVE = [
    re.compile(
        r"\b(?:10(?:\.\d+){3}|172\.(?:1[6-9]|2\d|3[01])(?:\.\d+){2}"
        r"|192\.168(?:\.\d+){2}|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])"
        r"(?:\.\d+){2})\b"
    ),
    re.compile(r"\.ts\.net\b"),
    re.compile(r"\bgh[pousr]_[A-Za-z0-9_]{20,}\b"),
    re.compile(r"\bgithub_pat_[A-Za-z0-9_]{20,}\b"),
    re.compile(r"/(?:home|data|opt|srv|var)/[A-Za-z0-9_.-]+/"),
    re.compile(r"[\w.+-]+@[\w-]+\.[\w.]+"),
]


def project(rows, keys):
    """Keep only allowlisted keys; drop everything else from a row."""
    return [
        {key: row[key] for key in keys if key in row}
        for row in rows
        if isinstance(row, dict)
    ]


def scan_sensitive(text):
    hits = []
    for pat in SENSITIVE:
        hits.extend(m.group(0) for m in pat.finditer(text))
    return hits


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--snapshot-date", required=True)
    ap.add_argument("--build-status", choices=["running", "completed", "unknown"],
                    default="unknown")
    ap.add_argument("--summary")
    ap.add_argument("--findings")
    ap.add_argument("--structural-findings")
    ap.add_argument("--citation-edges")
    ap.add_argument("--source-note", default="법제처 공식 원문 스냅샷 집계")
    ap.add_argument("--out", required=True)
    args = ap.parse_args()

    metrics = {
        "snapshot_date": args.snapshot_date,
        "build_status": args.build_status,
        "updated_at": datetime.now(timezone.utc).strftime("%Y-%m-%d"),
        "documents": [],
        "problems_by_type": [],
        "confirmed_cases": [],
        "source_note": args.source_note,
    }
    if args.summary:
        summary = json.loads(Path(args.summary).read_text(encoding="utf-8"))
        metrics["documents"] = project(
            summary.get("documents", []), DOCUMENT_KEYS
        )
        # problems_by_type는 오탐 판정 후 정탐 수치만 허용한다. summary가
        # 판정 완료를 명시하지 않으면 원시 탐지 총건수로 보고 버린다.
        if summary.get("adjudication") == "adjudicated":
            metrics["problems_by_type"] = project(
                summary.get("problems_by_type", []), PROBLEM_KEYS
            )
            fs = summary.get("findings_summary") or {}
            metrics["findings_summary"] = {
                k: fs[k] for k in (
                    "adjudication", "true_positives", "false_positives",
                    "indeterminate", "audit_sample_size",
                    "audit_weighted_error_rate_pct", "audit_ci_low_pct",
                    "audit_ci_high_pct", "caveat") if k in fs
            }
    if args.citation_edges and not args.structural_findings:
        print("--citation-edges requires --structural-findings",
              file=sys.stderr)
        return 1
    if args.structural_findings:
        try:
            rows = aggregate_findings.load_jsonl(args.structural_findings)
            summary = aggregate_findings.aggregate(rows)
        except ValueError as exc:
            print(str(exc), file=sys.stderr)
            return 1
        # 원시 탐지는 오탐 판정 전 후보일 뿐이라 총건수·유형별·법령별
        # 수치를 metrics에 넣지 않는다. 판정 후 정탐 수치만 별도로 채운다.
        metrics["problems_by_type"] = []
        metrics["findings_summary"] = {
            "adjudication": "unadjudicated",
            "caveat": summary["caveat"],
        }
        if args.citation_edges:
            try:
                edges = aggregate_findings.load_jsonl(args.citation_edges)
            except ValueError as exc:
                print(str(exc), file=sys.stderr)
                return 1
            if not edges:
                print("no citation-edge rows: refusing vacuous count",
                      file=sys.stderr)
                return 1
            metrics["citation_edges"] = len(edges)
    if args.findings:
        for line in Path(args.findings).read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if not line:
                continue
            row = json.loads(line)
            if row.get("confirmed") is True:
                metrics["confirmed_cases"].append({
                    "law": row["law"],
                    "article": row["article"],
                    "finding": row["finding"],
                })
    rendered = json.dumps(metrics, ensure_ascii=False, indent=2) + "\n"
    hits = scan_sensitive(rendered)
    if hits:
        print(f"sensitive patterns in metrics JSON: {hits}", file=sys.stderr)
        return 1
    Path(args.out).write_text(rendered, encoding="utf-8")
    print(f"wrote {args.out}: documents={len(metrics['documents'])} "
          f"problem_types={len(metrics['problems_by_type'])} "
          f"confirmed_cases={len(metrics['confirmed_cases'])}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
