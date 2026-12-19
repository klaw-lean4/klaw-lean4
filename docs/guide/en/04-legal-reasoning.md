---
id: legal-reasoning
order: 4
lang: en
title: Translating Legal Principles into Math
summary: How klaw translates principles like lex superior, lex specialis, provisos, 'conforms to this Act', act restrictors, statutory reservation, open texture, and non-explosion into Lean theorems—and what remains as an explicit premise.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - lean/KLawC/Theories/Specialis.lean
  - lean/KLawC/Theories/Fit.lean
  - lean/KLawC/Theories/Restrict.lean
  - lean/KLawC/Theories/DutyClash.lean
  - lean/KLawC/Theories/Consistency.lean
  - lean/KLawC/Theories/Cover.lean
  - lean/KLawC/Core/OpenTexture.lean
  - lean/KLawC/Core/Arith.lean
  - repos.lock.json
  - docs/RIGOR.md
  - lean/KLawC/Theories/LocalReserve.lean
keywords:
  - lex superior
  - lex specialis
  - default logic
  - proviso
  - statutory reservation
  - open texture
  - principle of explosion
---

# Translating Legal Principles into Math

Legal practitioners rely on time-tested principles when two provisions appear to collide: higher law overrides lower law, special law overrides general law, provisos carve out exceptions. klaw does not apply these invisibly. For each principle, it states a **mathematical theorem**, proves it once in Lean, and makes the **underlying premise** explicit. Lean proves "if you accept this principle, no clash remains"—it never proves that you must accept the principle.

## 1. Conflicts Are Data, Not `False` (Preventing Explosion)

In classical logic, a single contradiction proves anything (the principle of explosion). If statutory clashes were asserted as Lean axioms, a single conflict in Korean law would let you prove `1 = 2` inside Lean.

klaw represents norms as **values** (`Norm`) and clashes as a `Bool` computation (`clash a b v = true`). `lean/KLawC/Theories/Consistency.lean` proves `conflicting_pair_exists` alongside `conflict_not_explosive`: conflicting norms exist as data without introducing `False` into Lean's logic.

## 2. Preserving Multiple Readings

When syntax is ambiguous, klaw keeps all parses in `readings : List (List Norm)` and states theorems as "for all readings" (`∀ r ∈ readings`) or "for some reading" (`∃ r ∈ readings`) via `Core/Readings.lean`. The premise here is that the grammar did not omit valid readings—and when K=12 truncation occurs, `readings_truncated` flags the unit.

## 3. Provisos and "Notwithstanding" (*Default Logic*)

