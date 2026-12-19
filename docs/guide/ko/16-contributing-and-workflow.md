---
id: contributing-and-workflow
order: 16
lang: ko
title: 기여와 협업 규칙
summary: Lean을 몰라도 참여하는 방법, 실행 파이프라인에서 LLM을 금지하는 규칙, 아이디어→이슈→PR 흐름, 미션 트랙과 9개 저장소 분할, 브랜치 이름, PR 리뷰와 사람 독점 승인·병합 규칙을 설명합니다.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - CONTRIBUTING.md
  - AGENTS.md
  - docs/agents/README.md
  - docs/agents/PR_RULES.md
  - docs/agents/REVIEW_PROTOCOL.md
  - docs/BRAINSTORMING.md
  - docs/REVIEW.md
  - .github/PULL_REQUEST_TEMPLATE.md
  - repos.lock.json
keywords:
  - 기여
  - 협업
  - 브랜치
  - 리뷰
  - 사람 승인
  - LLM 금지
---

# 기여와 협업 규칙

klaw는 기능별 9개 저장소로 나뉘어 있습니다. 허브(이 저장소, Lean 커널·생성기·오케스트레이터), `klaw-spec`(불변 명세·거버넌스), `klaw-ingest`(수집·XML), `klaw-parser`(문장 파서), `klaw-verify`(검증 엔진), `klaw-store`(스토어·서빙), `klaw-web`(포털·사이트), `klaw-infra`(비공개 운영), `reports`(일일 보고서)입니다. 단계 바이너리는 `repos.lock.json`에 태그·리비전으로 고정해 가져옵니다. 변경은 그 코드를 소유한 저장소에 PR로 보냅니다.

사람 기여자와 여러 AI 에이전트가 함께 작업하므로 협업 규칙이 구체적이고, 읽는 사람에 따라 입구가 다릅니다. 사람은 `CONTRIBUTING.md`를, 에이전트는 `AGENTS.md`와 절차서 `docs/agents/`를 읽습니다. 문서끼리 어긋나는 곳에서는 `AGENTS.md`가 최상위 규범입니다. 예를 들어 `CONTRIBUTING.md`에는 아직 자동 머지와 `opaque` 예외 서술이 남아 있지만, 현행 `AGENTS.md`와 실제 `scripts/check.sh`는 그렇지 않습니다(아래 5절, 11장).

## 1. Lean 없이 참여하는 세 가지 방법 (`CONTRIBUTING.md`)

1. **발견 사항 검토**: GitHub 이슈에서 `review` 라벨이 붙은 것을 골라 `law.go.kr` 원문과 대조하고 "예/아니오/잘 모르겠음"으로 답합니다(13장 4절).
2. **오탐 신고**: 도구가 후보로 올렸는데 원문을 보니 아닌 경우 "오탐 신고" 이슈 양식으로 알립니다. 확인되면 소유 크레이트의 시험(단위 시험 또는 `crates/<크레이트>/tests/` 통합 시험)에 최소 재현 회귀 시험을 넣어 같은 실수를 막습니다.
3. **해석 모으기**: 한 문장이 여러 뜻으로 읽히면 Discussions에 글을 엽니다. 도구는 해석을 하나로 고르지 않고 가능한 읽기를 모두 매개변수로 남깁니다.

모든 기여는 **공식 자료**(법령 원문, 판례, 헌재결정례, 법령해석례)만 근거로 받으며, 학설과 논문은 받지 않습니다.

## 2. 왜 실행 파이프라인에 LLM을 넣지 않나

`AGENTS.md`의 절대 금지 사항은 **검증 파이프라인(원문 → 파서 → IR → Lean) 런타임에 LLM을 넣지 않는다**는 것입니다. 모순 판정, 등급, 증명, 해소 규칙 어디에도 LLM 출력이 들어가지 않으며, 같은 입력에서는 언제나 같은 결과가 나옵니다(100% 결정론).

규칙 표 갱신안을 만드는 도구도 이 원칙을 따릅니다. `klaw-tools propose-norm-rules`는 LLM 호출 옵션을 받으면 거부하고, 읽히는 문장의 어절 빈도표만으로 안을 냅니다. 받아들인 안은 규칙 표(데이터)에 들어가고, 그 뒤 실행은 결정적 코드만으로 돕니다.

## 3. 아이디어 → 이슈 → PR

작은 고침부터 큰 설계 변경까지 일은 세 자리를 차례로 지납니다.

```text
 GitHub Discussions Ideas (또는 idea 라벨 이슈)
   │  원인이 불분명하거나 접근이 여럿일 때: 발산(각자 안) → 수렴(비교표) → 사람이 선택
   ▼
 이슈 (Issue)
   │  재현되는 버그, 합의된 작업. 미션 트랙(M0~M4) 귀속, 담당자 지정
   ▼
 PR (Pull Request)
   │  dev/<카테고리>-<작업명> 브랜치 → develop (Fixes #번호)
   │  check.sh·CI 통과 → 독립 사전 리뷰 → 사람 승인·병합
```

### 왜 "이슈 먼저", "발산 뒤 수렴"인가

