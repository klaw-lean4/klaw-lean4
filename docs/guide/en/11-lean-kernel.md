---
id: lean-kernel
order: 11
lang: en
title: Inside the Lean Kernel
summary: A file-by-file tour of the hand-written Lean kernel in lean/KLawC/—Core definitions, Theories general theorems, AuditCmd/Audit, and the Yaksa example.
updated: 2026-12-20
basis_commit: 57fc81ad41af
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
  - lean/KLawC/Core/Equiv.lean
  - lean/KLawC/Core/Mirror.lean
  - lean/KLawC/Core/Quorum.lean
  - lean/KLawC/Core/Hours.lean
  - lean/KLawC/Core/Surcharge.lean
  - lean/KLawC/Core/Limitation.lean
  - lean/KLawC/Theories/Fit.lean
  - lean/KLawC/Theories/Restrict.lean
  - lean/KLawC/Theories/Specialis.lean
  - lean/KLawC/Theories/DutyClash.lean
  - lean/KLawC/Theories/Consistency.lean
  - lean/KLawC/Theories/GraphCheck.lean
  - lean/KLawC/Theories/Cover.lean
  - lean/KLawC/Theories/EarleyCert.lean
  - lean/KLawC/Theories/LocalReserve.lean
  - lean/KLawC/Theories/TreatyLevel.lean
  - lean/KLawC/Theories/ResolutionCert.lean
  - lean/KLawC/AuditCmd.lean
  - lean/KLawC/Audit.lean
  - lean/KLawC/Examples/Yaksa.lean
  - lean/KLawC/Examples/LocalFine.lean
  - scripts/check.sh
keywords:
  - Lean kernel
  - general theorems
  - Core
  - Theories
  - axiom audit
---

# Inside the Lean Kernel

`lean/KLawC/` is the single source of truth copied into every generated project (`kernel_tree` in `crates/klaw-emit`: `Core.lean`, `Theories.lean`, `AuditCmd.lean`, and the files under `Core/` and `Theories/`; examples and `Audit.lean` are not copied). Every generated theorem simply instantiates or applies the definitions and general theorems here. The module lists in `Core.lean` and `Theories.lean` are canonical: a new file must be added there to enter the build and the axiom audit, and `scripts/check.sh` has no separate import-completeness check. The root `KLawC.lean` imports `Core`, `Theories`, `Examples.Yaksa`, and `Audit`; `Audit.lean` additionally imports `Examples.LocalFine`.

## `Core/` — Vocabulary and Decision Procedures

