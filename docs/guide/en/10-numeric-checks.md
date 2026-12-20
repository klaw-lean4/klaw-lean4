---
id: numeric-checks
order: 10
lang: en
title: Numeric Checks
summary: How klaw verifies numeric intervals, fine ceilings, deadline contradictions, progressive brackets, rate-table equivalence (equiv), delegation caps, national-tax mirrors (mirror), surcharge, limitation, hours and numeric-amendment (amend) analyses, and traces fine-table ceilings to individual rows.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - crates/klaw-build/src/main.rs
  - repos.lock.json
  - lean/KLawC/Core/Arith.lean
  - lean/KLawC/Core/Fine.lean
  - lean/KLawC/Core/Farkas.lean
  - lean/KLawC/Core/Bracket.lean
  - lean/KLawC/Core/Cap.lean
  - lean/KLawC/Core/Quorum.lean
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

klaw runs deterministic numeric checks in the Rust `klaw-norm`, `klaw-num`, and `klaw-tables` crates of the `klaw-verify` repository, invoked by the hub's `klaw-build`; no Python path is assumed. Each is backed by Lean kernel verification:

| Check | Question | Module | Lean | Grade |
|---|---|---|---|---|
| Numeric mismatch | Are two intervals for the same target disjoint? | `klaw-norm` | `disjointQ_sound` (`Q*`) | B / C |
| Fine ceiling | Is fine ≤ statutory cap? | `klaw-num` | `Fine.all_within` (`W*`), `Fine.over` (`P*`) | C if over |
| Deadline clash | Are linear deadline constraints infeasible? | `klaw-norm` | `Farkas.check_sound` (`Z*`) | C |
| Progressive brackets | Are table intervals contiguous and continuous at joins? | `klaw-tables` | `Bracket.Table.ok_sound`, `jump_sound`, `gap_sound` | A (gap) / M (jump) |
| Rate-table equivalence (`equiv`) | Are explicit rate-table pairs equivalent? | `klaw-tables` | generated module | recorded as equivalent / counterexample / held |
| Delegation cap | Does Decree value lie within Act's delegated bound? | `klaw-num caps` | `Cap.all_ok`, `over_upper`, `under_lower` | counterexample |
| National-tax mirror (`mirror`) | Do counterpart national-tax provisions agree in value? | `klaw-tables` | generated module | recorded as mismatch / sunset passed / no counterpart |
| Surcharge (`surcharge`) | Surcharge numeric analysis | `klaw-tables` | generated module | `surcharges.jsonl` |
| Limitation (`limitation`) | Limitation-period numeric analysis | `klaw-tables` | generated module | `limitation.jsonl` |
| Hours (`hours`) | Hours numeric analysis | `klaw-tables` | generated module | `hours.jsonl` |
| Numeric amendment (`amend`) | Classification of numeric amendments | `klaw-tables` | generated module | `amend_impact.jsonl` |

## 1. Numeric Mismatches (`Checks/Q*.lean`)

Values and comparators ("within 30 days", "at least 2 years", "1 year 6 months" → 18 months) are normalized to rational intervals `Iv`. When two intervals for the same `(family, subject, act, unit)` are disjoint, `disjointQ_sound` proves no rational `p/q` satisfies both.

In a past measurement, an initial run's candidates were all false positives on manual inspection (`docs/RIGOR.md` §12.3, past figures). Filtering out dates, periodicities ("every 3 years"), rates ("80 hours/week"), lists, differing conditions, penalty/deeming clauses, and mismatched qualifiers removed them, while `scripts/check.sh` step 6 enforces recall on the sample's 2-year vs. 3-year committee term contradiction (Grade B). Current candidate counts are read from that run's `quantity_conflicts.jsonl` and `coverage.json`, not fixed here.

## 2. Administrative Fine Ceilings (`klaw-num`'s `kfine`, `Checks/W*`, `P*`)

`kfine` checks ordinance and decree fines (both main text and annex tables) against ceilings in priority order: (1) explicitly cited Act fine cap, (2) Local Autonomy Act Art. 156(2) (500,000 KRW or 5× evaded amount), or (3) Local Autonomy Act Art. 34(1) (10 million KRW). Compliant items are batched (400 per `W*` file) via `Fine.all_within`; excesses emit `Fine.over` (`P*`).

