---
id: lean-basics
order: 5
lang: en
title: Lean and the Proof Checker
summary: What Lean 4 is, why only its small kernel needs to be trusted, how to read Lean definitions and theorems, decide vs. native_decide, banned tokens, and the #audit_axioms check.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - lean/KLawC/AuditCmd.lean
  - lean/KLawC/Audit.lean
  - lean/lakefile.toml
  - lean/lean-toolchain
  - scripts/check.sh
  - scripts/check_runner.sh
  - scripts/lake_gate.sh
  - tests/test_check_gate.sh
  - tests/test_check_runner.sh
  - crates/klaw-emit/src/checks.rs
keywords:
  - Lean 4
  - kernel
  - decide
  - axiom audit
  - sorry
  - native_decide
---

# Lean and the Proof Checker

## 1. What Is Lean?

**Lean 4** is both a programming language and a **proof assistant**. When you write a mathematical statement and its proof in Lean, Lean mechanically checks every logical step. If anything is invalid, the build fails. klaw pins Lean 4 `v4.35.0` (`lean/lean-toolchain`).

Why use Lean instead of trusting the checker program? Programs can have bugs. With Lean, the Rust generator's job is to emit statements and witnesses; **the Lean kernel decides whether a theorem actually holds**.

## 2. The Kernel: Small Trusted Core

Even inside Lean, you do not have to trust tactics (`simp`, `omega`, `decide`). Tactics search for proofs and emit a proof term; a small, simple **kernel** type-checks that proof term independently. In CI, `leanchecker --fresh` re-checks all compiled `.olean` files from scratch.

## 3. Reading Lean Code

You only need a few pieces of syntax to read klaw's Lean files:

- `def name (arg : Type) : ReturnType := body` defines a function or value.
- `theorem name (hypotheses) : Statement := proof` declares a theorem. Reading the statement between `:` and `:=` tells you what was proved.
- `∀ x, P x` ("for all x"), `∃ x, P x` ("there exists x"), `→` ("implies"), `∧` ("and"), `∨` ("or"), `¬` ("not"), `⟨a, b⟩` (pair / witness).
- `Bool` (`true`/`false`, computable) vs. `Prop` (logical propositions). klaw writes computable `Bool` checks and proves bridge theorems linking `check = true` to `Prop` statements (e.g., `Fine.all_within`, `Ref.ok_sound`).

## 4. `decide` vs. Banned `native_decide`

`by decide` (and `by decide +kernel`) asks the Lean kernel to evaluate a computable `Bool` expression directly.

`native_decide` compiles the check to native machine code and trusts the compiler (`Lean.ofReduceBool`, `Lean.trustCompiler`). klaw **bans `native_decide`** so the compiler stays outside the trusted computing base.

For the kernel to evaluate functions cleanly, klaw restricts decision procedures to **structural recursion** over `List`, `Nat`, `Int`, `Bool`, and `ATree`—no `partial`, `unsafe`, `implemented_by`, `extern`, or hashmaps.

## 5. General Theorems vs. Enumeration

Checking `2^n` truth assignments (`consistent_of_check`) is capped at 64 atoms (`ATOM_CAP` in `crates/klaw-emit/src/checks.rs`), after which enumeration explodes. General theorems (`clash_false_of_contra`, `fit_resolves`, `Specialis.resolves`) are proved once for any atom count and simply applied by generated code. This keeps the hand-audited surface small.

## 6. Banned Tokens and `#audit_axioms`

`scripts/check.sh` enforces two layers of hygiene:

1. **Token scan** (step 2 of `scripts/check.sh`): fails if the hand-written Lean sources (`lean/KLawC/`, `lean/KLawC.lean`) contain a line-initial `axiom` or `opaque` declaration, or `sorry`, `admit`, or `implemented_by`. There is no exception file for `opaque`. Bypasses the text scan cannot see — the `Lean.ofReduceBool` / `Lean.trustCompiler` axioms left by `native_decide`, the `sorryAx` left by `sorry` — are caught semantically by the axiom audit below.
2. **Semantic axiom audit** (`lean/KLawC/AuditCmd.lean`, `Audit.lean`): `#audit_axioms` inspects every declaration in `KLawC` (including `private` ones) and fails the build if any declaration uses an axiom outside Lean's three standard axioms: `propext`, `Classical.choice`, and `Quot.sound`.

`scripts/check.sh` does not trust a log line alone: the shared `scripts/lake_gate.sh` checks the process exit code, build-completion marker, errors/`sorry`, and axiom-audit results. The primary generated sample is rechecked with `leanchecker --fresh`; CI's separate `kernel-replay` job rechecks the full original kernel. `tests/test_check_gate.sh` and `tests/test_check_runner.sh` exercise failure detection in the gate and check runner.

## 7. What Lean Does NOT Guarantee

Lean verifies that a theorem follows logically from its definitions. It does **not** verify that the Rust front-end read the XML accurately or that a Lean statement faithfully captures the Korean statute's legal meaning. Those gaps are addressed by regression tests, roundtrip checks, source-text comparison, and human review (`docs/REVIEW.md`).
