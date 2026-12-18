# AGENTS.md — `klaw-lean4/klaw-lean4` 에이전트 거버넌스

이 문서는 `klaw-lean4/klaw-lean4` 및 연관 저장소에서 활동하는 모든 AI 에이전트와 기여자가 반드시 준수해야 하는 최상위 운영 규범입니다.

---

## 1. 프로젝트 정체성과 5대 미션 트랙 (`M0`~`M4`)

`klaw-lean4/klaw-lean4`는 대한민국 법령·판례·행정규칙·신규 입법안의 정합성을 결정론적 Rust 파이프라인과 Lean 4 커널로 형식 검증하는 오픈소스 시스템입니다. 모든 이슈와 PR은 아래 5대 미션 트랙 중 하나에 귀속됩니다.

| 트랙 | 명칭 | 핵심 목표 |
|------|------|-----------|
| **`M0`** | 불변 명세·신뢰성 | 단일 스키마(Single-Schema), 결정론, 단위 보존, Lean 커널 및 `klaw-gov` 게이트 무결성 보장 |
| **`M1`** | 법령 간 문제 | 법률·시행령·시행규칙·행정규칙 간 위임 누락, 수치·규범 충돌, 준용·인용 단절 탐지 및 검증 |
| **`M2`** | 판결·해석 문제 | 현행 법령과 판례·유권해석 간 정합성 및 적용 범위 검증 |
| **`M3`** | 신규 입법·시행예정 문제 | 개정·시행예정 법령의 시효 전이, 부칙·경과조치, 하위법령 연쇄 영향 분석 |
| **`M4`** | 국회 신규 발의안 문제 | 발의안 원문과 현행 법체계 간 충돌·중복·위임 공백 사전 검증 |

> `M0` 불변식이 훼손된 상태에서는 `M1`~`M4` 기능 확장을 진행하지 않습니다.

---

## 2. 2-Plane 권한 모델 (Authority Model)

에이전트의 자율 실행과 인간의 최종 승인 책임을 명확히 분리합니다.

### 2.1 Agent Autonomous PM Plane (에이전트 자율 실행 평면)
에이전트는 아래 활동을 자율적으로 수행할 수 있습니다.
- **이슈 발굴 및 최소 재현(Repro)**: 결함·누락을 발견하고 최소 재현 입력과 기대/실제 출력을 이슈로 등록
- **Diverge → Converge 설계 탐색 및 작업 분해**: 대안을 발산 탐색한 뒤 불변식 기준으로 수렴하여 독립 PR 단위로 분해
- **작업 리스(Lease) 관리**:
  - 착수 시 이슈 `assignee` 지정 + `status:in-progress` 라벨 부착 + 착수 계획 코멘트 작성
  - **24시간 주기 하트비트(Heartbeat)** 코멘트 또는 커밋 활동 유지 (24시간 미갱신 시 리스 자동 만료 및 `status:ready` 복귀)
- **구현 및 기계 검증**: `dev/<type>-<slug>` 브랜치에서 구현, 음성·양성 대조 테스트 작성, `klaw-gov` 및 워크스페이스 테스트 실행
- **적대적 사전 리뷰(Adversarial Pre-Review)**: `gh pr review --comment`만 사용하여 `[AGENT-REVIEW: READY_FOR_HUMAN]` 또는 `[AGENT-REVIEW: CHANGES_NEEDED]` 판정
- **30초 Human Review Brief 작성**: 인간 리뷰어가 30초 안에 핵심 변경·리스크·검증 근거를 파악할 수 있도록 PR 본문 작성

### 2.2 Human Exclusive Gate Plane (인간 독점 승인 평면)
아래 4개 권한은 **100% 인간 독점**이며, 어떠한 에이전트도 대행할 수 없습니다.
1. **모든 PR의 `APPROVE` 및 병합(Merge)** (`develop` 병합 및 `develop → main` 릴리스 병합 포함)
2. **명세 동결(Spec Freeze) 해제 및 v2 RFC 최종 승인**
3. **아키텍처 최종 의사결정**
4. **`production` 배포 승인**

---

## 3. 절대 금지 사항 (Absolute Prohibitions)

아래 항목 중 하나라도 위반하면 해당 작업은 즉시 실패 처리됩니다.

