---
id: sentence-layer
order: 8
lang: en
title: How Sentences Are Read
summary: How ksem/ksem.py, _ksem_fast.c, and knp.py turn Korean statutory sentences into Norm IR—via cleaning, lexing, predicate rules, word-lattice tagging, Earley+SPPF parsing, S-attributed evaluation, noun-phrase CYK, anaphora, and formalization failures.
updated: 2026-12-18
basis_commit: c7389bf8dd31
sources:
  - rust/ksem-front/src/lib.rs
  - rust/ksem-earley/src/lib.rs
  - rust/klaw-knp/src/lib.rs
  - rust/ksem-front/src/knorm.rs
  - rust/ksem-front/norm_rules.json
  - rust/klaw-tools/src/propose_norm_rules.rs
  - rust/klaw-norm/src/main.rs
  - rust/klaw-rec/src/lib.rs
  - rust/klaw-xml/src/lib.rs
  - tests/sentences.txt
keywords:
  - sentence layer
  - lexer
  - predicate rules
  - Earley
  - SPPF
  - readings
  - formalization failure
  - noun phrase
---

# How Sentences Are Read

To check normative conflicts or numeric caps, klaw must read sentence structure. `ksem/ksem.py` and `ksem/knp.py` do this deterministically with zero runtime LLMs, and count every unparsed sentence as a **formalization failure**.

## 1. Preprocessing (`clean`, `split`, `lex_refs`)

1. **`clean`**: strips article titles, paragraph/subparagraph numbers, editorial tags (`<개정 …>`, `[본조신설 …]`), HTML tags, and turns formula images into `[수식]`.
2. **`split`**: splits sentences, marks provisos (`다만,`), and splits conjunctive endings (`하며`, `하고`, `하되`) into clauses normalized to sentence-final form.
3. **`lex_refs`**: replaces citations with tokens `⟦R1⟧`, `⟦R2⟧`, … via longest-match regex rules (`lexer_overlaps` checks for overlaps), and extracts aliases `(이하 "X"이라 한다)`, parenthetical exclusions (`paren_excl`), and inclusions (`paren_incl`).

## 2. Predicate Table (`PRED_RULES`) and Word Lattice (`tags`)

Sentence endings determine the norm modality via a finite regex table `PRED_RULES`: `OBL` ("하여야 한다"), `PROH` ("하여서는 아니 된다", "하지 못한다"), `PERM` ("할 수 있다"), `NOPOWER` ("할 수 없다"), `DEF` ("이란 …을 말한다"), `DELEG` ("대통령령으로 정한다"), `EXEMPT` ("그러하지 아니하다"), `APPLY` ("준용한다"), `SANCTION`, `PENALTY`, `DECL`, etc.

If the words right before the predicate are a noun plus "또는" (or) or "및" (and), that noun joins the predicate: in "허가를 취소 또는 정지할 수 있다" the predicate is `취소 또는 정지` and the object is `허가`. The clause is not split in two, because "must revoke or suspend" does not require both.

Remaining words are tagged by Korean particle suffixes (`TOP` 은·는, `NOM` 이·가, `OBJ` 을·를, `DAT` 에·에게, `INS` 으로·로, `GEN` 의, `CONDW` 경우·때, `CONDV`, `EXCW`, `CONVW`, `ADNW`, `ADVW`, `DET`, `CONJW`). Because particles like `이` or `과` can be ambiguous, each word receives a **set of candidate tags**—a **word lattice**.

### Rule table for sentences that failed to parse

