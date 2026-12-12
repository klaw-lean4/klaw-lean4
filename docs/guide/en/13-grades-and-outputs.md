---
id: grades-and-outputs
order: 13
lang: en
title: Grades and Output Files
summary: Exact definitions of Grades A, B, C, and M, pipeline/build and per-source XML audit outputs, annex fine-row provenance, review cards, and source-text review.
updated: 2026-12-12
basis_commit: eca5ec68aff8
sources:
  - docs/REVIEW.md
  - ksem/klawc.py
  - ksem/kdeleg.py
  - ksem/kbuild.py
  - ksem/source_audit.py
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
| **A** | Structural defect | Verified by Lean kernel over the parsed article table; whether the table was parsed correctly is outside the kernel (`docs/RIGOR.md` §9) (missing/deleted citations, duplicate articles, `bracketGap`) |
| **B** | Unconditional clash / contradiction | Verified by kernel for all situations (`clash_all`, unambiguous identical-target `disjointQ_sound`) |
| **C** | Witness / reading-dependent clash | Kernel witness assuming independent atoms, or heuristic stem-matched quantity/fine/deadline candidates |
| **M** | Mechanical signal | No kernel proof; never asserted as a defect (*junyong* cycles, unreceived delegations, statutory reservation, definition differences, `bracketJump`) |

Grade M signals are kept in reports and **not** filed as GitHub issues. Human review confirms translation fidelity—it never promotes a grade.

## 2. Output Files in `<out>/`

- `summary.json`: counts of statutes, citations, faults, `roundtrip_checked` / `roundtrip_ok`, timings.
- `faults.jsonl`: structural diagnostics (Grades A and M). Dangling citations from other statutes carry `saved_by` when an addendum deeming clause covers them (grade unchanged).
- `deeming.jsonl`: addendum citation-deeming clauses read from every addendum (`names`, `article`, `unread`).
- `external_cites.jsonl`: each out-of-corpus statute citation classified as `renamed` (with the deeming clause in `via`), `spelling`, `treaty`, or `absent`; counts in `summary.json` → `deeming`.
- `faults.jsonl`: structural diagnostics (Grades A and M).
- `case_cites.jsonl`: articles cited by precedents, legal interpretations and administrative appeal decisions, with link state (#188); the `caseCiteMissing` (M) signal goes to `faults.jsonl`.
- `treaty_cites.jsonl`: treaty articles cited by statutes and their link to the treaty text (#188); the `treatyCiteMissing` (M) signal goes to `faults.jsonl`.
- `treaty_norms.jsonl`: treaty clauses formalized by the sentence grammar (#190); not used by any check yet.
- `coverage.json`: sentence-layer IR rates by unit/tier/modality, failure reasons, `use_before_definition`, `unused_definitions`.
- `conflicts.jsonl` & `conflict_groups.jsonl`: conflict candidates (B/C) and article-pair groups (`n`-th line = `pair_group n`).
- `resolved.jsonl`: pairs resolved by certificates, markers, `fit`, *lex specialis*, restrictors, or windows.
- `penalty_targets.jsonl`: penal/fine provisions ("whoever violates Art. N") whose same-statute target has no obligation or prohibition in any reading (M); counts incl. held and out-of-scope in `coverage.json` → `penalty_targets`.
- `quantity_conflicts.jsonl`, `definition_conflicts.jsonl`, `typing.jsonl`, `fines.jsonl`, `farkas_conflicts.jsonl`, `brackets.jsonl`, `caps.jsonl`, `incremental.json`, `check_symbols.json`.
- `build_stages.json`: per-stage durations and completion state from `klawc.py`, plus memory after each stage (`mem`: main-process RSS and peak RSS, peak worker RSS, cgroup current and peak) and the cgroup limit. It is rewritten after every stage, so if the build is killed for lack of memory, `running` names the stage that was running.
- `quantity_conflicts.jsonl`, `definition_conflicts.jsonl`, `typing.jsonl`, `fines.jsonl`, `farkas_conflicts.jsonl`, `brackets.jsonl`, `caps.jsonl`, `deleg.jsonl` (delegation basis verdicts, #205), `incremental.json`, `check_symbols.json`.
- `build_stages.json`: per-stage durations and completion state from `klawc.py`.
- `build_status.json`: plan, commands, exit codes, and result for `kbuild.py` full/slice runs.
- `source_audit.json`: per-source catalog/body/list counts, XML validity and root tags, text volume, missing-body estimate, and normative-analysis scope from a full snapshot build.
- Annex fine rows in `fines.jsonl` include provenance such as `row`, `row_caps`, `src`, `amb_reason`, and `para_fallback`; these fields expose heuristic matches rather than changing the C grade.
- `ast/*.json`, `sem/*.jsonl`, `shards/*.jsonl`: intermediate caches and shards.

## 3. Review Cards & Human Review (`scripts/render_review.py`, `docs/REVIEW.md`)

```bash
python3 scripts/render_review.py --build <out> --out <out>/REVIEW_CARDS.md
python3 scripts/render_review.py --diff <old> <new> --out diff.md
```

Human reviewers (no Lean knowledge needed) open `review`-labeled GitHub issues, compare the `law.go.kr` source text against the theorem statement, and answer **Yes / No / Unsure**. Two Yes votes with zero No votes earn the `reviewed` label and remove `-- REVIEW: #N` tags; any No vote triggers a parser/linker fix + regression test or a Discussions thread for new readings.
