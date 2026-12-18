---
id: lean-kernel
order: 11
lang: en
title: Inside the Lean Kernel
summary: A file-by-file tour of the hand-written Lean kernel in lean/KLawC/—Core definitions, Theories general theorems, AuditCmd/Audit, and the Yaksa example.
updated: 2026-12-18
basis_commit: 6f9ccb1471b4
sources:
  - lean/KLawC.lean
  - lean/KLawC/Core.lean
  - lean/KLawC/Theories.lean
  - lean/KLawC/Core/Level.lean
  - lean/KLawC/Core/Refs.lean
  - lean/KLawC/Core/Deontic.lean
  - lean/KLawC/Core/Arith.lean
  - lean/KLawC/Core/Farkas.lean
  - lean/KLawC/Core/Fine.lean
  - lean/KLawC/Core/Bracket.lean
  - lean/KLawC/Core/Cap.lean
  - lean/KLawC/Core/Deleg.lean
  - lean/KLawC/Core/Calendar.lean
  - lean/KLawC/Core/Period.lean
  - lean/KLawC/Core/Readings.lean
  - lean/KLawC/Core/OpenTexture.lean
  - lean/KLawC/Theories/Fit.lean
  - lean/KLawC/Theories/Restrict.lean
  - lean/KLawC/Theories/Specialis.lean
  - lean/KLawC/Theories/DutyClash.lean
  - lean/KLawC/Theories/Consistency.lean
  - lean/KLawC/Theories/GraphCheck.lean
  - lean/KLawC/Theories/Cover.lean
  - lean/KLawC/AuditCmd.lean
  - lean/KLawC/Audit.lean
  - lean/KLawC/Examples/Yaksa.lean
keywords:
  - Lean kernel
  - general theorems
  - Core
  - Theories
  - axiom audit
---

# Inside the Lean Kernel

`lean/KLawC/` is the single source of truth copied into every generated project (`klawc.kernel_tree`). Every generated theorem simply instantiates or applies the definitions and general theorems here.

## `Core/` — Vocabulary and Decision Procedures

