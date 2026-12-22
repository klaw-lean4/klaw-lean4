# klaw-lean4 해설서 / The klaw-lean4 Guide

이 디렉터리는 **법, 논리학, Lean을 몰라도 읽을 수 있는 사람용 문서**입니다. 기여자와 검토자를 위한 기술 문서(`docs/RIGOR.md`, `docs/ROADMAP.md`, `AGENTS.md`)와 따로 둡니다. 기술 문서가 "무엇을 어떤 기법으로 하는가"를 짧게 적는다면, 이 해설서는 "그것이 무슨 뜻이고 왜 그렇게 하는가"를 처음부터 풀어 씁니다.

This directory holds **human-oriented documentation for readers with no background in law, logic, or Lean**. It is kept apart from the contributor-facing technical documents. Every chapter exists in Korean (`ko/`) and English (`en/`).

## 읽는 법 / How to read

- **PDF로 읽기 / Read as PDF**: 로컬에서 `cargo run --locked --bin klaw-tools -- guide-build`로 만듭니다(`docs/guide/pdf/`는 `.gitignore` 대상). 이 허브 저장소에는 해설서 PDF를 빌드하는 CI 워크플로가 없습니다. 해설서 사본은 `klaw-web` 저장소에도 있으며 두 사본의 정합은 #1000에서 추적합니다.
- **GitHub에서 읽기 / Read on GitHub**: 아래 차례의 링크를 누릅니다. / Follow the links in the table below.
- 처음이라면 1~6장을 순서대로 읽고, 나머지는 궁금한 장만 골라 읽어도 됩니다. 모르는 낱말은 [용어집](ko/90-glossary.md)에 있습니다.
- New readers: chapters 1–6 in order, then pick what interests you. Unknown terms are in the [glossary](en/90-glossary.md).

## 차례 / Contents

<!-- guide-toc:start -->
| # | 장 (한국어) | Chapter (English) | 갱신 / Updated |
|---|---|---|---|
| 00 | [읽기 전에](ko/00-preface.md) | [Before You Read](en/00-preface.md) | 2026-12-20 |
| 01 | [한눈에 보는 klaw](ko/01-overview.md) | [klaw at a Glance](en/01-overview.md) | 2026-12-20 |
| 02 | [법령의 기초](ko/02-law-basics.md) | [Statutory Basics](en/02-law-basics.md) | 2026-12-20 |
| 03 | [논리와 수학의 기초](ko/03-logic-basics.md) | [Logic and Math Basics](en/03-logic-basics.md) | 2026-12-20 |
| 04 | [법 해석 원칙을 수학으로 옮기기](ko/04-legal-reasoning.md) | [Translating Legal Principles into Math](en/04-legal-reasoning.md) | 2026-12-20 |
| 05 | [Lean과 증명 검사기](ko/05-lean-basics.md) | [Lean and the Proof Checker](en/05-lean-basics.md) | 2026-12-20 |
| 06 | [파이프라인 한 바퀴](ko/06-pipeline.md) | [A Tour of the Pipeline](en/06-pipeline.md) | 2026-12-20 |
| 07 | [구조 검사](ko/07-structure-checks.md) | [Structural Checks](en/07-structure-checks.md) | 2026-12-20 |
| 08 | [문장을 읽는 법](ko/08-sentence-layer.md) | [How Sentences Are Read](en/08-sentence-layer.md) | 2026-12-20 |
| 09 | [규범 충돌 검사와 해소](ko/09-norm-checks.md) | [Normative Conflict Checks &amp; Resolution](en/09-norm-checks.md) | 2026-12-20 |
| 10 | [수치 검사](ko/10-numeric-checks.md) | [Numeric Checks](en/10-numeric-checks.md) | 2026-12-20 |
| 11 | [Lean 커널 정리 해설](ko/11-lean-kernel.md) | [Inside the Lean Kernel](en/11-lean-kernel.md) | 2026-12-20 |
| 12 | [생성되는 Lean 코드 읽는 법](ko/12-generated-lean.md) | [Reading Generated Lean Code](en/12-generated-lean.md) | 2026-12-20 |
| 13 | [등급과 출력 파일 읽는 법](ko/13-grades-and-outputs.md) | [Grades and Output Files](en/13-grades-and-outputs.md) | 2026-12-20 |
| 14 | [헌법·국회법 정족수 시범판](ko/14-pilot-constitution.md) | [Constitution &amp; National Assembly Pilot](en/14-pilot-constitution.md) | 2026-12-20 |
| 15 | [신뢰 경계와 한계](ko/15-trust-and-limits.md) | [Trust Boundaries and Limitations](en/15-trust-and-limits.md) | 2026-12-20 |
| 16 | [기여와 협업 규칙](ko/16-contributing-and-workflow.md) | [Contributing and Workflow](en/16-contributing-and-workflow.md) | 2026-12-22 |
| 17 | [직접 실행해 보기](ko/17-quickstart-and-ops.md) | [Running It Yourself](en/17-quickstart-and-ops.md) | 2026-12-20 |
| 18 | [컴파일러 분석 기법 해설](ko/18-compiler-techniques.md) | [Compiler Analysis Techniques](en/18-compiler-techniques.md) | 2026-12-20 |
| 90 | [용어집](ko/90-glossary.md) | [Glossary](en/90-glossary.md) | 2026-12-20 |
| 91 | [자주 묻는 질문](ko/91-faq.md) | [Frequently Asked Questions](en/91-faq.md) | 2026-12-20 |
<!-- guide-toc:end -->

## 디렉터리 구성 / Layout

| 경로 | 내용 |
|---|---|
| `ko/`, `en/` | 장(章) 원본 마크다운. 같은 번호·이름의 파일이 짝입니다 |
| `index.json` | 에이전트용 색인. 장마다 제목·요약·갱신일·기준 커밋·설명하는 소스를 담고, `source_to_chapters`로 "이 파일을 바꾸면 어느 장을 고쳐야 하나"를 바로 찾습니다. **손으로 고치지 않습니다** |
| `CHANGELOG.md` | 문서 갱신 기록. PDF 부록으로도 들어갑니다 |
| `MAINTAINING.md` | 문서를 고치고 갱신하는 절차 (사람과 에이전트 공통) |
| `pdf/` | 로컬 빌드 시 PDF가 생성되는 위치(`.gitignore` 대상) |
| `tools/` | PDF 조판 설정 (`header.tex`, `codeblock.lua`) |

## 갱신 / Keeping it current

문서는 코드와 함께 바뀌어야 합니다. 절차는 [MAINTAINING.md](MAINTAINING.md)에 있고, 요점은 다음과 같습니다.

```bash
cargo run --locked --bin klaw-tools -- guide-check --affected   # 내 변경 때문에 다시 봐야 할 장
cargo run --locked --bin klaw-tools -- guide-check --write      # 머리말에서 index.json·차례 다시 만들기
cargo run --locked --bin klaw-tools -- guide-check --strict     # 형식·색인·신선도 검사
cargo run --locked --bin klaw-tools -- guide-build              # 로컬에서 PDF 직접 만들기 (선택)
```

In short: when you change a source file listed in a chapter's front matter, update that chapter (both languages), bump `updated` and `basis_commit`, add a line to `CHANGELOG.md`, then regenerate the index and PDFs. A guide copy also lives in the `klaw-web` repository; keeping the two copies in sync is tracked in #1000.
