---
id: structure-checks
order: 7
lang: en
title: Structural Checks
summary: Missing or deleted citations, duplicate articles, unreceived delegations, junyong cycles, addenda signals, Constitutional Court cross-checks, and how Ref.ok / Ref.ok_sound verify linker output in Lean.
updated: 2026-12-12
basis_commit: 7e654a0ae39f
sources:
  - ksem/klawc.py
  - lean/KLawC/Core/Refs.lean
  - compiler/resolve.py
  - ksem/merge_report.py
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

## 1. Structural Fault Kinds (`ksem/klawc.py: check`)

| Kind | Grade | Meaning |
|---|---|---|
| `danglingArticle` | A | Cited article does not exist in target statute |
| `deletedArticle` | A | Cited article is marked deleted |
| `danglingPara` / `deletedPara` | A | Cited paragraph is missing or deleted |
| `danglingItem` / `danglingMok` | A | Cited subparagraph (*ho*) or item (*mok*) is missing |
| `danglingAnnex` | A | Cited annex or form is missing |
| `duplicateArticle` | A | Same article number appears twice |
| `addendumDangling` | A | Recent addendum effective-date clause cites an article missing from main text |
| `copySplit` | M | Multiple copies of an article split para/item/mok conditions across copies |
| `delegationUnreceived` | M | Act delegates to Presidential Decree, which never cites "Act Art. N" |
| `addendumDateClash` | M | Recent addendum assigns two different effective dates to the same article |
| `citeOrder` | M | A citation whose units do not descend Article > Paragraph > Subparagraph > Item ("Para. 9 Para. 3"); annex structure and document numbers excluded |
| `invalidDate` | M | A date not on the calendar ("June 31, 2008"), also in every addendum; closed by `decide` on `Calendar.Date.valid` in `Dates.lean` |
| `repeatedWord` | M | A function word repeated ("이 이", "및 및"); quotes, table lines and spacing questions excluded |
| `paraJump` / `itemJump` | M | Paragraph or subparagraph numbers in the source XML do not run 1, 2, … (branch numbers ignored); stated as a fact about the XML |
| `junyongCycle` | M | Cycle in paragraph-level *junyong* (mutatis mutandis) graph |

Grade A means the Lean kernel checked the structural table; Grade M means a mechanical signal, not a proved defect.

## 2. Formalizing Valid Citations (`Core/Refs.lean`)

In `lean/KLawC/Core/Refs.lean`:

- `Art` records `code`, `live`, `paras`, `items` (`(para, item)`, with `0` for paragraph-less articles), `delParas`, and `moks` (`(para, item, mok)`).
- `Law` stores primary copies in a balanced binary search tree `ATree` (`O(log A)` lookup), extra copies in `dups`, and `annexes`.
- `Ref.spec` is the slow specification: source article is live and some copy in `dst.arts` satisfies `Art.matches`.
- `Ref.ok` is the fast path: check `ATree.find?` first, falling back to `Ref.spec` if needed.
- `Ref.ok_sound` proves `Ref.ok r = true → Ref.spec r = true`.

Generated `Refs/R*.lean` files prove `(mkRefs …).all Ref.ok = true` by `decide +kernel` for all valid citations (1,094,334 in the 29,512-statute corpus) and prove the exact negation for each Grade A fault.

Unquoted administrative-rule names are resolved only in a narrow form: a corpus title ending in `directive`, `standard`, `notice`, `guideline`, or another recognized admin-rule suffix must match exactly, with only whitespace between the title and article number. A standalone middle dot (`ㆍ` or `·`) between the title and article number is not part of the title and breaks this adjacency condition. Aliases take precedence, and duplicate corpus titles are left unresolved rather than choosing an arbitrary document. This path does not accept a postposition attached to the title.

## 3. Why Grade A Still Has Premises

A Grade A finding proves that **given the parsed article table and resolved address**, the target is absent. It still assumes: (1) the linker resolved "the same Act" or aliases accurately, (2) the `law.go.kr` XML is accurate, and (3) the citing and cited texts are in force on the reference date. A snapshot holds one version per law, so a promulgated but not-yet-effective amendment replaces the version in force. With `--date`, `check` therefore downgrades a fault from A to M when the citing or cited version's effective date (`시행일자`), or the citing or cited article's `조문시행일자`, is after the reference date. It records `src_effective`, `dst_effective`, `src_art_effective` or `dst_art_effective`, and emits no kernel `_fault_` theorem for it. Year-9999 values such as `99991231` are placeholders and count as unknown (#136). That is why klaw maintains a second, independent linker in `compiler/resolve.py`, cross-checks both via `ksem/merge_report.py`, and audits random agreed samples against raw texts (`AGENTS.md` §8).

## 4. Signals (`delegationUnreceived`, `junyongCycle`, `detc_check`)

- **`delegationUnreceived` (M)**: An Act says "prescribed by Presidential Decree", but the Decree never cites `Act Art. N`. Grade M because the Decree might implement the matter without an explicit citation. Delegation chains are also analyzed via dominator trees (`analysis.dominators`).
- **`junyongCycle` (M)**: Iterative Tarjan SCC (`klawc.tarjan`) on the **paragraph-level** *junyong* graph (avoiding false 2-node self-cycles when Art. 6(2) cites "Art. 6"). Example verified against source text: Anti-Corruption & Civil Rights Commission directive Art. 25(5) ↔ Art. 31.
- **Addendum citation-deeming clauses (`[3c deeming]`)**: When a statute is renamed or wholly amended, an addendum says "where another statute cites the former 「X」 or its provisions, … it is deemed to cite this Act or its corresponding provision". `parse_law_xml` reads these sentences from **every** addendum (not only the latest), context statutes included, into `names` (former statute names), `article` (old article → new article, only when both are numbered), or `unread` (counted as a formalization failure). `deeming_report` then attaches `saved_by` facts to dangling/deleted citations **from other statutes** (grade and count unchanged; an `article` fact also gets a kernel theorem `…_saved` on `Law.live` of the new article), and classifies out-of-corpus citations in `external_cites.jsonl` as `renamed`, `spelling`, `treaty`, or `absent`. A former name's Art. N is never read as the new statute's Art. N: the source text says "corresponding provision", not a number.
- **`detc_check` (`--detc`)**: Cross-checks Constitutional Court decisions against current XMLs to flag still-present unconstitutional/nonconforming provisions (`unconstitutionalAmendedAfter` tracked separately if amended after decision).
