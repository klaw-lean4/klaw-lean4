---
id: compiler-techniques
order: 18
lang: en
title: Compiler Analysis Techniques
summary: Plain-language guide to the static analysis algorithms in ksem/analysis.py and docs/RIGOR.md §11—grammar lint, Tarjan SCC, dominators, reaching definitions, live names, Datalog + GraphCheck, Farkas/Bellman-Ford, and their pipeline status.
updated: 2026-12-10
basis_commit: a43b421102dd
sources:
  - ksem/analysis.py
  - docs/RIGOR.md
  - docs/reading/compilers.md
  - tests/test_analysis.py
  - lean/KLawC/Theories/GraphCheck.lean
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

`ksem/analysis.py` implements these standard algorithms, unit-tested in `tests/test_analysis.py`.

## 1. Lexing, Grammar, and Graph Algorithms

- **Longest-match lexer & `lexer_overlaps`**: regex patterns matched longest-first, ties broken by rule order (applied; overlap checker implemented).
- **`grammar_lint` (FIRST / FOLLOW / nullable)**: verifies `ksem.GRAMMAR` has zero unproductive, unreachable, or undefined symbols on every `check.sh` run (applied).
- **Iterative Tarjan SCC (`sccs`, `klawc.tarjan`)**: finds *junyong* cycles without recursion-depth limits, tested on 50,000-node chains (applied).
- **Topological sort (`topo_order`)**: orders acyclic dependency graphs and rejects cycles (implemented).
- **Dominator tree (`dominators`, `ksemcheck.delegation_chains`)**: traces Act → Decree → Rule delegation roots for Grade M typing candidates (applied).
- **Remembered set (`remembered_set`, `--incremental`)**: reverse-reference index to skip unchanged statutes and re-check dependents (applied).

## 2. Dataflow, Normalization, Datalog, and Constraints

- **Monotone framework & MFP (`mfp`)**: finite-height semilattice fixed-point engine powering **`reaching_definitions`** (`use_before_definition` / definition conflicts) and **`live_names`** (`unused_definitions`) in `def_flow` (applied). Because MFP is conservative, signals are Grade M.
- **Constant propagation (`const_meet`)**: undef / constant / overdefined lattice for amounts (implemented).
- **Value numbering vs. sorted strings (`Interner` vs. `sort_conj`)**: `sort_conj` is applied across worker processes because hash-interned IDs would differ per worker; `Interner` is implemented.
- **Unification + `UnionFind`**: merges subparagraph-referenced terms with their defined terms (applied); alias chains implemented.
- **Stratified `datalog` + `GraphCheck.lean`**: semi-naive evaluation rejecting unsafe rules and unstratified negation, cross-checked against Lean's `GraphCheck` in `check.sh` 7c (implemented).
- **Fourier–Motzkin & Bellman–Ford (`fourier_motzkin`, `negative_cycle`, `diff_to_lin`)**: negative-cycle Farkas certificates are applied to deadlines (`Checks/Z*`); multi-variable amount elimination is implemented.
- **Lexicographic article order (`art_key`, `art_range`)**: expands `"Arts. N to M"` including branch articles (applied).
- **CYK noun-phrase grammar (`knp.py`)**, **amendment application (`kamend.py`, implemented)**, **IR roundtrip & fidelity (`roundtrip.py`, `fidelity.py`, applied)**.