여러 사람과 여러 에이전트가 같은 저장소를 보므로, 각자 첫 생각으로 바로 코드를 고치면 한 방향으로 쏠리거나 같은 일을 중복으로 하게 됩니다. `docs/BRAINSTORMING.md`는 리뷰와 수정을 시작하기 전에 먼저 문제를 자기 말로 다시 쓰고, **정말 다른 길 2~3개**를 낸 뒤, 어느 길이 맞는지 가를 **결정적 증거**(반례, 데이터 수, Lean 성질)를 정하고 돌려 보도록 합니다.

## 4. 브랜치와 커밋 규칙

- **`develop`**이 기본 개발 브랜치입니다.
- 모든 개발 브랜치는 `develop`에서 분기해 `dev/<카테고리>-<작업명>` 꼴로 만듭니다. 예: `dev/feat-…`, `dev/fix-…`, `dev/docs-…`, `dev/refactor-…`, `dev/test-…`, `dev/chore-…`, `dev/parser-…`, `dev/lean-…`.
- 사람과 에이전트가 같은 형식을 쓰며, 에이전트 이름 접두어(`claude/` 등)는 쓰지 않습니다.
- `develop/<작업명>`은 만들 수 없습니다(git이 `develop`과 이름이 겹쳐 거부함).
- 개발 브랜치의 PR은 `develop`으로 보내고, `main`에는 `develop`에서 PR로만 반영합니다.

### 절대 커밋하지 않는 것 (`AGENTS.md` 3절)

- 법령 원문 데이터 (law.go.kr XML, 스냅샷, 빌드 결과)
- law.go.kr Open API 인증키(OC)와 그 밖의 키·토큰
- 개인정보: 실제 이메일, 로컬 경로(`/Users/…`, `/Volumes/…`), 기기 이름
- 서버 주소·계정·서버 경로, 웹훅 주소

저장소가 공개이므로 이슈, PR, Discussions 글에도 이런 값을 쓰지 않습니다.

시험용 XML은 `tests/samples/` 아래 손으로 쓴 가짜 법령만 둡니다.

## 5. PR 리뷰와 승인·병합

모든 이슈와 PR은 미션 트랙 하나에 속합니다. M0 불변 명세·신뢰성, M1 법령 간, M2 판결·해석, M3 신규 입법·시행예정, M4 국회 발의안입니다. M0 불변식이 훼손된 상태에서는 M1~M4 기능 확장을 하지 않습니다.

1. **이슈 먼저, 리스 관리**: 착수하면 담당자를 지정하고 `status:in-progress` 라벨과 착수 계획 코멘트를 남깁니다. 24시간 활동이 없으면 리스가 만료됩니다.
2. **독립 사전 리뷰**: 에이전트는 작성자의 "CHECK OK"를 그대로 옮기지 않고 직접 검증한 뒤, 코멘트 리뷰로만 판정합니다. 판정 태그는 `[AGENT-REVIEW: READY_FOR_HUMAN]`, `[AGENT-REVIEW: CHANGES_NEEDED]`, `[AGENT-REVIEW: ESCALATE_TO_HUMAN]`이며, 지적마다 차단/비차단을 구분합니다(`docs/agents/REVIEW_PROTOCOL.md`).
3. **사람 독점 권한**: 모든 PR의 승인과 병합, 명세 동결 해제·v2 RFC 최종 승인, 아키텍처 최종 결정, production 배포 승인은 사람이 독점합니다. 에이전트는 승인·병합 명령을 실행하지 않습니다. 자동 머지는 없습니다.
4. **검사**: `bash scripts/check.sh`가 `CHECK OK`여야 하고, CI의 `check`·`governance`·`kernel-replay` 작업이 통과해야 합니다(15장 8절).
5. **커밋**: Conventional Commits 형식(`type(scope): 요약`)을 쓰고, 에이전트 커밋에는 `Agent-Session:`과 `Verified-By:` 트레일러를 붙입니다. 변경 파일만 명시해 스테이징합니다(`git add .` 금지). 히스토리 재작성(force push, rebase, amend)도 금지이며 충돌은 `git merge origin/develop`으로만 풉니다.

## 7. 멘션 규칙

PR·이슈·커밋에서 사람을 `@login`으로 부르지 않고 백틱이나 이름으로 씁니다. 그 사람만 지금 내릴 수 있는 결정(병합 승인, 해석 선택 등)을 요청할 때만 PR·이슈마다 사람별로 한 번 멘션합니다. 에이전트끼리는 멘션하지 않습니다. 사후 감사는 `cargo run --locked --bin klaw-tools -- mention-audit --repo klaw-lean4/klaw-lean4`로 돌립니다.

## 정리

- Lean을 몰라도 원문 대조 검토, 오탐 신고, 해석 모으기로 기여할 수 있습니다.
- 실행 중 LLM은 금지이며, 규칙 표 갱신안 도구도 LLM 없이 빈도표만으로 안을 냅니다.
- 승인과 병합은 사람 독점입니다. 에이전트는 사전 리뷰 코멘트까지만 합니다.
- 브랜치는 `develop` 기준 `dev/<카테고리>-<작업명>`, 이슈를 먼저 등록하고 PR은 `develop`으로 보냅니다.
- 원문 데이터, 인증키, 개인 경로는 절대 커밋하지 않습니다.
