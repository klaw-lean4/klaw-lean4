---
id: logic-basics
order: 3
lang: en
title: Logic and Math Basics
summary: Propositions, truth values, valuations (situations), the definition of a clash, 'for all' vs 'there exists', witnesses, numeric intervals, linear inequalities, and graphs explained with examples.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - lean/KLawC/Core/Deontic.lean
  - lean/KLawC/Core/Arith.lean
  - lean/KLawC/Core/Farkas.lean
  - lean/KLawC/Examples/Yaksa.lean
keywords:
  - proposition
  - truth value
  - valuation
  - witness
  - universal
  - existential
  - interval
  - graph
---

# Logic and Math Basics

klaw's central idea is to translate statutory sentences into **shapes whose truth or falsity can be computed**. This chapter explains the logic and math behind those shapes, assuming only high-school math and following the Pharmaceutical Affairs Act example from Chapter 1.

## 1. Propositions and Truth Values

A **proposition** is a statement that is either true (`true`) or false (`false`): "a report was received", "the transferee is a pharmacist", "it conforms to this Act". In Lean, this two-value type is `Bool`.

## 2. Atoms: Uninterpreted Propositions

klaw does not try to define what legal conditions mean in the real world. Instead, it turns each condition phrase into a numbered **atom**:

| Atom | Phrase (`Yaksa.lean`) |
|---|---|
| 0 | A report was received |
| 1 | Conforms to this Act |
| 2 | Transferee is a pharmacist |
| 3 | Transferee is an oriental pharmacist |
| 4 | Falls under Art. 5 |

Phrases like "justifiable ground" or "reasonable period" are decided case by case by courts. By leaving atoms uninterpreted, klaw only proves facts that hold **no matter what truth value the atoms take** (respecting open texture; Chapter 4).

## 3. Literals: An Atom or Its Negation

A **literal** is an atom or its negation ("not a pharmacist"). Lean represents a literal as a pair `(atom_id, negated)` of type `Nat × Bool`:

- `(2, false)` means "transferee **is** a pharmacist".
- `(2, true)` means "transferee is **not** a pharmacist" (`true` = negated).

## 4. Valuations: Assigning Truth to Every Atom

A **valuation** (situation) assigns `true` or `false` to every atom number:

```lean
abbrev Val := Nat → Bool
```

With n atoms, there are 2^n possible valuations (8 for 3 atoms, 1,024 for 10 atoms, over a million for 20). `ofList [0, 1]` denotes the valuation where only atoms 0 and 1 are `true`.

## 5. Norms and Clashes

In `lean/KLawC/Core/Deontic.lean`, a norm has four fields:

```lean
structure Norm where
  mod   : Mod                 -- obl | perm | proh | nopower
  act   : Nat                 -- act id
  conds : List (Nat × Bool)   -- condition literals (all must hold)
  excs  : List Nat            -- exception atoms (none may hold)
```

A norm **applies** in valuation `v` (`Norm.applies n v`) when every literal in `conds` holds and no atom in `excs` is `true`. Two norms **clash** in `v` (`clash a b v`) when:

1. They target the **same act** (`a.act == b.act`).
2. Their modalities are **opposed** (`opposed a.mod b.mod`).
3. Norm `a` **applies** in `v`.
4. Norm `b` **applies** in `v`.

Notice that whether two norms clash **depends on the situation `v`**.

## 6. "There Exists" vs. "For All", and Witnesses

| Quantifier | Symbol | Meaning | How to prove |
|---|---|---|---|
| Existential | `∃` | At least one x satisfies P(x) | Exhibit one concrete **witness** |
| Universal | `∀` | Every x satisfies P(x) | Check all cases (enumeration) or give a general proof |

In `Yaksa.lean`, `witness_R1` exhibits `ofList [0, 1]` (report received, conforms to Act, neither pharmacist nor oriental pharmacist) as a concrete witness where `A` and `B11` clash.

To prove "no clash in **any** situation" (`∀ v, clash a b v = false`), klaw uses two methods:

1. **Enumeration** (`consistent_of_check`): test all 2^|A| assignments over the atoms appearing in the two norms (capped at 64 atoms, `ATOM_CAP` in `crates/klaw-emit/src/checks.rs`).
2. **General theorems** (e.g., `clash_false_of_contra`, `fit_resolves`): proved once for any number of atoms, then simply applied.

## 7. Constraints (CNF) and Readings

Background relationships between atoms—such as "`conforms to this Act` cannot be true when a prohibition condition of this Act holds"—are expressed as **CNF clauses** (disjunctions of literals that must all hold together). Under `fitClause`, `no_conflict_all_readings` proves that for **every reading** `bs ∈ readings` (e.g., both parses `R1` and `R2` of "not a pharmacist or oriental pharmacist, or Art. 5") and **every situation** `v`, no clash occurs.

## 8. Numeric Intervals

Numeric rules ("within 30 days", "at least 2 years", "exceeding 3 years") are modeled as intervals `Iv` (`lean/KLawC/Core/Arith.lean`) with `lo`, optional `hi`, and `loOpen`/`hiOpen` flags for strict bounds (`<`, `>`).

When two intervals for the same subject/act/unit have an empty intersection over the rationals (`(a.meet b).isEmptyQ = true`), no rational `p/q` can satisfy both at once (`disjointQ_sound`); over the naturals the corresponding check is `isEmptyNat`/`disjoint_sound`, which also treats open adjacent intervals such as `(0, 1)` as empty. Using rationals via cross-multiplication avoids integer rounding errors on mixed units or strict inequalities.

## 9. Linear Inequalities and Farkas Certificates

Deadlines relate two events: "notify at least 10 days before the effective date" is `t_notify - t_eff ≤ -10`, while "take effect within 5 days after notice" is `t_eff - t_notify ≤ 5`. Adding them gives `0 ≤ -5`, which is impossible.

In general, if non-negative multipliers `λ` combine linear inequalities `a_i·x ≤ b_i` so that all variable coefficients sum to 0 and the right-hand side sums to `< 0`, no integer solution exists. The Rust checker (`klaw-norm` in `klaw-verify`, Fourier–Motzkin elimination or Bellman–Ford negative-cycle detection) finds the multipliers, and Lean's `Farkas.check` + `check_sound` (`Core/Farkas.lean`) re-verifies the arithmetic inside the kernel. Finding is hard; checking is trivial.

## 10. Graphs and Computation vs. Proof

Cross-references, *junyong*, and delegations form directed **graphs** (nodes and edges). Reachability, cycles (strongly connected components), and dominators (nodes every path from the root must pass through) are computed over these graphs.

Throughout klaw, **computation** (`Bool` decision procedures like `clash`, `Ref.ok`, `Fine.ok`) is paired with **proof** (general soundness theorems like `Ref.ok_sound`, `Fine.all_within`, `check_sound`) so the Lean kernel does the heavy lifting reliably.
