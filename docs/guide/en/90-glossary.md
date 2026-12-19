---
id: glossary
order: 90
lang: en
title: Glossary
summary: Plain-language definitions of legal, logic/math, Lean/verification, and compiler/klaw terms used throughout this guide, with chapter cross-references.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - docs/RIGOR.md
  - README.md
  - AGENTS.md
  - crates/klaw-build/src/main.rs
  - lean/KLawC/Core/Deontic.lean
  - lean/KLawC/Core/Refs.lean
  - scripts/check.sh
keywords:
  - glossary
  - terms
---

# Glossary

## 1. Legal Terms

| Term | Korean | Meaning | Ch. |
|---|---|---|---|
| **Addenda** | 부칙 (*buchik*) | Final provisions on effective dates and transitional rules | 2, 7 |
| **Administrative fine** | 과태료 (*gwataeryo*) | Non-criminal monetary penalty subject to statutory ceilings | 2, 10 |
| **Annex** | 별표 (*byeolpyo*) | Appended table (fine schedules, fee tables) | 2, 10 |
| **Article / Para / Subpara / Item** | 조·항·호·목 | Statutory hierarchy: 제N조 → ① → 1. → 가. | 2 |
| **Branch number** | 가지번호 | Inserted numbering like 제3조의2 (encoded as `3002`) | 2 |
| **Delegation** | 위임 (*wiim*) | "Prescribed by Presidential Decree", delegating rules to a lower tier | 2, 7, 10 |
| **Law family** | 법령 가족 | An Act with its Presidential Decree & Ministerial Rules (`family_key`) | 2, 9 |
| **Legal hierarchy** | 위계 (*wigye*) | Constitution → Act → Decree → Rule → Admin Rule; Ordinance → Local Rule | 2, 11 |
| ***Lex specialis*** | 특별법 우선 | More specific norm overrides general norm at the same tier | 4, 9 |
| **Modality** | 양상 (*yangsang*) | `OBL` (obligation), `PROH` (prohibition), `PERM` (permission), `NOPOWER` | 2, 3 |
| ***Mutatis mutandis*** | 준용 (*junyong*) | Applying another article with necessary substitutions | 2, 7, 8 |
| **Open texture** | 열린 개념 | Indeterminate phrases ("justifiable ground") left uninterpreted | 4, 11 |
| **Proviso** | 단서 (*danseo*) | "Provided, That …" (`다만`), stating an exception to the main text | 2, 4 |
| **Statutory reservation** | 법률유보 | Duty/restriction requires statute or higher-tier delegation | 2, 4, 9 |

## 2. Logic & Math Terms

| Term | Meaning | Ch. |
|---|---|---|
| **Atom** | Uninterpreted proposition identified by an integer ID | 3, 4 |
| **Default logic** | Reasoning where rules apply unless an exception holds (Catala style) | 4 |
| **Disjoint** | Two intervals/sets with empty intersection | 3, 10 |
| **Dominator** | Node every path from the root must pass through | 3, 18 |
| **Farkas certificate** | Non-negative multipliers proving linear constraints are infeasible | 3, 10 |
| **Literal** | Atom or its negation; `(Nat × Bool)` where `true` = negated | 3 |
| **Principle of explosion** | Classical logic effect where one `False` proves anything | 4, 11 |
| **SCC** | Strongly connected component (maximal mutually reachable subgraph) | 3, 7, 18 |
| **Valuation (`Val`)** | Truth assignment `Nat → Bool` to all atoms | 3 |
| **Witness** | Concrete valuation or value proving an existential (`∃`) claim | 3, 9 |

## 3. Lean & Verification Terms

| Term | Meaning | Ch. |
|---|---|---|
| **Axiom audit (`#audit_axioms`)** | Build-time check that every declaration uses only `propext`, `Classical.choice`, `Quot.sound` | 5, 11 |
| **`decide` / `native_decide`** | Kernel evaluation (allowed) vs. compiled native execution (banned) | 5 |
| **Kernel** | Small trusted type-checker inside Lean (`leanchecker --fresh` re-runs it) | 5, 15 |
| **Golden vectors** | Reference input/output pairs in the `klaw-spec` contracts, used to check stage implementations against the contract | 6, 15, 16 |
| **`opaque`** | Uninterpreted constant; the current `check.sh` bans declarations everywhere under `lean/KLawC/` (no exception) | 4, 11 |
| **Soundness** | Theorem that a fast `Bool` check passing implies the `Prop` spec holds | 7, 10, 11 |
| **Structural recursion** | Recursion decreasing on input structure so `decide` reduces cleanly | 5 |
| **TCB** | Trusted Computing Base—minimal components that must be trusted | 5, 15 |

## 4. Compiler & klaw Terms

| Term | Meaning | Ch. |
|---|---|---|
| **Anaphora** | Cross-sentence reference ("in such cases", "such term") | 8 |
| **Bucket / Shard** | Laws/refs in 128 hash buckets; generated modules in 400-module shards (`S000.lean`, …) for scalable builds | 12 |
| **Cover (`Cover.lean`)** | Total 4-way classification including unparsed `.opaque` units | 4, 9, 11 |
| **Formalization failure** | Unparsed sentence counted honestly in `coverage.json` | 1, 8 |
| **Granularity** | How finely norm slots (subject, act, object, condition, time, amount) are structured | 8, 15 |
| **IR** | Intermediate representation between raw text and Lean | 6, 8 |
| **Reading / `readings_truncated`** | Distinct minimal-cost parse; truncated when > `K=12` equal-cost IRs | 8, 15 |
| **Roundtrip** | Text roundtrip and IR roundtrip measurements; figures are dated snapshots | 6, 8, 15 |
| **Full snapshot build** | `klaw-build full` | Orchestrates per-kind builds over a snapshot | 6, 17 |
| **Targeted slice** | `klaw-build slice` | Builds a target with its cited same-or-higher-tier documents and parent statutes | 6, 17 |
| **SPPF** | Shared Packed Parse Forest storing all Earley parses compactly | 8 |
