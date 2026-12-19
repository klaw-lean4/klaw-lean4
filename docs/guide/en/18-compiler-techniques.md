---
id: compiler-techniques
order: 18
lang: en
title: Compiler Analysis Techniques
summary: Plain-language guide to the static analysis techniques in docs/RIGOR.md §11—grammar lint, Tarjan SCC, dominators, reaching definitions, live names, GraphCheck, Farkas/Bellman-Ford—with implementation ownership and pipeline status.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - docs/RIGOR.md
  - lean/KLawC/Theories/GraphCheck.lean
  - lean/KLawC/Core/Farkas.lean
  - lean/KLawC/Core/Quorum.lean
  - lean/KLawC/Theories/EarleyCert.lean
  - repos.lock.json
keywords:
  - compiler techniques
  - dataflow analysis
  - reaching definitions
  - strongly connected components
  - dominator tree
  - Datalog
  - Farkas
---

# Compiler Analysis Techniques

klaw treats a corpus of statutes like a **large program** (`docs/RIGOR.md` §§6, 11):

| Legal Concept | Compiler Concept | Use in klaw |
|---|---|---|
| Definition ("X means …") | Variable definition | Reaching definitions, definition conflicts |
| "In this Act / Article" | Lexical scope | Region-based analysis |
| *Junyong* ("apply Art. N mutatis mutandis") | Call edge | Call graph, SCC cycles, call-site substitution |
| Delegation ("prescribed by Decree") | External function declaration | Unreceived delegations, dominator chains |
| Deleted article | Dead definition | Use of dead definition (`deletedArticle`) |

The implementations do not live in this hub repository anymore: sentence parsing/lexer/grammar belong to `klaw-parser`, citation linking and norm/numeric checks to `klaw-verify`, and the hub pins stage binaries in `repos.lock.json`. Only the kernel-side certificates (`GraphCheck.lean`, `Farkas.lean`, `EarleyCert.lean`) are here under `lean/KLawC/`. Status labels (applied/implemented) follow `docs/RIGOR.md` §11 and may lag the owning repositories.

## 1. Lexing, Grammar, and Graph Algorithms

- **Longest-match lexer & `lexer_overlaps`**: regex patterns matched longest-first, ties broken by rule order (applied; overlap checker implemented).
- **Grammar lint (FIRST / FOLLOW / nullable)**: verifies the grammar has zero unproductive, unreachable, or undefined symbols; the check runs in the grammar-owning repository's tests (`klaw-parser`), not in the hub `check.sh` (applied).
- **Iterative Tarjan SCC**: finds *junyong* cycles without recursion-depth limits (applied).
- **Topological sort**: orders acyclic dependency graphs and rejects cycles (implemented).
- **Dominator tree**: traces Act → Decree → Rule delegation roots for Grade M typing candidates (applied).
- **Remembered set (`klaw-build all --incremental`)**: reverse-reference index to skip unchanged statutes and re-check dependents (applied).

## 2. Dataflow, Normalization, Datalog, and Constraints

- **Monotone framework & MFP**: finite-height semilattice fixed-point engine powering **reaching definitions** (`use_before_definition` / definition conflicts) and **live names** (`unused_definitions`) (applied). Because MFP is conservative, signals are Grade M.
- **Constant propagation**: undef / constant / overdefined lattice for amounts (implemented).
- **Value numbering vs. sorted strings**: sorted-string normal forms are applied across worker processes because hash-interned IDs would differ per worker; value numbering is implemented.
- **Unification + `UnionFind`**: merges subparagraph-referenced terms with their defined terms (applied); alias chains implemented.
- **Datalog + `GraphCheck.lean`**: stratified Datalog evaluation was discussed for reachability/isolation rules, but the hub has no Datalog implementation and no `check.sh` cross-check. The kernel basis is the decision function and theorems in `Theories/GraphCheck.lean` (kernel theorems only).
- **Fourier–Motzkin & Bellman–Ford**: Farkas certificates are produced outside the kernel—negative-cycle certificates for deadlines (`Checks/Z*`) and multiplier certificates for quorum inclusion (`Core/Quorum.lean`)—and re-checked by `Farkas.check_sound`. No `check.sh` step runs this cross-check (applied to deadlines and quorums).
- **Lexicographic article order**: expands `"Arts. N to M"` including branch articles (applied).
- **CYK noun-phrase grammar** (implementation in `klaw-parser`), **amendment application** (owning repository and wiring status in `docs/ROADMAP.md`), **IR roundtrip & fidelity** (applied; figures are dated snapshots, current values in build outputs).
