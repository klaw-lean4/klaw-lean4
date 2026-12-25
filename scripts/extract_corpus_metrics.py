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
"""
import argparse
import json
from datetime import datetime, timezone
from pathlib import Path


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--snapshot-date", required=True)
    ap.add_argument("--build-status", choices=["running", "completed", "unknown"],
                    default="unknown")
    ap.add_argument("--summary")
    ap.add_argument("--findings")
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
        metrics["documents"] = summary.get("documents", [])
        metrics["problems_by_type"] = summary.get("problems_by_type", [])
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
    Path(args.out).write_text(
        json.dumps(metrics, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    print(f"wrote {args.out}: documents={len(metrics['documents'])} "
          f"problem_types={len(metrics['problems_by_type'])} "
          f"confirmed_cases={len(metrics['confirmed_cases'])}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
