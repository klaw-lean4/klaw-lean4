# COMMIT_RULES.md — 커밋 작성 및 히스토리 규칙

`klaw-lean4/klaw-lean4` 저장소의 모든 커밋은 추적 가능성, 결정론적 감사, 안전한 히스토리 관리를 위해 아래 규칙을 준수해야 합니다.

---

## 1. 선택적 스테이징 (Selective Staging)

- 커밋 전 반드시 `git status -sb`와 `git diff --stat`으로 변경 범위를 확인합니다.
- 현재 이슈와 직접 관련된 파일만 명시적으로 스테이징합니다.
  ```bash
  git add path/to/file1 path/to/file2
  ```
- **`git add .`, `git add -A`는 금지**합니다. 무관한 파일이나 임시 산출물, 환경 설정 파일이 섞여 들어가는 사고를 방지합니다.

---

## 2. 커밋 제목 형식

```text
type(scope): 한국어 요약 (#이슈)
```

- `scope`: 변경 대상 크레이트, 모듈, 또는 영역(예: `klaw-xml`, `klaw-resolve`, `docs/agents`, `ci`)
- `한국어 요약`: 무엇을 왜 바꿨는지 간결한 한국어로 작성
- `(#이슈)`: 연결된 이슈 번호 명시 (레거시 참조가 필요하면 본문에 `klaw-lean4/klaw-lean4#N` 병기)

### 허용 `type` 10종

| `type` | 용도 | 예시 |
|--------|------|------|
| `feat` | 새로운 기능 또는 미션 역량 추가 | `feat(klaw-verify): 시행예정 시효 전이 검증 추가 (#42)` |
| `fix` | 버그·오탐·미탐·회귀 수정 | `fix(klaw-xml): 윤년 날짜 경계 오파싱 수정 (#58)` |
| `refactor` | 외부 동작 변화 없는 구조 개선 | `refactor(klaw-store): 샤드 스테이징 헬퍼 분리 (#61)` |
| `spec` | 스키마·IR·계약·RFC 명세 변경 | `spec(schema): v2 조문 봉투 버전 필드 정의 (#70)` |
| `perf` | 성능·메모리·빌드 속도 최적화 | `perf(klaw-resolve): 준용 그래프 조회 캐시 개선 (#74)` |
| `test` | 단위·통합·음성/양성 대조 테스트 추가/보강 | `test(klaw-tables): 금액 단위 보존 대조 테스트 추가 (#79)` |
| `docs` | 문서·거버넌스 규칙·가이드 작성/수정 | `docs(agents): 10대 공학 불변식 문서 추가 (#12)` |
| `ci` | CI 워크플로·게이트·자동화 설정 | `ci(gov): 공허 통과 검사 게이트 워크플로 추가 (#83)` |
| `ops` | 운영 스크립트·배포 설정(공개 범위) | `ops(runner): 결정론적 환경 변수 검사 추가 (#88)` |
| `chore` | 툴체인·의존성 잠금 갱신 등 잡무 | `chore(deps): Cargo.lock 보안 패치 갱신 (#91)` |

---

## 3. 커밋 본문 (Body)

본문에는 다음 두 가지를 간결하게 기록합니다.
1. **근본 원인(Root Cause) 또는 변경 동기**: 증상이 아니라 원인을 명시
2. **검증한 불변식(Verified Invariants)**: 관련 `INV-01`~`INV-10` 항목과 실행한 테스트·게이트 결과 요약

---

## 4. 작성자(Author) 규칙

| 주체 | `user.name` | `user.email` |
|------|-------------|--------------|
| 인간 직접 커밋 | 저장소 소유자/기여자 이름 | GitHub noreply 이메일 (`<id>+<user>@users.noreply.github.com`) |
| 에이전트 커밋 | `<Harness> (klaw agent)` (예: `Codex (klaw agent)`) | 저장소 소유자의 GitHub noreply 이메일 |

### 금지 이메일
아래와 같은 봇·서비스 전용 이메일은 커밋 작성자로 사용할 수 없습니다.
- `noreply@anthropic.com`, `claude@anthropic.com`
- `copilot@github.com`
- `bot@...`, `*[bot]@users.noreply.github.com`

---

## 5. 필수 트레일러 (Required Trailers)

에이전트가 작성한 모든 커밋은 본문 하단에 아래 트레일러를 반드시 포함해야 합니다.

```text
Agent-Session: <session-or-run-id>
Verified-By: <실행한 검증 명령 또는 klaw-gov 게이트>
```

### 정본과 게이트 역할 분담 및 기푸시 커밋 수용 원칙

- **규범 정본과 검사 도구**: 커밋 작성자·트레일러 규범의 정본은 본 문서(§4~§5)입니다. `crates/klaw-tools/src/commit_authors.rs`의 `klaw-tools commit-authors --range <base..head>`는 §4의 공용·봇 이메일 차단을 검사하는 수동 CLI 도구이며, 현재 CI 워크플로·검사 스크립트(`scripts/check.sh`, `.github/workflows/ci.yml`, `.github/workflows/governance.yml`)에는 연결되어 있지 않습니다. 에이전트 커밋의 `Agent-Session`/`Verified-By` 트레일러 구비 여부는 `docs/agents/REVIEW_PROTOCOL.md`의 적대적 사전 리뷰에서 대조합니다(§4의 인간 직접 커밋은 에이전트 전용 트레일러 강제 대상이 아닙니다).
- **히스토리 불변 우선 및 수용 근거**: 이미 원격에 푸시되었거나 병합된 과거 커밋(예: `klaw-lean4/klaw-lean4#1019` 초기 커밋 `46b778b3`)에 에이전트 트레일러가 없는 경우, §7의 **히스토리 재작성 금지(`git commit --amend`, `git rebase`, `git push --force` 금지)**가 우선하므로 과거 커밋을 소급 개변하지 않습니다. 대신 후속 커밋에 정규 트레일러를 완비하고 PR 본문 `## 5. Verification Evidence`에 전체 검증 근거를 명시하는 것을 정식 수용 조건으로 합니다.

---

## 6. 보안·민감정보 커밋 금지

아래 내용은 어떠한 경우에도 커밋에 포함할 수 없습니다.
- 법제처 XML 원문 대량 덤프 및 `OC` 인증 키
- API 키, 토큰, 비밀번호, 개인 인증서
- 사설 서버 IP, 내부 인프라 경로, 비공개 호스트명·포트

---

## 7. 충돌 해결 규칙

- **`git rebase`, `git commit --amend`, `git push --force`는 전면 금지**합니다.
- 최신 `develop` 브랜치 반영 및 충돌 해결은 오직 **merge** 방식만 허용합니다.
  ```bash
  git fetch origin
  git merge origin/develop
  ```

---

## 8. 예시 비교

### 올바른 커밋 예시
```text
fix(klaw-tables): 역전 구간 및 금액 단위 침묵 합산 차단 (#104)

근본 원인:
- 범위 검증 시 시작값이 종료값보다 큰 역전 구간을 검사하지 않아 빈 구간이 통과함.
- 서로 다른 통화·배수 단위가 동일 수치 필드로 합산됨.

검증 불변식:
- INV-02 (단위 보존), INV-03 (공허 통과 금지), INV-10 (음성·양성 대조 테스트)

Agent-Session: run-2026-12-18-tables-01
Verified-By: cargo test -p klaw-tables; klaw-gov conservation-check
```

### 잘못된 커밋 예시
```text
update files
```
- `type(scope)` 누락, 이슈 번호 누락, 근본 원인·불변식·트레일러 누락으로 게이트 실패.
