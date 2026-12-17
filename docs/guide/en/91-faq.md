---
id: faq
order: 91
lang: en
title: Frequently Asked Questions
summary: Answers to common questions on the runtime LLM ban, '0 Grade B contradictions', relationship to courts/lawyers, missing raw XMLs, grades, dual linkers, truncation, and contributing.
updated: 2026-12-17
basis_commit: c47dca262372
sources:
  - README.md
  - docs/RIGOR.md
  - AGENTS.md
  - docs/REVIEW.md
  - docs/guide/MAINTAINING.md
  - rust/klaw-tools/src/guide_check.rs
  - rust/klaw-tools/src/guide_build.rs
keywords:
  - FAQ
  - questions
---

# Frequently Asked Questions

### Q1. Why not use an LLM at runtime to parse statutory Korean?

Reproducibility and auditability. A verification tool must produce the exact same output on the exact same input every time, with traceable rules. LLMs are only permitted **offline** to propose updates to declarative rule tables from failed sentences, and every proposal must pass a deterministic gate confirming that existing parsed IRs do not change and `scripts/check.sh` passes (`AGENTS.md` §1).

### Q2. Does "0 Grade B contradictions" mean Korean law has no contradictions?

No. As `docs/RIGOR.md` §12 documents, only 0.2% of conflict candidates on the 4,506-statute baseline were confirmed to target the exact same act, and only 14.3% of subjects matched a statutory definition verbatim. Much of "0 Grade B" reflects coarse granularity that prevents pairs from being matched yet.

### Q3. Does klaw replace lawyers or courts?

No. klaw does not judge fairness, policy, or legislative intent. Open-textured terms stay uninterpreted, and human reviewers verify against `law.go.kr` whether formal statements match the source text (`docs/REVIEW.md`).

### Q4. Why aren't real Korean statute XMLs committed to the repository?

Raw `law.go.kr` data and snapshots are large and change frequently, and API keys (`OC`) must never be committed (`AGENTS.md` §6). Only hand-written synthetic samples live in `tests/samples/`.

### Q5. Are Grade C or Grade M findings "errors"?

No. Grade **A** is a structural fault the kernel checks over the extracted article table (extraction itself is outside the kernel); Grade **B** is an unconditional clash across all situations; Grade **C** is a witness clash assuming independent atoms (or stem-matched numeric candidate) for human review; Grade **M** is an unproved mechanical signal kept in reports only (`AGENTS.md` §9).

### Q6. Why maintain two separate linkers/front-ends (`ksem/` and `compiler/`)?

Citation linking is a common source of subtle bugs. Running two independent implementations and comparing them via `ksem/merge_report.py` (N-version cross-checking) exposes discrepancies quickly—though agreed results are also spot-checked against source text.

### Q7. What does `readings_truncated` mean?

Earley/SPPF keeps at most `K = 12` distinct equal-cost IRs per node. When more than 12 exist, some are dropped and `readings_truncated` is flagged so "for all readings" claims are read with that caveat and the unit is never promoted to Grade B.

### Q8. Can I contribute without knowing Lean or Python?

Yes. Reviewing `review`-labeled GitHub issues against `law.go.kr`, reporting false positives, and collecting alternative readings in Discussions require no Lean knowledge (`docs/REVIEW.md`, `CONTRIBUTING.md`).

### Q9. How is this guide kept in sync with the code?

`rust/target/release/klaw-tools guide-check --affected` compares changed source files since the requested base (default `origin/develop`) with each chapter's `sources` list. Separately, the normal check warns when a source changed after a chapter's `basis_commit`. After updating both language versions, use `--write` to regenerate the index/TOC and rebuild the PDFs. The normal check fails only for format/pair/index errors; `--check-pdf` verifies source hashes, while `--strict` also fails on freshness warnings (`docs/guide/MAINTAINING.md`).
