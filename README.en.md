<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/banner-dark.svg" />
  <img src="assets/banner-light.svg" alt="klaw-lean4 — Deterministic Compiler and Lean 4 Formal Verifier for Korean Law" width="100%" />
</picture>

<br />

[![CI](https://github.com/klaw-lean4/klaw-lean4/actions/workflows/ci.yml/badge.svg)](https://github.com/klaw-lean4/klaw-lean4/actions/workflows/ci.yml)
[![Lean 4](https://img.shields.io/badge/Lean_4-v4.35.0-blue.svg)](lean/lean-toolchain)
[![Axioms Audited (law+admrul)](https://img.shields.io/badge/Axioms_Audited_law%2Badmrul-350%2C952-blueviolet.svg)](lean/KLawC/Audit.lean)
[![License](https://img.shields.io/badge/License-Apache_2.0-orange.svg)](LICENSE)

[한국어](README.md) · **English** · [Project Website](https://klaw-lean4.github.io/klaw-lean4/en/) · [Reader Guide](https://github.com/klaw-lean4/klaw-web/blob/develop/docs/guide/README.md) · [Developer Guide](docs/DEVELOPER.md)

</div>

---

**`klaw-lean4`** is a deterministic computational law compiler and **Lean 4** formal verifier for South Korean statutory law. It compiles statutes, presidential decrees, administrative rules, municipal ordinances, judicial rulings, and National Assembly bills into machine-checked proofs with **zero runtime LLMs** and byte-identical reproducibility across CPU, CUDA, and ROCm.

> [!NOTE]
> Official statutory XML files are not committed to this repository. All reported findings are formal, textual observations verified against `law.go.kr` snapshots and do not constitute legal advice or legal rulings.

---

## Key Verification Results

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/kpi-strip-dark.svg" />
  <img src="assets/kpi-strip-light.svg" alt="klaw-lean4 Key Verification Metrics" width="100%" />
</picture>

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

> **2026-12-14 Distributed Verification Highlight**: `99.96%` sentence IR conversion across `5,643` current statutes (`1,141,779 / 1,142,216`, zero errors) with verified **CPU / CUDA / ROCm 3-Way byte-for-byte 0-Diff**, and `203,375` statutes (`3,263,132` articles, `3,151` multi-edition statutes) indexed for temporal `as-of` queries.

---

## Four Legal Problem Domains

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/missions-grid-dark.svg" />
  <img src="assets/missions-grid-light.svg" alt="Four Legal Problem Domains" width="100%" />
</picture>

1. **Inter-Statute Conflicts & Broken Citations (M1)** — Detects dangling article/paragraph/item citations, overlapping duties and prohibitions, numeric/fine range contradictions, and delegation gaps across national statutes and municipal ordinances.
2. **Judicial & Constitutional Court Cross-Checks (M2)** — Cross-references `38,760` Constitutional Court decisions, `175,765` Supreme Court precedents, and `8,979` statutory interpretations against active statutory text.
3. **Upcoming Enacted Legislation (M3)** — Projects promulgated upcoming laws (`eflaw_upcoming`) and addendum cross-law amendments onto `as-of` virtual snapshots before their effective date.
4. **National Assembly Proposed Bills (M4)** — Collects proposed bills from the National Assembly OpenAPI, parses Korean amendment directives into `klaw.bill_patch.v1`, and simulates downstream citation breaks before enactment.

---

## Verification Pipeline & Trust Model

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/proof-flow-dark.svg" />
  <img src="assets/proof-flow-light.svg" alt="Deterministic Verification Pipeline" width="100%" />
</picture>

### Corpus Summary

| Verification Corpus | Scale | Round-Trip · Citations · IR | Structural · Conflict Indicators | Lean 4 Kernel Audit |
|---|---|---|---|---|
| **Statutes &amp; Administrative Rules (`law` + `admrul`)** | **29,512** | Round-trip **206,511 / 206,511** (100.000%)<br>Valid citations **1,094,422 / 1,120,717** (97.65%)<br>Sentence/item IR **2,595,333 / 2,681,591** (96.78%) | Structural signals (A) **16,854**<br>Conflict candidates **65** · Resolved **2,071**<br>Numeric conflicts **0** · Definition conflicts **27**<br>Unfulfilled delegation (M) **1,621** · Reservation candidates **87,220** | Axiom audit **350,952 declarations** passed |
| **Local Ordinances (`ordin`)** | **162,348** | Round-trip **2,467,327 / 2,467,327** (100.000%)<br>Valid citations **1,621,916 / 1,677,620** (96.68%)<br>Sentence/item IR **8,261,367 / 8,513,861** (97.03%) | Structural signals (A) **145,307**<br>Conflict candidates **179** · Resolved **2,088**<br>Numeric conflicts **11** · Definition conflicts **60**<br>Unfulfilled delegation (M) **0** · Reservation candidates **261,103** | Axiom audit **1,346,799 declarations** passed (sum across runs) |

<details>
<summary><b>Full Corpus Statistics & Build Record</b></summary>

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

Unfulfilled delegation and statutory-reservation counts are mechanical candidates, not legal defects. Lean audit declarations are summed across build executions. Full code verification (`scripts/check.sh`) does not reanalyze the corpus and is recorded separately.
<!-- AUTO_CORPUS_REPORT_END -->

<details>
<summary><b>Logical &amp; Exclusivity Resolution Breakdown for Statutes &amp; Rules (2,071 resolved pairs)</b></summary>

The next corpus reanalysis fills this with the breakdown via `klaw-tools readme-sync corpus`.
</details>

> [!NOTE]
> The figures below are as of the 2026-12-12 corpus reanalysis. The top badge `350,952` reflects statutes &amp; administrative rules, while `1,697,751` adds `1,346,799` across sharded ordinance runs. The 495-item gap between analyzed statutes &amp; administrative rules (`29,512`) and catalog items (`30,007` = `5,640` + `24,367`) reflects duplicate-ID skips (`duplicate_skipped`) prior to `kind:id` separation (`#410`); for local ordinances, all `162,348` available body XMLs out of `162,349` catalog items (1 unavailable from API) are norm-analyzed without double-counting the `5,640` parent statutes loaded as `--context`.

<!-- AUTO_BUILD_REPORT_START -->
Full code verification (`scripts/check.sh`) run: **<!-- AUTO_BUILD_DATE -->2026-12-19<!-- /AUTO_BUILD_DATE -->** *(tracked separately from corpus reanalysis)*.
<!-- AUTO_BUILD_REPORT_END -->

</details>

---

## Modular Ecosystem

`klaw-lean4` is the main hub and Lean 4 verification kernel, connected via immutable `klaw-spec` v1 contracts to:
[`klaw-spec`](https://github.com/klaw-lean4/klaw-spec) · [`klaw-ingest`](https://github.com/klaw-lean4/klaw-ingest) · [`klaw-parser`](https://github.com/klaw-lean4/klaw-parser) · [`klaw-verify`](https://github.com/klaw-lean4/klaw-verify) · [`klaw-store`](https://github.com/klaw-lean4/klaw-store) · [`klaw-web`](https://github.com/klaw-lean4/klaw-web)

For local builds, CI gates, and contribution rules, see [`docs/DEVELOPER.md`](docs/DEVELOPER.md), [`CONTRIBUTING.md`](CONTRIBUTING.md), and [`AGENTS.md`](AGENTS.md). Licensed under [Apache License 2.0](LICENSE).
