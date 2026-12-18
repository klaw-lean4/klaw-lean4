# DEV_ENV.md — 공개 개발 환경 요약

---

## 1. 공개 범위 안내

이 문서는 `klaw-lean4/klaw-lean4` 공개 저장소 기여자와 에이전트를 위한 **표준 로컬 개발 환경 요약**만 다룹니다.
- 서버 접속 정보, 배포 토폴로지, 내부 스토리지·백업·운영 비밀 설정 등 비공개 인프라 세부 사항은 비공개 저장소 **`klaw-infra`**에서 관리합니다.

---

## 2. 필수 툴체인 (Toolchain)

모든 툴체인 및 의존성 버전은 저장소 루트의 고정 파일(`rust-toolchain.toml`, `lean-toolchain`, `Cargo.lock`, `lake-manifest.json`)을 단일 진실 공급원(SSOT)으로 따릅니다(`INV-08`).

### 필수 도구
- **Rust**: `cargo`, `rustfmt`, `clippy` (`rustup`으로 `rust-toolchain.toml` 버전 자동 적용)
- **Lean 4**: `elan`, `lake` (`elan`으로 `lean-toolchain` 버전 자동 적용)
- **Git + GitHub CLI**: `git`, `gh`

### 선택적 보조 도구
- **Python 3**: 보조 검증·분석 스크립트 실행 시
- **Node.js**: `klaw-web` 프런트엔드 작업 시

---

## 3. 표준 로컬 검증 명령

```bash
# 1. Rust 워크스페이스 빌드 및 테스트
cargo test --workspace

# 2. Lean 4 커널 및 이론 검증
lake build

# 3. 거버넌스 불변식 게이트 실행
klaw-gov check
```

---

## 4. 환경 변수 및 보안·결정론 주의사항

- **외부 API 인증 키**: 법제처 API 인증 키(`OC` 등)는 로컬 환경 변수 또는 `.gitignore`에 등록된 `.env` 파일로만 주입하며, **절대 Git에 커밋하지 않습니다.**
- **결정론적 테스트 환경 (`INV-06`)**: 모든 단위·회귀 테스트는 외부 네트워크, 시스템 시계, 실행자 `HOME` 디렉터리의 로컬 파일에 의존하지 않는 고정 픽스처로 실행되어야 합니다(`klaw-lean4/klaw-lean4#803`).
