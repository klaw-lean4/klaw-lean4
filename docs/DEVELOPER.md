# 개발자 및 로컬 재현 가이드

이 문서는 `klaw-lean4` 메인 허브 저장소를 로컬에서 빌드·검증하거나 모듈형 하위 저장소와 함께 개발하는 기여자를 위한 기술 안내서입니다. 프로젝트 개요와 검증 결과는 [README.md](../README.md)를 참고하세요.

## 1. 실행 환경 및 사전 조건

- **권장 OS**: Linux (`x86_64`)
- **도구 체인**: Rust `1.100.1` (`rust-toolchain.toml`), Lean 4 `v4.35.0` (`lean/lean-toolchain`, `pilot/lean-toolchain`)
- **오프라인 실행 범위**: `tests/samples/` 가상 법령 견본, `cargo test --locked --workspace`, Lean 4 커널 빌드(`lake build`), `scripts/check.sh`는 외부 API 키나 DB 없이 오프라인으로 실행됩니다.
- **실제 코퍼스 실행**: 법제처(`law.go.kr`) Open API 인증키(`KLAW_OC`) 또는 열린국회정보 OpenAPI 인증키(`KLAW_ASSEMBLY_KEY`)를 환경변수 또는 `--*-file` 옵션으로 주입해 `klaw-ingest` 수집기를 실행합니다.

## 2. 빠른 빌드 및 전체 검증

```bash
git clone https://github.com/klaw-lean4/klaw-lean4.git
cd klaw-lean4

# 1) 고정된 기능 저장소 바이너리 설치 (repos.lock.json 기준)
bash scripts/install-deps.sh
export PATH="$PWD/.klaw-bin/bin:$PATH"

# 2) Rust 워크스페이스 빌드 및 테스트
cargo build --locked --workspace
cargo test --locked --workspace

# 3) Lean 4 커널 빌드 및 독립 공리 감사
(cd lean && lake build && lake env leanchecker --fresh KLawC)
(cd pilot && lake build)

# 4) README 계약·링크·민감정보 검사
cargo run --locked --bin klaw-tools -- readme-sync check --root .

# 5) 매니페스트·잠금·git 의존성 고정 검사 (#921)
cargo run --locked --bin klaw-tools -- supply-chain-check --root .

# 6) 통합 검증 게이트
bash scripts/check.sh
```

### 컨테이너 실행

```bash
docker build -t klaw-lean4 .
docker run --rm klaw-lean4 bash scripts/check.sh
```

## 3. 저장소 구조

| 경로 | 역할 |
|---|---|
| `crates/klaw-build` | 파이프라인 오케스트레이터 |
| `crates/klaw-emit` | Lean 4 모듈 및 샤드 생성기 |
| `crates/klaw-tools` | `readme-sync`, `compare-build`, 거버넌스 보조 CLI |
| `lean/` | `KLawC` Lean 4 증명 커널 (`Core/`, `Theories/`, `Audit.lean`, `Examples/Yaksa.lean`) |
| `pilot/` | 헌법·국회법 의결 정족수 시범판 및 실제 탄핵 표결 5건 증명 |
| `repos.lock.json` | 하위 기능 저장소(`klaw-spec`, `klaw-ingest`, `klaw-parser`, `klaw-verify`, `klaw-store`, `klaw-web`) 버전 고정 파일 |
| `AGENTS.md`, `docs/agents/` | 에이전트·커밋·PR·불변식(`INV-01`~`INV-10`) 정본 규범 |
| `SPEC.md`, `MIGRATION.md` | 메인 허브 인터페이스 계약 및 리포 분할 이력 |

## 4. 기여 및 PR 규칙

- 모든 변경은 `develop` 기준 기능 브랜치(`dev/<type>-<slug>`)에서 작업하고 `develop`을 대상으로 PR을 엽니다.
- `main`과 `develop` 브랜치는 `human-review-required` 규칙셋으로 보호되며, CI(`check`, `governance`) 통과와 사람 검토자의 승인이 필수입니다.
- 상세 규칙은 [CONTRIBUTING.md](../CONTRIBUTING.md), [AGENTS.md](../AGENTS.md), [docs/agents/PR_RULES.md](agents/PR_RULES.md)를 따릅니다.