- **`Core/Level.lean`**: `Level` (`constitution` 0 … `localRule` 6), `Level.above`, `above_irrefl`, `above_trans`.
- **`Core/Refs.lean`**: `Art`, `ATree`, `Law`, `Ref`, `Art.matches` (supporting `mok`, paragraph-less items, deleted paragraphs, source survival), `Ref.spec`, `Ref.ok`, `Ref.ok_sound`, sorted-merge single-pass citation verification (`mergeTree`, `checkRefsSorted_sound`, `RefGroup`, `checkRefChunk_sound`), and monomorphic constructors (`mkP2`, `cA`, `appA`, etc.) to skip typeclass overhead in large generated files.
- **`Core/Deontic.lean`**: `Mod`, `opposed`, `Norm`, `Val`, `Norm.applies`, `clash`, `ofList`, `subsets`. General theorems: `clash_all`, `clash_false_of_contra`, `clash_false_of_cond_exc`, `clash_false_of_exc_cond`, `clash_false_of_self_contra`, `applies_congr`, and `consistent_of_check` (finite `2^|A|` enumeration).
- **`Core/Arith.lean`**: `Iv` (intervals with `loOpen`/`hiOpen`), `Iv.mem`, `Iv.memQ`, `Iv.meet`, `Iv.isEmptyNat`/`Iv.isEmptyQ` (the open adjacent interval `(0, 1)` is empty over naturals, not rationals), `disjoint_sound`, `disjointQ_sound`; plus `KLawC.Typing.Clause` and `wellTyped`.
- **`Core/Farkas.lean`**: `Lin`, `comb`, `check` (requiring multiplier length to match constraint count), `check_sound`, and `example_deadline_clash`.
- **`Core/Fine.lean`**: `Fine`/`FineA`, `Fine.ok`/`FineA.ok` (treating zero amount as compliant even with an empty authority list), `Fine.all_within`/`FineA.all_within`, `Fine.over`/`FineA.over`.
- **`Core/Bracket.lean`**: `Row`, `Row.scaled`, `Row.wf`, `adjacent`, `agreeAt`, `Table.ok`, `Table.ok_sound`, `jump_sound`, `gap_sound`.
- **`Core/Cap.lean`**: `Item`, `Item.wf`, `Item.within`, `Item.ok`, `all_ok`, `over_upper`, `under_lower`.
- **`Core/Deleg.lean`** (#205): `isInfix`, `isInfix_iff` (`isInfix p t = true ↔ ∃ s u, t = s ++ p ++ u`), `marks` (delegation markers per rank), `Item`, `Item.verdict` (`exact`/`misplaced`/`drift`/`noDeleg`), and the soundness theorems `exact_sound`, `misplaced_sound`, `drift_sound`, `noDeleg_sound`. Generated `Delegs.lean` closes `verdict = …` by `decide +kernel` for each finding; cutting the provision text out of the XML stays outside the kernel (extraction stage, `klaw-verify` repository).
- **`Core/Calendar.lean`**: `leap`, `daysIn` (non-recursive match on the month), `Date.valid`, `valid_false_of_month`, `valid_false_of_gt`; generated `Dates.lean` closes `Date.valid y m d = false` by `decide` for each invalid date found in the source.
- **`Core/Period.lean`**: period computation under Civil Act Articles 157, 159 and 160: `Day`, `succ`, `pred`, `addDays`, `shiftMonths`, `monthEnd`, `expiry`, `elapsedDay` ("the day after n units have elapsed since promulgation"), `lastDay` (whether the first day counts is a reading, `zeroHour`), `before`; theorems `succ_valid`, `succ_pred`, `elapsed_days`, `elapsed_months_of_exists`, `elapsed_months_of_missing` (Article 160(3): no corresponding day means the month's last day), `elapsed_years`. Generated `Periods.lean` closes one `decide` theorem per mismatching statute and one per provision whose addendum deadline has passed (`provisionExpired`).
- **`Core/Readings.lean`**: `forall_readings` (`List.all` → `∀ r ∈ rs`) and `exists_reading` (`List.any` → `∃ r ∈ rs`).
- **`Core/Equiv.lean`**: functional equivalence of national/local tax bracket tables (`Table.eval`, `related`, `correspondsR1/R2`); `r1_sound` (same input, national = 10× local), `r2_sound` (input also scaled 10×), `counterexample_sound`.
- **`Core/Mirror.lean`**: local income tax values vs. corresponding national values — equal or one tenth, compared by cross-multiplication without division (`corr`, `Item.ok`, `all_ok`, `local_unmatched`, `national_unmatched`).
- **`Core/Quorum.lean`**: inclusion between quorum/shareholding requirements (disjunctions of linear inequalities), reusing Farkas certificates (`covers_sound`, `entails_sound`).
- **`Core/Hours.lean`**: working-hours caps vs. overtime allowances, with applicability scopes (`Scope.sub`/`disj`, `no_clash_of_disj`, `no_clash_of_le`, `clash_on_meet`, `sub_clash_all`); time unit is minutes.
- **`Core/Surcharge.lean`**: composition of surcharge computation stages (base stage, weighting stages, clamping sentence) stays within the statutory cap (`path_bound`, `stages_within`, `clamp_within`, `Wit.exceeds`).
- **`Core/Limitation.lean`**: statute-of-limitations tables (penalty kind/term → period); modifier distribution (`dist`) stays a reading parameter, and terms are clipped at the largest boundary to stay finite (`periods_clip`, `spec_clip`, `forall_of_all`).
- **`Core/OpenTexture.lean`**: `Term` label only. Its header comment says `opaque` may be declared in this file, but the actual `scripts/check.sh` banned-token scan rejects `opaque` declarations everywhere under `lean/KLawC/` with no exception, so no `opaque` constant can be added under the current gate.

## `Theories/` — General Theorems

- **`Theories/Fit.lean`**: `fitClause`, `fit_resolves`, `fit_resolves_all`.
- **`Theories/Restrict.lean`**: `meets`, `covers`, `coexist`, `unavoidable`, `inW`, `subW`, `window_unavoidable`.
- **`Theories/Specialis.lean`**: `subsumes`, `special_case`, `special_case_applies`, `clash_without_priority`, `yieldTo`, `effClash`, `resolves`.
- **`Theories/DutyClash.lean`**: `dutyPair`, `mutex`, `fulfills`, `duty_clash` (theorem proved; text extraction not yet wired).
- **`Theories/Consistency.lean`**: `conflicting_pair_exists`, `conflict_not_explosive` (proves conflicts do not introduce `False`).
- **`Theories/GraphCheck.lean`**: fuel-bounded structural recursion `step`, `reachFrom`, `reachOf`, `reachPairs`, `isolated`, `sameSet`, `edge_sub_reach`. No Datalog cross-check runs in `check.sh`; these theorems are the kernel basis for reachability/isolation.
- **`Theories/Cover.lean`**: `Unit` (`parsed | opaque`), `Interp`, `Verdict` (`clashAll | clashSome | free | undetermined`), `classifyNorms`, `classify`, `Means`, `classify_sound`, `sat_iff_consistent`, `free_sound`, `some_sound`, `all_sound`.
- **`Theories/EarleyCert.lean`**: re-checks Earley charts emitted by the sentence parser, each item carrying its justification (predict/scan/complete); `valid_sound`, `parsed_of_valid`, and a separate closure check (`closed_spec`) for completeness.
- **`Theories/LocalReserve.lean`**: whether ordinance duties/prohibitions respect the statutory-reservation proviso (Local Autonomy Act Art. 28(1)); four contested readings stay parameters (`strict_least`, `resident_unbased`, `all_unreserved`). The classification of addressees/bases itself is not proved here.
- **`Theories/TreatyLevel.lean`**: three readings of a treaty's domestic rank (distinct hierarchy / by National Assembly ratification consent / always statute) as a parameter (`treaty_below_constitution`, `distinct_incomparable`, `unknown_ratification_incomparable`).
- **`Theories/ResolutionCert.lean`**: structural-recursion linear Resolution checker `checkRes` and soundness theorems `checkRes_sound`, `consistent_of_res`, and `consistent_of_res_extra`. The generator's consistency-certificate atom cap is `ATOM_CAP = 64` (`crates/klaw-emit/src/checks.rs`); pairs above the cap get no certificate and are counted as skipped.

## `AuditCmd.lean`, `Audit.lean`, and `Examples/Yaksa.lean`

- **`AuditCmd.lean` / `Audit.lean`**: defines `#audit_axioms`, verifying every `KLawC` declaration (including `private`) uses only `propext`, `Classical.choice`, and `Quot.sound`.
- **`Examples/Yaksa.lean`**: Pharmaceutical Affairs Act Art. 21-2(2) (`witness_R1`, `witness_R2`, `no_conflict_all_readings`).
- **`Examples/LocalFine.lean`**: synthetic ordinance-fine example keeping won-denominated caps and evasion-multiple caps in separate lists so units never mix (`goodWon_ok`, `goodTimes_ok`, `bad_over`).

## Rules This Kernel Keeps

- Banned by `check.sh` step 2 (all of `lean/KLawC/`, comment lines excluded, no exceptions): line-initial `axiom`/`opaque` declarations, `sorry`, `admit`, `implemented_by`. The axiom audit additionally catches axioms left by `native_decide`.
- `partial`/`unsafe`/`extern` are not in the token scan; they are kept out by review. Functions closed by `decide` use structural recursion only.
- `-- REVIEW: #N` tags are a documentation convention; no `check.sh` step validates their format.
- Kernel replay (`leanchecker --fresh KLawC`) is not in `check.sh`; only the CI `kernel-replay` job runs it (Chapter 15).
