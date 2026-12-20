---
id: grades-and-outputs
order: 13
lang: en
title: Grades and Output Files
summary: Exact definitions of Grades A, B, C, M, and Abstained, pipeline/build and per-source XML audit outputs, annex fine-row provenance, review cards, and source-text review.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - docs/REVIEW.md
  - crates/klaw-build/src/main.rs
  - crates/klaw-tools/src/render_review.rs
  - repos.lock.json
keywords:
  - grades
  - output files
  - review cards
  - source review
  - REVIEW
---

# Grades and Output Files

## 1. Grades A, B, C, M, and Abstained (`AGENTS.md` §9, `docs/REVIEW.md`)

| Grade | Meaning | Basis |
|---|---|---|
| **A** | Structural defect | Verified by Lean kernel over the parsed article table; whether the table was parsed correctly is outside the kernel (`docs/RIGOR.md` §9) (missing/deleted article, paragraph, subparagraph and item citations including `deletedItem` and `deletedMok`, duplicate articles, `bracketGap`, `bracketOpen`, delegation wording absent `noDeleg`) |
| **B** | Unconditional clash / contradiction | Verified by kernel for all situations (`clash_all`, unambiguous identical-target `disjointQ_sound`) |
| **C** | Witness / reading-dependent clash | Kernel witness assuming independent atoms, or heuristic stem-matched quantity/fine/deadline candidates |
| **M** | Mechanical signal | No kernel proof; never asserted as a defect (*junyong* cycles, unreceived delegations, delegation-phrase `misplaced`/`drift`, treaty `treatyCiteMissing`/`treatyCiteDeleted`, statutory reservation, definition differences, `bracketJump`) |
| **Abstained** | Judgment withheld | Neither a conflict nor a resolution; counted in neither total (norm pairs in `abstained.jsonl`) |

Grade M signals are kept in reports and **not** filed as GitHub issues. Human review confirms translation fidelity—it never promotes a grade. Abstained is not a pass: withheld pairs are separated into `abstained.jsonl` rather than mixed into `resolved.jsonl` or `conflicts.jsonl`, and if the `abstained` count in `coverage.json` does not match its line count the output is not treated as complete.

## 2. Output Files in `<out>/`

