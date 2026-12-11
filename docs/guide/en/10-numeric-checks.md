---
id: numeric-checks
order: 10
lang: en
title: Numeric Checks
summary: How klaw verifies numeric intervals, fine ceilings, deadline contradictions, progressive brackets, delegation caps, statute-of-limitations tables, and traces fine-table ceilings to individual rows.
updated: 2026-12-12
basis_commit: eca5ec68aff8
sources:
  - ksem/ksemcheck.py
  - ksem/kfine.py
  - ksem/kcap.py
  - ksem/klimit.py
  - ksem/ktax.py
  - ksem/karith.py
  - ksem/analysis.py
  - lean/KLawC/Core/Arith.lean
  - lean/KLawC/Core/Fine.lean
  - lean/KLawC/Core/Farkas.lean
  - lean/KLawC/Core/Bracket.lean
  - lean/KLawC/Core/Cap.lean
  - lean/KLawC/Core/Limitation.lean
keywords:
  - numeric mismatch
  - interval
  - fine ceiling
  - deadline contradiction
  - Farkas
  - progressive bracket
  - delegation cap
---

# Numeric Checks

klaw runs five deterministic numeric checks, each backed by Lean kernel verification:

| Check | Question | Module | Lean | Grade |
|---|---|---|---|---|
| Numeric mismatch | Are two intervals for the same target disjoint? | `ksemcheck.check_qty_shard` | `disjointQ_sound` (`Q*`) | B / C |
| Fine ceiling | Is fine ≤ statutory cap? | `ksem/kfine.py` | `Fine.all_within` (`W*`), `Fine.over` (`P*`) | C if over |
| Deadline clash | Are linear deadline constraints infeasible? | `ksemcheck.deadlines` | `Farkas.check_sound` (`Z*`) | C |
| Progressive brackets | Are table intervals contiguous and continuous at joins? | `ksem/ktax.py` | `Bracket.Table.ok_sound`, `jump_sound`, `gap_sound` | A (gap) / M (jump) |
| Delegation cap | Does Decree value lie within Act's delegated bound? | `ksem/kcap.py` | `Cap.all_ok`, `over_upper`, `under_lower` | counterexample |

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

## 6. Statute-of-Limitations Tables (`klimit.py`, `Core/Limitation.lean`)

Reads tables like Criminal Procedure Act Art. 249(1) ("crimes punishable by imprisonment with a maximum of 10 years or more: 10 years"). Tables are found by their lead sentence, not by name, so the Military Court Act Art. 291(1) is read too. Each row is a list of groups (one "maximum N years or more / less than" modifier plus a list of penalty kinds). Two things the text does not settle stay as parameters: whether the modifier also covers kinds without a maximum (row 5 "maximum 10 years or more of suspension of qualifications or fine"; reading R2 leaves fines uncovered, R1 gives fines 5 years), and overlapping rows (rows 4 and 5 both match a 3-year maximum; `periods` lists every literal match, `spec` takes the narrowest matching group per penalty kind). Penalty clauses ("... shall be punished by ...") in Acts are read into penalty lists, with two readings for "N years or less of imprisonment or imprisonment without labor"; the heaviest penalty follows Criminal Act Arts. 41 and 50, and the Art. 41 order is re-read from the source (`kernelOrderDrift` if it differs). Special limitation periods ("notwithstanding Art. 249(1), 10 years") are listed next to the general period of their target crimes (`override`), without judgment.

Lean: `fits_clip` (cutting the maximum at the table bound `M` preserves every match) and `forall_of_all` turn "for every penalty" into a finite `decide` over `allPens M`; `InclRel.sound`, `specDefined_all`, `sameAs_all`, `uncovered_kind`, `heaviest`, `crime`. The generated `Limitations.lean` has per-table `specDefined`, overlap witnesses, uncovered kinds (e.g. forfeiture of qualifications; fines under R2), `same_`/`diff_` between tables, and `sigs_ok` for every penalty signature. `check.sh` step 6bc runs `tests/samples/sample_limit/` and a broken copy (row 4 changed to 6 years) that must yield a counterexample. Not covered: Art. 253-2 ("crimes of killing a person punishable by death") depends on the elements of the crime, and starting points, suspensions and evidence-based extensions depend on facts.
