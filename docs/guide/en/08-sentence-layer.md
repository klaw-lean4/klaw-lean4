---
id: sentence-layer
order: 8
lang: en
title: How Sentences Are Read
summary: How the Rust sentence layer (ksem-front and ksem-earley in klaw-parser, klaw-knp with libkiwi 0.25.0, KB second retry, GPU worker) turns Korean statutory sentences into Norm IR—via cleaning, lexing, predicate rules, word-lattice tagging, Earley+SPPF parsing, S-attributed evaluation, noun-phrase CYK, anaphora, and formalization failures.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - crates/klaw-build/src/main.rs
  - crates/klaw-tools/src/propose_norm_rules.rs
  - repos.lock.json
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

To check normative conflicts or numeric caps, klaw must read sentence structure. This layer is Rust: the front end (cleaning, splitting, lexing, tagging, grammar, IR) is `ksem-front` in the `klaw-parser` repository, the Earley/SPPF parser is `ksem-earley` in the same repository, the noun-phrase layer is `klaw-knp`, and knowledge-base term rules are `klaw-kb`. The stages that run the sentence layer and feed norm checks (`klaw-sem`, `klaw-rec`, `klaw-norm`) live in `klaw-verify`. The hub's `klaw-build` invokes these executables and does not run Python. Everything is deterministic with zero runtime LLMs, and every unparsed sentence counts as a **formalization failure**.

## 1. Preprocessing (`clean`, `split`, `lex_refs`)

1. **`clean`**: strips article titles, paragraph/subparagraph numbers, editorial tags (`<개정 …>`, `[본조신설 …]`), HTML tags, and turns formula images into `[수식]`.
2. **`split`**: splits sentences, marks provisos (`다만,`), and splits conjunctive endings (`하며`, `하고`, `하되`) into clauses normalized to sentence-final form.
3. **`lex_refs`**: replaces citations with tokens `⟦R1⟧`, `⟦R2⟧`, … via longest-match regex rules (`lexer_overlaps` checks for overlaps), and extracts aliases `(이하 "X"이라 한다)`, parenthetical exclusions (`paren_excl`), and inclusions (`paren_incl`).

## 2. Predicate Table (`PRED_RULES`) and Word Lattice (`tags`)

Sentence endings determine the norm modality via a finite regex table `PRED_RULES`: `OBL` ("하여야 한다"), `PROH` ("하여서는 아니 된다", "하지 못한다"), `PERM` ("할 수 있다"), `NOPOWER` ("할 수 없다"), `DEF` ("이란 …을 말한다"), `DELEG` ("대통령령으로 정한다"), `EXEMPT` ("그러하지 아니하다"), `APPLY` ("준용한다"), `SANCTION`, `PENALTY`, `DECL`, etc.

If the words right before the predicate are a noun plus "또는" (or) or "및" (and), that noun joins the predicate: in "허가를 취소 또는 정지할 수 있다" the predicate is `취소 또는 정지` and the object is `허가`. The clause is not split in two, because "must revoke or suspend" does not require both.

Remaining words are tagged by Korean particle suffixes (`TOP` 은·는, `NOM` 이·가, `OBJ` 을·를, `DAT` 에·에게, `INS` 으로·로, `GEN` 의, `CONDW` 경우·때, `CONDV`, `EXCW`, `CONVW`, `ADNW`, `ADVW`, `DET`, `CONJW`). Because particles like `이` or `과` can be ambiguous, each word receives a **set of candidate tags**—a **word lattice**.

### Rule table for sentences that failed to parse