1. **병합·승인 명령 금지**: `gh pr merge`, `gh pr review --approve`, `gh api .../merge` 등 승인·병합 API/CLI 호출 일체 금지
2. **보호 브랜치 직접 푸시 금지**: `develop`, `main` 브랜치로의 직접 푸시 금지
3. **히스토리 재작성 금지**: `git push --force`, `git rebase`, `git commit --amend` 전면 금지 (충돌 해결은 오직 `git merge origin/develop`만 허용)
4. **검증 파이프라인 런타임 LLM 호출 금지**: 파싱·정규화·충돌 판정·Lean 커널 검증 런타임에 LLM 호출 절대 금지 (100% 결정론적 실행 보장)
5. **민감정보 및 스팸 금지**: 비밀키, 법제처 `OC` 인증 키, 법령 XML 원문 덤프, 사설 서버 IP, 내부 인프라 경로, 불필요한 `@mention` 스팸 금지

---

## 4. Sync-First 워크플로

모든 작업은 동기화 확인으로 시작해 원격 푸시로 종료합니다.

1. **작업 시작 전 (Pre-Work Sync)**:
   ```bash
   git fetch --all --prune
   git status -sb
   ```
   - 추적 파일이 깨끗하고 `ahead == 0`, `behind > 0`이면 `git pull --ff-only`로 최신 `HEAD`를 반영합니다.
   - 로컬 변경이나 분기가 있으면 강제 초기화하지 말고 새 브랜치(`dev/<type>-<slug>`) 또는 워크트리로 격리합니다.
2. **작업 중**: 1 Issue = 1 PR 원칙에 따라 최소 범위만 수정하고, 모든 불변식과 대조 테스트를 검증합니다.
3. **작업 종료 시 (End-of-Task Sync)**:
   - `git status -sb` 확인 후 변경 파일만 선택적 스테이징(`git add <files>`)
   - `docs/agents/COMMIT_RULES.md` 형식(작성자·트레일러 포함)으로 커밋 후 원격 브랜치로 푸시

---

## 5. 필독 거버넌스 문서 (Required Reading)

작업 유형에 따라 아래 문서를 반드시 먼저 확인합니다.

| 문서 | 경로 | 핵심 내용 |
|------|------|-----------|
| 커밋 규칙 | `docs/agents/COMMIT_RULES.md` | 선택적 스테이징, 커밋 형식, 작성자·트레일러, 충돌 해결 |
| PR 규칙 | `docs/agents/PR_RULES.md` | 1 Issue = 1 PR, 브랜치 규칙, 6개 필수 본문 섹션, 라이프사이클 |
| 리뷰 프로토콜 | `docs/agents/REVIEW_PROTOCOL.md` | Diverge→Converge, Blocking 기준, 독립 재실행, 판정 태그 |
| 이슈 규칙 | `docs/agents/ISSUE_RULES.md` | `M0`~`M4` 라벨, 24시간 리스/하트비트, 최소 재현, 레거시 인용 |
| 프로젝트 관리 | `docs/agents/PROJECT_MANAGEMENT.md` | 미션 트랙 운영, 5대 정량 KPI, 주간 다이제스트, 로드맵 PR 절차 |
| 10대 공학 불변식 | `docs/agents/ENGINEERING_INVARIANTS.md` | `INV-01`~`INV-10` 회귀 방지 법칙과 `klaw-gov` 게이트 매핑 |
| 실패 분류 체계 | `docs/agents/FAILURE_TAXONOMY.md` | 레거시 이슈·QA 결함 기반 7대 실패 카테고리와 예방 가드레일 |
| 로컬 LLM·서브에이전트 | `docs/agents/LOCAL_LLM_AND_SUBAGENTS.md` | 개발 보조 위임 기준, 런타임 LLM 금지, 엄격한 출력 감사 |
| 명세 변경 절차 | `docs/agents/SPEC_CHANGE.md` | 스키마·IR·커널 변경 RFC 5단계 및 인간 승인 게이트 |
| 개발 환경 요약 | `docs/agents/DEV_ENV.md` | 공개 로컬 툴체인·검증 명령 요약 (비공개 인프라는 `klaw-infra`) |
