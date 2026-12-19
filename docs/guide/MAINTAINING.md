# 해설서 유지 절차 / Maintaining the Guide

이 문서는 사람과 AI 에이전트가 함께 따르는 해설서 갱신 절차입니다. 저장소 전체 규칙은 [AGENTS.md](../../AGENTS.md)를 따릅니다(브랜치 `dev/docs-…`, 이슈 먼저, PR은 `develop`으로).

## 1. 장(章) 파일의 머리말

장 파일은 모두 다음 머리말로 시작합니다. 머리말이 이 장에 대한 **하나뿐인 원본 정보**이고, `index.json`과 `README.md` 차례는 여기서 만들어집니다.

```yaml
---
id: pipeline              # 파일 이름의 번호 뒤 부분과 같아야 함 (06-pipeline.md → pipeline)
order: 6                  # 파일 이름의 번호와 같아야 함
lang: ko                  # ko 또는 en (디렉터리와 같아야 함)
title: 파이프라인 한 바퀴
summary: 한 줄 요약 (색인과 차례에 쓰임)
updated: 2026-12-10       # 내용을 마지막으로 원문·코드와 대조한 날
basis_commit: a43b421102dd # 그때 대조한 코드의 커밋 (git rev-parse --short=12 HEAD)
sources:                  # 이 장이 설명하는 소스 파일·디렉터리 (저장소 루트 기준)
  - crates/klaw-build/src/main.rs
keywords:
  - 파이프라인
---
```

- `updated`와 `basis_commit`은 **문장을 고친 날**이 아니라 **내용을 코드와 대조한 시점**입니다. 오탈자만 고쳤다면 바꾸지 않아도 됩니다.
- `basis_commit`은 반드시 `develop`에 있는 커밋(`git merge-base HEAD origin/develop` 또는 `origin/develop`)을 적습니다. 작업 브랜치의 커밋을 적으면 squash 머지 뒤 `develop`의 조상이 아니게 됩니다.
- `sources`는 ko·en 짝이 같아야 합니다. 장이 새 파일을 설명하게 되면 두 언어 모두에 넣습니다.
- `sources`는 저장소 루트 기준으로 정규화된 상대 경로입니다. `./x`, `x//y`, `../x`, 절대 경로, 끝의 `/`, 같은 경로의 중복은 검사기가 거부합니다.
- `updated`는 실제 달력 날짜여야 하고, `basis_commit`은 7~40자리 16진수 커밋 해시여야 합니다. `HEAD`나 브랜치·태그 이름은 쓸 수 없습니다.
- `title`과 `summary`는 비어 있지 않은 값이어야 합니다. 머리말에 같은 칸을 두 번 쓰거나, 목록 칸이 아닌 칸 뒤에 `  - …` 항목을 쓰면 오류입니다.
- 본문은 코드 블록 밖에서 `# 제목` 하나로 시작하고, 그 제목은 머리말 `title`과 같아야 합니다(코드 블록 안의 `# 주석`은 제목이 아닙니다).
- 장 `id`와 `order`는 언어 안에서 유일해야 하고, 한 언어에 장이 하나도 없으면 실패합니다.

## 2. 코드를 바꾼 사람이 할 일

1. `cargo run --locked --bin klaw-tools -- guide-check --affected` 를 돌립니다(커밋하지 않은 수정·스테이징·추적하지 않는 새 파일도 봅니다). `origin/develop` 이후 바뀐 파일이 어느 장의 `sources`에 있는지 알려 줍니다. (기준을 바꾸려면 `--affected main`처럼 씁니다.)
2. 알려 준 장을 ko·en 모두 다시 읽고, 코드와 다른 곳을 고칩니다. 고칠 것이 없으면 그대로 두어도 되지만, 대조했다는 뜻으로 `updated`·`basis_commit`을 올립니다.
3. `CHANGELOG.md` 맨 위 날짜 아래에 한 줄을 남깁니다: `- [장 id] 무엇을 왜 고쳤는지 (#이슈)`.
4. `cargo run --locked --bin klaw-tools -- guide-check --write` 로 색인과 차례를 다시 만듭니다.
5. `cargo run --locked --bin klaw-tools -- guide-check` 가 `ok`인지 확인합니다(기본 실행은 형식·짝·색인 오류만 실패로 치고, 신선도는 경고로 보여 줍니다; 로컬에서 신선도 경고까지 실패로 보려면 `--strict`를 씁니다). PDF는 저장소에 커밋하지 않으며(`.gitignore`), 이 허브 저장소에는 PDF를 자동 빌드하는 CI 워크플로가 없습니다. 직접 만들려면 `cargo run --locked --bin klaw-tools -- guide-build`를 돌리고, 만든 뒤에는 `--check-pdf`로 원문 해시 일치를 확인합니다. 해설서 사본은 `klaw-web` 저장소에도 있어 두 사본이 갈라질 수 있으며, 정합은 #1000에서 추적합니다.

