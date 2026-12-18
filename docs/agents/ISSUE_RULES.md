# ISSUE_RULES.md — 이슈 분류, 리스 및 이관 규칙

`klaw-lean4/klaw-lean4`의 모든 작업은 추적 가능한 GitHub 이슈에서 시작합니다.

---

## 1. 미션 트랙 및 필수 라벨 체계

모든 이슈는 아래 4개 축의 라벨을 반드시 갖습니다.

| 축 | 허용 라벨 | 설명 |
|----|-----------|------|
| 미션 트랙 | `mission:M0`, `mission:M1`, `mission:M2`, `mission:M3`, `mission:M4` | `M0` 불변 명세·신뢰성, `M1` 법령 간 문제, `M2` 판결·해석 문제, `M3` 신규 입법·시행예정 문제, `M4` 국회 신규 발의안 문제 |
| 유형 | `type:bug`, `type:feat`, `type:spec`, `type:refactor`, `type:ops` | 작업 성격 |
| 상태 | `status:triage`, `status:ready`, `status:in-progress`, `status:blocked`, `status:review` | 현재 진행 상태 |
| 우선순위 | `priority:P0`, `priority:P1`, `priority:P2` | `P0` 즉시 대응(불변식/차단), `P1` 핵심 목표, `P2` 일반 개선 |

---

## 2. 작업 리스(Lease) 및 24시간 하트비트

여러 에이전트가 동일 이슈를 중복 작업하지 않도록 리스 프로토콜을 적용합니다.

1. **리스 획득(착수 시)**:
   - 이슈 `assignee` 지정
   - `status:in-progress` 라벨 부착
   - 착수 코멘트 작성(작업 계획, 대상 브랜치 `dev/<type>-<slug>`, 예상 완료 시점)
2. **24시간 하트비트(Heartbeat)**:
   - 작업 중 최소 24시간마다 진행 상황 코멘트 또는 연결 PR 커밋 활동을 유지합니다.
   - **자동 만료**: 24시간 이상 활동이 없으면 리스가 만료된 것으로 간주하고, `status:ready`로 복귀시켜 다른 에이전트가 인계할 수 있습니다.

---

## 3. 필수 이슈 본문 구조

```markdown
## 1. 문제 요약 및 미션 트랙
- Mission Track: M0 | M1 | M2 | M3 | M4
- 요약: (무엇이 잘못되었거나 필요한지 2~3줄)

## 2. 최소 재현 절차 (Minimal Repro)
- 입력 / 실행 명령
- 기대 출력 (Expected)
- 실제 출력 (Actual)

## 3. 영향 범위
- 소유 저장소 / 크레이트:
- 관련 불변식 (`INV-01`~`INV-10`) 및 실패 분류:

## 4. 완료 조건 (Acceptance Criteria)
- [ ] 근본 원인 해결
- [ ] 음성(Negative)·양성(Positive) 대조 테스트 추가 (`INV-10`)
- [ ] 관련 `klaw-gov` 게이트 통과
```

---

## 4. 레거시 이슈 인용 및 이관 규칙

- 기존 통합 저장소 이슈를 참조할 때는 반드시 **`klaw-lean4/klaw-lean4#N`** 형식으로 정확히 인용합니다.
- 새 이슈를 등록하기 전에 기존 오픈/클로즈 이슈를 검색하여 중복 생성을 방지합니다.
- 레거시 통합 이슈를 분할 이관할 때는 신규 이슈 본문에 원 레거시 이슈 링크를 명시합니다.
