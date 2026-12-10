---
id: grades-and-outputs
order: 13
lang: en
title: Grades and Output Files
summary: Exact definitions of Grades A, B, C, and M, all JSON/JSONL output files, review cards and snapshot diffs via render_review.py, and the human source-text review workflow.
updated: 2026-12-10
basis_commit: a43b421102dd
sources:
  - docs/REVIEW.md
  - ksem/klawc.py
  - ksem/ksemcheck.py
  - scripts/render_review.py
  - ksem/merge_report.py
keywords:
  - grades
  - output files
  - review cards
  - source review
  - REVIEW
---

# Grades and Output Files

## 1. Grades A, B, C, and M (`AGENTS.md` §9, `docs/REVIEW.md`)

| Grade | Meaning | Basis |
|---|---|---|
| **A** | Structural defect | Verified by Lean kernel over the parsed article table (missing/deleted citations, duplicate articles, `bracketGap`) |
| **B** | Unconditional clash / contradiction | Verified by kernel for all situations (`clash_all`, unambiguous identical-target `disjointQ_sound`) |
| **C** | Witness / reading-dependent clash | Kernel witness assuming independent atoms, or heuristic stem-matched quantity/fine/deadline candidates |
| **M** | Mechanical signal | No kernel proof; never asserted as a defect (*junyong* cycles, unreceived delegations, statutory reservation, definition differences, `bracketJump`) |

Grade M signals are kept in reports and **not** filed as GitHub issues. Human review confirms translation fidelity—it never promotes a grade.

## 2. Output Files in `<out>/`

- `summary.json`: counts of statutes, citations, faults, `roundtrip_checked` / `roundtrip_ok`, timings.
- `faults.jsonl`: structural diagnostics (Grades A and M).
- `coverage.json`: sentence-layer IR rates by unit/tier/modality, failure reasons, `use_before_definition`, `unused_definitions`.
- `conflicts.jsonl` & `conflict_groups.jsonl`: conflict candidates (B/C) and article-pair groups (`n`-th line = `pair_group n`).
- `resolved.jsonl`: pairs resolved by certificates, markers, `fit`, *lex specialis*, restrictors, or windows.
- `quantity_conflicts.jsonl`, `definition_conflicts.jsonl`, `typing.jsonl`, `fines.jsonl`, `farkas_conflicts.jsonl`, `brackets.jsonl`, `caps.jsonl`, `incremental.json`, `check_symbols.json`.
- `ast/*.json`, `sem/*.jsonl`, `shards/*.jsonl`: intermediate caches and shards.

## 3. Review Cards & Human Review (`scripts/render_review.py`, `docs/REVIEW.md`)

```bash
python3 scripts/render_review.py --build <out> --out <out>/REVIEW_CARDS.md
python3 scripts/render_review.py --diff <old> <new> --out diff.md
```

Human reviewers (no Lean knowledge needed) open `review`-labeled GitHub issues, compare the `law.go.kr` source text against the theorem statement, and answer **Yes / No / Unsure**. Two Yes votes with zero No votes earn the `reviewed` label and remove `-- REVIEW: #N` tags; any No vote triggers a parser/linker fix + regression test or a Discussions thread for new readings.
