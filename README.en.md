<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/banner-dark.svg" />
  <img src="assets/banner-light.svg" alt="klaw-lean4 — Korean Law Compiler &amp; Lean 4 Formal Verifier" width="100%" />
</picture>

# klaw-lean4

**Korean Law Compiler · Lean 4 Formal Verifier**

*Deterministic Compiler &amp; Lean 4 Formal Verifier for Korean Statutes, Regulations &amp; Ordinances — Zero LLM at Runtime*

[![CI](https://github.com/klaw-lean4/klaw-lean4/actions/workflows/ci.yml/badge.svg)](https://github.com/klaw-lean4/klaw-lean4/actions/workflows/ci.yml)
[![Lean 4](https://img.shields.io/badge/Lean_4-v4.35.0-blue.svg)](lean/lean-toolchain)
[![Python](https://img.shields.io/badge/Python-3.12+-3776AB.svg)](requirements.txt)
[![Proofs](https://img.shields.io/badge/sorry_%26_native__decide-0-brightgreen.svg)](scripts/check.sh)
[![Runtime LLM](https://img.shields.io/badge/Runtime_LLM-None_(Deterministic)-10B981.svg)](docs/RIGOR.md)
[![Axioms Audited](https://img.shields.io/badge/Axioms_Audited-345%2C878-blueviolet.svg)](lean/KLawC/Audit.lean)
[![License](https://img.shields.io/badge/License-Apache_2.0-orange.svg)](LICENSE)

[한국어](README.md) | **English**

[Verified Results](#-verified-results-at-a-glance-2026-12-09-snapshot) · [Real-World Findings](#-real-world-verified-findings) · [Design Principles](#-design-principles--grade-system) · [Architecture](#-architecture) · [Quick Start](#-quick-start) · [Contributing](#-documentation--limitations--contributing--acknowledgments)

</div>

---

`klaw-lean4` is a deterministic compiler and formal verifier for South Korean statutory law. It ingests raw XML from the Ministry of Government Legislation (`law.go.kr`), parses it into a structured article/clause/item tree, resolves cross-references, and emits **Lean 4 theorems** checked by the Lean kernel — verifying citation structure, normative conflicts, numerical contradictions, and delegation scope. **No LLM is used at runtime**: the same input always produces the exact same output.

> **TL;DR (한국어):** `klaw-lean4`는 대한민국 법령(`law.go.kr` XML → Earley+SPPF CFG → Norm IR → Lean 4 커널)을 대상으로 하는 결정적 컴파일러·형식 검증기입니다. 통합 29,512건에서 유효 인용 1,094,334건을 검증하고, 345,878개 Lean 4 선언을 `sorry`·`native_decide`·런타임 LLM 없이 감사했습니다. 한국어 전체 문서는 [README.md](README.md)를 참고하세요.

> [!NOTE]
> Raw statute XML is **not** included in this repository. Fetch it directly via the `law.go.kr` Open API (`tests/samples/` contains only hand-written fictitious XML for testing).

---

## 📊 Verified Results at a Glance (2026-12-09 Snapshot)

Before reading a single line of code, you can see what `klaw-lean4` has verified across South Korean legislation.

| Corpus | Scale | Key Metrics | Lean 4 Kernel Verification |
|---|---|---|---|
| **Integrated statutes &amp; administrative rules (`law` + `admrul`)**<br>*(cross-checked against 38,760 Constitutional Court decisions)* | **29,512** | Round-trip fidelity **99.997%** (`206,505 / 206,511`)<br>Valid cross-refs **97.65%** (`1,094,334 / 1,120,712`; `11,275` outside corpus)<br>Sentence/clause IR **96.63%** (`2,595,472 / 2,686,015`)<br>*(Acts 97.44% · Presidential Decrees 98.80% · Ministerial Orders 98.95% · Admin. Rules 95.35%)* | Statute errors **0** · Generated modules **311** (1 shard)<br>`lake build` **329** jobs passed<br>Axiom audit **345,878** declarations passed (`sorry`·`native_decide` **0**)<br>Default-logic &amp; exclusivity resolutions **2,070** · Consistency certificate **1** |
| **Acts &amp; statutes** | **5,637** | Skeleton recognition **99.86%** · Citation resolution **97.9%**<br>Sentence IR **98.4%** (`1,167,585` units) | Lean **11,225** modules built (`sorry` **0**)<br>Conflict candidates 435 (147 article pairs) → `fit_resolves` **46** resolved<br>After act-restrictor comparison: **27** (15 article pairs, all grade C) · `Restrict.coexist` **138** pairs proved |
| **Local ordinances (batch 1)** | **17,242** | Sentence IR **96.95%** | **2** definition discrepancies between ordinances and enforcement rules confirmed by source-text comparison |
| **Constitution &amp; National Assembly Act pilot ([`pilot/`](pilot/README.md))** | Quorum rules | **5** real impeachment votes as unit tests | `sorry`·`native_decide` **0**; `#guard` source-text back-translation checks passed |

<details>
<summary><b>Integrated corpus (29,512) — Default-logic &amp; exclusivity resolution breakdown (2,070 total)</b></summary>

- `Restrict.coexist`: **973**
- Implicit *lex specialis*: **817**
- Same-article special provisions: **203**
- `fit_resolves`: **57**
- Provisos: **18**, etc. (total **2,070** resolved, consistency certificate **1**)

</details>

---

## 🔍 Real-World Verified Findings

Every finding recorded by `klaw-lean4` is a **formally verifiable fact from the source text** — not a value judgment about legislative intent or policy. The cases below were surfaced by the pipeline and confirmed directly against the official statute text.

### 1. Confirmed Findings from the Integrated Corpus (29,512 statutes)

| Type | Target statute / rule | Article | Fact confirmed by source-text comparison |
|---|---|---|---|
| **Mutual *mutatis mutandis* cycle** | 국민권익위원회 부패행위 신고사무 운영지침 *(ACRC Guidelines for Handling Corruption Reports)* | `제25조 제5항` ↔ `제31조` | Art. 25(5) applies Arts. 26–31 *mutatis mutandis*; Art. 31 applies Arts. 25 and 26 *mutatis mutandis* without paragraph limitation, forming a formal `Art. 25(5) → Art. 31 → Art. 25(5)` cycle |
| **Duplicate / divergent definitions within one rule** | 국토교통부 부패신고 처리 및 신고자 보호 등에 관한 규정 *(MOLIT Regulations on Corruption Report Handling &amp; Whistleblower Protection)* | `제2조 제4호 · 제7호` (`"공직자"` — public official) | Subpara. 4 defines it as all MOLIT internal staff; Subpara. 7 defines it via Art. 2(3) of the Anti-Corruption Act (which includes affiliated public-institution personnel) |
| **Duplicate / divergent definitions within one rule** | 강원지방우정청 CS강사 운영에 관한 지침 *(Gangwon Regional Postal Office — CS Instructor Guidelines)* | `제2조 제1항 · 제2항` (`"CS강사"` — CS instructor) | Para. 1 defines it as all on-site CS training staff (HQ CS instructors + POOL personnel) while also assigning the abbreviation to the narrower sub-concept; Para. 2 narrows it to HQ CS routine-training instructors only |
| **Duplicate / divergent definitions within one rule** | 국립나주병원 의무기록관리규정 *(Naju National Hospital — Medical Records Regulations)* | `제2조 제1항 · 제11조 제1항` (`"의무기록"` — medical records) | Art. 2(1) defines it as documents/information recording diagnosis, treatment, and results; Art. 11(1) defines `"의무기록"` itself as records completed without omission from admission to discharge |
| **Duplicate / divergent definitions within one rule** | (새만금개발청)·행정중심복합도시건설청 기술자문위원회 운영규정 *(Technical Advisory Committee Operating Regulations)* | `제11조 제2항 제3호 · 제39조 제2항 제3호` (`"재심의"` — re-deliberation) | Committee (`Art. 11`) uses it for re-deliberation after rewriting due to major defects; Sub-committee (`Art. 39`) uses it for deferral when adopting the original proposal is inappropriate |

<details>
<summary><b>Detailed source-text comparison notes (5 cases)</b></summary>

- **국민권익위원회 부패행위 신고사무 운영지침 (`제25조 제5항` ↔ `제31조`)**: Art. 25(5) applies Arts. 26–31 *mutatis mutandis* to the objection procedure for investigation-result notifications. Art. 31 applies Arts. 25 and 26 *mutatis mutandis* to re-investigation-result notifications without paragraph limitation. Because Art. 31 pulls in all of Art. 25 (including para. 5, which in turn applies Art. 31), a formal cycle `Art. 25(5) → Art. 31 → Art. 25(5)` arises. Excluding the cyclic paragraph (e.g., limiting to Arts. 25(1)–(4)) would break the cycle.
- **국토교통부 부패신고 처리 및 신고자 보호 등에 관한 규정 — `"공직자"`**: Within the same Art. 2 (Definitions), `"공직자"` is defined twice. Subpara. 4 covers all MOLIT civil servants and contract employees; Subpara. 7 covers persons under Art. 2(3) of the Act on the Prevention of Corruption and the Establishment and Management of the Anti-Corruption and Civil Rights Commission (including employees of affiliated public-interest organizations). The text alone cannot determine whether `"공직자"` in operative provisions refers to MOLIT staff only or extends to affiliated-institution personnel.
- **강원지방우정청 CS강사 운영에 관한 지침 — `"CS강사"`**: Art. 2(1) defines `"CS강사"` as all on-site CS training staff at post offices (HQ CS instructors + CS instructor POOL personnel) while simultaneously assigning the abbreviation `(이하 'CS강사'라 칭한다)` to the narrower sub-concept `총괄국 CS강사`. Art. 2(2) then narrows `"CS강사"` to only `총괄국 CS 일상교육 수행 강사` (HQ CS routine-training instructors), creating ambiguity about whether POOL personnel are included in subsequent provisions.
- **국립나주병원 의무기록관리규정 — `"의무기록"`**: Art. 2(1) defines `"의무기록"` as documents or information recording diagnosis, treatment, and results. Art. 11(1) (completeness management), instead of introducing a separate term such as `"완결된 의무기록"` (completed medical records), defines `"의무기록"` itself as records in which all clinical entries from admission to discharge are recorded without omission. Read literally, incomplete records would not qualify as `"의무기록"`.
- **(새만금개발청)·행정중심복합도시건설청 기술자문위원회 운영규정 — `"재심의"`**: Within a single regulation, `"재심의"` (re-deliberation) carries different requirements depending on the committee section. Art. 11(2)(3) (committee) uses it for re-deliberation after partial or full rewriting due to major defects; Art. 39(2)(3) (new-technology sub-committee) uses it for deferral when adopting the original proposal is deemed inappropriate.

</details>

### 2. Confirmed Findings from Local Ordinances (batch 1: 17,242)

- **고흥군 100원 택시 조례 vs its enforcement rule**: `"마을 대표자"` (village representative) is defined as **운영위원장** (operations committee chair) in the ordinance, but as **이·반장** (village/block leader) in the enforcement rule.
- **계룡시 상수도 급수 조례 vs its enforcement rule**: `"급수공사"` (water supply construction) is defined as **공사** (construction work) in the ordinance, but as **설비** (equipment/facilities) in the enforcement rule.

### 3. Lean 4 Proof Example — Pharmaceutical Affairs Act Art. 21-2(2) ([`lean/KLawC/Examples/Yaksa.lean`](lean/KLawC/Examples/Yaksa.lean))

When the grammar yields multiple readings (`R1`, `R2`), `klaw-lean4` does not arbitrarily pick one. Treating atoms as independent, a conflict witness exists for each reading (`witness_R1`, `witness_R2`); once the constraint "fit for this Act" (`fitClause`) is added — which is incompatible with the Act's prohibition conditions — the general theorem `fit_resolves_all` proves that **no conflict arises under any reading, in any situation**.

```lean
/-- 1. With atoms treated as independent: both readings have a conflict witness
    (report received, fit, non-pharmacist/non-herbalist). -/
theorem witness_R1 : ∃ b ∈ R1, clash A b (ofList [0, 1]) = true := ⟨B11, by simp [R1], by decide +kernel⟩
theorem witness_R2 : ∃ b ∈ R2, clash A b (ofList [0, 1]) = true := ⟨B22, by simp [R2], by decide +kernel⟩

/-- 2. Under the fit constraint: for all readings, all situations, and all prohibition norms,
    no conflict arises. -/
theorem no_conflict_all_readings :
    ∀ bs ∈ readings, ∀ v : Val, sat (bs.map (fitClause 1)) v = true → ∀ b ∈ bs, clash A b v = false :=
  fun bs _ v hs => fit_resolves_all A bs 1 (by decide) v hs
```

### 4. Constitution &amp; National Assembly Act Pilot ([`pilot/README.md`](pilot/README.md))

- **`records_pick_readings`**: Among 12 retained readings, exactly 2 match the actual outcomes of all five impeachment votes (2004, 2016, 2024 ×2, and the 2024 Han Duck-soo vote).
- **`acting_zone` / `han2024_depends`**: With 300 members on the register, the two readings of the acting-president impeachment quorum (simple majority vs. two-thirds) diverge in exactly the **151–199 vote** range.
- **`tie_already_fails`**: Proves that "in case of a tie, the motion is deemed defeated" is a confirmatory provision implied by "majority of members present."
- **`minority_chooses` / `two_step_literal`**: Formalizes National Assembly Act Art. 92 (prohibition on re-introducing a rejected bill in the same session) and the two-step bypass under Constitution Art. 128(2) (`Findings/Amend.lean`).

---

## 🎯 Design Principles &amp; Grade System

| Principle | Description |
|---|---|
| **1. Zero LLM at runtime · Deterministic compilation** | The entire pipeline — raw XML → lexer/Earley parser → Norm IR → Lean 4 code generation — is deterministic code. The same input always produces the same output. |
| **2. Interpretive ambiguity preservation** | When the grammar yields multiple readings, `klaw-lean4` never guesses one. All possible readings are kept as parameters, and proofs are stated as **"for all readings"** or **"there exists a reading."** Unparsed sentences are counted separately as **formalization failures** rather than guessed. |
| **3. Lean 4 kernel proofs &amp; axiom audit** | All proofs close via kernel `decide` or general theorems — no `sorry`, no `native_decide`, no `admit`, no new `axiom`. `AuditCmd.lean` and `leanchecker --fresh` verify that only standard axioms (`propext`, `Classical.choice`, `Quot.sound`) are used. |
| **4. Official sources &amp; value-neutral facts** | Evidence comes exclusively from statute text, case law, Constitutional Court decisions, and official legal interpretations — never academic commentary. Findings are stated purely as verifiable facts (e.g., `"the cited article does not exist"`, `"in situation W, two norms assign opposite modalities to the same act"`). |

- **Legal hierarchy**: `Constitution → Act → Presidential Decree → Ministerial Order → Administrative Rule → Ordinance/Regulation`
- **Finding grades**:
  - **A**: Structural defect (citation to a non-existent article, paragraph, sub-paragraph, item, or schedule). The Lean kernel confirms, by computation, that the target is absent or marked deleted **in the article table the generator extracted from the source**. Whether that table and the citation links were extracted correctly is outside the kernel (the Python front end) and is measured by regression tests and N-version cross-checking ([trusted base](docs/RIGOR.md#9-신뢰-기반-tcb-정리)).
  - **B**: Conflict in all situations (`clash_all`).
  - **C**: Conflict in a witness situation, or conflict depending on the reading.
  - **M**: Mechanical signal only. Not asserted to be a defect.

---

## ⚙️ Architecture

```mermaid
flowchart LR
    XML["Raw Statute XML<br/>(law.go.kr)"] --> P["1. Parse<br/>Article/clause/item tree + round-trip"]
    P --> R["2. Resolve (Linker)<br/>Abbreviations, scopes, cross-refs"]
    R --> C["3. Check (Structural)<br/>Missing refs, cycles, Const. Ct. check"]
    C --> L1["Lean: Refs/R*.lean<br/>Laws/B*.lean"]
    P --> LX["5. Lex<br/>Citations, predicates, particles"]
    LX --> EP["6. Earley + SPPF<br/>Reading-preserving parser + C accel"]
    EP --> IR["7. IR Checks<br/>Subjects, modalities, ranges, fines, Farkas, reservation"]
    IR --> L2["Lean: Checks/C,F,R,K,Q,P,W,Z,T*.lean"]
    L1 --> SH["Shards/S*.lean (400-module shards)<br/>#audit_axioms · leanchecker --fresh"]
    L2 --> SH
```

### Repository Structure

| Directory | Contents |
|---|---|
| `ksem/` | Main pipeline (cloud edition): preprocessing, linker, sentence grammar, IR checks, Lean emission |
| `ksem/_ksem_fast.c` | C extension accelerating Earley, SPPF, and semantic evaluation. Equivalent to the pure-Python path; falls back automatically if no C toolchain is available |
| `ksem/knp.py`, `ksem/kfine.py` | Kiwi 0.25.1 morphological noun-phrase layer (template + disk cache); body/schedule fine-amount extraction and cap comparison |
| `ksem/kamend.py`, `ksem/fidelity.py` | Apply amendment text to prior body text and compare against the consolidated version; check norm-record fidelity against source clauses |
| `ksem/analysis.py` | Compiler analysis suite (grammar lint, SCC, dominator tree, reaching definitions, Datalog, Farkas certificates, etc.). Per-technique status in [docs/RIGOR.md](docs/RIGOR.md) §11 |
| [`compiler/`](compiler/README.md) | Front-end and linker for the edge edition. Supports `--jobs` parallel execution; 99.86% skeleton recognition. `ksem/merge_report.py` cross-validates citation errors, article counts, delegation, and definition conflicts |
| `lean/` | Hand-written Lean kernel and proof examples (`lake build`) |
| [`pilot/`](pilot/README.md) | v0.1 pilot: hand-formalized Constitution &amp; National Assembly Act quorum rules tested against 5 real impeachment votes |
| `tests/` | Regression tests, per-technique tests, hand-written sample XML (`test_benchmark.py`, `test_audit_counterexamples.py`, `test_perf_equiv.py`) |
| `scripts/check.sh` | Full verification suite (also run by CI) |
| `scripts/render_review.py` | Generates human review cards from findings and diffs two snapshots |
| `docs/` | [ROADMAP.md](docs/ROADMAP.md), [RIGOR.md](docs/RIGOR.md), [REVIEW.md](docs/REVIEW.md), and `reading/` (compiler and Lean technique notes) |

<details>
<summary><b>Compiler logic in detail (<code>ksem/</code>)</b></summary>

| Stage | What it does | Code |
|---|---|---|
| 1 parse | Reads statute/ordinance/administrative-rule XML and schedules into article/clause/item/sub-item trees. Handles sub-numbered items (`제1호의2`), 6-digit ordinance article numbers, body-only articles, and per-article effective-date filtering (`--date`), and verifies Text-layer round-trip fidelity | `klawc.py: parse_law_xml`, `articles_from_text`, `parse_annex` |
| 2 resolve (linker) | Resolves `"「민법」 제3조"`, `"같은 법"`, `"이 영"`, `"「X」 중 제N조"`, `"제2항제3호"`, item/schedule references from articles without clauses, and range/list expressions (`art_range`). Retains candidates when the target law is ambiguous | `klawc.py: resolve`, `CITE`, `REL_PI`, `LIST_GAP`, `bare_law_before` |
| 3 check (structural) | Detects citations to missing articles/clauses/items/sub-items/schedules (grade A), deleted article/clause citations, duplicate articles, dominator-tree delegation chains and unfulfilled-delegation candidates, *mutatis mutandis* cycles (clause-level, object of `"~를 준용한다"`), and supplementary-provision effective-date conflicts | `klawc.py: check`, `tarjan` |
| Const. Ct. cross-check | Checks whether provisions struck down or declared constitutionally incompatible still appear in the source text, and whether legislative-improvement deadlines have passed | `klawc.py: detc_check` |
| 5 lex | Tokenizes citations, parentheticals, and predicate patterns via regex; analyzes predicate table (`PRED_RULES`) and particles | `ksem.py: lex_refs`, `lex_pred`, `tags` |
| 6 parse | Lattice-word tagging → CFG + Earley → binarized SPPF → set-valued attribute evaluation (lazy K-best). Accelerated by `_ksem_fast.c` (pure-Python equivalent, auto-fallback). Equal-cost solutions with distinct IR are kept as **readings**; pruning is logged via `readings_truncated` | `ksem.py: R`, `earley`, `evaluate`, `rank`, `_ksem_fast.c` |
| 7 IR checks | Includes `knp.py` noun-phrase layer (preserving scope-ambiguity readings). Checks Norm IR (subject, modality, act, condition, exception) in LPT-scheduled parallel shards: `"다음 각 호"` enumeration, anaphora, *mutatis mutandis* substitution (`"A"는 "B"로 본다`), scope reaching definitions, item-label equivalence, numeric intervals, fine ceilings (`kfine.py`), deadline-difference Farkas certificates (`Checks/Z*`), and legal reservation | `ksemcheck.py: check_norm_shard`, `resolved`, `check_qty_shard`, `check_def_shard`, `deadlines` |
| emit | Groups statutes and citations into buckets (`Laws/B*`, `Refs/R*`) and audits each 400-module shard (`Shards/S*`). `--incremental` skips unchanged inputs and detects `--detc` and argument changes | `klawc.py: emit`, `ksemcheck.py: emit_checks` |

</details>

<details>
<summary><b>Lean logic in detail (<code>lean/KLawC/</code>)</b></summary>

| File | Contents |
|---|---|
| `Core/Level.lean` | Legal hierarchy (`Level`) and ordering relation `above`; proves irreflexivity and transitivity |
| `Core/Refs.lean` | Article tree (balanced BST `ATree`), citation `Ref`, `Ref.ok` (checks sub-items, items in clause-less articles, deleted clauses, schedule existence, and source-article survival), and shorthand constructors (`mkP2`, `cA`, `appA`, etc.). The kernel checks the entire linker output via this decision procedure |
| `Core/Deontic.lean` | Norm = modality, act, condition atoms, exception atoms. `clash`, `clash_all`, `consistent_of_check` (2^n assignment enumeration), and `clash_false_of_contra` / `clash_false_of_cond_exc` / `clash_false_of_exc_cond` / `clash_false_of_self_contra` (proving consistency regardless of atom count when contradictory literals exist) |
| `Core/Arith.lean` | Numeric intervals `Iv`, `disjoint_sound`, rational open/closed intervals `memQ` / `disjointQ_sound`, and per-hierarchy legal-reservation types |
| `Core/Farkas.lean` | Linear-constraint Farkas certificate checker `check` and soundness theorem `check_sound` |
| `Core/Fine.lean` | Fine amounts and statutory ceilings `Fine`, `Fine.all_within` |
| `Core/Readings.lean` | Quantification over readings ("for all readings", "for some reading") |
| `Core/OpenTexture.lean` | Place for uninterpreted open-textured legal concepts (`opaque` is permitted only in this file) |
| `Theories/Fit.lean` | **General theorem `fit_resolves`**: under the constraint that "fit for this Act" is incompatible with prohibition conditions, an obligation conditioned on fitness never conflicts with the same Act's prohibitions in any situation. Proved once; generated `Checks/F*.lean` files simply apply it |
| `Theories/Restrict.lean` | Act-restrictor theorems: `coexist` when the prohibition has an extra restrictor, `unavoidable` when all prohibition restrictors appear in the obligation |
| `Theories/DutyClash.lean` | Simultaneous-performance impossibility when two obligations apply and their acts cannot both be performed |
| `Theories/GraphCheck.lean` | Decidable reachability/isolation functions cross-checked against Python Datalog in `check.sh` 7c |
| `Theories/Consistency.lean` | Proves `conflicting_pair_exists`: conflicts are `Bool` values (`clash a b v = true`), so conflicting norms never introduce `False` into Lean's logic |
| `Examples/Yaksa.lean` | Real-world example: Pharmaceutical Affairs Act Art. 21-2(2) — conflict witnesses when atoms are independent, zero conflict across all readings under the fitness constraint |
| `AuditCmd.lean`, `Audit.lean` | Axiom audit: verifies during build that every declaration in `KLawC` (including `private` declarations) uses only `propext`, `Classical.choice`, and `Quot.sound` |

All proofs close with kernel `decide` or general theorems — zero `sorry` and zero `native_decide`.

</details>

---

## 🚀 Quick Start

### Prerequisites

- **Python 3.12+** (`pip install -r requirements.txt`)
- **Lean 4 `v4.35.0`** (installed via `elan` — see [lean/lean-toolchain](lean/lean-toolchain), [pilot/lean-toolchain](pilot/lean-toolchain))

### Commands

```bash
# Full check suite (tests, Lean build, axiom audit, end-to-end sample)
bash scripts/check.sh

# Run Python tests serially for diagnosis
CHECK_JOBS=1 bash scripts/check.sh

# End-to-end run on the sample XML corpus
python3 ksem/klawc.py all --raw tests/samples/sample --out /tmp/kx
cd /tmp/kx/lean && lake build

# Build Lean kernel & examples only
cd lean && lake build

# Measure verification granularity and norm-record fidelity
python3 ksem/granularity.py /tmp/kx

# Incremental run (re-checks only changed statutes and their dependents)
python3 ksem/klawc.py all --raw tests/samples/sample --out /tmp/kx --incremental

# Generate human review cards or diff two build snapshots
python3 scripts/render_review.py --build /tmp/kx --out /tmp/kx/REVIEW_CARDS.md
python3 scripts/render_review.py --diff /tmp/old /tmp/kx --out /tmp/diff.md

# Parallel front-end (compiler/) + cross-validation report with ksem
python3 compiler/build.py --snapshot /tmp/snap --out /tmp/fe --jobs 4
python3 ksem/merge_report.py --fe /tmp/fe --sem /tmp/kx --out /tmp/kx/REPORT.md
```

The full check runs independent tests two at a time by default (`CHECK_JOBS=1`–`4`). It reports each Python suite's exit status and duration, phase timings, and an aggregate failure list before exiting nonzero. To keep temporary logs and artifacts after a failed run, use `CHECK_KEEP_TMP=1 bash scripts/check.sh`. `CHECK OK` means the checks explicitly listed in the script passed; it cannot guarantee that every possible defect is absent.

Pass real statute data via `--raw <law body directory>`. For local ordinances, provide parent statutes as context with `--context <law body directory>`. Sentence-layer results are cached by the hashes of `ksem.py` and `_ksem_fast.c`, so editing only the checking stage reuses the cache.

---

## 📚 Documentation · Limitations · Contributing &amp; Acknowledgments

| Document | Description |
|---|---|
| [docs/guide/README.md](docs/guide/README.md) | Human-oriented guide for readers new to law, logic, and Lean (Korean & English; PDFs built by CI `guide-pdf`) |
| [docs/RIGOR.md](docs/RIGOR.md) | Compiler-theory mapping, invariants, and trust boundaries |
| [docs/ROADMAP.md](docs/ROADMAP.md) | Phase 1–4 implementation summary and known limitations |
| [docs/RELEASING.md](docs/RELEASING.md) · [CHANGELOG.md](CHANGELOG.md) | Versioning, release criteria and cadence, Linux install (container, `install.sh`), changelog (Korean) |
| [docs/REVIEW.md](docs/REVIEW.md) | Source-text review workflow (no Lean knowledge required) |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Guide for reviewers, false-positive reporters, and code/Lean contributors |
| [AGENTS.md](AGENTS.md) | Rules followed by both AI coding agents and human contributors |

### Limitations

Fidelity of the source-to-logic translation is measured rather than formally proved: court precedents and official legal interpretations serve as tests, and unparsed sentences are counted separately as formalization failures. Findings that cannot be decided from citation numbers alone (such as unfulfilled delegation) are emitted only as grade **M** candidates.

### Contributing &amp; Acknowledgments

See [CONTRIBUTING.md](CONTRIBUTING.md) for how to contribute — you can review findings against the official statute text with simple "Yes / No" verdicts without knowing Lean.

Banned-token checks, restricting `opaque` to a single module, axiom auditing, and the `-- REVIEW` issue-linked review workflow were inspired by [kuil09/korea-constitution-lean](https://github.com/kuil09/korea-constitution-lean) (ideas borrowed, no code copied). We also thank [lexifina/lean-us-law](https://github.com/lexifina/lean-us-law) and [Catala](https://catala-lang.org/) for inspiration.

### License

Licensed under the [Apache License 2.0](LICENSE). Copyright 2026 klaw-lean4 contributors. Contributions are accepted under the same license (Section 5).

XML files in `tests/samples/` are hand-written fictitious statutes for testing. Real statute XML is not stored in this repository; while Korean statutory text itself is not subject to copyright under Article 7 of the Copyright Act, users fetch their own snapshots via the `law.go.kr` Open API.
