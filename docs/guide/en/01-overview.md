---
id: overview
order: 1
lang: en
title: klaw at a Glance
summary: What klaw does, why it was built, and a clear line between what it claims and what it does not claim.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - README.md
  - docs/ROADMAP.md
  - lean/KLawC/Examples/Yaksa.lean
  - repos.lock.json
  - AGENTS.md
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

South Korea's legal system spans thousands of Acts (법률), plus Presidential Decrees (시행령), Ministerial Rules (시행규칙), Administrative Rules (행정규칙), and local ordinances and rules (조례·규칙). The integrated corpus handled by this project alone covers **29,512** statutes and administrative rules, plus **162,348** local ordinances (2026-12-09 input snapshot, re-analyzed 2026-12-12, `README.md`).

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

The picture above is the conceptual flow. A real run is the Rust driver `klaw-build`'s 12 stages (`prepare` through `state`), with `emit`, `tables`, and `sem` running in parallel when conditions allow. Chapter 6 walks through each stage.

## Five Core Principles

| Principle | Meaning | Why |
|---|---|---|
| **Deterministic, zero runtime LLM** | Same input always gives the same output. No LLM ever runs during verification | Results must be reproducible and auditable. LLMs vary across runs and cannot justify their claims formally |
| **Reject, do not guess** | Unparsed sentences are counted as "formalization failures", never patched by guesswork | Proving things over guessed translations is meaningless; failures are data |
| **Preserve ambiguity** | All grammatical parses are kept as readings; theorems quantify "for all readings" or "for some reading" | Choosing the "intended" reading belongs to courts and interpreters, not the tool |
| **Lean kernel checks proofs** | Contradiction and consistency claims are Lean theorems; Rust checker outputs without proofs are candidates only | A bug in the checker cannot silently turn a false claim into a proved fact |
| **Value-neutral facts** | Only statements like "the cited article does not exist" or "in situation W, two norms oppose" | Judgments like "unfair", "loophole", or "legislative intent" are out of scope |

## What It Finds

| Kind | Example | How it is checked |
|---|---|---|
| Dangling citation | A deleted Article 15 is still cited elsewhere | Lean kernel computes the article table (Grade A) |
| Normative conflict | Same subject/act, "shall" vs. "shall not" | Lean witness or universal theorem (Grades B/C) |
| Numeric contradiction | Term of office 2 years in the Act, 3 years in the Decree | Disjoint intervals proved in Lean |
| Abstained (judgment withheld) | A pair involving an unparsed sentence, so clash vs. no-clash cannot be decided | Counted as neither resolved nor conflict; recorded separately in `abstained.jsonl` |
| Precedent / decision cross-check | A provision held unconstitutional still in the current text; a precedent's holding summary vs. the cited statute's norms | Structural cross-check (A/M) or case-conditioned norm comparison (at most C) |

## Snapshot Results (2026-12-09 input snapshot, re-analyzed 2026-12-12)

These figures are copied from the auto-updated tables in `README.md`; current values live there and in each build's `summary.json` / `coverage.json`.

| Corpus | Size | Key Metrics |
|---|---|---|
| Integrated statutes & admin rules | 29,512 docs | Text roundtrip 206,511 / 206,511 (100.000%), valid citations 97.65% (1,094,422 / 1,120,717), sentence/item IR 96.78% (2,595,333 / 2,681,591), 350,952 Lean declarations audited, zero `sorry` / `native_decide` |
| Local ordinances (all) | 162,348 docs | Text roundtrip 2,467,327 / 2,467,327 (100.000%), valid citations 96.68% (1,621,916 / 1,677,620), sentence/item IR 97.03% (8,261,367 / 8,513,861), 1,346,799 Lean declarations audited |
| Constitution & National Assembly pilot | Quorum rules | 5 historical impeachment votes used as unit tests |

One crucial caveat: "0 Grade B (unconditional) contradictions" in that snapshot does **not** mean Korean law has no contradictions. As `docs/RIGOR.md` §12 explains, much of that result reflects coarse granularity—many pairs cannot yet be matched and judged precisely. Chapter 15 explains this openly.

## What klaw Claims vs. Does Not Claim

| What klaw claims | What klaw does NOT claim |
|---|---|
| Every emitted Lean theorem passed the Lean kernel | That the theorem statement faithfully reflects the Korean statute (humans review this) |
| The cited article is absent from the XML corpus | That the legislature made a mistake |
| In situation W, two norms give opposing modalities | That the law is unjust or must be amended |
| How many sentences failed to parse | That unparsed sentences are free of issues |
| No conflict across all grammar readings | That a court will interpret the text that way |

## Repository Map

klaw is split into nine repositories by function; this one is the hub.

```text
klaw-lean4/ (hub)
├── crates/klaw-build/   Rust pipeline driver (all / full / slice, 12-stage DAG)
├── crates/klaw-emit/    Lean code generation (structure, checks, shards)
├── crates/klaw-tools/   Reports, guide, and synchronization tools
├── lean/                Hand-written Lean kernel, general theorems, axiom audit
├── pilot/               Constitution & National Assembly quorum pilot
├── tests/               Regression tests and hand-written sample statutes
├── scripts/             Full check (check.sh), dependency installer (install-deps.sh)
├── repos.lock.json      Pinned tag/rev table for the functional binaries
└── docs/                Technical docs (RIGOR, ROADMAP, REVIEW) and this guide
```

| Repository | Role |
|---|---|
| `klaw-lean4` | Hub: Lean kernel, driver `klaw-build`, emitter `klaw-emit`, tools `klaw-tools` |
| `klaw-spec` | Immutable cross-repository spec (schemas, golden vectors, OpenAPI) and governance checker `klaw-gov` |
| `klaw-ingest` | Source collection and XML parsing (`klaw-fetch`, `klaw-xml`, `klaw-audit`, bill collection) |
| `klaw-parser` | Korean sentence parser (`ksem-front`, `klaw-knp`, `klaw-kb`) |
| `klaw-verify` | Citation linking and structural/norm/numeric checks (`klaw-resolve`, `klaw-check`, `klaw-sem`, `klaw-norm`, `klaw-num`, `klaw-tables`, …) |
| `klaw-store` | As-of statute store and query/serving API |
| `klaw-web` | Portal UI and public site |
| `klaw-infra` | Private operations/deployment infrastructure |
| `reports` | Daily report site |

The hub takes its functional binaries at the tag and rev pinned in `repos.lock.json` (release `v0.1.0` in the current lock). `scripts/install-deps.sh` fetches and builds each repository per the lock and fails on a rev mismatch. The old Python front-end (`ksem/`, `compiler/`) is not in the hub: the driver and every stage are Rust, and there is a single citation linker, `klaw-resolve`.

Statute source data is not in the repository; each user fetches it from the official Open API (`law.go.kr`). `tests/samples/` holds only hand-written sample statutes for tests.

Precedent collection is complete and precedents are served through the store and portal. As checked on 2026-12-19, 138,896 precedent metadata records were in the store as `kind=prec` with filtering, search, and detail views working in the portal's precedent-review screen, and 50,606 of 50,791 National Tax Service precedent bodies had been merged into the 2026-12-18 snapshot. These counts move as collection and ingestion proceed; check the portal and the store generation for current numbers.

## Next

If you are new to Korean statutory structure, go to [Chapter 2: Statutory Basics](02-law-basics.md). If logic and Lean terms are unfamiliar, start with [Chapter 3: Logic and Math Basics](03-logic-basics.md).
