---
id: pilot-constitution
order: 14
lang: en
title: Constitution & National Assembly Pilot
summary: How the v0.1 pilot (pilot/) formalizes Korean constitutional and National Assembly quorum rules in Lean 4.35, tests against 5 historical impeachment votes, and proves 7 case cards.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - pilot/README.md
  - pilot/KLaw.lean
  - pilot/KLaw/Audit.lean
  - pilot/KLaw/Kernel/Vote.lean
  - pilot/KLaw/Rules.lean
  - pilot/KLaw/Fidelity.lean
  - pilot/KLaw/Cases/Impeachments.lean
  - pilot/KLaw/Findings/Votes.lean
  - pilot/KLaw/Findings/Amend.lean
  - pilot/KLaw/Findings/Election.lean
  - pilot/KLaw/Text/Election.lean
keywords:
  - pilot
  - quorum
  - impeachment votes
  - constitutional amendment
  - same-session bar
  - reverse translation
---

# Constitution & National Assembly Pilot

`pilot/` is the standalone **v0.1 pilot** built before the main pipeline, manually formalizing Korean Constitution and National Assembly Act voting-quorum rules in Lean 4.35 (`sorry`-free, `native_decide`-free, `cd pilot && lake build`). The root module `pilot/KLaw.lean` imports every module plus `KLaw.Audit`, so the `#audit_axioms` axiom audit over all pilot declarations runs as part of the build.

## Design Principles (`pilot/README.md`)

Addressing critiques of Lexifina's `lean-us-law`:

1. **Translation fidelity**: `Fidelity.lean` reverse-translates rules into fixed Korean templates and `#guard`-checks them verbatim against `Text/Constitution.lean`; `Cases/Impeachments.lean` tests against 5 historical National Assembly impeachment votes.
2. **Proofs, not AI opinions**: every finding exhibits a concrete `Tally` witness.
3. **Ambiguity as a parameter**: `Rules.lean` parameterizes 12 `Reading` combinations (2 special-rule attendance × 2 acting-president quorum × 3 void/fail handling).

## Seven Case Cards

1. **`records_pick_readings`**: Across 2004 Roh Moo-hyun (271/195/193, passed), 2016 Park Geun-hye (300/299/234, passed), 2024.12.7 Yoon Suk-yeol 1st (300/195/0, void), 2024.12.14 Yoon Suk-yeol 2nd (300/300/204, passed), and 2024.12.27 Han Duck-soo (300/192/192, passed), **exactly 2 of the 12 readings** match all five outcomes (acting-president quorum = simple majority; void = voters < required yes).
2. **`tie_already_fails`**: "in case of a tie, it shall be deemed rejected" (Art. 49) follows from "majority of members present" (confirmatory rule).
3. **`attend_harmless`**: Whether Art. 49's majority-attendance rule applies to enrolled-member-threshold provisions makes no difference to passage (except the degenerate `enrolled = 0` boundary).
4. **`acting_zone` / `han2024_depends`**: At 300 enrolled members, majority vs. two-thirds diverges **exclusively at 151–199 yes votes** (Han's 192 fell right inside).
5. **`minority_chooses` / `yoon2024a_session_bar`**: Under National Assembly Act Art. 92 (same-session bar on *rejected* bills) plus the Speaker's "void" rule, a minority of ≥ 101 members controls re-introduction: boycotting yields `void` (can re-introduce), while voting no yields `rejected` (barred).
6. **`Findings/Amend.lean` (`two_step_literal`)**: Under Art. 128(2) (presidential term-extension amendments do not apply to the incumbent), direct or single-bill repeal+extend is blocked across `literal`, `purposive`, and `selfProtecting` readings; however, a **two-step** amendment (repeal Art. 128(2) first, then extend) succeeds for the incumbent under the `literal` reading.

7. **`Findings/Election.lean` (#233)**: Constitution Art. 68(1) requires the presidential election 70–40 days before term expiry; Public Official Election Act Art. 34 picks the first Wednesday after the 70th day before expiry, shifting to the next Wednesday if that day or its neighbors are holidays. With expiry weekday and holiday placement as parameters: one shift always lands inside the constitutional window (`once_in_window`, under either counting of "70 days after"); repeated shifting stays inside for up to three shifts (`rep3_in_window`) but a four-week holiday run lands outside (`rep4_out_witness`); counting election day itself as a holiday under a repeated-shift reading never terminates (`allHol_never_stops`). Worked example from the texts alone: expiry 2022-05-09 → first Wednesday Mar 2, shifted to Mar 9 because Mar 1 is a national holiday (`y2022`).

## Pilot Limitations

- 2004 enrolled count (271) awaits National Assembly minutes verification; `#guard` fidelity is compile-time rather than a kernel proof; the National Referendum Act gap (2014–2026) is not yet formalized. The election-day card (7) treats dates as day numbers and holidays as an arbitrary predicate; it does not compute the official holiday calendar (lunar holidays, substitute holidays), and its only worked example is March 1. The election-day card (7) treats dates as day numbers and holidays as an arbitrary predicate; it does not compute the official holiday calendar (lunar holidays, substitute holidays), and its only worked example is March 1. The election-day card (7) treats dates as day numbers and holidays as an arbitrary predicate; it does not compute the official holiday calendar (lunar holidays, substitute holidays), and its only worked example is March 1. The election-day card (7) treats dates as day numbers and holidays as an arbitrary predicate; it does not compute the official holiday calendar (lunar holidays, substitute holidays), and its only worked example is March 1. The election-day card (7) treats dates as day numbers and holidays as an arbitrary predicate; it does not compute the official holiday calendar (lunar holidays, substitute holidays), and its only worked example is March 1. The election-day card (7) treats dates as day numbers and holidays as an arbitrary predicate; it does not compute the official holiday calendar (lunar holidays, substitute holidays), and its only worked example is March 1.
