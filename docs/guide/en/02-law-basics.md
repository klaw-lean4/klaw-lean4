---
id: law-basics
order: 2
lang: en
title: Statutory Basics
summary: Korean legal hierarchy, the article-paragraph-subparagraph-item tree, citations, mutatis mutandis (junyong), delegation, definitions, provisos (danseo), and statutory reservation explained for non-lawyers.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - lean/KLawC/Core/Level.lean
  - crates/klaw-build/src/slice.rs
  - repos.lock.json
keywords:
  - hierarchy
  - article tree
  - citation
  - junyong
  - delegation
  - proviso
  - statutory reservation
---

# Statutory Basics

This chapter covers only what a reader with no legal background needs in order to follow klaw: **how Korean statutory documents are structured and how they point to one another**. Principles of legal interpretation are covered in Chapter 4.

## 1. Legal Hierarchy

Korean law is organized in tiers. Higher tiers authorize and constrain lower tiers.

```text
 Constitution               Supreme law of the state
  └ Act (statute)           Passed by the National Assembly (e.g., Pharmaceutical Affairs Act)
     └ Presidential Decree  Issued by the President under statutory delegation (시행령)
        └ Ministerial Rule  Issued by the Prime Minister or a Minister (총리령·부령 / 시행규칙)
           └ Admin Rule     Internal directives, notices, guidelines (훈령·예규·고시)
 Local Governments
  └ Ordinance               Passed by a local council (조례)
     └ Local Rule           Issued by a local government head (규칙)
```

klaw encodes this in `lean/KLawC/Core/Level.lean` as an enumeration `Level`, assigning each tier a `rank` (smaller = higher):

| `Level` | Korean Term | `rank` |
|---|---|---|
| `constitution` | 헌법 (Constitution) | 0 |
| `statute` | 법률 (Act / Statute) | 1 |
| `presDecree` | 대통령령 (Presidential Decree) | 2 |
| `ministerial` | 총리령·부령 (Prime Ministerial / Ministerial Rule) | 3 |
| `admRule` | 행정규칙 (Administrative Rule) | 4 |
| `ordinance` | 조례 (Local Ordinance) | 5 |
| `localRule` | 지방자치단체의 규칙 (Local Rule) | 6 |

Items with the same rank (such as Prime Ministerial and Ministerial Rules) have no ordering between them. `Level.above` is proved irreflexive and transitive.

Constitutional-organ rules (Supreme Court, National Assembly, Constitutional Court, National Election Commission, and Board of Audit and Inspection rules) are mapped to `rank` 3, the same as Ministerial Rules. There is a single `LEVEL` table, in the hub driver's `crates/klaw-build/src/slice.rs`; implementations no longer keep differing tables.

When kind names contain one another, `level_of` (same file) first checks an exact kind and then tries partial matches from longest to shortest. This prevents `Constitutional Court Rule` (`헌법재판소규칙`) from being classified as `Constitution` (`헌법`).

### Law Families

klaw groups an Act together with its Presidential Decree and Ministerial Rules into one **law family** (family grouping is done by `klaw-norm` in `klaw-verify`). A local ordinance and its implementing local rule likewise form one family. Most semantic conflict and numeric checks compare norms **within the same family**, so unrelated statutes that happen to use the same noun are not compared blindly.

## 2. Anatomy of an Article: *Jo*, *Hang*, *Ho*, *Mok*

Korean statutes are divided into **articles** (*jo*, 조), which nest into **paragraphs** (*hang*, 항), **subparagraphs** (*ho*, 호), and **items** (*mok*, 목):

```text
제5조(결격사유) ① 다음 각 호의 어느 하나에 해당하는 사람은 약사가 될 수 없다.   ← Article 5, Para (1)
   1. 정신질환자. 다만, …                                                   ← Subpara 1 (main + proviso)
   2. 피성년후견인                                                          ← Subpara 2
      가. …                                                                ← Item 가 (ga)
② 제1항에도 불구하고 …                                                     ← Para (2)
```

| Unit | Korean Notation | Example |
|---|---|---|
| Article (*jo*) | 제N조, branch 제N조의M | Art. 21-2 (`제21조의2`) |
| Paragraph (*hang*) | ①, ②, ③ … | Para (2) (`제2항`) |
| Subparagraph (*ho*) | 1., 2., 3. …, branch 1의2. | Subpara 3 (`제3호`) |
| Item (*mok*) | 가., 나., 다. … | Item 나 (`나목`) |

Four quirks of Korean statutes shape klaw's design:

- **Branch numbers (*gaji-beonho*)**: When a new article is inserted between Art. 3 and Art. 4, it is numbered Art. 3-2 (`제3조의2`). klaw encodes article numbers as `number × 1000 + branch` (so Art. 3-2 becomes `3002`), preserving total order and allowing ranges like "Articles 3 through 5" to expand properly.
- **Paragraph-less articles**: Some articles attach subparagraphs (`1., 2.`) directly to the article without any paragraph (`①`). In Lean, klaw uses `0` in the paragraph slot.
- **Deleted articles/paragraphs**: When an amendment deletes an article, its number often remains as a placeholder marked `삭제` (deleted). Citing a deleted unit is a structural fault.
- **Multiple copies**: When overlapping amendments have different effective dates, the same article number can appear more than once in an XML file. The Lean kernel stores extra copies in `dups` and checks whether at least one copy satisfies a citation.

### Main Text, Proviso (*Danseo*), First/Second Sentence

