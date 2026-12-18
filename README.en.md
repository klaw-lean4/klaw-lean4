<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/banner-dark.svg" />
  <img src="assets/banner-light.svg" alt="klaw-lean4: Korean Law Compiler and Lean 4 Formal Verifier" width="100%" />
</picture>

# klaw-lean4

**Compile South Korean Statutes, Regulations, and Ordinances and Verify Citations and Normative Conflicts in Lean 4**

*Deterministic Compiler and Lean 4 Formal Verifier for Korean Statutes, Regulations, and Ordinances — Zero LLM at Runtime*

[![CI](https://github.com/klaw-lean4/klaw-lean4/actions/workflows/ci.yml/badge.svg)](https://github.com/klaw-lean4/klaw-lean4/actions/workflows/ci.yml)
[![Lean 4](https://img.shields.io/badge/Lean_4-v4.35.0-blue.svg)](lean/lean-toolchain)
[![Rust](https://img.shields.io/badge/Engine-Rust-CE422B.svg)](rust/Cargo.toml)
[![Axioms Audited (law+admrul)](https://img.shields.io/badge/Axioms_Audited_law%2Badmrul-350%2C952-blueviolet.svg)](lean/KLawC/Audit.lean)
[![License](https://img.shields.io/badge/License-Apache_2.0-orange.svg)](LICENSE)

[한국어](README.md) · **English** · [Project Website](https://klaw-lean4.github.io/klaw-lean4/en/) · [Reader Guide](docs/guide/README.md)

[What It Checks](#what-it-checks) · [Verified Results at a Glance](#verified-results-at-a-glance) · [Real-World Verified Findings](#real-world-verified-findings) · [Full Corpus Breakdown](#full-corpus-breakdown) · [Design Principles and Grade System](#design-principles-and-grade-system) · [Architecture](#architecture) · [Quick Start](#quick-start) · [FAQ](#faq)

</div>

---

`klaw-lean4` is a deterministic computational law compiler and formal verifier (Rules as Code) for South Korean statutory law. It parses raw XML from the Ministry of Government Legislation (`law.go.kr`) using a deterministic **Rust** pipeline, resolves cross-references, and emits **Lean 4 theorems** checked by the Lean kernel for **missing/dangling citations, normative conflicts, numeric/fine/deadline contradictions, and delegation scope**. No LLM is used at verification runtime, so the same input always produces the exact same byte-for-byte output.

**한국어 요약:** `klaw-lean4`는 법제처(`law.go.kr`) 법령 원문 XML을 결정적 Rust 컴파일러로 읽어 Lean 4 정리로 옮기고, 인용 구조·규범 충돌·수치 모순·위임 범위를 Lean 커널로 검사합니다. 통합 코퍼스 **191,860건**에서 유효 인용 **2,716,338건**과 Lean 선언 **1,697,751건**(실행 합계)을 `sorry`·`native_decide`·런타임 LLM 없이 검증했습니다. 한국어 전체 문서는 [README.md](README.md)를 참고하세요.

> [!NOTE]
> Raw statute XML is **not** included in this repository. Users fetch their own snapshots via the `law.go.kr` Open API; [`tests/samples/`](tests/samples/) contains only hand-written fictitious XML for testing. All findings reported by this repository are mechanical and formal facts derived from statutory text and logic, not legal rulings or assessments of legislative intent.

---

## What It Checks

South Korean law forms a hierarchy: `Constitution → Acts → Presidential Decrees → Ministerial Orders → Administrative Rules → Local Ordinances & Rules`. `klaw-lean4` reads this entire hierarchy like a compiler and checks four categories.

<table>
  <tr>
    <td width="50%" valign="top">
      <strong>1. Citation Structure (Missing &amp; Circular References)</strong><br />
      Verifies whether citations such as <code>Article 3 of the Civil Act</code>, <code>item 3, paragraph 2 of the same Act</code>, or <code>Schedule 1</code> point to existing articles, paragraphs, items, sub-items, or schedules, and detects references to deleted provisions or cyclic <em>mutatis mutandis</em> chains.
    </td>
    <td width="50%" valign="top">
      <strong>2. Normative Conflicts &amp; Definition Mismatches</strong><br />
      Detects whether one provision mandates an act (<code>shall</code>) while another prohibits the same act (<code>shall not</code>) in overlapping conditions, and flags terms defined inconsistently in two places within the same statute or ordinance.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <strong>3. Numeric, Fine &amp; Deadline Contradictions</strong><br />
      Uses interval arithmetic and Farkas certificates to verify whether amounts, ratios, or deadlines in lower regulations fall outside parent statutory bounds, and checks fine ceilings and progressive tax bracket boundaries across main text and schedules.
    </td>
    <td width="50%" valign="top">
      <strong>4. Delegation Scope &amp; Statutory Reservation Candidates</strong><br />
      Tracks whether statutory delegations (such as <code>as prescribed by Presidential Decree</code>) are fulfilled using a dominator tree, and flags ordinances imposing duties without an apparent statutory basis as mechanical candidates.
    </td>
  </tr>
</table>

---

## Verified Results at a Glance

Without reading a single line of code, you can see what `klaw-lean4` has verified across the entire South Korean legislative corpus.

<!-- AUTO_KPI_START -->
<table width="100%">
  <tr>
    <td align="center" width="25%">
      <h3>191,860</h3>
      <strong>Norm-Analyzed Laws</strong><br />
      <sub>Statutes &amp; Rules 29,512 + Ordinances 162,348</sub>
    </td>
    <td align="center" width="25%">
      <h3>2,716,338</h3>
      <strong>Valid Citations (97.07%)</strong><br />
      <sub>Resolved to existing clauses out of 2,798,337</sub>
    </td>
    <td align="center" width="25%">
      <h3>10,856,700</h3>
      <strong>Norm IR Parsed (96.97%)</strong><br />
      <sub>Round-trip fidelity 2,673,838 / 2,673,838 (100.000%)</sub>
    </td>
    <td align="center" width="25%">
      <h3>1,697,751</h3>
      <strong>Lean 4 Axiom Audits Passed</strong><br />
      <sub>Sum across runs · sorry 0 · native_decide 0 · LLM 0</sub>
    </td>
  </tr>
</table>

> **Input Snapshot:** 2026-12-09 · **Corpus Reanalysis Completed:** 2026-12-12  
> **Full 9-Category Source Audit:** **494,915** catalog items, totaling **2,837,325,029** XML text characters (~2.84B chars).
<!-- AUTO_KPI_END -->

> Full code verification (`scripts/check.sh`) run: **<!-- AUTO_BUILD_DATE -->2026-12-11<!-- /AUTO_BUILD_DATE -->** *(tracked separately from corpus reanalysis)*.

| Corpus | Scale | Round-Trip, Citations &amp; IR | Structural &amp; Conflict Metrics | Lean 4 Kernel Verification |
|---|---|---|---|---|
| **Statutes &amp; Administrative Rules (`law` + `admrul`)** | **29,512** | Round-trip **206,511 / 206,511** (100.000%)<br>Valid citations **1,094,422 / 1,120,717** (97.65%)<br>Sentence/item IR **2,595,333 / 2,681,591** (96.78%) | Structural signals (A) **16,854**<br>Conflict candidates **65** · Resolved **2,071**<br>Numeric conflicts **0** · Definition conflicts **27**<br>Unfulfilled delegation (M) **1,621** · Reservation candidates **87,220** | Axiom audit **350,952 declarations** passed |
| **Local Ordinances (`ordin`)** | **162,348** | Round-trip **2,467,327 / 2,467,327** (100.000%)<br>Valid citations **1,621,916 / 1,677,620** (96.68%)<br>Sentence/item IR **8,261,367 / 8,513,861** (97.03%) | Structural signals (A) **145,307**<br>Conflict candidates **179** · Resolved **2,088**<br>Numeric conflicts **11** · Definition conflicts **60**<br>Unfulfilled delegation (M) **0** · Reservation candidates **261,103** | Axiom audit **1,346,799 declarations** passed (sum across runs) |
| **Constitution &amp; National Assembly Act Pilot ([`pilot/`](pilot/README.md))** | Quorum rules | **5** real impeachment votes as unit tests | — | `sorry`·`native_decide` **0**, `#guard` back-translation checks passed |

<details>
<summary><b>Logical &amp; Exclusivity Resolution Breakdown for Statutes &amp; Rules (2,071 resolved pairs)</b></summary>

- `Implicit lex specialis` (`묵시적 특별규정`): **817**
- `Restrict.coexist`: **973**
- `Same-article special provisions` (`같은 조 특칙`): **198**
- `Fitness constraint` (`적합 조건` / `fit_resolves`): **57**
- `Provisos` (`단서`): **18**
- `Delegation scope requirements` (`위임 범위 요건`): **5**
- `Mutually exclusive conditions` (`배타 조건`): **2**
- `Other`: **1**

</details>

---

## Real-World Verified Findings

The cases below were surfaced from the **2026-12-09** snapshot XML and manually verified against the official statutory text ([`docs/ir-report/findings.jsonl`](docs/ir-report/findings.jsonl)). Verification is strictly limited to what the text states: **A** denotes a structural defect signal, **C** denotes a conflict candidate with a Lean witness situation, and **M** denotes a mechanical signal such as a definition mismatch. None of these are legal conclusions.

### 1. Citations to Non-Existent Articles, Paragraphs, or Sub-Items (Grade A · Verified)

| Target Statute / Rule | Source Clause | Cited Target | Fact Confirmed Against Source Text |
|---|---|---|---|
| **주류제조관리사에 관한 규칙** *(Rules on Liquor Manufacturing Managers)* | `제5조` (Art. 5) | 「주세법」 `제19조 제6항` 단서 *(Liquor Tax Act Art. 19(6) proviso)* | Art. 5 cites 「주세법」 Art. 19(6) proviso, while 「주세법」 Art. 19 ends at paragraph 5. |
| **국제상표등록출원 심사사무취급규정** *(International Trademark Examination Guidelines)* | `제20조의4 제1항` (Art. 20-4(1)) | 「상표법 시행규칙」 `제34조 제3항` *(Trademark Act Enforcement Rules Art. 34(3))* | Art. 20-4 cites Art. 34(3) of the Enforcement Rules, while Art. 34 ends at paragraph 2. |
| **과학기술기본법 시행규칙** *(Framework Act on Science and Technology Enforcement Rules)* | `제9조 제1항` (Art. 9(1)) | 시행령 `제49조 제3호 라목` *(Enforcement Decree Art. 49(3)(d))* | Art. 9 cites Enforcement Decree Art. 49(3)(d), while Art. 49(3) has no sub-items. |

### 2. Divergent Definitions of the Same Term (Grade M · Verified)

| Scope | Target Statute / Rule / Ordinance | Clauses (Defined Term) | Fact Confirmed Against Source Text |
|---|---|---|---|
| Statutes &amp; Rules | **국토교통부 부패신고 처리 및 신고자 보호 등에 관한 규정** *(MOLIT Corruption Report &amp; Whistleblower Protection Regulations)* | `제2조 제4호 · 제7호` (`공직자` / public official) | Subpara. 4 defines it as all MOLIT staff; Subpara. 7 defines it via Art. 2(3) of the Anti-Corruption and Civil Rights Commission Act. |
| Statutes &amp; Rules | **강원지방우정청 CS강사 운영에 관한 지침** *(Gangwon Regional Post Office CS Instructor Guidelines)* | `제2조 제1항 · 제2항` (`CS강사` / CS instructor) | Para. 1 defines it as on-site CS training staff (also assigning the abbreviation to head-office instructors); Para. 2 narrows it to routine-training instructors. |
| Statutes &amp; Rules | **국립나주병원 의무기록관리규정** *(Naju National Hospital Medical Records Regulations)* | `제2조 제1항 · 제11조 제1항` (`의무기록` / medical records) | Art. 2 defines it as documents/information recording diagnosis and treatment; Art. 11 defines it as a state where all records from admission to discharge are complete without omission. |
| Statutes &amp; Rules | **(새만금개발청) 기술자문위원회 운영규정** *(Saemangeum Development Authority Technical Advisory Committee Regulations)* | `제11조 제2항 제3호 · 제39조 제2항 제3호` (`재심의` / re-deliberation) | Art. 11 defines it as re-deliberating a bill rewritten after major defects; Art. 39 defines it as deferring an inappropriate original proposal. |
| Local Ordinances | **고흥군 100원 택시 운행 및 이용주민 지원에 관한 조례·시행규칙** *(Goheung County 100-Won Taxi Ordinance &amp; Rule)* | Ordinance `제2조 제3호`, Rule `제8조` (`마을 대표자` / village representative) | The ordinance defines it as the 100-Won Taxi Operations Committee chair; the rule defines it as village/block leaders or persons selected by the county governor. |
| Local Ordinances | **계룡시 상수도 급수 조례·시행규칙** *(Gyeryong City Water Supply Ordinance &amp; Rule)* | Ordinance `제2조 제2호`, Rule `제2조 제2항` (`급수공사` / water supply work) | The ordinance defines it as installation, modification, repair, and removal of water supply facilities; the rule defines it as the entire installation from branch pipe to meter and tap. |

### 3. Overlapping Obligation and Prohibition Candidate (Grade C · Verified)

- **[문화유산 및 미술품 물납 심의에 관한 규정](https://www.law.go.kr/법령/%EB%AC%B8%ED%99%94%EC%9C%A0%EC%82%B0%EB%B0%8F%EB%AF%B8%EC%88%A0%ED%92%88%EB%AC%BC%EB%82%A9%EC%8B%AC%EC%9D%98%EC%97%90%EA%B4%80%ED%95%9C%EA%B7%9C%EC%A0%95)** *(Regulations on Deliberation of Payment in Kind with Cultural Heritage and Artworks, `제5조 제1항 · 제2항`)*: Paragraph 1 requires the Minister to request payment in kind from the tax office chief when deemed necessary under Art. 4; Paragraph 2 prohibits requesting payment in kind in enumerated cases. In a witness situation where both conditions hold, the same act receives both an obligation and a prohibition (no authority), flagged as a grade **C** candidate. No legal ruling is made on how the conditions apply in practice.

<details>
<summary><b>Source-Text Quote Notes (10 Verified Cases)</b></summary>

1. **주류제조관리사에 관한 규칙 (`제5조`)**: Quotes `"제19조제6항 단서에 따라 학과시험을 면제받으려는 사람은"`, while 「주세법」 `제19조` ends at `⑤ 이미 납부하였거나 납부하여야 할 가산세는`.
2. **국제상표등록출원 심사사무취급규정 (`제20조의4 제1항`)**: Quotes `"상표법시행규칙 제34조제3항의 규정에 따라 추첨에 참여할 3인의 심사관을"`, while 「상표법 시행규칙」 `제34조` ends at `② 심사관은 제1항에 따른 결정을 하려는 경우에는 지식재산처장에게 보고하고`.
3. **과학기술기본법 시행규칙 (`제9조 제1항`)**: Quotes `"영 제49조제3호 라목의 규정에 따라 육성대상으로 지정하는 법인 또는 단체는"`, while Enforcement Decree `제49조 제3호` contains no sub-items.
4. **국토교통부 규정 (`제2조 제4호 · 제7호`)**: Defines `"공직자"` in Subpara. 4 as all MOLIT employees and in Subpara. 7 as persons under Art. 2(3) of the Anti-Corruption and Civil Rights Commission Act.
5. **강원지방우정청 지침 (`제2조 제1항 · 제2항`)**: Para. 1 defines `"CS강사"` as on-site CS training staff and assigns the abbreviation to head-office CS instructors; Para. 2 redefines it as head-office routine-training instructors.
6. **국립나주병원 규정 (`제2조 제1항 · 제11조 제1항`)**: Art. 2 defines `"의무기록"` as documents or information recording diagnosis and treatment; Art. 11 defines it as a state of complete clinical records from admission to discharge.
7. **새만금개발청 규정 (`제11조 제2항 제3호 · 제39조 제2항 제3호`)**: Art. 11 defines `"재심의"` as re-deliberating a rewritten bill; Art. 39 defines it as deferring an inappropriate original proposal.
8. **고흥군 100원 택시 조례·시행규칙 (`제2조 제3호` · `제8조`)**: Ordinance defines `"마을 대표자"` as the committee chair; enforcement rule defines it as village/block leaders and governor-selected persons.
9. **계룡시 상수도 급수 조례·시행규칙 (`제2조 제2호` · `제2조 제2항`)**: Ordinance defines `"급수공사"` as construction work on water facilities; enforcement rule defines it as the complete installation from branch pipe to meter and tap.
10. **문화유산 및 미술품 물납 심의에 관한 규정 (`제5조 제1항 · 제2항`)**: Combines a mandatory request under Para. 1 with a prohibition under Para. 2, yielding a grade C witness conflict.

</details>

### 4. Lean 4 Formal Proof Examples

- **Constitution &amp; National Assembly Act Quorum Pilot ([`pilot/README.md`](pilot/README.md))**:
  - `records_pick_readings`: Out of 12 retained interpretations, proves that exactly 2 match the outcomes of all five historical impeachment votes (2004, 2016, 2024 ×2, and 2024 Han Duck-soo).
  - `acting_zone` / `han2024_depends`: Proves that with 300 members on the register, the two acting-president quorum readings (simple majority vs. two-thirds) diverge in the exact range of **151–199 votes**.
  - `tie_already_fails`: Proves that "in case of a tie, the motion is deemed defeated" is a confirmatory rule implied by "majority of members present."
  - `minority_chooses` / `two_step_literal`: Formalizes National Assembly Act Art. 92 and the two-step amendment bypass in Constitution Art. 128(2) ([`pilot/KLaw/Findings/Amend.lean`](pilot/KLaw/Findings/Amend.lean)).
- **Pharmaceutical Affairs Act Art. 21-2(2) ([`lean/KLawC/Examples/Yaksa.lean`](lean/KLawC/Examples/Yaksa.lean))**: When the grammar yields multiple readings (`R1`, `R2`), the verifier keeps all of them. Treating atoms as independent reveals conflict witnesses (`witness_R1`, `witness_R2`), whereas adding the constraint `"fit for this Act"` (`fitClause`) enables the general theorem `fit_resolves_all` to prove **zero conflicts across every reading, every situation, and every prohibition**.

```lean
/-- 1. With atoms treated as independent: both readings have a conflict witness. -/
theorem witness_R1 : ∃ b ∈ R1, clash A b (ofList [0, 1]) = true := ⟨B11, by simp [R1], by decide +kernel⟩
theorem witness_R2 : ∃ b ∈ R2, clash A b (ofList [0, 1]) = true := ⟨B22, by simp [R2], by decide +kernel⟩

/-- 2. Under the fit constraint: no conflict arises for any reading, situation, or prohibition norm. -/
theorem no_conflict_all_readings :
    ∀ bs ∈ readings, ∀ v : Val, sat (bs.map (fitClause 1)) v = true → ∀ b ∈ bs, clash A b v = false :=
  fun bs _ v hs => fit_resolves_all A bs 1 (by decide) v hs
```

---

## Full Corpus Breakdown

The tables below summarize the latest full corpus build (`2026-12-09` snapshot, reanalyzed `2026-12-12`), synchronized with the [online results page](https://klaw-lean4.github.io/klaw-lean4/results/).

<!-- AUTO_CORPUS_REPORT_START -->
### Latest Full Corpus Build

Input snapshot: **2026-12-09** · Corpus reanalysis completed: **2026-12-12**

| Corpus | Laws | Valid Citations / Total | Round-Trip | IR Parsing | Structural Signals (A) | Conflict Candidates | Resolved Pairs | Numeric Conflicts | Definition Conflicts | Unfulfilled Delegation (M) | Reservation Candidates | Lean Audited Declarations (Sum) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Statutes &amp; Admin. Rules | 29,512 | 1,094,422/1,120,717 (97.65%) | 206,511/206,511 (100.000%) | 2,595,333/2,681,591 (96.78%) | 16,854 | 65 | 2,071 | 0 | 27 | 1,621 | 87,220 | 350,952 |
| Local Ordinances | 162,348 | 1,621,916/1,677,620 (96.68%) | 2,467,327/2,467,327 (100.000%) | 8,261,367/8,513,861 (97.03%) | 145,307 | 179 | 2,088 | 11 | 60 | 0 | 261,103 | 1,346,799 |

### Full Source Category Audit

| Source Category | Catalog Items | Body XML Valid / Total | List XML Valid / Total | Estimated Missing Body | XML Text Characters | Processing Scope |
|---|---:|---:|---:|---:|---:|---|
| Administrative Rules | 24,367 | 24,367/24,367 | 244/244 | 0 | 656,880,840 | Normative analysis |
| Admin. Adjudication Decisions | 35,352 | 35,352/35,352 | 354/354 | 0 | 194,098,716 | XML structure &amp; body check |
| Constitutional Court Decisions | 38,760 | 38,760/38,760 | 388/388 | 0 | 119,093,380 | Const. Court cross-check |
| Legal Interpretations | 8,979 | 8,979/8,979 | 90/90 | 0 | 34,898,680 | XML structure &amp; body check |
| Statutes (Acts &amp; Decrees) | 5,640 | 5,640/5,640 | 57/57 | 0 | 385,911,914 | Normative analysis |
| `licbyl` Lists | 40,085 | 0/0 | 401/401 | — | 9,636,211 | List XML check (no body) |
| Local Ordinances | 162,349 | 162,348/162,348 | 1,624/1,624 | 0 | 779,521,388 | Normative analysis |
| Court Precedents | 175,765 | 125,115/125,115 | 1,758/1,758 | 50,650 | 630,722,495 | XML structure &amp; body check |
| Treaties | 3,618 | 3,618/3,618 | 37/37 | 0 | 26,561,405 | XML structure &amp; body check |

Unfulfilled delegation and statutory-reservation counts are mechanical candidates, not legal defects. Lean audit declarations are summed across build executions (the top badge `350,952` reflects statutes &amp; administrative rules, while `1,697,751` adds `1,346,799` across sharded ordinance runs). The 495-item gap between analyzed statutes &amp; administrative rules (`29,512`) and catalog items (`30,007` = `5,640` + `24,367`) reflects duplicate-ID skips (`duplicate_skipped`) prior to `kind:id` separation (`#410`); for local ordinances, all `162,348` available body XMLs out of `162,349` catalog items (1 unavailable from API) are norm-analyzed without double-counting the `5,640` parent statutes loaded as `--context`. Full code verification (`scripts/check.sh`) does not reanalyze the corpus and is recorded separately.
<!-- AUTO_CORPUS_REPORT_END -->

> [!WARNING]
> **Structural signal (A) counts include linker and parser false positives.** Grade A means the Lean kernel verified that the cited target is absent from the article table extracted by the front end; whether that table and citation link were extracted faithfully lies outside the kernel (see [Grade System](#design-principles-and-grade-system)). Manual spot-checks on the 2026-12-09 build found (#145):
> - Out of 30 randomly sampled statute/rule A citation candidates (from 13,419), 8 matched the source text, 12 mislinked an external citation to the current law, 4 misread items inside tables/schedules, 1 had an empty source article, and 5 were unclear (#265, #220).
> - Out of 145,307 ordinance A signals, 120,515 were missing-schedule citations caused by parsing schedule numbers as attachment sequence indices (#252).
>
> Updated numbers will replace the tables above after these parser fixes are rebuilt.

---

## Design Principles and Grade System

| Principle | Description |
|---|---|
| **1. Zero LLM at Runtime · Deterministic Compilation** | Every stage from XML parsing and Earley/SPPF sentence parsing to Norm IR checking and Lean 4 emission is deterministic code. Identical inputs always yield identical outputs. |
| **2. Interpretive Ambiguity Preservation** | When grammar allows multiple readings, all `Reading` candidates are retained as parameters and proved **"for all readings"** or **"for some reading."** Unparsed sentences are counted as **formalization failures**, never guessed. |
| **3. Lean 4 Kernel Proofs &amp; Axiom Audit** | Proofs close using kernel `decide` and general theorems without `sorry`, `native_decide`, `admit`, or new `axiom` declarations. `AuditCmd.lean` and `leanchecker --fresh` verify that only standard axioms (`propext`, `Classical.choice`, `Quot.sound`) are used. |
| **4. Official Sources &amp; Value-Neutral Facts** | Evidence is restricted to statutes, court precedents, Constitutional Court decisions, and official legal interpretations (no academic commentary). Findings record objective facts without value judgments. |

| Grade | Meaning | Verification Boundary |
|---|---|---|
| **A** | **Structural Defect** (missing or deleted citation targets) | Lean kernel confirms the target is absent or deleted in the extracted article table. Front-end extraction fidelity is measured via round-trip checks, mutation tests, and regression tests ([trusted base](docs/RIGOR.md#9-신뢰-기반-tcb-정리)). |
| **B** | **Unconditional Conflict** (`clash_all`) | Two norms assign opposite modalities to the same act in every possible situation. |
| **C** | **Conditional Conflict Candidate** | Conflict occurs in a witness situation or under specific grammar readings (`Reading`). |
| **M** | **Mechanical Signal** | Definition mismatches, unfulfilled delegation candidates, and statutory reservation candidates; not asserted as defects. |

---

## Architecture

The default execution and development pipeline is the [`rust/`](rust/README.md) workspace (18 crates), paired with the `lean/` (Lean 4 `v4.35.0`) kernel for independent axiom-audited verification.

```mermaid
flowchart LR
    XML["Raw Statute XML<br/>(law.go.kr)"] --> P["1. Parse (klaw-xml)<br/>Article tree + round-trip"]
    P --> R["2. Resolve (klaw-resolve)<br/>Abbreviations, scopes, cross-refs"]
    R --> C["3. Check (klaw-check)<br/>Missing refs, cycles, Const. Ct. check"]
    C --> L1["Lean: Refs/R*.lean<br/>Laws/B*.lean"]
    P --> LX["4. Sentence (ksem-front / klaw-sem)<br/>Lexing + Earley/SPPF reading preservation"]
    LX --> IR["5. IR Checks (klaw-norm · klaw-num)<br/>Conflicts, ranges, fines, Farkas, reservation"]
    IR --> L2["Lean: Checks/C,F,R,K,Q,P,W,Z,T*.lean"]
    L1 --> SH["6. Shards/S*.lean (400-module shards)<br/>#audit_axioms · leanchecker --fresh"]
    L2 --> SH
```

### Repository Structure

| Directory | Role |
|---|---|
| [`rust/`](rust/README.md) | Default pipeline, driver, and tooling (`klaw-build`, `klaw-xml`, `klaw-resolve`, `klaw-check`, `klaw-emit`, `klaw-tables`, `klaw-num`, `klaw-audit`, `klaw-knp`, `klaw-rec`, `klaw-sem`, `klaw-norm`, `ksem-earley`, `ksem-front`, `klaw-tools`, `klaw-fetch`, `klaw-kb`, `klaw-db`) |
| `lean/` | Hand-written Lean 4 kernel (`KLawC/Core/`, `KLawC/Theories/`, `Audit.lean`) and proof examples (`Examples/Yaksa.lean`) |
| [`pilot/`](pilot/README.md) | v0.1 pilot formalizing Constitution &amp; National Assembly Act quorums against 5 real impeachment votes |
| [`db/`](db/README.md) | PostgreSQL 17+ schema and Elasticsearch (`nori`) sync for lookup, search, and amendment history |
| `tests/` | Synthetic law XML fixtures (`samples/`) and regression inputs |
| `docs/` | [Reader Guide](docs/guide/README.md), [RIGOR.md](docs/RIGOR.md), [ROADMAP.md](docs/ROADMAP.md), [REVIEW.md](docs/REVIEW.md), [RELEASING.md](docs/RELEASING.md) |
| `site/` | GitHub Pages Jekyll site source ([klaw-lean4.github.io/klaw-lean4](https://klaw-lean4.github.io/klaw-lean4/)) |
| `scripts/` | Full check runner (`check.sh`), installer (`install.sh`), and auxiliary reporting/fetch scripts |
| `ops/` | Job queue, status board, and remote workers (tested in `check.sh` stage 4) |

<details>
<summary><b>Pipeline Stage Details (<code>rust/</code>)</b></summary>

| Stage | Purpose | Rust Implementation |
|---|---|---|
| 1 parse | Reads statute, ordinance, and administrative rule XML and schedules into article/paragraph/item/sub-item trees with round-trip verification | `klaw-xml` |
| 2 resolve | Links cross-references (`"「민법」 제3조"`, `"같은 법"`, `"이 영"`, `"제1조부터 제3조까지"` ranges, schedules), keeping candidates on ambiguity | `klaw-resolve` |
| 3 check | Detects missing/deleted citations (grade A), dominator-tree delegation chains, paragraph-level *mutatis mutandis* cycles, effective-date conflicts, and Constitutional Court ruling operative-part matching | `klaw-check` |
| 4 sentence | Tokenizes citations, parentheticals, and predicates (`PRED_RULES`), then runs lattice tagging, CFG, Earley, and SPPF to preserve all readings | `ksem-front`, `ksem-earley`, `klaw-sem` |
| 5 IR checks | Runs noun-phrase analysis (`klaw-knp`), modality conflicts, reaching definitions, numeric intervals, fine ceilings (`klaw-num`), Farkas deadline certificates, and statutory reservation | `klaw-norm`, `klaw-num`, `klaw-knp` |
| 6 emit | Groups outputs into buckets (`Laws/B*`, `Refs/R*`) and 400-module shards (`Shards/S*`) audited by `#audit_axioms` | `klaw-emit` |

</details>

<details>
<summary><b>Lean 4 Kernel Modules (<code>lean/KLawC/</code>)</b></summary>

| File | Contents |
|---|---|
| `Core/Level.lean` | Legal hierarchy (`Level`) and ordering relation `above` (irreflexivity and transitivity) |
| `Core/Refs.lean` | Balanced BST article tree (`ATree`), citation `Ref`, and decidable checker `Ref.ok` |
| `Core/Deontic.lean` | Norm representation (modality, act, condition/exception atoms), `clash`, `clash_all`, `consistent_of_check`, and contradiction-based consistency lemmas |
| `Core/Arith.lean` | Numeric intervals `Iv`, rational intervals `memQ` / `disjointQ_sound`, and legal-reservation types |
| `Core/Farkas.lean` | Farkas certificate checker `check` and soundness theorem `check_sound` |
| `Core/Fine.lean` | Fine amounts and statutory ceilings `Fine`, `Fine.all_within` |
| `Core/Readings.lean` | Quantification over readings ("for all readings", "for some reading") |
| `Core/OpenTexture.lean` | Uninterpreted open-textured legal concepts (`opaque` is permitted only here) |
| `Theories/Fit.lean` | General theorem `fit_resolves` eliminating conflicts under `"fit for this Act"` constraints |
| `Theories/Restrict.lean` | Act-restrictor theorems (`coexist` and `unavoidable`) |
| `Theories/DutyClash.lean` | Simultaneous-performance impossibility theorem for two obligations |
| `Theories/GraphCheck.lean` | Decidable reachability/isolation checks |
| `Theories/Consistency.lean` | `conflicting_pair_exists`: proves conflicts are `Bool` values and never introduce `False` into Lean logic |
| `Examples/Yaksa.lean` | Real-world Pharmaceutical Affairs Act Art. 21-2(2) proof example |
| `AuditCmd.lean`, `Audit.lean` | Build-time axiom audit ensuring every declaration uses only `propext`, `Classical.choice`, and `Quot.sound` |

</details>

---

## Quick Start

### Prerequisites &amp; Practical Setup

- **Supported OS**: Official builds and installer target **Linux (x86_64)**.
- **Toolchain**: **Rust stable** (`cargo`) and **Lean 4 `v4.35.0`** via `elan` ([lean/lean-toolchain](lean/lean-toolchain), [pilot/lean-toolchain](pilot/lean-toolchain)).
- **No Credentials Needed for Verification**: Running the synthetic sample in [`tests/samples/sample`](tests/samples/sample), `cargo test`, and `scripts/check.sh` works completely offline with no API keys or databases.
- **Full Real-Law Snapshots**: Fetch XML snapshots using your own `law.go.kr` Open API key (`OC`) via [`rust/klaw-fetch/`](rust/klaw-fetch/README.md). Full ordinance semantic runs require ~6 GB RAM per `--jobs` worker.

### 1. Run with Docker

No public container image is published yet (pre-`0.1.0`; `VERSION` is `0.0.0`). Build the repository `Dockerfile` locally:

```bash
docker build -t klaw-lean4 .
docker run --rm klaw-lean4 bash scripts/check.sh
```

### 2. Rust Build &amp; Verification

```bash
git clone https://github.com/klaw-lean4/klaw-lean4.git
cd klaw-lean4

# 1) Build Rust workspace and run unit/integration tests
cargo build --manifest-path rust/Cargo.toml --release -j 2
cargo test --manifest-path rust/Cargo.toml -j 2

# 2) Build Lean 4 kernel and run axiom audit
(cd lean && lake build)

# 3) Verify README auto-sync markers, links, and sensitive-info guard (Rust klaw-tools)
./rust/target/release/klaw-tools readme-sync check --root .

# 4) Run full repository verification suite
bash scripts/check.sh
```

<details>
<summary><b>Advanced Commands (Full Corpus Build · Rust README Sync · Law Snapshot Fetch)</b></summary>

```bash
# Fetch law.go.kr snapshots with Rust klaw-fetch
./rust/target/release/klaw-fetch --help

# Run full real-corpus build with Rust klaw-build
./rust/target/release/klaw-build --help

# Sync corpus/build results into README.md and README.en.md via Rust klaw-tools
./rust/target/release/klaw-tools readme-sync corpus --snapshot /path/to/snapshot --out build/corpus --readme README.md --readme-en README.en.md
./rust/target/release/klaw-tools readme-sync build --log check.log --elapsed 140 --readme README.md --readme-en README.en.md

# Linux one-step install + full check
bash scripts/install.sh --check
```

</details>

<!-- AUTO_BUILD_REPORT_START -->
### Latest Full Code Verification (`scripts/check.sh`)

- **Run Date:** 2026-12-11 (`CHECK OK`, total **140s**)
- **Lean Axiom Audit:** 837 declarations passed (3 Lean warnings)
<!-- AUTO_BUILD_REPORT_END -->

---

## FAQ

**Q. Why does `klaw-lean4` avoid LLMs during verification?**  
Legal verification must be reproducible: the same statutory input must always produce the same proof and evidence. Every stage from XML parsing to Lean 4 generation is deterministic code. LLMs may only be used offline to propose rule-table updates from failed parses, and any proposed update must pass the full `scripts/check.sh` regression and equivalence gate.

**Q. Does a grade C or M finding mean a statute is unlawful or invalid?**  
No. **M** is a mechanical signal (such as a term defined differently in two articles), and **C** indicates a formal conflict candidate in a witness situation or under a specific grammatical reading. `klaw-lean4` does not make legal judgments about priority or validity in practice.

**Q. Can I contribute without knowing law or Lean 4?**  
Yes. Following [CONTRIBUTING.md](CONTRIBUTING.md) and [docs/REVIEW.md](docs/REVIEW.md), anyone can compare flagged candidates against the official statutory text with a simple "Yes / No" verdict or report false positives, which are then locked into the relevant crate's regression tests (`rust/<crate>/tests/`).

**Q. Why combine Rust and Lean 4?**  
`rust/` provides fast, memory-predictable single-stack execution (`#366`) across 191,860 statutes, administrative rules, and ordinances, while `lean/` provides independent mathematical kernel checking and axiom auditing with zero `sorry`.

**Q. Are real Korean law XML files stored in this repository?**  
No. Only hand-written synthetic XML files in `tests/samples/` are stored here. Users fetch real snapshots via the `law.go.kr` Open API.

---

## Documentation, Limitations, Contributing, and License

| Document | Description |
|---|---|
| [Project Website](https://klaw-lean4.github.io/klaw-lean4/en/) | Verified results summary, case cards, and installation guide (GitHub Pages) |
| [docs/guide/README.md](docs/guide/README.md) | Human-oriented guide for readers new to law, logic, and Lean (Korean &amp; English; PDFs built by CI `guide-pdf`) |
| [docs/RIGOR.md](docs/RIGOR.md) | Compiler-theory mapping, invariants, and trust boundaries |
| [docs/ROADMAP.md](docs/ROADMAP.md) | Phase 1–4 implementation summary and known limitations |
| [docs/RELEASING.md](docs/RELEASING.md) · [CHANGELOG.md](CHANGELOG.md) | Versioning, release criteria and cadence, Linux install, changelog (Korean) |
| [docs/REVIEW.md](docs/REVIEW.md) | Source-text review workflow (no Lean knowledge required) |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Guide for reviewers, false-positive reporters, and code/Lean contributors |
| [AGENTS.md](AGENTS.md) | Rules followed by both AI coding agents and human contributors |

### Limitations

Fidelity of the source-to-logic translation is measured rather than formally proved: court precedents and official legal interpretations serve as tests, and unparsed sentences are counted separately as formalization failures. Findings that cannot be decided from citation numbers alone (such as unfulfilled delegation) are emitted only as grade **M** candidates.

### Contributing and Acknowledgments

See [CONTRIBUTING.md](CONTRIBUTING.md) for how to contribute — you can review findings against the official statute text with simple "Yes / No" verdicts without knowing Lean.

Banned-token checks, restricting `opaque` to a single module, axiom auditing, and the `-- REVIEW` issue-linked review workflow were inspired by [kuil09/korea-constitution-lean](https://github.com/kuil09/korea-constitution-lean) (ideas borrowed, no code copied). We also thank [lexifina/lean-us-law](https://github.com/lexifina/lean-us-law) and [Catala](https://catala-lang.org/) for inspiration.

### License

Licensed under the [Apache License 2.0](LICENSE). Copyright 2026 klaw-lean4 contributors. Contributions are accepted under the same license (Section 5). Third-party notices are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

XML files in `tests/samples/` are hand-written fictitious statutes for testing. Real statute XML is not stored in this repository; while Korean statutory text itself is not subject to copyright under Article 7 of the Copyright Act, users fetch their own snapshots via the `law.go.kr` Open API.
