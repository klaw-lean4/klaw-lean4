> 역사 기록 — 현행 절차 아님

# Brief for readers (klaw-lean4)

The project is a deterministic compiler. It reads Korean statutes (law.go.kr XML: 법률, 시행령, 시행규칙, 행정규칙, 조례) and emits Lean 4, so the Lean kernel can check structural facts and prove contradictions between norms. No LLM runs at runtime.

Pipeline:
1. XML ingest into a 조/항/호/목 tree.
2. Lexer: regex citation tokens ("「민법」 제3조제1항", "같은 법", "이 영", lists like "제1조부터 제3조까지 및").
3. Name resolution (linker): scopes nest as 법령 > 약칭 "(이하 '법')" > 조 > 항.
4. Sentence parser: lattice word tagger, CFG, Earley, binarized SPPF. Distinct parses of equal cost are kept as "readings"; ambiguity is preserved, never resolved. Sentences the grammar cannot parse are counted as "형식화 실패" instead of guessed.
5. Semantics: set-valued synthesized attributes (an S-attributed SDD) produce the norm IR {level, subject, modality OBL/PERM/PROH/NOPOWER, act, condition atoms, exception atoms, refs, reading}.
6. Checks:
   - dangling or deleted references;
   - 준용 (cross-application) cycles, as a call graph;
   - unfulfilled 위임 (delegation);
   - definition conflicts (one term defined twice), via reaching definitions;
   - numeric caps (과태료 ≤ statutory cap);
   - deontic conflicts with default-logic exceptions (단서/불구하고, lex specialis/superior/posterior);
   - level typing (a lower norm that imposes duties needs a delegation edge).
7. Lean backend: norms are data (`Norm`), `clash a b v : Bool`, witnesses via `decide +kernel`, general theorems such as `fit_resolves`, and interval types for numbers.
