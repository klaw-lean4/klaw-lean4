---
id: numeric-checks
order: 10
lang: en
title: Numeric Checks
summary: How klaw verifies numeric intervals, fine ceilings, deadline contradictions, progressive brackets, delegation caps, surcharge calculation chains, and traces fine-table ceilings to individual rows.
updated: 2026-12-12
basis_commit: 4ea343707b55
sources:
  - ksem/ksemcheck.py
  - ksem/kfine.py
  - ksem/kcap.py
  - ksem/ksurch.py
  - ksem/ktax.py
  - ksem/karith.py
  - ksem/analysis.py
  - lean/KLawC/Core/Arith.lean
  - lean/KLawC/Core/Fine.lean
  - lean/KLawC/Core/Farkas.lean
  - lean/KLawC/Core/Bracket.lean
  - lean/KLawC/Core/Cap.lean
  - lean/KLawC/Core/Surcharge.lean
keywords:
  - numeric mismatch
  - interval
  - fine ceiling
  - deadline contradiction
  - Farkas
  - progressive bracket
  - delegation cap
  - surcharge
---

# Numeric Checks

klaw runs six deterministic numeric checks, each backed by Lean kernel verification:

| Check | Question | Module | Lean | Grade |
|---|---|---|---|---|
| Numeric mismatch | Are two intervals for the same target disjoint? | `ksemcheck.check_qty_shard` | `disjointQ_sound` (`Q*`) | B / C |
| Fine ceiling | Is fine ≤ statutory cap? | `ksem/kfine.py` | `Fine.all_within` (`W*`), `Fine.over` (`P*`) | C if over |
| Deadline clash | Are linear deadline constraints infeasible? | `ksemcheck.deadlines` | `Farkas.check_sound` (`Z*`) | C |
| Progressive brackets | Are table intervals contiguous and continuous at joins? | `ksem/ktax.py` | `Bracket.Table.ok_sound`, `jump_sound`, `gap_sound` | A (gap) / M (jump) |
| Delegation cap | Does Decree value lie within Act's delegated bound? | `ksem/kcap.py` | `Cap.all_ok`, `over_upper`, `under_lower` | counterexample |
| Surcharge chain | Does the amount after the Decree annex's upward adjustments stay within the Act's ceiling? | `ksem/ksurch.py` | `Surcharge.stages_within`, `clamp_within`, `Wit.exceeds` | C for a reading-dependent witness |

## 1. Numeric Mismatches (`Checks/Q*.lean`)

Values and comparators ("within 30 days", "at least 2 years", "1 year 6 months" → 18 months) are normalized to rational intervals `Iv`. When two intervals for the same `(family, subject, act, unit)` are disjoint, `disjointQ_sound` proves no rational `p/q` satisfies both.

An initial run on 4,506 statutes produced 702 candidates—all false positives on manual inspection (`docs/RIGOR.md` §12.3). Filtering out dates, periodicities ("every 3 years"), rates ("80 hours/week"), lists, differing conditions, penalty/deeming clauses, and mismatched qualifiers reduced this to 0 (and 101 → 1 in ordinances), while `scripts/check.sh` step 6 enforces recall on the sample's 2-year vs. 3-year committee term contradiction (Grade B).

## 2. Administrative Fine Ceilings (`kfine.py`, `Checks/W*`, `P*`)

`kfine.py` checks ordinance and decree fines (both main text and annex tables) against ceilings in priority order: (1) explicitly cited Act fine cap, (2) Local Autonomy Act Art. 156(2) (500,000 KRW or 5× evaded amount), (3) Local Autonomy Act Art. 34(1) (10 million KRW). Compliant items are batched (400 per `W*` file) via `Fine.all_within`; excesses emit `Fine.over` (`P*`).

For annex tables, the cited article or provision in the amount's row is preferred. A citation that names a paragraph uses that paragraph's cap; if no cap is found there but one exists in the article, the fallback is recorded as `para_fallback`. If a row has multiple cited articles, the amount line's citation is preferred; otherwise the nearest citation above it is used and marked `ambiguous` with `amb_reason: ["near-line"]`. When the selected row cites articles with different caps, the largest cap is used and `amb_reason: ["caps-differ"]` is recorded. The pairing still involves heuristics, so an excess remains Grade C.

## 3. Deadline Contradictions (`deadlines`, `Checks/Z*.lean`)

Phrases like "d days before e1, do e2" (`e2 - e1 ≤ -d`), "within d days from e2, do e1" (`e1 - e2 ≤ d`), and "after d days from e1" (`e1 - e2 ≤ -d`) form difference constraints. Python finds negative cycles (`analysis.negative_cycle`) or eliminates variables (`fourier_motzkin`) to produce non-negative Farkas multipliers `λ`, which Lean re-checks with `Farkas.check_sound` (`check.sh` 7b).

## 4. Progressive Brackets (`ktax.py`, `Core/Bracket.lean`)

For boxed tax/rate tables in article bodies, `ktax.py` checks: (1) `adjacent` (previous upper = next lower, boundary belongs to exactly one row; failure = `bracketGap`, Grade A), and (2) `agreeAt` (both formulas give the same scaled value at the boundary; failure = `bracketJump`, Grade M). Cross-multiplication via `Row.scaled` avoids division.

## 5. Delegation Caps (`kcap.py`, `Core/Cap.lean`)

Pairs `"prescribed by Presidential Decree within cap W"` in an Act with `"prescribed by Presidential Decree means V"` in the Decree (same kind: ratio or KRW). Lean cross-multiplies `(vn/vd)` vs `(cn/cd)` via `Item.within`, proving `kept_ok` (`all_ok`) or `over_k` (`over_upper` / `under_lower`).

## 6. Surcharge Calculation Chains (`ksurch.py`, `Core/Surcharge.lean`)

Economic statutes put a surcharge (과징금) ceiling in the Act ("not exceeding the relevant turnover multiplied by 6/100") and let a Decree annex compute it in stages: a basic amount up to the ceiling, then upward adjustments ("within 100/100 of the basic amount", "within 50/100"), then reductions. Because the adjustments multiply, the final amount can exceed the ceiling unless a clamp sentence ("the total may not exceed …", "if it exceeds the statutory limit, the statutory limit is imposed") appears in the Decree or in the implementing notice (고시). `ksurch` reads the Act ceiling, the annex's basic bound (by the table's basis column or the violated provision), the list of upward-adjustment bounds, clamp sentences, and notices whose purpose clause cites the Act, its Decree and the annex. Two readings stay parameters: whether "adjust within …" includes increases (`adjUp`/`adjDown`), and whether the notice's summed-limit sentence for jointly decided violations also covers a single violation (`sumOne`/`sumMany`). Lean proves once, by induction on the stage list, that a path respecting every stage ends at most at v₀ × Π(1 + uᵢ) (`path_bound`), hence within the ceiling when the product is (`stages_within`) or when a clamp applies (`clamp_within`); open chains get a kernel-checked witness path (`Wit.breaks`, `Wit.exceeds`). Annexes that do not tie the basic stage to the Act's base are counted as `unbounded` with no witness.
