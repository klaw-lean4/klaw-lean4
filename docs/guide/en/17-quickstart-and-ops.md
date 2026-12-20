---
id: quickstart-and-ops
order: 17
lang: en
title: Running It Yourself
summary: Prerequisites (Rust 1.100.1, Lean 4 v4.35.0) and stage-binary installation, check.sh, sample runs, full and targeted builds, review cards and current-value checks, and guide maintenance.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - README.md
  - docs/DEVELOPER.md
  - scripts/check.sh
  - scripts/install-deps.sh
  - crates/klaw-build/src/main.rs
  - crates/klaw-tools/src/main.rs
  - crates/klaw-tools/src/render_review.rs
  - crates/klaw-tools/src/guide_check.rs
  - crates/klaw-tools/src/guide_build.rs
  - repos.lock.json
keywords:
  - quickstart
  - commands
  - check.sh
  - samples
  - guide maintenance
---

# Running It Yourself

Commands below run from the repository root.

## 1. Prerequisites

| Tool | Version | Use |
|---|---|---|
| Rust | `1.100.1` (pinned in `rust-toolchain.toml`) | Build/test the hub crates (`klaw-build`, `klaw-emit`, `klaw-tools`) |
| Lean 4 | `v4.35.0` (`lean/lean-toolchain`, `pilot/lean-toolchain`) | Kernel and generated-theorem verification (via `elan`) |
| Node (optional) | — | If present, `check.sh` also runs the GitHub-script tests |
| pandoc + XeLaTeX (optional) | pandoc 3.x | Building this guide's PDFs (`klaw-tools guide-build`) |

There is no Python front-end. Pipeline stages are Rust binaries; stages outside the hub (`klaw-xml`, `klaw-resolve`, `klaw-check`, `klaw-tables`, `klaw-num`, …) come from the split repositories, pinned by tag/revision in `repos.lock.json`.

```bash
# 1) Install the pinned stage binaries (under .klaw-bin/bin)
bash scripts/install-deps.sh
export PATH="$PWD/.klaw-bin/bin:$PATH"

# 2) Build the hub workspace
cargo build --locked --workspace
```

## 2. Full Check

```bash
bash scripts/check.sh
```

This runs shell-syntax checks, the Lean banned-token scan (`axiom`/`opaque`/`sorry`/`admit`/`implemented_by`), hub crate build and tests, gate unit tests, GitHub-script tests (if Node is present), the `lean/` build with axiom audit, the `pilot/` build, the supply-chain check, and the install-pin test. A final `CHECK OK` means this suite passed. Sample-corpus generation and kernel replay (`leanchecker --fresh`) are not in the script; kernel replay runs in the CI `kernel-replay` job, or locally via `cd lean && lake build && lake env leanchecker --fresh KLawC` (Chapter 15).

Kernel-only and pilot-only builds:

```bash
cd lean && lake build          # kernel, general theorems, examples + axiom audit
cd pilot && lake build         # Constitution/National Assembly pilot + axiom audit
```

## 3. End-to-End Sample Run

With the stage binaries installed (Section 1):

```bash
cargo run --locked --bin klaw-build -- all --raw tests/samples/sample --out /tmp/kx
cd /tmp/kx/lean && lake build
```

Outputs land under `/tmp/kx/` (`coverage.json`, `conflicts.jsonl`, `check_symbols.json`, …) and the generated Lean project under `/tmp/kx/lean/` (Chapter 12).

## 4. Review Cards and Current Values

```bash
# Findings as review-card Markdown
cargo run --locked --bin klaw-tools -- render-review --build /tmp/kx --out /tmp/kx/REVIEW_CARDS.md

# Finding diff between two runs
cargo run --locked --bin klaw-tools -- render-review --diff /tmp/old /tmp/kx --out /tmp/diff.md
```

Granularity/fidelity/roundtrip figures are read from build outputs, not separate Python tools: parsed ratios from `coverage.json`, findings from `conflicts.jsonl` and friends. Corpus-wide daily numbers are in the `reports` repository. Numbers printed in this guide are dated snapshots; when they differ from the outputs, the outputs are right.

## 5. Real Data

Given a directory of statute XML downloaded from the `law.go.kr` Open API (collection itself is the `klaw-ingest` collectors' job; API keys are injected via environment or file only):

```bash
# Acts / decrees / rules
cargo run --locked --bin klaw-build -- all --raw /path/to/law/body --out /tmp/out --jobs 4

# Ordinances (parent statutes as context)
cargo run --locked --bin klaw-build -- all --raw /path/to/ordinance/body --context /path/to/law/body --out /tmp/ord --jobs 4

# Sharded run (part 0 of 8)
cargo run --locked --bin klaw-build -- all --raw /path/to/body --out /tmp/part0 --part 0/8

# Incremental: only changed statutes and their dependents
cargo run --locked --bin klaw-build -- all --raw /path/to/body --out /tmp/out --incremental

# Precedents / interpretations / tribunal decisions: pick the document kind
cargo run --locked --bin klaw-build -- all --raw /path/to/prec/body --out /tmp/prec --doc prec
```

For a whole snapshot or a targeted slice:

```bash
cargo run --locked --bin klaw-build -- full --snap /path/to/snapshot --out /tmp/full
cargo run --locked --bin klaw-build -- slice --base /tmp/full/law --target "개인정보 보호법 시행령" --out /tmp/part --dry-run
```

`full` orchestrates per-kind builds over a snapshot; see the usage line printed on bad arguments for the full option list. `slice` follows cited same-or-higher-tier documents and named parent statutes; `--down` also adds documents that directly cite the target, and `--dry-run` prints the plan.

## 6. Maintaining and Rebuilding This Guide

```bash
cargo run --locked --bin klaw-tools -- guide-check --affected    # chapters affected since origin/develop
cargo run --locked --bin klaw-tools -- guide-check --write       # regenerate index.json and README TOC
cargo run --locked --bin klaw-tools -- guide-build               # build ko & en PDFs in docs/guide/pdf/
cargo run --locked --bin klaw-tools -- guide-check               # format/pair/index check (freshness warns)
cargo run --locked --bin klaw-tools -- guide-check --check-pdf   # PDF source-hash check
```

Use `--strict` only when freshness warnings should fail the check; see `docs/guide/MAINTAINING.md`. A guide copy also lives in `klaw-web` and can diverge; consistency is tracked in #1000.