Korean amounts are read hierarchically (`kfine.won`, `ktax.krw`, including the `조`, `천억`, `백억` and `십억` units as in "1조원" and "1천억원"). Commas are accepted only between three-digit groups ("1,234"), small units must descend once each ("1천2백3십4"), and non-integer amounts ("2.5원") are rejected rather than rounded. `△`, `−` and `－` signs and a negative sign in a reduction context (`-100원`, `- 100원`) are not amounts, while a list bullet (`- 100만원`) or range hyphen (`50만원-100만원`) is not read as a negative sign; `100만원금` is not an amount because a word follows `원`. When a malformed amount would otherwise swallow a following valid amount in one match (`1억2억 3만원`), the match is split at whitespace and read again, so `3만원` is kept. Unit cells in tables are comma-checked (`1,2,3` is not read), a header that names the column (such as `과태료`) takes precedence over the first-column heuristic, and table amounts are emitted in document order. Rates are read as fractions from "100분의 30", "30퍼센트" and word denominators without a leading number such as "천분의 5" or "백분의 20".

A fine ceiling is read from "N원 이하", "N원 이내", "N원까지의 과태료", "N원 미만의 과태료" and "N원을 초과하지 아니하는 과태료", while threshold amounts ("매출액 100억원 이하인 사업자") and threshold phrases ("100만원까지") are not collected as ceilings or fine amounts. When an article range such as "법 제10조제1항부터 제12조제2항까지" names a paragraph on the end article, that paragraph's ceiling is used. Evasion fines worded as "5배의 과태료" or "5배를 초과하지 아니하는 과태료" are kept. An ordinance fine sentence whose earlier clause has no amount ("과태료 및 수수료는 각각 …") is read joined, and differing basis-law ceilings in the ordinance fallback are marked `ambiguous`.

For annex tables, the cited article or provision in the amount's row is preferred. A citation that names a paragraph uses that paragraph's cap; if no cap is found there but one exists in the article, the fallback is recorded as `para_fallback`. If a row cites an article but no cap can be found for that citation and the whole-annex cap is used instead, `para_fallback` is true and `amb_reason: ["row-caps-missing"]` is recorded. If a row has multiple cited articles, the amount line's citation is preferred; otherwise the nearest citation above it is used and marked `ambiguous` with `amb_reason: ["near-line"]`. When the selected row cites articles with different caps, the largest cap is used and `amb_reason: ["caps-differ"]` is recorded; if the cited article or paragraph number appears more than once in the target statute, the record is marked `ambiguous` (and `amb_reason: ["duplicate-target"]` in annex rows) even when the cap values match. If the body cites one annex from several units whose ceilings differ, a row without its own citation does not get a merged ceiling but is marked `amb_reason: ["annex-caps-differ"]`, and two annexes sharing a number get `annex-duplicate-number`. A `(단위: 만원)` declaration applies only to amounts after it inside the same table block: it neither reaches back to amounts above it nor carries over to a following table without a declaration. Units `백만`, `십만`, `억`, `십억`, `백억` and `천억` are read too, and a blank line between the declaration and the table is skipped (a blank line after the table has begun ends the block). The pairing still involves heuristics, so an excess remains Grade C.

## 3. Deadline Contradictions (`deadlines`, `Checks/Z*.lean`)

Phrases like "d days before e1, do e2" (`e2 - e1 ≤ -d`), "within d days from e2, do e1" (`e1 - e2 ≤ d`), and "after d days from e1" (`e1 - e2 ≤ -d`) form difference constraints. The Rust checker finds negative cycles (`negative_cycle`) or eliminates variables (`fourier_motzkin`) to produce non-negative Farkas multipliers `λ`, which Lean re-checks with `Farkas.check_sound` (`check.sh` 7b).

## 4. Progressive Brackets and Rate-Table Equivalence (`klaw-tables`, `Core/Bracket.lean`)

For boxed tax/rate tables in article bodies, `klaw-tables` checks: (1) `adjacent` (previous upper = next lower, boundary belongs to exactly one row; failure = `bracketGap`, Grade A), (2) `agreeAt` (both formulas give the same scaled value at the boundary; failure = `bracketJump`, Grade M), and (3) the table's outer bounds, which `Table.ok` requires: the first row starts at 0 (`first.lo = 0`, `first.loIn`) and the last row has no upper bound (`last.hi = none`; otherwise `bracketOpen`, Grade A, emitted as `Table.ok t = false`). Cross-multiplication via `Row.scaled` avoids division. A reversed range (over 1,000,000 up to 500,000) or an empty one is not read as a range: that row is recorded as a formation failure (`range`). A cell with only an upper bound (`200만원 이하`) is read as from 0 won. A single-row table is kept rather than dropped, and in a table where a middle row failed to parse only originally adjacent pairs are compared and the outer bounds are left to a complete read.

The same structure written as numbered items is read too, e.g. Article 2(1) of 「민사소송 등 인지법」, the stamp-duty Act for civil litigation ("1. if the value of the claim is less than 10 million won, the value multiplied by 50/10,000; 2. if it is 10 million won or more and less than 100 million won, the value multiplied by 45/10,000 plus 5,000 won; …"). A paragraph qualifies when every item reads "the ⟨subject⟩ is A won or more and less than B won: ⟨value⟩" with the same subject (an alias defined in the first item counts as the same). Items with another comparison or a proviso before the range are not brackets. If any item multiplies the subject amount by a rate, every item must parse as a row and both checks apply; otherwise the table is a step table (flat amounts, rates, sentences, instalment counts, periods) and only `adjacent` is checked. Item tables carry `form: "items"` and step tables `step: true` in `brackets.jsonl`.