`ksem/norm_rules.json` is a data table used only when a sentence the grammar could not read is tried **a second time** (`ksem/knorm.py`, #273). Sentences that already parse never reach it, so their IR does not change.

| Field | What it does | Example |
|---|---|---|
| `rules` | Fixes spacing, periods, and quotation marks only. A rule that changes any letter cannot enter the table | `신고하여야한다` → `신고하여야 한다` |
| `nouns` | Words that may also be read as nouns. The original tags stay, and every resulting reading is kept | "주식의 **분할** 또는 병합" |

A sentence read this way records the rules it used in `norm`, and each rule records its source sentence in `src`.

Spacing rules for `…외에` apply to every tail form (particles such as `는`·`도`·`만`·`까지`·`라도`·`조차` after `외에`·`이외에`, as well as adnominal `외의`·`이외의`) of each stem in the table; `외에` after a stem that is not in the table is left alone. Rules with an empty `find`, with `find` equal to `to`, or with leading/trailing whitespace, and nouns containing whitespace or commas, are dropped at load time.

`klaw-tools propose-norm-rules` collects candidates (`propose`) and filters them (`gate`). `propose` derives candidates from the word frequencies of sentences that already parse; the LLM options (`--model`, `--jobs`, …) are rejected rather than ignored. A person's candidates go through the same gate with `--proposals`. The gate records accepted/rejected, the reason and the gain in `verdict.jsonl`, and `--accept` appends the accepted candidates to `ksem/norm_rules.json`. The build reads only the accepted table.

For spacing rules, code (`knorm.basis`) determines which article the rule follows and stores it in `basis`. A rule with no matching article, or one that contradicts an article, is rejected. The sources are the [Hangeul orthography](https://korean.go.kr/kornorms/regltn/regltnView.do?regltn_code=0001) (a Ministry of Culture notice, published by the National Institute of Korean Language) and the Ministry of Government Legislation's [drafting standard for statutes](https://opinion.lawmaking.go.kr/lmKnlg/abRprStd).

| Basis | Corrected | Rejected |
|---|---|---|
| Orthography art. 41 (particles) | `사업자 는` → `사업자는` | |
| Art. 42 (bound nouns) | `할수 있다` → `할 수 있다` | `검토한바`, `되는지`, `법률대로`: the same form may be an ending or a particle |
| Art. 45 (connectives) | `법인또는` → `법인 또는` | `소유자등`: the attached '등' may belong to a defined abbreviation |
| Art. 47 (auxiliary verbs) | `신고하여야한다` → `신고하여야 한다` | `해지하면` → `해지 하면`: this would change the predicate |
| Drafting standard | `기간내에` → `기간 내에`, `아니된다` → `아니 된다` | `국내에`, `시행전후`, `개인전을` |
| Art. 2 (words) | `발간요령` → `발간 요령`, `허가하 여` → `허가하여` | `경정청구하여야` → `경정 청구하여야` |

## 3. CFG, Earley, SPPF, and S-Attributed Evaluation

- **`GRAMMAR`**: a context-free grammar checked on every `check.sh` run by `analysis.grammar_lint` (zero unproductive, unreachable, or undefined symbols).
- **Earley + SPPF**: parses the word lattice without discarding ambiguity, storing all parse trees compactly in a binarized Shared Packed Parse Forest (SPPF). No semantic actions run during parsing.
- **S-attributed evaluation (`evaluate`)**: every grammar rule has a synthesized attribute function (`sem`). Bottom-up evaluation computes a set of IRs per node, keeping up to **`K = 12`** minimum-cost entries. Parses with equal minimum cost and **distinct IRs** are kept as separate **readings**; if distinct readings exceed `K`, `readings_truncated` is recorded.
- **C acceleration**: `ksem/_ksem_fast.c` accelerates Earley/SPPF/evaluation, tested for equivalence against pure Python by `tests/test_perf_equiv.py`, with automatic pure-Python fallback.

## 4. Formalization Failures and Measurements

Every unit either becomes IR or is logged in `coverage.json` with a reason: `unknownPredicate`, `tooLong` (> 60 words), `grammar`, `itemGrammar`, or `semantics`.

Quality is measured—not assumed—via:

- `coverage.json` (98.4% on 4,506 statutes; 96.63% on the 29,512-statute corpus)
- `ksem/granularity.py` (slot capture rates: subject 80.9%, act 92.5%, object 68.2%, condition 98.8% on 304,251 norms in 4,506 statutes)
- `ksem/fidelity.py` (surface match of modality, negation, subject, numbers)
- `ksem/roundtrip.py` (IR → canonical sentence → re-parse yields matching IR; 82.9% reported in issue #62)

## 5. Noun-Phrase Layer (`knp.py`) and Cross-Sentence Passes

- **`ksem/knp.py`**: re-parses subject/object noun phrases using fixed **Kiwi 0.25.1** morphemes and a CYK noun-phrase grammar, preserving scope ambiguities ("A and B's representative") as readings. Parsed 86.3% of subjects and 83.5% of objects (95.8% head agreement across readings).
- **Anaphora (`resolve_anaphora`)**: resolves "in such cases" (`이 경우`) and "such term" (`그 임기`) within the same article/paragraph only; leaves unresolved cases untouched.
- **Item folding (`fold_items`)**: expands "any of the following subparagraphs" into per-subparagraph norms (up to `MAX_FOLD`).
- ***Junyong* substitution (`propagate_junyong`)**: copies norms from a referenced article to the caller site with `"A" → "B"` substitutions, one hop deep, skipping cycles.
- **Definition flow (`def_flow`)**: tracks definition scopes ("in this Act/Article"), reaching definitions, `use_before_definition`, `unused_definitions`, and union-find equivalence for subparagraph-referenced terms.