Following the Catala legal programming language, klaw treats provisos ("Provided, That …") and override markers ("Notwithstanding paragraph (1) …") using **default logic**. The norm checker (`klaw-norm` in `klaw-verify`, Chapter 6's `norm_checks` stage) checks resolution grounds in order:

1. Same-paragraph proviso (`다만`)
2. Override marker (`불구하고` / `제외하고`) citing the other article (same/higher tier if cross-statute)
3. Same-article override marker
4. "Conforms to this Act" (`fit_resolves`)
5. Delegation scope ("within the scope prescribed by Presidential Decree" + lower-tier prohibition citing that article)
6. Implicit *lex specialis* (same tier, one norm's condition and exception sets contain the other's with at least one extra condition or exception)

Note: Cross-tier pairs are not resolved by implicit *lex specialis*; they remain candidates tagged with `scope` ("higher-law conflict").

## 4. *Lex Specialis* (`Theories/Specialis.lean`)

When `g` (general) and `s` (special) are at the same tier with opposed modalities on the same act, and `subsumes g s = true` (every condition literal of `g` is in `s` and every exception atom of `g` is in `s`), `Specialis.lean` proves four facts:

- `special_case`: whenever `s`'s conditions hold, `g`'s also hold.
- `special_case_applies`: whenever `s` applies (all conditions hold and no exception holds), `g` also applies.
- `clash_without_priority`: without priority (even when `g` has exceptions), every situation where `s` applies is a clash—priority is **necessary**.
- `resolves`: if `g` yields to `s` (`yieldTo g s v`), `effClash g s v = false` for all `v`—priority is **sufficient**.

That `g` yields to `s` (or that a textual marker grants priority) remains an explicit premise. In a past measurement in `docs/RIGOR.md` §12.5, introducing `Specialis` raised the share of Lean-closed resolutions on 4,506 statutes from 62% (614) to 100% (997).

## 5. "If It Conforms to This Act" (`Theories/Fit.lean`)

`fit_resolves` proves that if norm `a` has atom `fit` as a condition and valuation `v` satisfies `fitClause fit b` ("not `fit`, or `b` does not apply"), then `clash a b v = false` regardless of how many conditions/exceptions `b` has. Delegation-scope resolution uses the same theorem.

## 6. Act Restrictors (`Theories/Restrict.lean`)

"Shall load at P" and "shall not load at Q" share the verb "load" but differ in place/time/manner restrictors. Representing a performance as an assignment `w` to restrictor atoms:

- `coexist`: if prohibition `Rb` has at least one restrictor not in obligation `Ra`, there exists a performance satisfying `Ra` and avoiding `Rb`.
- `unavoidable`: if all of `Rb` appear in `Ra`, every compliant performance hits the prohibition.
- `window_unavoidable`: for numeric windows (e.g., 30 days vs. 60 days), if `[la, ha] ⊆ [lb, hb]`, every value in the obligation window falls in the prohibition window.

Because restrictor atoms are uninterpreted, `coexist` means "a coexisting interpretation exists"—if P legally entails Q, the witness does not hold in reality.

## 7. Simultaneous Performance Impossibility (`Theories/DutyClash.lean`)

`duty_clash` proves that two applicable obligations cannot both be fulfilled if a background mutual-exclusion constraint `mutex a b` (`¬A ∨ ¬B`) holds. The theorem is proved, though extracting mutually exclusive acts from text is not yet wired into the pipeline.

## 8. Statutory Reservation as Type Checking (`Core/Arith.lean`)

`KLawC.Typing.wellTyped` checks that any clause below statute level (`level > 1`) imposing `obl`, `proh`, or `nopower` has `basis = true` (cites a higher-tier delegation). Because delegation-phrase detection is incomplete, failures are Grade M candidates. Local legislation uses `KLawC.LocalReserve.reserved` instead (`Theories/LocalReserve.lean`, #212): only duties on residents need a statutory basis (Local Autonomy Act Art. 28(1) proviso), and four interpretive choices stay reading parameters.

## 9. Open Texture, Precedents, and Discretion (`Core/OpenTexture.lean`)

Open-textured phrases ("justifiable ground", "reasonable period") stay uninterpreted atoms quantified over `∀ v : Val`. The hand-written kernel currently contains no `opaque` declaration at all: the banned-token scan in `scripts/check.sh` rejects `opaque` declarations, so uninterpreted predicates are never hidden as Lean constants (see the header of `Core/OpenTexture.lean`). General clauses (Civil Act Arts. 2, 103), administrative discretion, sentencing ranges, proportionality tests, and judge-made law are never asserted as axioms; precedents serve as test cases paired with the statute version in force on the judgment date (`docs/RIGOR.md` §14). Precedent collection is complete, and precedents can be browsed in the store (`kind=prec`) and the portal's precedent-review screen (checked 2026-12-19; see the portal for current counts).

## 10. Total Coverage (`Theories/Cover.lean`)

Unparsed sentences are not dropped; they become `.opaque id` units interpreted by `Interp := Nat → Option Norm`. `classify` is a total function returning `clashAll`, `clashSome`, `free`, or `undetermined`, and `classify_sound` proves each verdict's meaning across all valuations `v` and all interpretations `I`. Thus "conflict-free" is stated strictly for the parsed portion, alongside the exact count of unparsed units. Pairs that come out `undetermined` are counted as neither conflicts nor resolutions; they are recorded separately under the **Abstained** grade (`abstained.jsonl` in the build output, Chapter 13).

## 11. Value-Neutral Statements

Findings are restricted to factual forms ("the cited article does not exist", "in situation W, two norms oppose", "the value lies outside the higher-law interval"). Judgments of fairness or legislative intent are never emitted.
