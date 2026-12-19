---
id: trust-and-limits
order: 15
lang: en
title: Trust Boundaries and Limitations
summary: The Trusted Computing Base (TCB), why '0 Grade B contradictions' reflects granularity rather than perfection, readings_truncated (K=12), fidelity/roundtrip rates, precedent collection/loading status, and the respective scopes of check.sh and CI kernel replay.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - docs/RIGOR.md
  - docs/ROADMAP.md
  - scripts/check.sh
  - scripts/lake_gate.sh
  - scripts/check_runner.sh
  - crates/klaw-build/src/main.rs
  - crates/klaw-emit/src/checks.rs
  - tests/test_check_gate.sh
  - tests/test_check_runner.sh
  - repos.lock.json
keywords:
  - TCB
  - limitations
  - granularity
  - readings_truncated
  - check.sh
---

# Trust Boundaries and Limitations

## 1. Trusted Computing Base (`docs/RIGOR.md` §9)

- **Lean kernel**: trusted, and re-verified from scratch in the CI `kernel-replay` job via `leanchecker --fresh KLawC`. Axioms left by `native_decide` are caught by the axiom audit.
- **Theorem statements match Korean law**: human review (`docs/REVIEW.md`).
- **Extraction/parsing stages (XML → IR)**: largest untrusted surface—mitigated by per-stage regression tests, golden vectors (`klaw-spec` contracts), and roundtrip/fidelity measurement. Stage implementations live in the split repositories (`klaw-ingest`, `klaw-parser`, `klaw-verify`); the hub pins their versions in `repos.lock.json`.
- **`law.go.kr` data**: sha256 hashes and snapshot dates recorded.

Every number in this chapter is a dated snapshot. Current values come from the latest build outputs (`coverage.json` and friends) and the daily reports in the `reports` repository.

## 2. Why "0 Grade B Contradictions" Does Not Mean Zero Legal Contradictions

On the 2026-12-09 baseline of 4,506 statutes/decrees/rules (`docs/RIGOR.md` §12), Grade B was 0, only **0.2% (1 of 435)** of conflict candidates were confirmed to target the identical act, and only **14.3%** of norm subjects matched a statutory definition verbatim. Much of "0 Grade B" reflects coarse granularity—many pairs never land in the same `(family, subject, act)` bucket yet. Do not read the current count off this chapter; check the latest build outputs and `reports`.

## 3. Truncation, Unparsed Units, and Open-Textured Law

- **`readings_truncated`**: Earley/SPPF keeps up to `K = 12` distinct equal-cost readings per node. On the then-current 79-statute slice, 9,686 units were truncated; the 69.5% truncation-rate discussion (#48) is closed, which does not mean truncation is gone—check current build outputs. Truncated units cannot be promoted to Grade B.
- **Unparsed units**: on the 2026-12-09 baseline, 1.6% of units on 4,506 statutes (3.37% on the then 29,512-document corpus) were unparsed (`.opaque`, `undetermined` in `Cover.lean`). Current ratios are in the latest `coverage.json`. "Conflict-free" applies only to the parsed portion.
- **Fidelity/roundtrip snapshots**: text roundtrip 99.997% (206,505/206,511) on the then corpus; norm-record fidelity floor 85.8% on the 79-statute slice; IR roundtrip 82.9% as reported in #62, which is closed.
- **Unlinked or paused items**: `DutyClash.lean` (theorem proved, no act-mutex extractor yet); administrative-rule/ordinance reloading and portal reflection are paused until after the refactoring (2026-12-19 decision), so some ranges may not appear in the portal.
- **Precedents**: as of 2026-12-19, 176,287 precedents have been collected and loaded into the store (`klaw-store`) and are browsable in the portal's precedent review (`klaw-web`). Precedents are never inserted as axioms, and no judgment about case-law formation is made.

The project is split across 9 repositories: this hub (Lean kernel, generator, orchestrator), `klaw-spec` (immutable spec/governance), `klaw-ingest` (collection/XML), `klaw-parser` (sentence parser), `klaw-verify` (verification engine), `klaw-store` (store/serving), `klaw-web` (portal/site), `klaw-infra` (private operations), and `reports` (daily reports). Guide copies exist in both the hub and `klaw-web` and can diverge; that consistency is tracked in #1000.

## 4. `scripts/check.sh` Safety Net

`scripts/check.sh` runs, in order: (1) `bash -n` shell-syntax checks on `scripts/*.sh`; (2) the Lean banned-token scan over `lean/KLawC/` and `lean/KLawC.lean` (line-initial `axiom`/`opaque` declarations, `sorry`, `admit`, `implemented_by`; comment lines excluded, no exceptions); (3) `cargo build --locked --workspace`; (4) `cargo test --locked --workspace` plus `tests/test_lake_gate_unit.sh` and `tests/test_check_runner.sh`; (5) `node --test tests/test_github_scripts.mjs` when Node is present; (6) the `lean/` build via `scripts/lake_gate.sh` (exit code, completion line, errors/`sorry`, axiom audit); (7) the `pilot/` build; (8) `klaw-tools supply-chain-check`; (9) `tests/test_install_pin.sh`.

Equally important is what it does **not** run: sample-corpus generation/builds, Python tests, `-- REVIEW` tag-format checks, Farkas/Datalog cross-checks, import-completeness checks, and kernel replay are not in `check.sh`. Samples and stage behavior are covered by each crate's `cargo test`.

Kernel replay is performed only by the separate CI `kernel-replay` job (`.github/workflows/ci.yml`): build `lean/`, then `lake env leanchecker --fresh KLawC`. To run the same check locally: `cd lean && lake build && lake env leanchecker --fresh KLawC`. CI also has `check` (the script above plus the gate mutation tests) and `governance` (`klaw-gov` from `klaw-spec`) jobs.
