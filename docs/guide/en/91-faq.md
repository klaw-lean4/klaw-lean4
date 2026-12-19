---
id: faq
order: 91
lang: en
title: Frequently Asked Questions
summary: Answers to common questions on the runtime LLM ban, '0 Grade B contradictions', relationship to courts/lawyers, missing raw XMLs, grades, the repository split, truncation, and contributing.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - README.md
  - docs/RIGOR.md
  - AGENTS.md
  - docs/REVIEW.md
  - docs/guide/MAINTAINING.md
  - crates/klaw-tools/src/guide_check.rs
  - crates/klaw-tools/src/guide_build.rs
  - repos.lock.json
keywords:
  - FAQ
  - questions
---

# Frequently Asked Questions

### Q1. Why not use an LLM at runtime to parse statutory Korean?

Reproducibility and auditability. A verification tool must produce the exact same output on the exact same input every time, with traceable rules. Even the rule-table proposal tool (`klaw-tools propose-norm-rules`) rejects LLM options and proposes updates from word-frequency tables only (`AGENTS.md` §3, Chapter 16).

### Q2. Does "0 Grade B contradictions" mean Korean law has no contradictions?

No. On the 2026-12-09 baseline (`docs/RIGOR.md` §12), only 0.2% of conflict candidates were confirmed to target the exact same act, and only 14.3% of subjects matched a statutory definition verbatim. Much of "0 Grade B" reflects coarse granularity that prevents pairs from being matched yet. For current numbers, check the latest build outputs and the `reports` daily reports.

### Q3. Does klaw replace lawyers or courts?

No. klaw does not judge fairness, policy, or legislative intent. Open-textured terms stay uninterpreted, and human reviewers verify against `law.go.kr` whether formal statements match the source text (`docs/REVIEW.md`).

### Q4. Why aren't real Korean statute XMLs committed to the repository?

Raw `law.go.kr` data and snapshots are large and change frequently, and API keys (`OC`) must never be committed (`AGENTS.md` §3). Only hand-written synthetic samples live in `tests/samples/`; collection is the `klaw-ingest` collectors' job, with keys injected via environment or file only.

### Q5. Are Grade C or Grade M findings "errors"?

No. Grade **A** is a structural fault the kernel checks over the extracted article table (extraction itself is outside the kernel); Grade **B** is an unconditional clash across all situations; Grade **C** is a witness clash assuming independent atoms (or stem-matched numeric candidate) for human review; Grade **M** is an unproved mechanical signal kept in reports only.

### Q6. Why is the project split across 9 repositories?

Each stage has a different owner and change rate. This hub owns the Lean kernel, generator, and orchestrator; `klaw-spec` the immutable spec and governance tools; `klaw-ingest` collection/XML; `klaw-parser` the sentence parser; `klaw-verify` the verification engine; `klaw-store` store/serving; `klaw-web` portal/site; `klaw-infra` private operations; `reports` daily reports. Repositories connect through `klaw-spec` schema/golden-vector contracts, and the hub pins stage binaries by tag/revision in `repos.lock.json`. Changes go as PRs to the owning repository.

### Q7. What does `readings_truncated` mean?

Earley/SPPF keeps at most `K = 12` distinct equal-cost IRs per node. When more than 12 exist, some are dropped and `readings_truncated` is flagged so "for all readings" claims are read with that caveat and the unit is never promoted to Grade B.

### Q8. Can I contribute without knowing Lean or Rust?

Yes. Reviewing `review`-labeled GitHub issues against `law.go.kr`, reporting false positives, and collecting alternative readings in Discussions require no Lean or Rust knowledge (`docs/REVIEW.md`, `CONTRIBUTING.md`).

### Q9. How is this guide kept in sync with the code?

`cargo run --locked --bin klaw-tools -- guide-check --affected` compares changed source files since the requested base (default `origin/develop`) with each chapter's `sources` list. Separately, the normal check warns when a source changed after a chapter's `basis_commit`. After updating both language versions, use `--write` to regenerate the index/TOC and rebuild the PDFs. The normal check fails only for format/pair/index errors; `--check-pdf` verifies source hashes, while `--strict` also fails on freshness warnings (`docs/guide/MAINTAINING.md`). A guide copy also lives in `klaw-web` and can diverge; consistency is tracked in #1000.
