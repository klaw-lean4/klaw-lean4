# 기여 안내

이 문서는 **사람 기여자**를 위한 안내입니다. 법을 아는 분과 코드를 쓰는 분 모두 기여할 수 있고, Lean을 몰라도 됩니다. AI 에이전트가 따르는 규칙과 절차는 [AGENTS.md](AGENTS.md)와 [docs/agents/](docs/agents/README.md)에 따로 있습니다.

## Lean 없이 할 수 있는 일

- **발견 사항 검토**: 이슈 목록에서 `review` 라벨이 붙은 것을 골라, 원문과 비교해 "예/아니오"로 답합니다. 양식이 정해져 있어서 칸만 채우면 됩니다. 자세한 흐름은 [docs/REVIEW.md](docs/REVIEW.md)에 있습니다.
- **오탐 신고**: 도구가 모순이라고 했는데 원문을 보면 아닌 경우 "오탐 신고" 양식으로 알려 주세요. 확인되면 회귀 테스트로 남겨 같은 실수를 막습니다.
- **해석 모으기**: 한 문장이 여러 뜻으로 읽히면 Discussions에 글을 열어 주세요. 도구는 해석을 하나로 고르지 않고, 가능한 읽기를 모두 매개변수로 남깁니다.
- **아이디어**: 답이 열려 있는 개선 아이디어는 Discussions의 Ideas 범주에 올립니다. 여러 사람과 에이전트가 안을 낸 뒤 비교표로 좁히고, 고르는 것은 사람입니다.

근거는 공식 자료만 받습니다: 법령 원문, 판례, 헌재결정례, 법령해석례. 학설과 논문은 받지 않습니다. 법의 의도나 정책이 옳은지는 다루지 않습니다. 도구가 내는 것은 "이 두 조문을 함께 지킬 수 있는가" 같은 사실입니다.

## 코드 기여

### 꼭 지킬 것

이 다섯 가지는 사람과 에이전트가 같습니다. 정확한 문구는 [AGENTS.md](AGENTS.md) "반드시 지킬 규칙"에 있습니다.

1. 실행 파이프라인(원문 → 파서 → IR → Lean)에 LLM을 넣지 않습니다.
2. 모순이라는 주장은 Lean 정리로만 합니다. 문법이 못 읽은 문장은 "형식화 실패"로 셉니다.
3. 해석이 갈리면 고르지 않고 모든 읽기를 매개변수로 남깁니다.
4. 공식 자료만 씁니다.
5. 발견은 사실만 적고, 등급을 부풀리지 않습니다.

### 순서

1. **이슈 먼저**: 버그 수정과 기능 추가는 이슈를 먼저 엽니다. 현상(재현 입력과 원문 인용), 원인 위치, 개선 방향을 적고, 작업을 시작할 때 자기를 담당자로 지정합니다. 다른 사람이 맡은 이슈는 건드리지 않습니다.
2. **브랜치**: `develop`에서 분기해 `dev/<카테고리>-<작업명>`으로 만듭니다(예: `dev/feat-...`, `dev/fix-...`, `dev/docs-...`, `dev/refactor-...`, `dev/test-...`, `dev/chore-...`).
   ```bash
   git fetch origin develop
   git switch -c dev/fix-<작업명> origin/develop
   ```
3. **커밋**: 자기 이름과 본인의 GitHub noreply 이메일(`<ID>+<GitHub 아이디>@users.noreply.github.com`, GitHub Settings → Emails에서 확인)로 커밋합니다. `noreply@users.noreply.github.com`은 실제 외부 계정 `noreply`에 귀속되므로 쓰지 않습니다. 공용 서버에서는 저장소 설정이 아니라 자기 `~/.gitconfig`에 둡니다.
4. **검사**: `scripts/check.sh`를 돌려 마지막 줄이 `CHECK OK`인지 봅니다. CI도 같은 스크립트를 돌립니다. 이 스크립트는 Rust + Lean 단일 스택 검사로, 허브 Rust 워크스페이스(`crates/`)의 빌드와 시험, Lean 커널 빌드와 공리 감사, 견본 끝-끝 검증을 함께 돌립니다(파이썬은 쓰지 않습니다). 허브 크레이트(`klaw-build`, `klaw-emit`, `klaw-tools`)만 고칠 때는 `cargo test --locked -p <크레이트>`로 빠르게 확인한 뒤 `scripts/check.sh`로 전체를 검증합니다. 허브 크레이트의 버그를 고칠 때는 최소 재현을 해당 크레이트의 시험(단위 시험 또는 `crates/<크레이트>/tests/` 통합 시험)에 회귀 시험으로 넣습니다. 개별 단계 크레이트는 분할 저장소(`klaw-spec`, `klaw-ingest`, `klaw-parser`, `klaw-verify`, `klaw-store`, `klaw-web`, `klaw-infra`)에서 관리하므로 해당 변경은 각 소유 저장소에 PR로 보냅니다.
5. **PR**: `develop`으로 보냅니다. 본문은 PR 양식을 따르고 `Fixes #번호`로 이슈를 잇습니다. `main`에는 `develop`에서만 반영합니다.