## 3. 새 장을 더할 때

1. `ko/NN-이름.md`와 `en/NN-이름.md`를 같은 번호·이름으로 만듭니다. 번호는 읽는 순서입니다. 부록은 90번대를 씁니다.
2. 머리말을 채우고, 본문은 `# 제목` 하나로 시작합니다(장 안의 다른 제목은 `##` 이하).
3. `--write` 로 색인을 만들고 `guide_check`가 `ok`인지 봅니다.

## 4. 쓰는 원칙

해설서도 저장소의 원칙을 따릅니다.

- **사실만 적습니다.** 법이 옳은지, 입법 의도가 무엇인지 쓰지 않습니다. 예시는 "도구가 무엇을 확인했는가"로 씁니다.
- **공식 자료만 인용합니다.** 법령 원문, 판례, 헌재결정례, 법령해석례. 학설과 논문은 쓰지 않습니다. 컴파일러·논리학 교과서는 기법 설명에만 씁니다.
- **등급을 부풀리지 않습니다.** "오류", "모순" 같은 말은 Lean 정리로 확인된 것에만 씁니다.
- **처음 보는 독자를 기준으로 씁니다.** 전문 용어는 처음 나올 때 풀어 쓰고 [용어집](ko/90-glossary.md)에 넣습니다. 수식보다 예를 먼저 듭니다.
- **수치는 출처를 붙입니다.** README·RIGOR·ROADMAP의 어느 스냅샷 수치인지 적습니다. 스냅샷이 바뀌면 수치를 고치거나 "(2026-12-09 스냅샷)"처럼 시점을 남깁니다.
- PDF로도 읽히므로 GitHub 전용 문법(`> [!NOTE]`, `<details>`, mermaid)은 쓰지 않습니다. 그림은 코드 블록 안의 글자 그림이나 표로 그립니다. `$` 기호로 수식을 쓰지 않습니다.

## 5. PDF 만들기

- 필요: pandoc 3.x, XeLaTeX(TeX Live, MiKTeX 또는 TinyTeX). 추가 LaTeX 패키지 없이 기본 묶음에 있는 `fontspec`, `fancyvrb`, `xcolor`, `etoolbox`만 씁니다. `xelatex`이 PATH에 없으면 빌드 스크립트가 흔한 TinyTeX 위치를 찾아 봅니다.
- 글꼴 기본값: Windows는 맑은 고딕(본문)·Consolas(코드)·굴림체(코드 속 한글)·Segoe UI Symbol(기호), macOS는 Apple SD 산돌고딕 Neo·Menlo, Linux는 Noto Sans CJK KR·DejaVu Sans Mono·Noto Sans Mono CJK KR. 바꾸려면 `--main-font`, `--mono-font`, `--hanmono-font`, `--sym-font` 또는 같은 뜻의 환경변수(`GUIDE_MAIN_FONT` 등)를 씁니다. 명령줄 인자가 환경변수보다 먼저이며, 글꼴을 쓰지 않는 `--md-only` 는 글꼴 환경변수를 검사하지 않습니다(#903).
- 한국어 판은 어절(띄어쓰기) 단위로만 줄을 나눕니다. 코드 블록의 긴 줄은 92칸(한글 2칸)에서 접힙니다.
- `pdf/manifest.json`에는 원문 해시가 남습니다. 원문을 고치고 PDF를 다시 만들지 않으면 `guide_check`가 경고합니다.

## 6. 에이전트를 위한 요약

- 색인: `docs/guide/index.json` → `source_to_chapters["crates/klaw-build/src/main.rs"]` 처럼 찾습니다.
- 검사: `cargo run --locked --bin klaw-tools -- guide-check` (실패 = 형식·짝·색인·차례 표지 불일치, 경고 = 신선도·PDF).
- 해설서 갱신은 실행 파이프라인과 무관합니다. 해설서를 이유로 코드나 Lean을 바꾸지 않습니다.
- 해설서 문장은 LLM이 초안을 써도 되지만, 수치·파일 경로·정리 이름은 반드시 저장소에서 다시 확인합니다.

---

## English summary

- Every chapter starts with the front matter above; it is the single source of truth for `index.json` and the table of contents.
- After changing code, run `cargo run --locked --bin klaw-tools -- guide-check --affected` (it also sees uncommitted, staged, and untracked files), update the listed chapters in **both** languages, bump `updated`/`basis_commit`, add a line to `CHANGELOG.md`, run `--write`, and rebuild PDFs with `cargo run --locked --bin klaw-tools -- guide-build` if you can. This hub has no CI workflow that builds guide PDFs, and a second guide copy in `klaw-web` can diverge (tracked in #1000).
- Follow the repository rules: factual, value-neutral statements only; official legal sources only; do not inflate grades.
- Avoid GitHub-only markdown (alerts, `<details>`, mermaid) and `$` math, since the same sources are typeset to PDF.
