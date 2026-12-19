---
id: norm-checks
order: 9
lang: en
title: Normative Conflict Checks & Resolution
summary: Grouping norms by (family, subject, act), filtering via mutual-exclusion certificates (K*), textual/legal resolution rules (V*, F*, S*), act restrictors & windows (R*, I*), grading remaining candidates (B/C, C*), separating abstained pairs (Abstained, abstained.jsonl), definition conflicts, and statutory reservation (T*).
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - crates/klaw-build/src/main.rs
  - repos.lock.json
  - lean/KLawC/Core/Deontic.lean
  - lean/KLawC/Theories/Fit.lean
  - lean/KLawC/Theories/Restrict.lean
  - lean/KLawC/Theories/Specialis.lean
  - lean/KLawC/Theories/Cover.lean
  - lean/KLawC/Core/Arith.lean
  - lean/KLawC/Theories/LocalReserve.lean
keywords:
  - norm conflict
  - resolution
  - consistency certificate
  - witness
  - cover
  - definition conflict
  - statutory reservation
---

# Normative Conflict Checks & Resolution

The Rust `klaw-norm` checker in the `klaw-verify` repository (run by the hub's `klaw-build`) groups norms by `(law_family, subject, act)` and pairs positive (`OBL`, `PERM`) against negative (`PROH`, `NOPOWER`) signatures (capping emitted pairs per signature pair at `PAIR_CAP`). Pairs the checker does not judge are neither resolved nor conflicts: they are separated as grade **Abstained** in `abstained.jsonl`.

## 1. Filtering Out Non-Conflicts (With Lean Proofs)

Every resolved pair is saved in `resolved.jsonl` and backed by a Lean theorem:

1. **Mutually exclusive conditions (`Checks/K*.lean`)**: If conditions/exceptions contradict (`clash_false_of_contra`, `clash_false_of_cond_exc`, `clash_false_of_exc_cond`, `clash_false_of_self_contra`—no atom cap), or up to 64 atoms (`ATOM_CAP = 64`) are refuted by a linear Resolution chain (`ResolutionCert.consistent_of_res` / `consistent_of_res_extra`, with `consistent_of_check` retained as a ≤ 12-atom fallback), the pair is proved conflict-free for all `v`.
2. **Textual overrides (`Checks/V*.lean`)**: Same-paragraph proviso (`다만`) or `불구하고`/`제외하고` marker pointing to the other norm → `Specialis.resolves` (priority by textual marker is the premise). The exception relation is recorded explicitly in the record's `exception_of` field, naming the norm it excepts (#933); resolution itself is judged by these rules and the attached Lean theorem.
3. **"Conforms to this Act" & delegation scope (`Checks/F*.lean`)**: Obligation/permission conditioned on `fit` or delegation scope + same-family prohibition → `fit_resolves`.
4. **Implicit *lex specialis* (`Checks/S*.lean`)**: Same tier where one norm's condition and exception sets strictly subsume the other's → `Specialis.subsumes` + `resolves`.
5. **Act restrictors & numeric windows (`Checks/R*.lean`, `I*.lean`)**: Extra restrictor on prohibition → `Restrict.coexist`; non-included numeric window → concrete value witness checked via `Restrict.inW`.
6. **Expired provisions (`Periods.lean`)**: a pair that would otherwise be a candidate is left out when either norm comes from a provision whose addendum deadline passed before the basis date (`provisionExpired`, Chapter 7, #214). It is checked last, so the number of pairs with this reason is the number of candidates removed by the mark; both deadlines are kept as `a_expires`, `b_expires`. Quantity, definition and deadline records of such provisions are dropped before grouping (they would otherwise hide a live value) and counted in `coverage.json` → `expired_records`.

Resolved-pair counts move with the corpus, so they are not fixed here. Read current values from that run's `coverage.json` and the line counts of `resolved.jsonl`, `conflicts.jsonl`, and `abstained.jsonl`; past figures must carry their measurement date and corpus.

## 2. Remaining Candidates: Grade B vs. Grade C, and Abstained (`Checks/C*.lean`)

- **Grade B** (`c{k}_all` via `clash_all`): **only** when both norms have no conditions, no exceptions, no override markers, identical object text (`same_act`), single reading (`readings == 1`), no `readings_truncated`, and no unresolved anaphora.
- **Grade C** (`c{k}_witness` via `decide +kernel`): all other remaining pairs. Proves that **if atoms are independent**, a witness valuation `ofList […]` makes both apply.
- **Cover verdict (`c{k}_cover`)**: every candidate also gets `Cover.classifyNorms` (`clashAll`, `clashSome`, or `free`).
- **Grouping (`conflict_groups.jsonl`)**: `group_conflicts` groups candidates by article pair `(law_a, art_a, law_b, art_b, kind, scope)` for readable reporting without dropping any candidate.
- **Abstained (`abstained.jsonl`)**: pairs the checker did not judge are kept apart from both `conflicts.jsonl` and `resolved.jsonl`. Abstained means neither "no conflict" nor "conflict", and it is counted in neither total. If the `abstained` count in `coverage.json` does not match the line count of `abstained.jsonl`, the output is not treated as complete.

## 3. Definition Conflicts & Statutory Reservation

- **Definition conflicts (`definition_conflicts.jsonl`, Grade M)**: `check_def_shard` groups definitions by `(family, term, scope_key)` and flags pairs whose normalized bodies differ (≥ 0.9 similarity merged). Verified examples include `"공직자"` (Ministry of Land, Infrastructure and Transport directive Art. 2(4) vs. (7)) and `"마을 대표자"` (Goheung County 100-won Taxi Ordinance vs. Implementing Rule).
- **Statutory reservation (`typing.jsonl`, Grade M, `Checks/T*.lean`)**: lower-tier (`level > 1`) obligations/prohibitions/no-power clauses without a higher-tier delegation citation emit `wellTyped t = false`, enriched with dominator-tree `chain` and `rooted` metadata.
- **Local legislation (levels 5–6, #212)**: following Local Autonomy Act Art. 28(1) proviso (statutory delegation is required only for restricting residents' rights or imposing duties on them) and Art. 29 (rules within statutes or ordinances), `local_addr` sorts the addressee into `official`, `benef` (beneficiaries and contract parties), `resident`, `thing` (non-person subjects), or `other` (subjects the lexicon does not know, such as 민원인); everything except `official`/`thing` can become a candidate. An ordinance's basis must cite national legislation (statutes, decrees, ministerial rules), not local legislation, meaning a name containing 조례 or starting with the government's own name (`local_basis`). Four interpretive choices stay parameters (`Theories/LocalReserve.lean` `Reading`): whether duties on beneficiaries count, whether the Art. 1 purpose clause's cited statute counts as per-article delegation, whether hortatory sentences bind, and whether unknown person subjects count as residents. Generated code proves `all_unreserved` (every reading) or `strict` failure plus an `∃` passing reading. Lean only checks the per-reading verdict given the lexicon's classification, so the grade stays M; denominators go to `coverage.json` `local_reserve`.
