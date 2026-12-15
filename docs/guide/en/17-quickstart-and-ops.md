---
id: quickstart-and-ops
order: 17
lang: en
title: Running It Yourself
summary: Prerequisites (Python 3.12+, Lean 4 v4.35.0), full builds with all-source XML audits, targeted builds, check.sh, sample builds, granularity/fidelity/roundtrip measurements, dual-linker cross-checks, review cards, and guide maintenance.
updated: 2026-12-15
basis_commit: fd5e02b54125
sources:
  - README.md
  - scripts/check.sh
  - scripts/check_runner.sh
  - tests/test_check_runner.sh
  - rust/klaw-build/src/main.rs
  - rust/klaw-audit/src/main.rs
  - rust/klaw-tools/src/render_review.rs
  - rust/klaw-tools/src/guide_check.rs
  - rust/klaw-tools/src/guide_build.rs
keywords:
  - quickstart
  - commands
  - check.sh
  - samples
  - guide maintenance
---

# Running It Yourself

## 1. Prerequisites

- **Python 3.12+** (`pip install -r requirements.txt`, includes `kiwipiepy==0.25.1`, `lxml`, `orjson`, `z3-solver`)
- **Lean 4 `v4.35.0`** via `elan` (`lean/lean-toolchain`)
- Optional: C compiler for `ksem/_ksem_fast.c` (auto-falls back to pure Python), `pandoc` 3.x + XeLaTeX for building this guide's PDFs.

## 2. Full Check & End-to-End Sample Runs

```bash
# Full check suite (tests, Lean builds, axiom audit, 3 sample corpora)
bash scripts/check.sh

# Run Python suites serially for diagnosis (default: 2 in parallel; range: 1–4)
CHECK_JOBS=1 bash scripts/check.sh

# End-to-end sample run + Lean kernel verification
python3 ksem/klawc.py all --raw tests/samples/sample --out /tmp/kx
cd /tmp/kx/lean && lake build

# Kernel-only and pilot-only builds
cd lean && lake build
cd pilot && lake build
```

Each Python suite reports its exit status and duration; check phases are timed, and failures are summarized before the script exits nonzero. Use `CHECK_KEEP_TMP=1 bash scripts/check.sh` to retain temporary logs and artifacts after a failed run. A final `CHECK OK` means the checks explicitly listed in the script passed, not that every possible defect has been ruled out.

## 3. Measurements, Cross-Verification, and Review Cards

```bash
python3 ksem/granularity.py /tmp/kx
python3 ksem/roundtrip.py /tmp/kx
rust/target/release/klaw-tools render-review --build /tmp/kx --out /tmp/kx/REVIEW_CARDS.md
rust/target/release/klaw-tools render-review --diff /tmp/old /tmp/kx --out /tmp/diff.md

# Independent front-end (compiler/) + cross-validation report
python3 compiler/build.py --snapshot /tmp/snap --out /tmp/fe --jobs 4
python3 ksem/merge_report.py --fe /tmp/fe --sem /tmp/kx --out /tmp/kx/REPORT.md
```

For real `law.go.kr` data, use `--raw <law body dir>`, `--context <parent law dir>` for ordinances, `--part N/K` for sharded runs, and `--incremental` to re-check only changed statutes and their dependents.

For a full snapshot or a targeted build slice, use `ksem/kbuild.py`:

```bash
python3 ksem/kbuild.py full --snap /path/to/snapshot --out /tmp/full
python3 ksem/kbuild.py slice --base /tmp/full/law --target "개인정보 보호법 시행령" --out /tmp/part --dry-run

# Direct Rust driver with persistent cache, Plane 1 store, hybrid GPU scheduler, and 0-Diff comparison
rust/target/release/klaw-build full --snap /path/to/snapshot --out /tmp/full --cache-dir /tmp/cache --store /tmp/store --gpu auto
rust/target/release/klaw-tools compare-build /tmp/out_cpu /tmp/out_gpu
```

`full` checks the `body/` and `list/` XML in every discovered source category in parallel and records catalog counts, XML validity, root tags, and body availability in `source_audit.json`. Invalid XML makes the build fail. Normative analysis applies to every source type (#258). Statutes, administrative rules and ordinances are built first; the other six types then go through the same stages (citation linking → sentence grammar → contradiction checks → Lean) with statutes as context (`--no-docs` skips them). Chapter 6 lists the sections read for each type. `slice` follows cited same-or-higher-tier documents, named parent statutes, and the Constitution; `--down` also adds documents that directly cite the target. Use `--dry-run` to inspect the plan.

## 4. Maintaining and Rebuilding This Guide

```bash
rust/target/release/klaw-tools guide-check --affected    # find chapters affected since origin/develop
rust/target/release/klaw-tools guide-check --write       # regenerate index.json and README TOC
rust/target/release/klaw-tools guide-build               # build ko & en PDFs in docs/guide/pdf/
rust/target/release/klaw-tools guide-check               # check format, language pairs, and index (freshness is a warning)
rust/target/release/klaw-tools guide-check --check-pdf   # check PDF source hashes
```

Use `--strict` only when freshness warnings should fail the check.
