---
id: generated-lean
order: 12
lang: en
title: Reading Generated Lean Code
summary: Layout of the generated <out>/lean/ project and its root module—128 hash-partitioned Laws and Refs buckets with 2 MiB sub-splits, Checks prefixes and W/P attribution, stage root modules, 400-module Shards (S000…) with per-shard #audit_axioms, and check_symbols.json.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - crates/klaw-build/src/main.rs
  - crates/klaw-emit/src/lib.rs
  - crates/klaw-emit/src/checks.rs
  - lean/KLawC/AuditCmd.lean
  - tests/samples/sample_checks/README.md
  - repos.lock.json
keywords:
  - generated code
  - buckets
  - shards
  - Checks
  - check_symbols.json
  - write_if_changed
---

# Reading Generated Lean Code

Running `klaw-build all --raw … --out <out>` (Chapter 17) produces a complete Lean 4 project under `<out>/lean/`. The generator is `crates/klaw-emit` in this repository; numeric/table stage modules are added by stage binaries from the split repositories (`klaw-tables`, `klaw-num`, …), pinned in `repos.lock.json`:

- **`lakefile.toml`, `lean-toolchain`, `lake-manifest.json`**: deterministic Lake configuration and manifest written with `write_if_changed` so `lake build` skips manifest initialization per shard.
- **`KLawC.lean`** (project root): root module importing `Core`, `Theories`, and every shard. There is no whole-project `Audit.lean`; each shard runs `#audit_axioms` itself.
- **`Core.lean`, `Theories.lean`, `Core/` & `Theories/` & `AuditCmd.lean`**: copied verbatim from `lean/KLawC/`.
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
  - `P`: `FineA.over` (fine amount exceeds every authority cap; one theorem per row)
  - `W`: `FineA.all_within` (400-item batch within caps or zero amount)

  Each fine row (`fines.jsonl`) is attributed to exactly one side: rows over the cap go to `P` as individual counterexamples (`p{k}_over`), rows within go to `W` in 400-item lists (`fs`). Both sides use the row number as the identifier, so no row appears twice.
  - `Z`: `Farkas.check_sound` (deadline contradiction)
- **Stage root modules**: `Caps.lean` (delegation caps, `klaw-num` stage); `Delegs.lean`, `Surcharges.lean`, `Mirrors.lean`, `Quorums.lean`, `Limitations.lean`, `HoursChecks.lean`, `AmendImpact.lean` (`klaw-tables` stage); `PenaltyTargets.lean` (penalty stage); `Dates.lean`/`Periods.lean` when needed.
- **`Shards/S000.lean`, `S001.lean`, …**: groups of up to `SHARD_MODS = 400` generated modules each (core modules excluded from the count but imported by every shard), running `#audit_axioms` per shard. If there are no generated modules to audit, no empty `S000` is created and a warning is printed.
- **`<out>/check_symbols.json`**: maps integer atom/act IDs back to Korean source phrases.

Generated files are **never edited by hand**; `write_if_changed` preserves timestamps on unchanged files so `lake build` is incremental. When the content differs it writes a unique temporary file beside the target, `fsync`s it, takes over the old file's permissions and renames it into place, and it never removes a temporary file it did not create; `Dates.lean`, `Periods.lean` and `PenaltyTargets.lean` are removed when no longer needed even behind a broken symlink (#823). Stale files in the kernel-copy locations are pruned while preserving root modules owned by sibling stages (`penalty`, `klaw-num`, `klaw-tables`), and a cleanup failure stops the run instead of passing silently (#769). `caps` changes `Caps.lean` and `caps.jsonl` together: both are prepared as temporary files before being replaced, and if either write fails the already-changed side is restored so a new Lean file never remains beside an old `caps.jsonl` (#867).