`norm_rules.json` is a data table used only when a sentence the grammar could not read is tried **a second time** (`ksem-front`'s `knorm`, #273). Sentences that already parse never reach it, so their IR does not change.

| Field | What it does | Example |
|---|---|---|
| `rules` | Fixes spacing, periods, and quotation marks only. A rule that changes any letter cannot enter the table | `신고하여야한다` → `신고하여야 한다` |
| `nouns` | Words that may also be read as nouns. The original tags stay, and every resulting reading is kept | "주식의 **분할** 또는 병합" |

A sentence read this way records the rules it used in `norm`, and each rule records its source sentence in `src`.

Spacing rules for `…외에` apply to every tail form (particles such as `는`·`도`·`만`·`까지`·`라도`·`조차` after `외에`·`이외에`, as well as adnominal `외의`·`이외의`) of each stem in the table; `외에` after a stem that is not in the table is left alone. Rules with an empty `find`, with `find` equal to `to`, or with leading/trailing whitespace, and nouns containing whitespace or commas, are dropped at load time.

`klaw-tools propose-norm-rules` collects candidates (`propose`) and filters them (`gate`). `propose` derives candidates from the word frequencies of sentences that already parse; the LLM options (`--model`, `--jobs`, …) are rejected rather than ignored. A person's candidates go through the same gate with `--proposals`. The gate records accepted/rejected, the reason and the gain in `verdict.jsonl`, and `--accept` appends the accepted candidates to `norm_rules.json`. The build reads only the accepted table.

For spacing rules, code (`knorm.basis`) determines which article the rule follows and stores it in `basis`. A rule with no matching article, or one that contradicts an article, is rejected. The sources are the [Hangeul orthography](https://korean.go.kr/kornorms/regltn/regltnView.do?regltn_code=0001) (a Ministry of Culture notice, published by the National Institute of Korean Language) and the Ministry of Government Legislation's [drafting standard for statutes](https://opinion.lawmaking.go.kr/lmKnlg/abRprStd).

| Basis | Corrected | Rejected |
|---|---|---|
| Orthography art. 41 (particles) | `사업자 는` → `사업자는` | |
| Art. 42 (bound nouns) | `할수 있다` → `할 수 있다` | `검토한바`, `되는지`, `법률대로`: the same form may be an ending or a particle |
| Art. 45 (connectives) | `법인또는` → `법인 또는` | `소유자등`: the attached '등' may belong to a defined abbreviation |
| Art. 47 (auxiliary verbs) | `신고하여야한다` → `신고하여야 한다` | `해지하면` → `해지 하면`: this would change the predicate |
| Drafting standard | `기간내에` → `기간 내에`, `아니된다` → `아니 된다` | `국내에`, `시행전후`, `개인전을` |
| Art. 2 (words) | `발간요령` → `발간 요령`, `허가하 여` → `허가하여` | `경정청구하여야` → `경정 청구하여야` |

Knowledge-base (KB) term rules follow the same principle. `klaw-kb` in `klaw-parser` turns collected terms into a static rule table applied only on the **second retry** of a sentence that failed the first pass. Only synonyms are substituted automatically, and the IR of a sentence that already parses does not change.

## 3. CFG, Earley, SPPF, and S-Attributed Evaluation

- **`GRAMMAR`**: a context-free grammar checked on every `check.sh` run by `grammar_lint` (zero unproductive, unreachable, or undefined symbols).
- **Earley + SPPF**: parses the word lattice without discarding ambiguity, storing all parse trees compactly in a binarized Shared Packed Parse Forest (SPPF). No semantic actions run during parsing.
- **S-attributed evaluation (`evaluate`)**: every grammar rule has a synthesized attribute function (`sem`). Bottom-up evaluation computes a set of IRs per node, keeping up to **`K = 12`** minimum-cost entries. Parses with equal minimum cost and **distinct IRs** are kept as separate **readings**; if distinct readings exceed `K`, `readings_truncated` is recorded.
- **Rust parser and GPU worker**: the parser itself is Rust `ksem-earley` in `klaw-parser`; no Python path is assumed. Heavy sentence-layer and norm-check stages can be handed to a GPU worker: `klaw-build` passes the `--gpu` mode (`off`, `local`, `cuda`, `rocm`, `wgpu`, `remote`, `auto`) to the substages and surfaces it when the GPU is off or the worker is unavailable. GPU and non-GPU runs must agree under parity checks; an environment without a GPU is not counted as a silent pass.

## 4. Formalization Failures and Measurements

Every unit either becomes IR or is logged in `coverage.json` with a reason: `unknownPredicate`, `tooLong` (> 60 words), `grammar`, `itemGrammar`, or `semantics`.

Quality is measured—not assumed—via:

- `coverage.json` (IR rates and failure reasons for that run)
- granularity measurement (whether subject, act, object, condition, period, and amount slots are captured structurally)
- fidelity measurement (surface match of modality, negation, subject, numbers)
- IR round-trip measurement (IR → canonical sentence → re-parse yields matching IR)

These rates move with the corpus and the rule tables, so they are not fixed in this chapter. Read current values from that run's `coverage.json` and measurement output; when citing a past figure, give its measurement date and corpus.

## 5. Noun-Phrase Layer (`klaw-knp`) and Cross-Sentence Passes

- **`klaw-knp`**: re-parses subject/object noun phrases using morphemes from dynamically loaded **libkiwi 0.25.0** and a CYK noun-phrase grammar, preserving scope ambiguities ("A and B's representative") as readings. The library and model are supplied by the environment; when they are absent, that fact is surfaced and the build runs without the noun-phrase layer. Parse and head-agreement rates are read from that run's `coverage.json`, not fixed here.
- **Anaphora (`resolve_anaphora`)**: resolves "in such cases" (`이 경우`) and "such term" (`그 임기`) within the same article/paragraph only; leaves unresolved cases untouched.
- **Item folding (`fold_items`)**: expands "any of the following subparagraphs" into per-subparagraph norms (up to `MAX_FOLD`).
- ***Junyong* substitution (`propagate_junyong`)**: copies norms from a referenced article to the caller site with `"A" → "B"` substitutions, one hop deep, skipping cycles.
- **Definition flow (`def_flow`)**: tracks definition scopes ("in this Act/Article"), reaching definitions, `use_before_definition`, `unused_definitions`, and union-find equivalence for subparagraph-referenced terms.
