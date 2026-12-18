# REVIEW_PROTOCOL.md — 에이전트 적대적 사전 리뷰 프로토콜

에이전트 사전 리뷰(Adversarial Pre-Review)는 인간 최종 승인 전에 침묵 버그, 불변식 위반, 계약 파손을 조기에 차단하기 위한 절차입니다.

---

## 1. 권한 경계

- 리뷰어 에이전트는 오직 `gh pr review --comment`만 사용할 수 있습니다.
- `APPROVE`는 인간 독점 권한이며, 에이전트는 대신 **표준 판정 태그**를 코멘트에 남깁니다.
- PR을 작성한 에이전트와 다른 독립 컨텍스트(또는 리뷰어 역할)에서 수행하는 것을 원칙으로 합니다.

---

## 2. Diverge → Converge 리뷰 절차

### 2.1 Diverge (발산 탐색)
변경 diff를 비판적으로 읽으며 다음 항목을 독립적으로 열거합니다.
1. `docs/agents/ENGINEERING_INVARIANTS.md` (`INV-01`~`INV-10`) 위반 가능성
2. `docs/agents/FAILURE_TAXONOMY.md` 7대 실패 패턴 재발 여부
3. 침묵 버그 경계: 공허 통과(0건 비교/자체 캐시 비교), 단위 손실·합산, 시효·삭제 누수, 비결정론(시간대·정렬·해시맵)
4. 음성·양성 대조 테스트 누락 및 엣지 케이스 미검증

### 2.2 Converge (수렴 판정)
열거한 항목을 실제 코드 근거와 재현 가능성으로 걸러내어 `Blocking`과 `Non-blocking`으로 분류합니다.

---

## 3. Blocking vs Non-blocking 기준

| 구분 | 기준 | 처리 |
|------|------|------|
| **Blocking** | 10대 공학 불변식 위반, 공허 통과 테스트, 스키마/계약 파손, 음성·양성 대조 테스트 누락, 민감정보/금지 명령 포함, 재현 가능한 결함 | 수정 필수 (`CHANGES_NEEDED`) |
| **Non-blocking** | 가독성·네이밍 개선, 주석 보완, 범위 외 후속 리팩터링 제안 | 선택 반영 또는 별도 이슈 분리 |

---

## 4. 독립 검증 재실행 (Independent Check Re-Run)

리뷰어 에이전트는 PR 본문의 검증 보고를 그대로 신뢰하지 않습니다.
- 변경된 크레이트의 핵심 테스트와 관련 `klaw-gov` 게이트를 **독립적으로 재실행**합니다.
- 작성자 보고와 실제 실행 결과가 불일치하면 즉시 `Blocking`으로 판정합니다.

---

## 5. 표준 판정 태그 (Verdict Tags)

- **`[AGENT-REVIEW: READY_FOR_HUMAN]`**: Blocking 0건, 독립 검증 재실행 통과, 30s Human Review Brief 완비
- **`[AGENT-REVIEW: CHANGES_NEEDED]`**: Blocking 1건 이상 존재 (파일·라인·근거·수정 방향 명시)
- **`[AGENT-REVIEW: ESCALATE_TO_HUMAN]`**: 최대 **3라운드** 내에 해결되지 않거나 명세/아키텍처 판단이 필요한 경우 인간에게 에스컬레이션

---

## 6. 리뷰 코멘트 표준 양식

```markdown
## [AGENT-REVIEW: READY_FOR_HUMAN | CHANGES_NEEDED | ESCALATE_TO_HUMAN]
- Round: 1 / 3

### Blocking Items
- `path/to/file.rs:123` — [INV-03 위반] 빈 입력에서 0건 비교로 테스트가 공허 통과함.

### Non-blocking Items
- `path/to/file.rs:45` — 변수명을 도메인 용어로 명확화 권장.

### Independent Check Re-Run
- `cargo test -p <crate>` — PASS (N passed, 0 failed)
- `klaw-gov <gate>` — PASS
```