- **`Core/Level.lean`**: `Level` (`constitution` 0 … `localRule` 6), `Level.above`, `above_irrefl`, `above_trans`.
- **`Core/Refs.lean`**: `Art`, `ATree`, `Law`, `Ref`, `Art.matches` (supporting `mok`, paragraph-less items, deleted paragraphs, source survival), `Ref.spec`, `Ref.ok`, `Ref.ok_sound`, sorted-merge single-pass citation verification (`mergeTree`, `checkRefsSorted_sound`, `RefGroup`, `checkRefChunk_sound`), and monomorphic constructors (`mkP2`, `cA`, `appA`, etc.) to skip typeclass overhead in large generated files.
- **`Core/Deontic.lean`**: `Mod`, `opposed`, `Norm`, `Val`, `Norm.applies`, `clash`, `ofList`, `subsets`. General theorems: `clash_all`, `clash_false_of_contra`, `clash_false_of_cond_exc`, `clash_false_of_exc_cond`, `clash_false_of_self_contra`, `applies_congr`, and `consistent_of_check` (finite `2^|A|` enumeration).
- **`Core/Arith.lean`**: `Iv` (intervals with `loOpen`/`hiOpen`), `Iv.mem`, `Iv.memQ`, `Iv.meet`, `Iv.isEmptyNat`/`Iv.isEmptyQ` (the open adjacent interval `(0, 1)` is empty over naturals, not rationals), `disjoint_sound`, `disjointQ_sound`; plus `KLawC.Typing.Clause` and `wellTyped`.
- **`Core/Farkas.lean`**: `Lin`, `comb`, `check` (requiring multiplier length to match constraint count), `check_sound`, and `example_deadline_clash`.
- **`Core/Fine.lean`**: `Fine`/`FineA`, `Fine.ok`/`FineA.ok` (treating zero amount as compliant even with an empty authority list), `Fine.all_within`/`FineA.all_within`, `Fine.over`/`FineA.over`.
- **`Core/Bracket.lean`**: `Row`, `Row.scaled`, `Row.wf`, `adjacent`, `agreeAt`, `Table.ok`, `Table.ok_sound`, `jump_sound`, `gap_sound`.
- **`Core/Cap.lean`**: `Item`, `Item.wf`, `Item.within`, `Item.ok`, `all_ok`, `over_upper`, `under_lower`.
- **`Core/Deleg.lean`** (#205): `isInfix`, `isInfix_iff` (`isInfix p t = true ↔ ∃ s u, t = s ++ p ++ u`), `marks` (delegation markers per rank), `Item`, `Item.verdict` (`exact`/`misplaced`/`drift`/`noDeleg`), and the soundness theorems `exact_sound`, `misplaced_sound`, `drift_sound`, `noDeleg_sound`. Generated `Delegs.lean` closes `verdict = …` by `decide +kernel` for each finding; cutting the provision text out of the XML stays outside the kernel.
- **`Core/Calendar.lean`**: `leap`, `daysIn` (non-recursive match on the month), `Date.valid`, `valid_false_of_month`, `valid_false_of_gt`; generated `Dates.lean` closes `Date.valid y m d = false` by `decide` for each invalid date found in the source.
- **`Core/Period.lean`**: period computation under Civil Act Articles 157, 159 and 160: `Day`, `succ`, `pred`, `addDays`, `shiftMonths`, `monthEnd`, `expiry`, `elapsedDay` ("the day after n units have elapsed since promulgation"), `lastDay` (whether the first day counts is a reading, `zeroHour`), `before`; theorems `succ_valid`, `succ_pred`, `elapsed_days`, `elapsed_months_of_exists`, `elapsed_months_of_missing` (Article 160(3): no corresponding day means the month's last day), `elapsed_years`. Generated `Periods.lean` closes one `decide` theorem per mismatching statute and one per provision whose addendum deadline has passed (`provisionExpired`).
- **`Core/Readings.lean`**: `forall_readings` (`List.all` → `∀ r ∈ rs`) and `exists_reading` (`List.any` → `∃ r ∈ rs`).
- **`Core/OpenTexture.lean`**: `Term` label; the **only** file where `opaque` is permitted (`check.sh` step 2).

## `Theories/` — General Theorems

- **`Theories/Fit.lean`**: `fitClause`, `fit_resolves`, `fit_resolves_all`.
- **`Theories/Restrict.lean`**: `meets`, `covers`, `coexist`, `unavoidable`, `inW`, `subW`, `window_unavoidable`.
- **`Theories/Specialis.lean`**: `subsumes`, `special_case`, `special_case_applies`, `clash_without_priority`, `yieldTo`, `effClash`, `resolves`.
- **`Theories/DutyClash.lean`**: `dutyPair`, `mutex`, `fulfills`, `duty_clash` (theorem proved; text extraction not yet wired).
- **`Theories/Consistency.lean`**: `conflicting_pair_exists`, `conflict_not_explosive` (proves conflicts do not introduce `False`).
- **`Theories/GraphCheck.lean`**: fuel-bounded structural recursion `step`, `reachFrom`, `reachOf`, `reachPairs`, `isolated`, `sameSet`, `edge_sub_reach` (cross-checked against `analysis.datalog` in `check.sh` 7c).
- **`Theories/Cover.lean`**: `Unit` (`parsed | opaque`), `Interp`, `Verdict` (`clashAll | clashSome | free | undetermined`), `classifyNorms`, `classify`, `Means`, `classify_sound`, `sat_iff_consistent`, `free_sound`, `some_sound`, `all_sound`.
- **`Theories/ResolutionCert.lean`**: structural-recursion linear Resolution checker `checkRes` and soundness theorems `checkRes_sound`, `consistent_of_res`, and `consistent_of_res_extra` lifting the consistency certificate atom cap to 64+.

## `AuditCmd.lean`, `Audit.lean`, and `Examples/Yaksa.lean`

- **`AuditCmd.lean` / `Audit.lean`**: defines `#audit_axioms`, verifying every `KLawC` declaration (including `private`) uses only `propext`, `Classical.choice`, and `Quot.sound`.
- **`Examples/Yaksa.lean`**: Pharmaceutical Affairs Act Art. 21-2(2) (`witness_R1`, `witness_R2`, `no_conflict_all_readings`).
