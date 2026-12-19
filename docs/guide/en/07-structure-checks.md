---
id: structure-checks
order: 7
lang: en
title: Structural Checks
summary: Missing or deleted citations (including subparagraphs and items), duplicate articles, unreceived delegations and delegation-phrase diagnostics, junyong cycles, addenda signals, Constitutional Court and treaty cross-checks, and how Ref.ok / Ref.ok_sound verify linker output in Lean.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - crates/klaw-build/src/main.rs
  - crates/klaw-emit/src/lib.rs
  - lean/KLawC/Core/Refs.lean
  - repos.lock.json
keywords:
  - structural fault
  - dangling citation
  - deleted article
  - junyong cycle
  - unreceived delegation
  - Constitutional Court
  - Ref.ok
---

# Structural Checks

Structural checks inspect only article numbers and citation links—no sentence semantics needed. That makes them klaw's most reliable checks, and most are directly verified by the Lean kernel.

## 1. Structural Fault Kinds (Rust `klaw-check` in `klaw-verify`, run by `klaw-build`; citations resolved by `klaw-resolve`)

| Kind | Grade | Meaning |
|---|---|---|
| `danglingArticle` | A | Cited article does not exist in target statute |
| `deletedArticle` | A | Cited article is marked deleted |
| `danglingPara` / `deletedPara` | A | Cited paragraph is missing or deleted |
| `danglingItem` / `deletedItem` | A | Cited subparagraph (*ho*) is missing or marked deleted |
| `danglingMok` / `deletedMok` | A | Cited item (*mok*) is missing or marked deleted |
| `danglingAnnex` | A | Cited annex or form is missing |
| `duplicateArticle` | A | Same article number appears twice |
| `addendumDangling` | A | Recent addendum effective-date clause cites an article missing from main text |
| `copySplit` | M | Multiple copies of an article split para/item/mok conditions across copies |
| `delegationUnreceived` | M | Act delegates to Presidential Decree, which never cites "Act Art. N" |
| `addendumDateClash` | M | Recent addendum assigns two different effective dates to the same article |
| `citeOrder` | M | A citation whose units do not descend Article > Paragraph > Subparagraph > Item ("Para. 9 Para. 3"); annex structure and document numbers excluded |
| `invalidDate` | M | A date not on the calendar ("June 31, 2008"), also in every addendum; closed by `decide` on `Calendar.Date.valid` in `Dates.lean` |
| `effectiveDate` | M | The date set by this version's own addendum ("from the day six months have elapsed since promulgation", "from the day of promulgation", an explicit date) differs from the effective date in the statute metadata. Elapsed periods follow Civil Act Articles 157, 159 and 160; `Periods.lean` closes `elapsedDay … ≠ …` by `decide`. Amendments by another act are skipped; provisos (`proviso`), metadata equal to the promulgation date (`meta_is_prom`) and matches when the first day is counted (`first_day_counted`) are marked, not judged. Explicit-date mismatches get no theorem (nothing is computed); effective date 9999-12-31 (unknown) is skipped |
| `validityExpired` | M | "Effective for two years from promulgation" ended before the basis date (`--date`) under both readings of whether the first day counts (`∀ z : Bool`) |
| `provisionExpired` | M | An addendum clause of the form "the amended provisions of Art. X(Y) shall remain in force until D" (`제X조제Y항의 개정규정은 D까지 효력을 가진다`) names a provision that is still in the main text although `D` is before the basis date (`--date`); on `D` itself the provision still counts as in force (#214) |
| `repeatedWord` | M | A function word repeated ("이 이", "및 및"); quotes, table lines and spacing questions excluded |
| `paraJump` / `itemJump` | M | Paragraph or subparagraph numbers in the source XML do not run 1, 2, … (branch numbers ignored); stated as a fact about the XML |
| `junyongCycle` | M | Cycle in the *junyong* (mutatis mutandis) graph at law · article · paragraph · subparagraph level |
| `treatyCiteMissing` / `treatyCiteDeleted` | M | Cited treaty article is absent from, or marked deleted in, the treaty text |
| delegation phrase (`deleg.jsonl`) | A / M | A subordinate instrument quotes a delegation phrase with its location; verdict `exact` / `misplaced` / `drift` / `noDeleg` (#205). `noDeleg` is A; the other verdicts and a future effective date are M |

`provisionExpired` differs from `validityExpired`: the latter computes the end of a whole statute's "N years from promulgation", the former reads an explicit date for named provisions, from every addendum. `expiry_clauses` links a sentence only when all of it matches the form; everything else is counted by reason in `summary.json` → `expiry` and listed in `expiry.jsonl`: `otherLaw`, `unread`, `proviso` (an exception follows), `reamended` (the provision's amendment mark is later than the addendum), `moved`, `rewritten`, `noTarget`, `noDate`. A later amendment of a different paragraph of the same article is not a re-amendment. Provisions with no amendment mark at all are linked but counted as `unmarked`. `Periods.lean` closes, by `decide`, that the deadline is a calendar date, that it is before the basis date, and that the amendment mark is not later than the addendum; which provision a sentence names is extraction, outside the kernel. The source text is kept: the provision's norms are only left out of the norm, quantity, definition and deadline comparisons (Chapter 9). Checks that read the text directly (fines, brackets, quorums) do not use the mark yet.

Per-type builds (`--doc`, Chapter 6) keep the mark on the norms they import from the statute build, so pairs with an expired provision are left out there as well. The signal and the date theorem come from the statute build only, and a per-type `summary.json` has no `expiry` key. Treaties are not compared with statutes, so this does not apply to them. A deadline sentence quoted in a decision or a treaty is not that document's addendum and is not read. Both builds must be given the same basis date (the full build does this).

Grade A means the Lean kernel checked the structural table; Grade M means a mechanical signal, not a proved defect.

## 2. Formalizing Valid Citations (`Core/Refs.lean`)

In `lean/KLawC/Core/Refs.lean`:

- `Art` records `code`, `live`, `paras`, `items` (`(para, item)`, with `0` for paragraph-less articles), `delParas`, and `moks` (`(para, item, mok)`).
- `Law` stores primary copies in a balanced binary search tree `ATree` (`O(log A)` lookup), extra copies in `dups`, and `annexes`.
- `Ref.spec` is the slow specification: source article is live and some copy in `dst.arts` satisfies `Art.matches`.
- `Ref.ok` is the fast path: check `ATree.find?` first, falling back to `Ref.spec` if needed.
- `Ref.ok_sound` proves `Ref.ok r = true → Ref.spec r = true`.

Generated `Refs/R*.lean` files prove `(mkRefs …).all Ref.ok = true` by `decide +kernel` for all valid citations and prove the exact negation for each Grade A fault. The valid-citation count varies by corpus; read the current value from that run's `summary.json` (`refs_ok`).

Unquoted administrative-rule names are resolved only in a narrow form: a corpus title ending in `directive`, `standard`, `notice`, `guideline`, or another recognized admin-rule suffix must match exactly, with only whitespace between the title and article number (an attached possessive `의`, as in `…지침의 제5조`, is stripped before matching, while other postpositions are not accepted). A standalone middle dot (`ㆍ` or `·`) between the title and article number is not part of the title and breaks this adjacency condition. Aliases take precedence, and duplicate corpus titles are left unresolved rather than choosing an arbitrary document.

## 3. Why Grade A Still Has Premises

A Grade A finding proves that **given the parsed article table and resolved address**, the target is absent. It still assumes: (1) the linker resolved "the same Act" or aliases accurately, (2) the `law.go.kr` XML is accurate, and (3) the citing and cited texts are in force on the reference date. A snapshot holds one version per law, so a promulgated but not-yet-effective amendment replaces the version in force. With `--date`, `check` therefore downgrades a fault from A to M when the citing or cited version's effective date (`시행일자`), or the citing or cited article's `조문시행일자`, is after the reference date. It records `src_effective`, `dst_effective`, `src_art_effective` or `dst_art_effective`, and emits no kernel `_fault_` theorem for it. Year-9999 values such as `99991231` are placeholders and count as unknown (#136). That is why klaw maintains a second, independent linker, cross-checks both, and audits random agreed samples against raw texts (`AGENTS.md` §8). The current pipeline does not run Python; stages are joined only by files (JSONL).

## 4. Signals (`delegationUnreceived`, `junyongCycle`, `detc_check`)

- **Delegation-phrase diagnostics (`deleg.jsonl`, #205)**: separately from unreceived delegations, a delegation phrase quoted with its location (`법 제X조제Y항에서 "대통령령으로 정하는 W"`) is checked against the cited higher provision. Verdicts are `exact`, `misplaced`, `drift`, and `noDeleg`; spelling differences (`spelling`) and effective-date skew (`skew`) are recorded too. `noDeleg` is Grade A; the other verdicts and a future effective date are Grade M. Each finding carries the source text as code points so the kernel can check the verdict.
- **`delegationUnreceived` (M)**: An Act says "prescribed by Presidential Decree", but the Decree never cites `Act Art. N`. Grade M because the Decree might implement the matter without an explicit citation. Repeated delegations in the same article and paragraph count as one fault. Delegations to other subordinate instruments (Prime Minister's Order, Ministry Order, ordinance, rule, notice, directive, etc.) are not yet checked for receipt, but `summary.json` → `deleg` records the row counts (`rows`, `other`) and, for Presidential Decree delegations, how many rows were received, unreceived, or had no Decree in the corpus (`no_child`, including context-only `child_context`). Delegation chains are also analyzed via dominator trees.
- **`junyongCycle` (M)**: Iterative Tarjan SCC on the *junyong* graph whose nodes are **(law, article, paragraph, subparagraph)** (avoiding false 2-node self-cycles when Art. 6(2) cites "Art. 6"). A self-edge on one subparagraph is a cycle; a pair of edges that only form a cycle when subparagraphs are collapsed (제1호 → another law → 제2호) is not. The `klaw-sem` propagation cycle filter uses the same node unit. Example verified against source text: Anti-Corruption & Civil Rights Commission directive Art. 25(5) ↔ Art. 31.
- **`detc_check` (`--detc`)**: Cross-checks Constitutional Court decisions against current XMLs to flag still-present unconstitutional/nonconforming provisions (`unconstitutionalAmendedAfter` tracked separately if amended after decision). The ruling is read only from the operative part (주문: the `<주문>` field, or the full text from the `주 문` heading to the `이 유` heading), sentence by sentence; law names without 「」 are matched against corpus names; provisions after `중`/`가운데`, addenda, and quoted text are not targets. Old versions and partial holdings signal only if the quoted wording is still literally in the current article; deleted paragraphs/items give no signal. Amendment evidence includes `<조문참고자료>` marks (#209) and the earliest addendum date (last enactment or full revision). The Ministry of Government Legislation's own decision notes on articles serve as a control (`annotated`). No Lean theorem: the inputs are text extractions and the only computation is a date comparison.
- **Case-citation check (`--cases`, #188)**: Links the articles cited by court precedents (`참조조문`, law names written without 「」), legal interpretations (`안건명`, `질의요지`) and administrative appeal decisions (`재결요지`, `이유`) to the statute corpus; on by default in the full build. These documents apply or interpret law, so no norm IR is built and their outcomes are not used. Output: `case_cites.jsonl` (link state `live`/`deleted`/`absent`/`unlinked`/`ambiguous`) and `summary.json` → `cases`. The only signal, `caseCiteMissing` (M), fires when the document date is on or after the current version's effective date and the cited article is absent or deleted in that version; earlier documents count as `missing_version_unknown`, citations of a former version ("구 …법") as `missing_old_version`.
- **Treaty check (`--trty`, #188)**: Treaties have the force of domestic law (Constitution Art. 6(1)) but are not in the statute corpus, so a statute's citation of 「…협약」 제N조 stays an out-of-corpus citation. This layer splits each treaty's `[본문]` (or the whole text minus the proclamation and treaty-number blocks) into articles at line-initial "제N조" headings, skipping in-text references ("제3조의 규정은", "제2조 내지 제5조") and stopping where numbering restarts at 제1조 (annexes, protocols). Out-of-corpus citations whose name has a treaty form and matches a treaty title exactly (spaces and middle dots normalized) are linked to that treaty's article. Output: `treaty_cites.jsonl` and `summary.json` → `treaties`. The signal `treatyCiteMissing` (M) fires when the cited article is not in the treaty body, and `treatyCiteDeleted` (M) when it is marked deleted there; missing and deleted are kept distinct, but both stay M because splitting the treaty body is uncertain. Either fires only when the treaty body has at least three articles numbered continuously from 제1조; treaties whose text is only in an attachment count as `unverifiable`. With `--trty-norms` (on in the statute build of the full build), clauses of treaties with continuous articles go through the same sentence grammar as statutes; line-initial "1.", "가." and "(1)"/"1)" become paragraphs, items and sub-items when numbered in order. Output: `treaty_norms.jsonl` and `summary.json` → `treaties.norms`. Treaties have no hierarchy level yet (#190), so these records are not fed to the conflict or quantity checks.
- **Per-type builds (`--doc`, #258)**: Precedents, interpretations, decisions, treaties and annexes run through the same linker and structural checks. Citations that cannot be judged are counted as `ref:…` in `doc_stats` instead of signalled: `oldVersion` (cites a former version), `versionUnknown` (document older than the current version, or undated), `sameLaw` (a bare "Article 3" whose act is inherited), `paraStyle` (treaty paragraph numbering varies by source) and `otherTreaty` (a treaty's bare "Article 27" without "this Convention", which in an amending protocol may be the amended treaty's, or a "this Convention" whose kind differs from the document's own); `gappedArticles` (a treaty whose article numbers do not run from 1 without gaps), `garbled` (an annex citation such as "제11조의2항") and `bareArticle` (an unnamed "Article 6" in annex text, which may belong to a model contract printed there). Remaining signals for case documents and treaties are M with a kernel theorem that the article is absent from the table; annexes are part of the statute and stay A.
