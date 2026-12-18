---
id: generated-lean
order: 12
lang: en
title: Reading Generated Lean Code
summary: Layout of the generated <out>/lean/KLawC/ project—128 hash-partitioned Laws and Refs buckets with 2 MiB sub-splits, lake-manifest.json, Checks prefixes, Brackets, Caps, 400-module Shards with #audit_axioms, and check_symbols.json.
updated: 2026-12-18
basis_commit: 238337ad7d01
sources:
  - rust/klaw-build/src/main.rs
  - rust/klaw-emit/src/lib.rs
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

- **`lakefile.toml`, `lean-toolchain`, `lake-manifest.json`**: deterministic Lake configuration and manifest written with `write_if_changed` so `lake build` skips manifest initialization per shard.
- **`Core/` & `Theories/` & `AuditCmd.lean`**: copied verbatim from `lean/KLawC/`.
- **`Laws/B000.lean`–`B127.lean` (plus `B{b:03}_{part:02}.lean` above 2 MiB)**: up to 128 MD5-hash buckets (`LAW_BUCKETS = 128`, empty buckets omitted) holding `Law` definitions (`ATree`, `dups`, `annexes`), split into 2 MiB auxiliary sub-modules (`MAX_LAW_BUCKET_BYTES`) on large corpora while preserving hash locality for incremental rebuilds. Definition names are `L` plus the law id with every character outside `[0-9A-Za-z_]` replaced by `_`; a sanitized id also gets `_h` and 16 hex digits of its SHA-256, and an id that literally looks like that is escaped the same way, so two laws never share one name — if they still would, emit stops instead of hiding a definition (#823).
- **`Refs/R000.lean`–`R127.lean` (plus `R{b:03}_{part:02}.lean` above 2 MiB)**: up to 128 MD5-hash buckets (`REF_BUCKETS = 128`, `MAX_REF_BUCKET_BYTES = 2 MiB`) proving `(mkRefs …).all Ref.ok = true` for valid citations and exact negations for each Grade A fault, importing only the exact `KLawC.Laws.<module>` submodules referenced by that file.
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

Generated files are **never edited by hand**; `write_if_changed` preserves timestamps on unchanged files so `lake build` is incremental. When the content differs it writes a unique temporary file beside the target, `fsync`s it, takes over the old file's permissions and renames it into place, and it never removes a temporary file it did not create; `Dates.lean`, `Periods.lean` and `PenaltyTargets.lean` are removed when no longer needed even behind a broken symlink (#823). Stale files in the kernel-copy locations are pruned while preserving root modules owned by sibling stages (`penalty`, `klaw-num`, `klaw-tables`), and a cleanup failure stops the run instead of passing silently (#769). `caps` changes `Caps.lean` and `caps.jsonl` together: both are prepared as temporary files before being replaced, and if either write fails the already-changed side is restored so a new Lean file never remains beside an old `caps.jsonl` (#867).