- **Proviso (*danseo*, 단서)**: A sentence beginning with "다만, …" ("Provided, That …") following the main sentence. It usually states an exception ("…은 그러하지 아니하다", "this shall not apply where …").
- **First / second sentence (*jeondan* / *hudan*)**: When a paragraph has two sentences, the first is *jeondan* and the second is *hudan* (often starting with "이 경우", "In such cases").

### Annexes, Forms, and Addenda

- **Annexes (*byeolpyo*, 별표)**: Tables attached at the end of a statute (such as fine schedules or fee tables), cited as "Annex 1" (`별표 1`).
- **Forms (*seosik*, 서식)**: Standard application forms.
- **Addenda (*buchik*, 부칙)**: Final provisions specifying effective dates and transitional measures.

## 3. How Statutes Point to One Another

- **Citations**: Cross-references take many forms—named statutes ("「민법」 제3조"), self-references ("이 법 제10조", "this Act"), nearest prior statute ("같은 법 제7조", "the same Act"), relative units ("제2항제3호"), aliases ("「X」(이하 '법'이라 한다)"), and ranges ("제1조부터 제3조까지"). Resolving these to `(statute, article, para, item, mok)` is the **linker's** job (Chapter 7).
An alias definition attached to the first citation ("「타법」(이하 '법'이라 한다) 제10조") makes that citation and a later "법 제12조" refer to the defined statute rather than the parent Act, and "동법 제10조" is also read as a citation to the parent Act. Words such as "같은 호칭", "같은 조항" and "같은 항목" are not read as relative same-item/article/paragraph references, and parallel citations such as "법 제5조 및 제6조" resolve to each cited article.
- **Mutatis mutandis (*junyong*, 준용)**: Applying another provision to a new situation with necessary modifications, often paired with substitutions ("in such cases, 'permit' shall be read as 'report'"). klaw models *junyong* as a **call graph**; a loop in this graph is a *junyong* cycle (Grade M).
- **Delegation (위임)**: "prescribed by Presidential Decree" (`대통령령으로 정한다`). klaw models this as an **external declaration**; if the Presidential Decree never cites "Act Art. N", that is an unreceived delegation candidate (Grade M). When a statute delegates within a numeric cap ("a ratio prescribed by Presidential Decree within 30/100"), `klaw-num` (in `klaw-verify`, Chapter 6's `tables` stage) pairs and checks the cap (Chapter 10).
- **Definitions**: "In this Act, 'X' means Y." Definitions carry a scope ("in this Act", "in this Article"). Two differing definitions reaching the same term are flagged as a definition conflict candidate (Grade M).

## 4. Four Norm Modalities

klaw classifies normative sentence endings into four core modalities:

| Modality | Korean Ending | Meaning | klaw Tag |
|---|---|---|---|
| Obligation | "…하여야 한다" | Must do | `OBL` / `obl` |
| Prohibition | "…하여서는 아니 된다", "…하지 못한다" | Must not do | `PROH` / `proh` |
| Permission | "…할 수 있다" | May do | `PERM` / `perm` |
| No power | "…할 수 없다" | Has no power / cannot | `NOPOWER` / `nopower` |

Two norms targeting the **same act** are **opposed** when their modalities form one of four pairs: obligation vs. prohibition, permission vs. prohibition, obligation vs. no power, or permission vs. no power.

## 5. Administrative Fines and Statutory Reservation

- **Administrative fines (*gwataeryo*, 과태료)** are non-criminal monetary penalties. Local ordinances may set fines up to a statutory ceiling; `klaw-num` (in `klaw-verify`, Chapter 6's `norm_checks` stage) checks ceilings in priority order: (1) an explicitly cited Act article, (2) Local Autonomy Act Art. 156(2) (500,000 KRW for improper public-facility use, or 5× evaded fees), and (3) Local Autonomy Act Art. 34(1) (10 million KRW).
- **Statutory reservation (*beomnyul-yubo*, 법률유보)**: Restricting rights or imposing duties requires a statute or statutory delegation (Constitution Arts. 75, 95; Local Autonomy Act Art. 28 proviso). klaw models this as **type checking** (`wellTyped` in `Core/Arith.lean`): a lower-tier norm imposing an obligation/prohibition/no-power without citing a higher-tier delegation is flagged as a Grade M candidate.

## 6. Amendments, Effective Dates, and Constitutional Court Decisions

- **Amendments**: Statutes change via amendment instructions ("In Art. 10, 'permit' is replaced with 'report'"). Amendment-related analysis runs in Chapter 6's `tables` stage (`klaw-tables` in `klaw-verify`).
- **Effective dates**: Individual articles can have different effective dates (`--date`).
- **Constitutional Court decisions**: When `--detc` provides Constitutional Court XMLs, the `check` stage (`klaw-check` in `klaw-verify`) checks whether provisions ruled unconstitutional or nonconforming still appear in the current text and whether legislative-improvement deadlines have passed. The 2026-12-09 snapshot table in `README.md` counts 38,760 Constitutional Court decisions.

## 7. Official Sources Only

klaw relies strictly on official source texts: statutory texts (`law.go.kr` XML for statutes, administrative rules, and ordinances), court precedents (collection complete; served from the store as `kind=prec` and in the portal's precedent-review screen, checked 2026-12-19 — see the portal for current counts), Constitutional Court decisions, official statutory interpretations, and the other non-statute document types among the 90 kinds a full build handles (Chapter 6). Academic theories and papers are excluded.