### 리뷰

- 다른 사람의 PR을 리뷰해 주시면 큰 도움이 됩니다. **권장**이며, 내 PR을 올리는 조건은 아닙니다. 사람이 자기 PR을 위해 부리는 에이전트도 같습니다.
- 리뷰를 남길 때는 [docs/agents/REVIEW_PROTOCOL.md](docs/agents/REVIEW_PROTOCOL.md) 절차를 따르고, 지적마다 차단(머지 전에 꼭 고칠 것)인지 비차단인지 적어 주세요. 끝내는 규칙은 [AGENTS.md](AGENTS.md) "리뷰를 끝내는 조건"에 있습니다.
- 에이전트가 단 리뷰에는 끝에 에이전트 서명이 붙습니다. 서명이 없는 글은 사람의 글로 읽습니다.

### 머지

- `develop`으로 가는 PR은 [AGENTS.md](AGENTS.md) "develop 자동 머지" 조건(CHECK OK와 CI 통과, 독립 Approve, 남은 변경 요청 없음)을 채우면 합쳐집니다.
- Lean 커널, 공리 감사, CI 설정, `scripts/check.sh`, 규칙 문서(`AGENTS.md`, `CLAUDE.md`, `CONTRIBUTING.md`)를 건드리는 PR은 사람 한 명의 승인이 더 있어야 합니다.
- `main`은 사람이 합칩니다.

### Dependabot 보안 업데이트

버전 업데이트는 `.github/dependabot.yml`의 `target-branch: develop`과 그룹 설정(codeql-action 3종, sha2·md-5)을 따라 `develop`으로 열립니다. 그러나 보안 업데이트 PR은 이 설정을 따르지 않고 항상 기본 브랜치(`main`)로 열리며, 결합 범프가 쪼개져 열릴 수도 있습니다. `main` 대상 PR은 release-gate에서 실패하므로 그대로 병합하지 않습니다.

보안 업데이트 PR이 열리면 다음 순서로 `develop` 통합 PR을 만듭니다.

1. `develop`에서 `dev/ci-<이슈번호>-dependabot-integrate` 브랜치를 만듭니다.
2. 쪼개진 범프를 한 브랜치에 모두 적용합니다. codeql-action은 init·autobuild·analyze를 같은 SHA로, sha2·md-5는 같은 digest 세대로 함께 올립니다. 액션은 전체 커밋 SHA로, 베이스 이미지는 다이제스트로 고정합니다(INV-08).
3. `Cargo.lock`을 함께 갱신하고 `cargo test --locked --workspace`로 컴파일·시험을 확인합니다. 베이스 이미지를 올렸으면 새 다이제스트로 실제 실행해 패키지 설치가 되는지 확인합니다.
4. 통합 PR 본문에 원래 보안 업데이트 PR 번호를 모두 적고, 통합 PR이 병합되면 원래 PR들을 닫습니다.

### 커밋하지 않는 것

- 법령 원문 데이터(law.go.kr XML, 스냅샷, 빌드 결과)
- 인증키(OC), 토큰, 웹훅 주소
- 실제 이메일, 로컬 경로, 기기 이름, 서버 주소와 계정

저장소는 공개입니다. 이슈와 PR 본문, 댓글에도 위 값을 쓰지 말아 주세요.

### 멘션

사람은 백틱(`` `login` ``)이나 이름으로 씁니다. 그 사람만 내릴 수 있는 결정(머지 승인 등)을 부탁할 때만 PR·이슈마다 한 번 멘션합니다.

## Lean 코드

- `sorry`, `admit`, `native_decide`, 새 `axiom`은 쓰지 않습니다. `scripts/check.sh`와 빌드 중 공리 감사(`#audit_axioms`)가 막습니다.
- `opaque`는 `lean/KLawC/Core/OpenTexture.lean`에서만 씁니다. 불확정 개념을 해석하지 않은 채 두는 곳입니다.
- 일반 정리는 손으로 한 번 증명하고, 생성 코드는 그 정리를 적용만 합니다.
- 아직 사람의 확인이 필요한 진술 옆에는 `-- REVIEW: #이슈번호`를 남깁니다. 번호 없는 REVIEW 태그는 검사에서 걸립니다.

## 라이선스

기여한 코드와 문서는 저장소의 [Apache License 2.0](LICENSE)으로 들어옵니다(제5조). 따로 서명할 문서는 없습니다. 제3자 저작물의 고지는 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)에 있습니다.
