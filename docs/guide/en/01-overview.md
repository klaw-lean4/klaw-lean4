---
id: overview
order: 1
lang: en
title: klaw at a Glance
summary: What klaw does, why it was built, and a clear line between what it claims and what it does not claim.
updated: 2026-12-10
basis_commit: 0e101e7f697b
sources:
  - README.md
  - docs/ROADMAP.md
  - lean/KLawC/Examples/Yaksa.lean
keywords:
  - overview
  - goals
  - deterministic compiler
  - verification results
---

# klaw at a Glance

## In One Sentence

klaw is **a tool that mechanically reads Korean statutory texts without human judgment, detects formally verifiable inconsistencies within and across statutes, and re-verifies those findings using the Lean 4 proof checker**.

## Why Build This?

South Korea's legal system spans thousands of Acts (법률), plus Presidential Decrees (시행령), Ministerial Rules (시행규칙), Administrative Rules (행정규칙), and local ordinances and rules (조례·규칙). The integrated corpus handled by this project alone covers **29,512** statutes and administrative rules, plus **17,242** local ordinances in a first batch (2026-12-09 snapshot).

These texts constantly point to one another:

- **Citations**: "pursuant to Article 3 of the Civil Act …"
- **Mutatis mutandis application** (*junyong*, 준용): "Articles 10 through 15 apply mutatis mutandis"
- **Delegation** (위임): "prescribed by Presidential Decree"
- **Definitions** (정의): "In this Act, 'business operator' means …"

When a statute is amended, article numbers shift or articles are deleted. If another statute still points to the old number, a **dangling citation** remains. Inside a single regulation, the same term can be defined two different ways. One clause can command an action while another forbids it. A human can check these one by one, but cannot exhaustively audit tens of thousands of documents.

klaw approaches this like a **compiler**. Just as a programming-language compiler reads source code to flag calls to undefined functions or type mismatches, klaw reads statutes to flag missing citations, incompatible numeric ranges, or duties imposed without delegation.

## The Shortest Example

Article 21-2(2) of the Pharmaceutical Affairs Act (「약사법」 제21조의2 제2항) has two sentences (formalized in `lean/KLawC/Examples/Yaksa.lean`):

> Where the Mayor/Do Governor/head of Si/Gun/Gu receives a report under paragraph (1), he or she shall examine its contents and, if it conforms to this Act, accept the report. In such cases, the Mayor/Do Governor/head of Si/Gun/Gu shall not accept the report if the transferee is neither a pharmacist nor an oriental pharmacist, or falls under any subparagraph of Article 5.

The first sentence imposes an **obligation** to accept the report; the second imposes a **prohibition** against accepting it. Because both target the same act with opposing modalities, klaw's pipeline flags the pair as a **conflict candidate**.

A human reader immediately notices the condition "if it conforms to this Act" in the first sentence. If the transferee is not a pharmacist, the report cannot conform to the Act, so both rules cannot apply at once. klaw does not rely on human intuition here; it proves two facts in Lean:

1. If we treat "conforms to this Act" as an independent proposition unrelated to the prohibition, there genuinely **exists** a situation where the two norms clash (`witness_R1`, `witness_R2`). The candidate is not a bug in the math.
2. Once we add the constraint that "conforms to this Act" is incompatible with the Act's prohibition conditions, there is **no conflict in any situation across all readings** produced by the grammar (`no_conflict_all_readings`).

The second proof does not enumerate situations one by one; it applies a general theorem (`fit_resolves_all`) proved once and for all.

## End-to-End Picture

```text
 law.go.kr Raw XML
        │
        ▼
 ┌───────────────────┐  Parse into Article/Paragraph/Subparagraph/Item tree
 │ 1. Parse          │  + roundtrip check against raw body text
 └───────────────────┘
        │
        ▼
 ┌───────────────────┐  Resolve "Civil Act Art. 3", "the same Act", "this Decree"
 │ 2. Resolve (Link) │  into absolute addresses
 └───────────────────┘
        │
        ├──────────────► 3. Structural Checks: dangling refs, junyong cycles,
        │                   unreceived delegations, Constitutional Court cross-check
        ▼
 ┌───────────────────┐  Lex citations & predicates, tag lattice, Earley + SPPF
 │ 4. Sentence Layer │  keeping all equal-cost parses as readings
 └───────────────────┘
        │
        ▼
 ┌───────────────────┐  { who, under what conditions, what act, mod }
 │ 5. Norm IR        │
 └───────────────────┘
        │
        ▼
 6. Semantic Checks: norm conflicts, numeric intervals, fine ceilings,
    Farkas deadline certificates, definition conflicts, delegation typing
        │
        ▼
 7. Emit Lean 4 ──► Lean kernel re-checks every theorem + #audit_axioms
```

Chapter 6 walks through each of these steps in detail.

## Five Core Principles

| Principle | Meaning | Why |
|---|---|---|
| **Deterministic, zero runtime LLM** | Same input always gives the same output. No LLM ever runs during verification | Results must be reproducible and auditable. LLMs vary across runs and cannot justify their claims formally |
| **Reject, do not guess** | Unparsed sentences are counted as "formalization failures", never patched by guesswork | Proving things over guessed translations is meaningless; failures are data |
| **Preserve ambiguity** | All grammatical parses are kept as readings; theorems quantify "for all readings" or "for some reading" | Choosing the "intended" reading belongs to courts and interpreters, not the tool |
| **Lean kernel checks proofs** | Contradiction and consistency claims are Lean theorems; Python outputs without proofs are candidates only | A bug in Python cannot silently turn a false claim into a proved fact |
| **Value-neutral facts** | Only statements like "the cited article does not exist" or "in situation W, two norms oppose" | Judgments like "unfair", "loophole", or "legislative intent" are out of scope |

## Snapshot Results (2026-12-09)

| Corpus | Size | Key Metrics |
|---|---|---|
| Integrated statutes & admin rules | 29,512 docs | Text roundtrip 99.997%, valid citations 97.65% (1,094,334 / 1,120,712), sentence/item IR 96.63%, 345,878 Lean declarations audited, zero `sorry` / `native_decide` |
| Statutes et al. | 5,637 docs | Skeleton 99.86%, citation resolution 97.9%, sentence IR 98.4%. 435 conflict candidates (147 article pairs) narrowed to 27 (15 pairs, all Grade C) after act-restrictor comparison |
| Local ordinances (batch 1) | 17,242 docs | Sentence IR 96.95%. 2 cross-tier definition differences verified against source text |
| Constitution & National Assembly pilot | Quorum rules | 5 historical impeachment votes used as unit tests |

One crucial caveat: "0 Grade B (unconditional) contradictions" does **not** mean Korean law has no contradictions. As `docs/RIGOR.md` §12 explains, much of that result reflects coarse granularity—many pairs cannot yet be matched and judged precisely. Chapter 15 explains this openly.

## What klaw Claims vs. Does Not Claim

| What klaw claims | What klaw does NOT claim |
|---|---|
| Every emitted Lean theorem passed the Lean kernel | That the theorem statement faithfully reflects the Korean statute (humans review this) |
| The cited article is absent from the XML corpus | That the legislature made a mistake |
| In situation W, two norms give opposing modalities | That the law is unjust or must be amended |
| How many sentences failed to parse | That unparsed sentences are free of issues |
| No conflict across all grammar readings | That a court will interpret the text that way |

## Next

If you are new to Korean statutory structure, go to [Chapter 2: Statutory Basics](02-law-basics.md). If logic and Lean terms are unfamiliar, start with [Chapter 3: Logic and Math Basics](03-logic-basics.md).
