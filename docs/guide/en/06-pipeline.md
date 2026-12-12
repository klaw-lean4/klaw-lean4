---
id: pipeline
order: 6
lang: en
title: A Tour of the Pipeline
summary: The pipeline from raw law.go.kr XML through Lean verification, including all-source XML audits, full snapshot builds, and targeted slices.
updated: 2026-12-12
basis_commit: eca5ec68aff8
sources:
  - ksem/klawc.py
  - ksem/kdeleg.py
  - ksem/kbuild.py
  - ksem/source_audit.py
  - ksem/ksem.py
  - ksem/ksemcheck.py
  - ksem/run_all.sh
  - ksem/semfill.py
  - compiler/README.md
keywords:
  - pipeline
  - stages
  - outputs
  - cache
  - incremental
---

# A Tour of the Pipeline

klaw's main command runs two steps:

```bash
python3 ksem/klawc.py all --raw <XML_DIR> --out <OUT_DIR>
cd <OUT_DIR>/lean && lake build
```

This chapter walks through every stage printed in the console log.

## Overview

- `ksem/klawc.py`: Stages 1–4 (XML parsing, citation resolution, structural checks, structural Lean emission) and overall orchestration.
- `ksem/kbuild.py`: full snapshot builds of statutes/admin rules/ordinances and upward-closed targeted slices.
- `ksem/ksem.py`: Stage 5 sentence parser (lexer, lattice tagger, CFG + Earley + SPPF, S-attributed evaluation).
- `ksem/ksemcheck.py`: Stages 5–7 orchestration, coverage, semantic checks, and `Checks/` Lean emission.
- `ksem/knp.py`, `kfine.py`, `kcap.py`, `ktax.py`, `karith.py`: noun-phrase layer, fine ceilings, delegation caps, progressive tax tables, arithmetic expressions.

## Stage by Stage

1. **`[1 parse]` XML → Article Tree**: `parse_law_xml` builds an Article/Paragraph/Subparagraph/Item tree, encodes branch articles (`3002`), reads annexes, filters by `--date` if given, records sha256, and verifies **Text-layer roundtrip** (`klawc.roundtrip`: concatenating parsed units matches raw body text modulo whitespace; 99.997% on the 29,512-statute corpus). Outputs `ast/*.json`.
2. **`[2 resolve]` Linker**: `resolve` maps citations ("「민법」 제3조", "the same Act", "this Decree", "Arts. 1–3", aliases) to absolute addresses using nested scopes (`corpus → statute → alias → article → paragraph`, most-closely nested rule). Outcomes are `ok`, `ambiguous`, or `external`. Also collects delegation and *junyong* phrases. Cross-checked independently against `compiler/resolve.py` via `ksem/merge_report.py`. Unquoted administrative-rule names use a narrow match: the exact corpus title must end in a recognized suffix and be followed by the article number with whitespace only. Aliases take precedence, and duplicate titles or titles with an attached postposition are not guessed.
3. **`[3 check]` & `[3b detc]` Structural Checks**: Detects missing/deleted citations (Grade A), duplicate articles (A), unreceived delegations (M), *junyong* cycles (M), addenda clashes, and Constitutional Court decision matches (`--detc`). Writes `faults.jsonl` and `summary.json`.
4. **`[4 emit]`, `[4b tax]`, `[4c cap]`**: Emits `Laws/B00..B23.lean`, `Refs/R00..R11.lean`, copies the kernel (`kernel_tree`), and creates 400-module shards (`Shards/S*.lean`). Even with `--no-sem`, runs progressive bracket checks (`ktax.py` → `brackets.jsonl`, `Brackets/`) delegation cap checks (`kcap.py` → `caps.jsonl`, `Caps.lean`), and delegation basis checks (`kdeleg.py` → `deleg.jsonl`, `Delegs.lean`): whether a phrase that a Decree or Rule quotes with its location, such as `Act Art. X(Y) "prescribed by Presidential Decree W"`, actually appears in that upper provision. Verdicts are exact, misplaced, drift, and noDeleg; for each finding the kernel re-checks the verdict over the provision text (`Core/Deleg.lean`, #205).
5. **`[5 sem]` & `[5b junyong]` Sentence Layer**: Cleans editorial tags, splits provisos and clauses, lexes citations (`⟦Rk⟧`) and predicates (`PRED_RULES`), lattice-tags words, runs Earley + SPPF (`_ksem_fast.c` with pure-Python fallback), and evaluates S-attributed semantics keeping up to `K = 12` distinct IR readings. Unparsed sentences are logged with failure reasons into `coverage.json`. Also runs `knp.py` (Kiwi 0.25.1), `resolve_anaphora`, `fold_items`, and `propagate_junyong` (`[5b junyong]`). Cached per statute in `sem/<id>.jsonl` keyed by source sha256 + grammar/C-extension hashes (`ksem/semfill.py` can pre-fill this cache).
6. **Sharding & `[7 fine]` / `[7 check]`**: Norm, quantity, definition, and deadline records are streamed into hash-partitioned `shards/*.jsonl` by `(family, subj, act)` so memory stays bounded. Checks produce `conflicts.jsonl`, `conflict_groups.jsonl`, `resolved.jsonl`, `quantity_conflicts.jsonl`, `definition_conflicts.jsonl`, `typing.jsonl`, `fines.jsonl`, and `farkas_conflicts.jsonl`.
7. **`[emit]` & `lake build`**: `emit_checks` writes `Checks/{C,K,F,R,I,S,V,Q,T,P,W,Z}*.lean` and `check_symbols.json`. Running `lake build` re-verifies every theorem in the Lean kernel and runs `#audit_axioms` per shard.

## Incremental Runs and Common Flags

- `--incremental` compares `state.json` via `analysis.remembered_set` to identify changed statutes and statutes citing them, skipping work if nothing changed. `write_if_changed` avoids touching unchanged `.lean` files so `lake build` only rebuilds modified modules.
- Common flags: `--raw`, `--out`, `--context` (parent statutes for ordinances), `--no-sem`, `--no-lean`, `--jobs`, `--part N/K`, `--detc`, `--date`.

## Full Snapshot Builds and Slices

`ksem/kbuild.py full --snap <snapshot> --out <out>` first checks every discovered source category's `body/` and `list/` XML in parallel. It writes catalog counts, XML validity, root tags, and body availability by category to `source_audit.json`; invalid XML makes the build fail. This is an XML structure/availability inventory, not legal analysis of every source type.

Normative analysis applies to statutes, administrative rules, and ordinances; Constitutional Court decisions are cross-checked against statutes by default (`--no-detc` disables that step). Case law, administrative appeals, statutory interpretations, and treaties receive the XML audit only. `licbyl` has list data but no body XML. The build uses incremental runs and can optionally build generated Lean projects with `--lake`.

`ksem/kbuild.py slice --base <out>/law --target "<statute name or ID>" --out <slice-out>` selects the target and its upward closure through cited same-or-higher-tier documents, named parent statutes, and the Constitution. Documents cited by the slice but outside it are context only. `--down` also adds documents that directly cite the target; `--dry-run` prints the plan without building.
