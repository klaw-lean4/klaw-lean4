---
id: generated-lean
order: 12
lang: en
title: Reading Generated Lean Code
summary: Layout of the generated <out>/lean/KLawC/ project—24 Laws buckets, 12 Refs buckets, Checks prefixes, Brackets, Caps, 400-module Shards with #audit_axioms, and check_symbols.json.
updated: 2026-12-15
basis_commit: fd5e02b54125
sources:
  - rust/klaw-build/src/main.rs
  - rust/klaw-norm/src/main.rs
  - rust/klaw-tables/src/ktax.rs
  - rust/klaw-num/src/kcap.rs
  - lean/KLawC/AuditCmd.lean
  - tests/samples/sample_checks/README.md
keywords:
  - generated code
  - buckets
  - shards
  - Checks
  - check_symbols.json
  - write_if_changed
---

# Reading Generated Lean Code

Running `python3 ksem/klawc.py all --raw … --out <out>` produces a complete Lean 4 project under `<out>/lean/KLawC/`:

- **`Core/` & `Theories/` & `AuditCmd.lean`**: copied verbatim from `lean/KLawC/`.
- **`Laws/B00.lean`–`B23.lean`**: 24 buckets (`LAW_BUCKETS = 24`) holding `Law` definitions (`ATree`, `dups`, `annexes`).
- **`Refs/R00.lean`–`R11.lean`**: 12 buckets (`REF_BUCKETS = 12`) proving `(mkRefs …).all Ref.ok = true` for valid citations and exact negations for each Grade A fault.
- **`Checks/`**: semantic check modules chunked by 400 items, identified by single-letter prefixes:
  - `C`: conflict candidates (`c{k}_all` / `c{k}_witness` + `c{k}_cover`)
  - `K`: consistency certificates (`clash_false_of_*`, `ResolutionCert.consistent_of_res`, or `consistent_of_check`)
  - `F`: `fit_resolves` (fitness / delegation scope)
  - `R`: `Restrict.coexist` (act restrictors)
  - `I`: `Restrict.inW` (numeric window witness)
  - `S`: `Specialis.subsumes` + `resolves` (implicit *lex specialis*)
  - `V`: `Specialis.resolves` (textual marker override)
  - `Q`: `disjointQ_sound` (numeric mismatch)
  - `T`: `Typing.wellTyped` / `LocalReserve.*` (statutory reservation candidates hash-partitioned into 64 buckets `T00..T63`)
  - `P`: `Fine.over` (fine ceiling exceeded)
  - `W`: `Fine.all_within` (400-item compliant fine batch)
  - `Z`: `Farkas.check_sound` (deadline contradiction)
- **`Brackets/L*.lean` & `Caps.lean`**: progressive bracket tables and delegation caps.
- **`Shards/S0000.lean`, …**: groups up to `SHARD_MODS = 400` modules each, running `#audit_axioms` per shard.
- **`<out>/check_symbols.json`**: maps integer atom/act IDs back to Korean source phrases.

Generated files are **never edited by hand**; `write_if_changed` preserves timestamps on unchanged files so `lake build` is incremental.