- `summary.json`: counts of statutes, citations (including status counts `refs_ok`, `refs_external`, `refs_fault`, `refs_unverifiable`, `refs_ambig`), `junyong`, `deleg`, `detc_*`, `check_faults` (faults written by the check stage), `treaty_faults`, `faults_total`, faults by kind, `roundtrip_checked` / `roundtrip_ok`, timings.
- `faults.jsonl`: structural diagnostics from the Rust `klaw-check` in `klaw-verify` (Grades A and M, including missing/deleted subparagraph and item citations and treaty `treatyCiteMissing`/`treatyCiteDeleted`).
- `expiry.jsonl`: addendum sentences that set a deadline for named provisions (#214): linked ones (deadline, addendum date, amendment mark) and unlinked ones with the reason `why`. Counts are in `summary.json` → `expiry`; the `provisionExpired` (M) signal goes to `faults.jsonl`.
- `case_cites.jsonl`: articles cited by precedents, legal interpretations and administrative appeal decisions, with link state (#188); the `caseCiteMissing` (M) signal goes to `faults.jsonl`.
- `treaty_cites.jsonl`: treaty articles cited by statutes and their link to the treaty text (#188); the `treatyCiteMissing` and `treatyCiteDeleted` signals (both M) go to `faults.jsonl`.
- `treaty_norms.jsonl`: treaty clauses formalized by the sentence grammar (#190); contradictions inside a treaty are checked by the `trty/` build.
- `detc/`, `prec/`, `expc/`, `decc/`, `trty/`, `licbyl/`: per-type builds made by the full build (#258), holding the same files; `summary.json` adds `doc` and `doc_stats` (documents read, sections not read, citations not judged). Contradictions involving case documents have `scope` `같은 문서` (same document), `문서 사이` (between documents) or `문서와 법령` (document vs statute) and never exceed C.
- `coverage.json`: sentence-layer IR rates by unit/tier/modality, failure reasons, `use_before_definition`, `unused_definitions`, and `junyong_edges` (total, kept, `no_subs`, `outside`, `cyclic` edges for propagation).
- `conflicts.jsonl` & `conflict_groups.jsonl`: conflict candidates (B/C) and article-pair groups (`n`-th line = `pair_group n`).
- `resolved.jsonl`: pairs resolved by certificates, markers, `fit`, *lex specialis*, restrictors, windows, or a passed deadline; exception relations are shown in the `exception_of` field (#933).
- `abstained.jsonl`: norm pairs whose judgment was withheld (Abstained) — neither conflict candidates nor resolved pairs; its line count must match `abstained` in `coverage.json`.
- `penalty_targets.jsonl`: penal/fine provisions ("whoever violates Art. N") whose same-statute target has no obligation or prohibition in any reading (M); counts incl. held and out-of-scope in `coverage.json` → `penalty_targets`.
- `quantity_conflicts.jsonl`, `definition_conflicts.jsonl`, `typing.jsonl`, `fines.jsonl`, `farkas_conflicts.jsonl`, `brackets.jsonl`, `caps.jsonl`, `deleg.jsonl` (delegation-phrase verdicts `exact`/`misplaced`/`drift`/`noDeleg`, #205), `incremental.json`, `check_symbols.json`.
- `equiv.jsonl`: explicit rate-table pairs judged equivalent, counterexample, or held (`equiv`).
- `mirrors.jsonl`: counterpart national-tax provisions and values compared — mismatches, sunsets passed, missing counterparts (`mirror`).
- `surcharges.jsonl`: surcharge numeric analysis (`surcharge`).
- `limitation.jsonl`: limitation-period numeric analysis (`limitation`).
- `hours.jsonl`: hours numeric analysis (`hours`).
- `amend_impact.jsonl`: numeric amendments classified (`amend`).
- `quorum.jsonl`: special-rule vs. general-rule vote and holding ratio comparisons.
- `build_stages.json`: per-stage durations and completion state from `klaw-build`, plus memory after each stage (`mem`: main-process RSS and peak RSS, peak worker RSS, cgroup current and peak) and the cgroup limit. It is rewritten after every stage, so if the build is killed for lack of memory, `running` names the stage that was running.
- `build_status.json`: plan, commands, exit codes, and result for `klaw-build` full/slice runs.
- `source_audit.json`: per-source catalog/body/list counts, XML validity and root tags, text volume, missing-body estimate, and normative-analysis scope from a full snapshot build.
- Annex fine rows in `fines.jsonl` include provenance such as `row`, `row_caps`, `src`, `amb_reason`, and `para_fallback`; these fields expose heuristic matches rather than changing the C grade.
- `ast/*.json`, `sem/*.jsonl`, `shards/*.jsonl`: intermediate caches and shards.

## 3. Review Cards & Human Review (`klaw-tools render-review`, `docs/REVIEW.md`)

```bash
klaw-tools render-review --build <out> --out <out>/REVIEW_CARDS.md
klaw-tools render-review --diff <old> <new> --out diff.md
```

The tool collects findings from `faults.jsonl`, `conflicts.jsonl`, `quantity_conflicts.jsonl`, `definition_conflicts.jsonl`, `fines.jsonl` and `farkas_conflicts.jsonl`, including the same files up to three levels down in per-corpus folders (`sem`, `ast`, `lean`, `raw` and `shards` folders are skipped). Rows that are not objects, clashes with a missing opposing side, definition clashes with fewer than two distinct variants, and deadline expressions with no constraints are skipped with a warning instead of becoming cards. The diff counts an item that grew from one row to two rows as a new item.

Human reviewers (no Lean knowledge needed) open `review`-labeled GitHub issues, compare the `law.go.kr` source text against the theorem statement, and answer **Yes / No / Unsure**. Two Yes votes with zero No votes earn the `reviewed` label and remove `-- REVIEW: #N` tags; any No vote triggers a parser/linker fix + regression test or a Discussions thread for new readings.