## 5. Delegation Caps (`klaw-num caps`, `Core/Cap.lean`)

Pairs `"prescribed by Presidential Decree within cap W"` in an Act with `"prescribed by Presidential Decree means V"` in the Decree (same kind: ratio or KRW). Lean cross-multiplies `(vn/vd)` vs `(cn/cd)` via `Item.within`, proving `kept_ok` (`all_ok`) or `over_k` (`over_upper` / `under_lower`). A reversed range whose lower bound exceeds its upper bound (`5억원 이상 1억원 이하`, `5억원부터 1억원까지`) is not a cap. An identical cap repeated in an article's own text and in one of its paragraphs is counted once. A location that cannot be represented (a branch outside 0–999 as in `제1조의1000`, or a number beyond the integer range) is not folded into the default location: it is shown as `알 수 없는 위치` (unknown location) and never paired with a provision's cap. A Decree whose parent Act is missing is counted as `noParent`. Parallel article citations such as `법 제5조 및 제6조` and `동법 제N조` resolve to each article, and when an alias is defined (`「타법」(이하 "법"이라 한다)`) a later `법 제N조` refers to that statute rather than the parent Act; `같은 호칭`, `같은 조항` and `같은 항목` are not read as relative references. A lower bound before an upper-bound phrase (`100분의 10 이상으로서`, `100분의 10을 초과하는`) and in the `…정하는 바에 따라 …부과하는` form is kept, an empty interval with a strict boundary at the same value (`10을 초과하고 10 미만`) is not a cap, a name may be followed by `인`, `만`, `부터` or a closing quote, and a suffix inside a word (`기준` in `상한기준의`) is not accepted as the base name. When a sentence has two subjects (`기준은 … 정하고, 비율은 …`), the last clause's subject governs the later cap. Word denominators such as `천분의 5` and `백분의 20` are read as rates. Unrepresentable locations (`제0조`, `제0항`) are not folded into the default location; input law JSON with a non-positive or `제0조`-form article `code` is rejected (the klaw-xml pseudo-paragraph `no: 0`, empty text, with items is allowed). Item branches such as 제2호의2 are kept in per-item values, per-item caps are read not only from `부터~까지` but also from `500만원 이하`, `100만원 이상 500만원 이하`, `미만` and single bounds (`이상`, `초과`), and an item proviso (`다만`) is recorded as a `proviso` reason without splitting it into a separate cap. The assign form (`법 제N조에 따른 W은 V로 한다`) handles decimal values and proviso notes like the definition form, and duplicate item numbers in one paragraph are marked `ambiguousCap`.

## 6. Special-rule vs. general-rule vote and holding ratios (`klaw-tables`, `Core/Quorum.lean`)

When a provision says "notwithstanding Article N" and sets a different ratio (e.g. two-thirds of members present instead of a majority), both requirements are read as integer linear inequalities over member, attendance, vote and share counts, with disjunctions for "or with the consent of all shareholders". Lean proves one of same / wider / narrower / apart: implications via Farkas multipliers (`covers_sound`), non-implications via a concrete witness checked by `decide`. Only the numeric requirement is compared; a unit with an attendance or vote condition that cannot be read is skipped and counted.

## 7. Further Numeric Analyses: equiv, mirror, surcharge, limitation, hours, amend

`klaw-tables all` runs the following analyses together with the bracket check in one streaming pass, emitting JSONL and Lean modules for each. Only what the hub code confirms is stated here; the detailed criteria are defined by the `klaw-tables` crate in `klaw-verify`.

| Analysis | Confirmed content | Output |
|---|---|---|
| `equiv` | Explicit rate-table pairs compared and split into equivalent, counterexample, and held | `equiv.jsonl` |
| `mirror` | Counterpart national-tax provisions and values compared; mismatches, sunsets passed, and missing counterparts counted | `mirrors.jsonl` |
| `surcharge` | Surcharge numeric analysis stage | `surcharges.jsonl` |
| `limitation` | Limitation-period numeric analysis stage | `limitation.jsonl` |
| `hours` | Hours numeric analysis stage; its basis date is the build date or the source date | `hours.jsonl` |
| `amend` | Numeric amendments classified and counted | `amend_impact.jsonl` |

These files are required parts of a complete output: if any is missing or does not read as JSON-object lines, `klaw-build` does not treat the output as ready. Current counts are the line counts of each JSONL in that run.
