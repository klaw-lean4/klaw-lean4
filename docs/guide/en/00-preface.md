---
id: preface
order: 0
lang: en
title: Before You Read
summary: Who this guide is for, how to read it, and the notation conventions used throughout.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - README.md
  - docs/guide/README.md
  - repos.lock.json
keywords:
  - how to read
  - audience
  - notation
---

# Before You Read

## Who Is This Guide For?

klaw-lean4 (**klaw** for short) is a tool that "compiles" Korean statutory texts much like a computer program, and checks the results with a formal proof checker called **Lean 4**. Most existing documentation in this repository is written for contributors who already know compiler theory, Lean, and Korean statutory conventions.

This guide is written for everyone else:

- Developers with no legal training who are curious how a machine can find inconsistencies across statutes.
- Lawyers and public officials who know the law, but find words like "Lean", "proof", and "kernel" unfamiliar.
- Anyone who wants to know precisely what this project claims—and what it does not claim.
- New contributors and AI agents starting work in this repository.

This guide makes four promises:

1. **No unexplained jargon.** Technical terms are explained in plain words when they first appear, and collected in the [Glossary](90-glossary.md).
2. **Examples before generalities.** Real articles and small examples come before formulas.
3. **Clear separation of claims.** Saying "the Lean kernel proved this" carries a different weight from "we measured this" or "this is a mechanical candidate". We never blur the two.
4. **No value judgments.** This guide never argues whether a law is good, bad, or what the legislature intended. It states only verifiable structural and logical facts.

## What You Will Be Able to Explain

After reading this guide, you will be able to explain:

- How klaw turns raw XML statutes into Lean 4 theorems step by step.
- What findings like "dangling citation", "normative conflict", or "fine ceiling exceeded" actually mean and how reliable each one is.
- What the five grades—A, B, C, M, and Abstained (judgment withheld)—separate.
- What the Lean kernel guarantees, and what it cannot guarantee.
- Why this project forbids LLMs in its runtime verification pipeline.
- How to run klaw yourself, report false positives, and keep this guide up to date.

## Reading Paths

| Goal | Recommended Chapters |
|---|---|
| Just want the big picture quickly | Chapter 1 |
| New to Korean law | Chapter 2 → Chapter 4 |
| New to logic and math | Chapter 3 → Chapter 4 |
| New to Lean | Chapter 5 |
| Follow the pipeline end-to-end | Chapters 6 → 7 → 8 → 9 → 10 |
| Understand every hand-written Lean theorem | Chapters 11 → 12 |
| Read the grades and output files | Chapter 13 |
| Explore the Constitution & National Assembly pilot | Chapter 14 |
| Know how much to trust the tool | Chapter 15 |
| Contribute code, reviews, or readings | Chapters 16 → 17 |
| Dive into the compiler analysis techniques | Chapter 18 |

If you are starting from scratch, read Chapters 1 through 6 in order, then pick the chapters you need.

## Conventions

- **Code and file paths** appear in monospace, like `crates/klaw-build/src/main.rs`, relative to the repository root. Files in the split-out sibling repositories are named with their repository, e.g. `klaw-norm` in `klaw-verify`.
- **Lean names** appear in monospace, like `fit_resolves` or `clash`.
- **Statute names** appear in brackets as in Korean usage (e.g., 「Pharmaceutical Affairs Act」 / 「약사법」), with article citations like Art. 21-2(2) (제21조의2 제2항).
- **Numbers** come with their source and snapshot date. Unless noted otherwise, corpus figures in this guide come from the **2026-12-09 input snapshot, re-analyzed 2026-12-12**, reported in `README.md`. Current values live in the auto-updated KPI/corpus tables in `README.md` and in each build's `summary.json` / `coverage.json`.
- Diagrams are drawn as plain text boxes inside code blocks so they render identically on GitHub and in PDF.

## Where This Guide Fits

| Document | Audience | Relationship to This Guide |
|---|---|---|
| `README.md` / `README.en.md` | First-time visitors | Results summary; Chapter 1 walks through the same ideas slowly |
| `docs/RIGOR.md` | Contributors, reviewers | Theory mapping and invariants; Chapters 6–12, 15, 18 unpack it |
| `docs/ROADMAP.md` | Contributors | Progress and limits; Chapter 15 unpacks the limits |
| `docs/REVIEW.md`, `CONTRIBUTING.md` | Reviewers | Review workflow; Chapters 13, 16 explain the background |
| `AGENTS.md` | Human & AI contributors | Collaboration rules; Chapter 16 explains why they exist |
| `pilot/README.md` | Pilot readers | Chapter 14 walks through it |

This repository (`klaw-lean4`) is the hub that owns the Lean kernel and the pipeline driver; collection, sentence parsing, verification, the store, and the portal live in separate repositories (see the repository map in Chapter 1). The guide centers on the hub and names which repository's binary runs each stage.

If this guide ever disagrees with the technical docs or source code, **the technical docs and code win**. See `docs/guide/MAINTAINING.md` for how to update chapters.

## Reading the Update Stamp

Each chapter header shows:

- **Updated**: when the chapter was last checked against the code and source texts.
- **Basis commit**: the git commit it was checked against.
- **Sources described**: the repository files covered by that chapter.

If a listed source file changed after the basis commit, `target/release/klaw-tools guide-check` (built in the hub) warns that the chapter may be stale.
