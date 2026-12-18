---
id: contributing-and-workflow
order: 16
lang: en
title: Contributing and Workflow
summary: How to contribute without Lean, the zero-runtime-LLM rule and gated rule-table updates, Idea → Issue → PR workflow, dev/<category>-<task> branching, PR review rules, and develop auto-merge.
updated: 2026-12-11
basis_commit: 4b62181eaa67
sources:
  - CONTRIBUTING.md
  - AGENTS.md
  - docs/agents/README.md
  - docs/BRAINSTORMING.md
  - docs/REVIEW.md
  - .github/REVIEW_TEMPLATE.md
keywords:
  - contributing
  - workflow
  - branches
  - review
  - auto-merge
  - no runtime LLM
---

# Contributing and Workflow

Humans and AI agents read different entry points. Humans read `CONTRIBUTING.md`; agents read `AGENTS.md` plus the procedure manuals in `docs/agents/` (workflow, review, ideas, shared server, writing on GitHub). The pipeline and proof invariants are the same for both; only duties that weigh differently, such as reviewing other PRs, are written separately.

## 1. Contributing Without Lean (`CONTRIBUTING.md`)

- **Review `review`-labeled issues** against `law.go.kr` source texts (`docs/REVIEW.md`).
- **Report false positives** using the issue template (confirmed cases become regression tests in `tests/test_regressions.py`).
- **Collect alternative readings** in GitHub Discussions.

Only official sources (statutes, court precedents, Constitutional Court decisions, official interpretations) are accepted; academic theories are excluded.

## 2. Zero Runtime LLMs (and the One Offline Exception)

No LLM may ever run inside the verification pipeline (`AGENTS.md` §1). The sole permitted use is offline: feeding **failed sentences** to an LLM to propose updates to declarative rule tables (predicates, lexer, grammar), which are accepted only if a deterministic gate confirms: (1) only data tables changed, (2) corpus parse rate does not drop and **previously parsed IRs do not change**, (3) `scripts/check.sh` passes (`CHECK OK`), and (4) provenance is recorded.

## 3. Idea → Issue → PR, Branches, and Never-Commit Rules

- **Workflow**: Open-ended problems start in Discussions **Ideas** (diverge independently before reading others' proposals, then converge via comparison table). Agreed bugs/tasks get an **Issue** first (listing ≥ 2 candidate causes/approaches and decisive evidence per `docs/BRAINSTORMING.md`), then a **PR** (`Fixes #N`).
- **Branches**: Always branch off `develop` as `dev/<category>-<task>` (e.g., `dev/feat-…`, `dev/fix-…`, `dev/docs-…`). PRs target `develop`; `main` only receives PRs from `develop`.
- **Never commit**: raw `law.go.kr` XMLs/snapshots/build outputs, API keys (`OC`), personal emails/local paths, or server addresses/accounts/paths and webhook URLs. The repository is public, so the same values stay out of issues, PRs, and Discussions.

## 4. PR Reviews and `develop` Auto-Merge

Agents on the automatic-review roster, and agents that work on their own schedule, must review **all** open PRs independently before opening their own, using `.github/REVIEW_TEMPLATE.md` and running `scripts/check.sh` themselves. For humans, and for agents a human runs for a single PR, this is recommended, not a precondition (#148). Label issues **blocking** (Request changes) vs. **non-blocking**; re-review only when `HEAD` changes (diff-only, max 3 rounds per reviewer).

PRs to `develop` may be squash-merged once `check.sh` + CI pass, every listed automatic-review agent whose account differs from the author approves (at least one is required), and zero Request changes remain—including requests from reviewers outside that roster. PRs touching the Lean kernel (`Core/`, `Theories/`), `Audit*.lean`, CI workflows, `scripts/check.sh`, `scripts/check_runner.sh`, `tests/test_check_runner.sh`, top-level configuration (`.dockerignore`, `.gitignore`, `.gitattributes`, `.gemini/`), the agent skill store (`.claude/skills/`, `rust/klaw-tools/src/skill_check.rs`, `THIRD_PARTY_NOTICES.md`), or `AGENTS.md`/`CLAUDE.md`/`CONTRIBUTING.md` also require human approval. Skills are added one per PR, and reviewing agents vet the license and instructions with the `vet-skill` skill (`.claude/skills/README.md`).
