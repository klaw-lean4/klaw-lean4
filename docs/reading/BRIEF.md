# Brief for readers (klaw-lean4)

Project: a deterministic compiler that reads Korean statutes (law.go.kr XML: 법률, 시행령, 시행규칙, 행정규칙, 조례) and emits Lean 4 so that the Lean kernel checks structural facts and proves contradictions between norms. There is no LLM at runtime.

Pipeline:
1. XML ingest into a 조/항/호/목 tree.
2. Lexer: regex citation tokens ("「민법」 제3조제1항", "같은 법", "이 영", lists like "제1조부터 제3조까지 및").
3. Name resolution / linker: scopes are 법령 > 약칭 "(이하 '법')" > 조 > 항.
4. Sentence parser: lattice word tagger + CFG + Earley + binarized SPPF; equal-cost distinct parses are kept as "readings" (ambiguity is preserved, never resolved). Unparsed sentences become "형식화 실패" (no guessing).
5. Semantics: set-valued synthesized attributes (S-attributed SDD) give the norm IR {level, subject, modality OBL/PERM/PROH/NOPOWER, act, condition atoms, exception atoms, refs, reading}.
6. Checks:
   - dangling/deleted references;
   - 준용 (cross-application) cycles: a call graph;
   - 위임 (delegation) unfulfilled;
   - definition conflicts (same term defined twice: reaching definitions);
   - numeric caps (과태료 ≤ statutory cap);
   - deontic conflicts with default-logic exceptions (단서/불구하고, lex specialis/superior/posterior);
   - level typing (a lower norm imposing duties needs a delegation edge).
7. Lean backend: norms are data (`Norm`), `clash a b v : Bool`, witnesses via `decide +kernel`, general theorems (e.g. `fit_resolves`), interval types for numbers.
