---
id: quickstart-and-ops
order: 17
lang: en
title: Running It Yourself
summary: Prerequisites, full and targeted builds, check.sh, measurements and cross-checks, review cards, and maintaining/building this guide.
updated: 2026-12-10
basis_commit: 2d5c41d4b3e9
sources:
  - README.md
  - scripts/check.sh
  - ksem/klawc.py
  - ksem/kbuild.py
  - compiler/build.py
  - ksem/merge_report.py
  - scripts/render_review.py
  - scripts/guide_check.py
  - scripts/guide_build.py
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

# End-to-end sample run + Lean kernel verification
python3 ksem/klawc.py all --raw tests/samples/sample --out /tmp/kx
cd /tmp/kx/lean && lake build

# Kernel-only and pilot-only builds
cd lean && lake build
cd pilot && lake build
```

## 3. Measurements, Cross-Verification, and Review Cards

```bash
python3 ksem/granularity.py /tmp/kx
python3 ksem/roundtrip.py /tmp/kx
python3 scripts/render_review.py --build /tmp/kx --out /tmp/kx/REVIEW_CARDS.md
python3 scripts/render_review.py --diff /tmp/old /tmp/kx --out /tmp/diff.md

# Independent front-end (compiler/) + cross-validation report
python3 compiler/build.py --snapshot /tmp/snap --out /tmp/fe --jobs 4
python3 ksem/merge_report.py --fe /tmp/fe --sem /tmp/kx --out /tmp/kx/REPORT.md
```

For real `law.go.kr` data, use `--raw <law body dir>`, `--context <parent law dir>` for ordinances, `--part N/K` for sharded runs, and `--incremental` to re-check only changed statutes and their dependents.

For a full snapshot or a targeted build slice, use `ksem/kbuild.py`:

```bash
python3 ksem/kbuild.py full --snap /path/to/snapshot --out /tmp/full
python3 ksem/kbuild.py slice --base /tmp/full/law --target "개인정보 보호법 시행령" --out /tmp/part --dry-run
```

`full` builds statutes and administrative rules together, then ordinances with the law build as context. `slice` follows cited same-or-higher-tier documents, named parent statutes, and the Constitution; `--down` also adds documents that directly cite the target. Use `--dry-run` to inspect the plan.

## 4. Maintaining and Rebuilding This Guide

```bash
python3 scripts/guide_check.py --affected    # find chapters affected since origin/develop
python3 scripts/guide_check.py --write       # regenerate index.json and README TOC
python3 scripts/guide_build.py               # build ko & en PDFs in docs/guide/pdf/
python3 scripts/guide_check.py               # check format, language pairs, and index (freshness is a warning)
python3 scripts/guide_check.py --check-pdf   # check PDF source hashes
```

Use `--strict` only when freshness warnings should fail the check.
