# PR_RULES.md — Pull Request 규칙 및 라이프사이클

`klaw-lean4/klaw-lean4`의 모든 코드·명세·문서 변경은 Pull Request(PR)를 통해서만 반영됩니다.

---

## 1. 기본 원칙

- **1 Issue = 1 PR**: 하나의 PR은 하나의 이슈와 단일 책임만 다룹니다.
- **브랜치 명명 규칙**: `dev/<type>-<slug>`
  - 예: `dev/fix-xml-date-boundary`, `dev/feat-m3-effective-date`, `dev/docs-agent-governance`
- **기본 대상 브랜치**: `develop` (`main`으로 직접 PR 생성 금지)

---

## 2. 필수 PR 본문 6개 섹션

모든 PR 본문은 아래 6개 섹션을 빠짐없이 포함해야 합니다.

```markdown
## 1. Issue & Mission
- Issue: Closes #<이슈번호> (레거시 참조: klaw-lean4/klaw-lean4#<번호> 또는 None)
- Mission Track: M0 | M1 | M2 | M3 | M4

## 2. 30s Human Review Brief
- 무엇을 바꿨는지 (1~2줄)
- 핵심 리스크 및 트레이드오프 (1~2줄)
- 인간 리뷰어가 집중 확인할 파일/라인 (1줄)

## 3. Spec Impact
- None (또는 변경된 스키마/IR/CLI/계약 문서 및 RFC 링크)

## 4. Silent-Bug Checklist
- [ ] INV-01 단일 스키마 위반 없음
- [ ] INV-02 조/항/호/목 및 금액·기간 단위 보존 확인
- [ ] INV-03 공허 통과(0건 비교, 자체 캐시 비교, 빈 입력 통과) 없음
- [ ] INV-04~05 봉투 불변 및 단서·부칙·삭제·시효 문맥 가림/누수 없음
- [ ] INV-06 결정론(시간대·정렬·달력 유효성) 확인
- [ ] INV-10 음성(Negative)·양성(Positive) 대조 테스트 쌍 포함

## 5. Verification Evidence
- 실행 명령: `cargo test --workspace`, `klaw-gov ...`
- 실행 결과 요약: 통과/실패 건수 및 핵심 출력

## 6. Security / Mention Clean
- [ ] 비밀키, OC 키, 법령 XML 원문 덤프 미포함
- [ ] 사설 서버 IP, 내부 인프라 경로, 비공개 호스트명·포트 미포함
- [ ] 불필요한 `@mention` 스팸 미포함
```

### 정본과 거버넌스 게이트 정합성 및 소급 적용 기준

- **정본과 기계 게이트 검증 범위**: 필수 6개 섹션 헤더(`## 1. Issue & Mission` ~ `## 6. Security / Mention Clean`)와 정준 순서, 각 섹션의 실질 내용, 평문 이슈 연결(`Fixes`/`Closes`/`Refs #<번호>`), 미션 트랙 라벨 허용 5종(`mission:M0-spec`, `mission:M1-statute`, `mission:M2-judgment`, `mission:M3-enacted`, `mission:M4-bill`) 규격은 본 문서 §2가 규범 정본이며, `.github/workflows/governance.yml`이 실행하는 `crates/klaw-tools/src/pr_check.rs`(`klaw-tools pr-check --event`)가 이 중 기계 검증 가능한 계약을 강제합니다. PR 본문의 `Mission Track:` 줄 존재·값과 라벨-본문 대응은 현재 `pr-check`가 검사하지 않으므로 리뷰에서 대조합니다.
- **게이트 도입 이전 병합본 수용 근거**: `pr-check` 기계 게이트 도입(`klaw-lean4/klaw-lean4#1073`) 이전에 병합된 과거 PR(예: `klaw-lean4/klaw-lean4#1019`, 2026-12-19 병합)의 구 헤더 양식은 병합 기록 보존 원칙에 따라 당시 상태로 수용하며, 이후 개설·갱신되는 모든 PR은 예외 없이 §2 및 `pr-check` 게이트를 통과해야 합니다.

---

## 3. PR 라이프사이클

```text
1. dev/<type>-<slug> 푸시 및 develop 대상 PR 생성
        ↓
2. CI 및 klaw-gov 기계 게이트 통과
        ↓
3. Agent Pre-Review (독립 리뷰어 에이전트, --comment 전용, 최대 3라운드)
   - [AGENT-REVIEW: CHANGES_NEEDED] → 수정 후 재검증
   - [AGENT-REVIEW: READY_FOR_HUMAN] → 인간 리뷰 대기열 전환
   - 3라운드 초과 미해결 → [AGENT-REVIEW: ESCALATE_TO_HUMAN]
        ↓
4. Human Review & Merge (100% 인간 독점 APPROVE 및 병합)
```

### 거버넌스 게이트(`pr-check`) 정본 대조 및 게이트 도입 이전 병합본 수용 원칙

- **규범 정본과 기계 게이트 검증 범위**: PR 본문 필수 6개 영문 섹션 헤더(`## 1. Issue & Mission` ~ `## 6. Security / Mention Clean`)와 정준 순서, 각 섹션의 실질 내용(미체크 템플릿 체크박스·HTML 주석·코드펜스 우회 차단), 평문 이슈 연결(`Fixes`/`Closes`/`Refs #<번호>`), 미션 트랙 라벨 허용 5종(`mission:M0-spec`, `mission:M1-statute`, `mission:M2-judgment`, `mission:M3-enacted`, `mission:M4-bill`) 규격은 본 문서 §2가 규범 정본이며, `.github/workflows/governance.yml`이 실행하는 `crates/klaw-tools/src/pr_check.rs`(`klaw-tools pr-check --event`)가 이 중 기계 검증 가능한 계약을 강제합니다. PR 본문의 `Mission Track:` 줄 존재·값과 라벨-본문 대응은 현재 `pr-check`가 검사하지 않으므로 리뷰에서 대조합니다.
- **게이트 도입 이전 병합본 수용 근거**: `pr-check` 기계 게이트 도입(`#1073`) 이전에 구 템플릿(`## Summary` / `## Changes` / `## Verification` 등)으로 병합된 초기 PR(예: `#1032`, 2026-12-19 병합 — 당시 본문에 `Human Review Brief`·`Spec Impact` 절 미포함)은 이미 병합된 기록의 히스토리를 재작성하지 않는 원칙(`AGENTS.md` §3 절대 금지 사항 3 "히스토리 재작성 금지" — `git push --force`/`git rebase`/`git commit --amend` 금지, 충돌 해결은 `git merge origin/develop`만 허용; `COMMIT_RULES.md` §7 "충돌 해결 규칙")에 따라 소급 수정하지 않고 당시 검증 결과 및 후속 추적 이슈(`#1159` 등)로 수용합니다. `#1073` 이후 개설·갱신되는 모든 PR(`develop`, `main`, `dev/**` 대상)은 예외 없이 §2 6개 섹션과 `pr-check` 게이트를 통과해야 합니다.

---

## 4. 릴리스 병합 (`develop` → `main`)

- `develop`에서 `main`으로의 릴리스 병합은 **오직 인간만** 수행합니다.
- 병합 방식은 **merge-commit**만 허용합니다(squash/rebase 병합 금지).

---

## 5. 절대 금지 명령

에이전트는 아래 명령이나 동등한 API 호출을 절대 실행할 수 없습니다.
- `gh pr merge`
- `gh pr review --approve`
- `gh api repos/.../pulls/.../merge`
- `git push origin develop` / `git push origin main`
- `git push --force`
