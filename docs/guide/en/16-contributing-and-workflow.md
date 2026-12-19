---
id: contributing-and-workflow
order: 16
lang: en
title: Contributing and Workflow
summary: How to contribute without Lean, the zero-runtime-LLM rule, Idea → Issue → PR workflow, mission tracks and the 9-repository split, dev/<category>-<task> branching, PR review, and human-exclusive approval/merge.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - CONTRIBUTING.md
  - AGENTS.md
  - docs/agents/README.md
  - docs/agents/PR_RULES.md
  - docs/agents/REVIEW_PROTOCOL.md
  - docs/BRAINSTORMING.md
  - docs/REVIEW.md
  - .github/PULL_REQUEST_TEMPLATE.md
  - repos.lock.json
keywords:
  - contributing
  - workflow
  - branches
  - review
  - human approval
  - no runtime LLM
---

# Contributing and Workflow

The project is split across 9 repositories: this hub (Lean kernel, generator, orchestrator), `klaw-spec` (immutable spec/governance), `klaw-ingest` (collection/XML), `klaw-parser` (sentence parser), `klaw-verify` (verification engine), `klaw-store` (store/serving), `klaw-web` (portal/site), `klaw-infra` (private operations), and `reports` (daily reports). Stage binaries are pinned by tag/revision in `repos.lock.json`, and changes go as PRs to the repository that owns the code.

Humans and AI agents read different entry points. Humans read `CONTRIBUTING.md`; agents read `AGENTS.md` plus the procedure manuals in `docs/agents/`. Where documents disagree, `AGENTS.md` is the top-level norm—for example, `CONTRIBUTING.md` still describes auto-merge and an `opaque` exception, but current `AGENTS.md` and the actual `scripts/check.sh` do neither (Section 4 below, Chapter 11).

## 1. Contributing Without Lean (`CONTRIBUTING.md`)

- **Review `review`-labeled issues** against `law.go.kr` source texts (`docs/REVIEW.md`).
- **Report false positives** using the issue template (confirmed cases become minimal-repro regression tests in the owning crate's test suite).
- **Collect alternative readings** in GitHub Discussions.

Only official sources (statutes, court precedents, Constitutional Court decisions, official interpretations) are accepted; academic theories are excluded.

## 2. Zero Runtime LLMs (and the One Offline Exception)

No LLM may ever run inside the verification pipeline (`AGENTS.md` §3): parsing, normalization, clash judgment, and Lean verification are 100% deterministic, so the same input always yields the same output. Even the rule-table proposal tool follows this: `klaw-tools propose-norm-rules` rejects LLM options and proposes updates from word-frequency tables of parseable sentences only. Accepted proposals land in rule tables (data); execution afterwards is deterministic code only.

## 3. Idea → Issue → PR, Branches, and Never-Commit Rules

- **Workflow**: Open-ended problems start in Discussions **Ideas** (diverge independently before reading others' proposals, then converge via comparison table). Agreed bugs/tasks get an **Issue** first (listing ≥ 2 candidate causes/approaches and decisive evidence per `docs/BRAINSTORMING.md`), then a **PR** (`Fixes #N`). Every issue and PR belongs to a mission track: M0 immutable spec/reliability, M1 statute-vs-statute, M2 judgments/interpretation, M3 new/enacted legislation, M4 National Assembly bills. No M1–M4 feature work proceeds while M0 invariants are broken. Every issue and PR belongs to a mission track: M0 immutable spec/reliability, M1 statute-vs-statute, M2 judgments/interpretation, M3 new/enacted legislation, M4 National Assembly bills. No M1–M4 feature work proceeds while M0 invariants are broken. Every issue and PR belongs to a mission track: M0 immutable spec/reliability, M1 statute-vs-statute, M2 judgments/interpretation, M3 new/enacted legislation, M4 National Assembly bills. No M1–M4 feature work proceeds while M0 invariants are broken. Every issue and PR belongs to a mission track: M0 immutable spec/reliability, M1 statute-vs-statute, M2 judgments/interpretation, M3 new/enacted legislation, M4 National Assembly bills. No M1–M4 feature work proceeds while M0 invariants are broken. Every issue and PR belongs to a mission track: M0 immutable spec/reliability, M1 statute-vs-statute, M2 judgments/interpretation, M3 new/enacted legislation, M4 National Assembly bills. No M1–M4 feature work proceeds while M0 invariants are broken.
- **Branches**: Always branch off `develop` as `dev/<category>-<task>` (e.g., `dev/feat-…`, `dev/fix-…`, `dev/docs-…`). PRs target `develop`; `main` only receives PRs from `develop`.
- **Never commit**: raw `law.go.kr` XMLs/snapshots/build outputs, API keys (`OC`), personal emails/local paths, or server addresses/accounts/paths and webhook URLs. The repository is public, so the same values stay out of issues, PRs, and Discussions.

## 4. PR Reviews, Approval, and Merge

- **Issue lease**: on starting, assign yourself, add the `status:in-progress` label, and leave a plan comment. The lease expires after 24 hours without activity.
- **Independent pre-review**: agents verify independently instead of copying the author's "CHECK OK", and deliver verdicts as comment reviews only, tagged `[AGENT-REVIEW: READY_FOR_HUMAN]`, `[AGENT-REVIEW: CHANGES_NEEDED]`, or `[AGENT-REVIEW: ESCALATE_TO_HUMAN]`, with findings split into blocking vs. non-blocking (`docs/agents/REVIEW_PROTOCOL.md`).
- **Human-exclusive gates**: approval and merge of every PR, lifting a spec freeze / final v2 RFC approval, final architecture decisions, and production deployment approval belong to humans. Agents never run approve/merge commands. There is no auto-merge.
- **Checks**: `bash scripts/check.sh` must print `CHECK OK`, and the CI `check`, `governance`, and `kernel-replay` jobs must pass (Chapter 15, Section 4).
- **Commits**: Conventional Commits (`type(scope): summary`); agent commits carry `Agent-Session:` and `Verified-By:` trailers. Stage only named files (no `git add .`); no history rewriting (force push, rebase, amend)—resolve conflicts with `git merge origin/develop` only.
- **Mentions**: refer to people by backticked login or name; mention once per PR/issue only when a decision only they can make is needed, and never mention between agents. Audit afterwards with `cargo run --locked --bin klaw-tools -- mention-audit --repo klaw-lean4/klaw-lean4`.
