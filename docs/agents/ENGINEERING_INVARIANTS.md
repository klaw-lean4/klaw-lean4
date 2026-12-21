# ENGINEERING_INVARIANTS.md — 10대 공학 불변식 (Anti-Regression Laws)

이 문서는 `klaw-lean4/klaw-lean4`에서 어떠한 경우에도 타협할 수 없는 **10대 회귀 방지 불변식(`INV-01`~`INV-10`)**을 정의합니다. 모든 PR은 관련 불변식을 기계적 게이트(`klaw-gov`)로 검증해야 합니다.

---

## 1. 10대 불변식 요약표

| ID | 불변식 | 기계적 강제 게이트 | 대표 레거시 이슈 |
|----|--------|--------------------|------------------|
| `INV-01` | 단일 스키마 (Single-Schema) | `klaw-gov schema-check` | `klaw-lean4/klaw-lean4#851`, `#856`, `#870` |
| `INV-02` | 단위 보존 (Unit & Count Conservation) | `klaw-gov conservation-check` | `klaw-lean4/klaw-lean4#822`, `#825` |
| `INV-03` | 공허 통과 금지 (No Vacuous Pass) | `klaw-gov vacuous-pass-check` | `klaw-lean4/klaw-lean4#955`, `#956`, `#784` |
| `INV-04` | 봉투 불변 (Envelope Immutability) | `klaw-gov envelope-check` | `klaw-lean4/klaw-lean4#839`, `#860` |
| `INV-05` | 문맥 가림 금지 (No Context Shadowing) | `klaw-gov context-scope-check` | `klaw-lean4/klaw-lean4#839`, `#859` |
| `INV-06` | 결정론·달력 검증 (Determinism & Calendar Validity) | `klaw-gov determinism-check` | `klaw-lean4/klaw-lean4#929`, `#860` |
| `INV-07` | 원자적 스테이징·동기화 등급·0건 잔재 정리 (Atomic Staging, Sync Tiers & Zero-Stale Cleanup) | `scripts/check.sh` (`INV-07` 손상·원자 전환 대조 테스트; `klaw-gov atomic-staging-check` 미구현) | `klaw-lean4/klaw-lean4#915`, `#796`, `#822`, `#1054`, `#1061` |
| `INV-08` | 공급망 고정 (Supply-Chain Pinning) | `klaw-gov supply-chain-check` | `klaw-lean4/klaw-lean4#921`, `#833` |
| `INV-09` | 문서 경로 실재 (Document Path Existence) | `klaw-gov doc-path-check` | `klaw-lean4/klaw-lean4#781`, `#789` |
| `INV-10` | 음성·양성 대조 테스트 (Positive & Negative Control Tests) | `klaw-gov control-test-check` | `klaw-lean4/klaw-lean4#873`, `#859` |

---

## 2. 불변식별 상세 규칙

### `INV-01` 단일 스키마 (Single-Schema)
- **불변 조건**: 모든 파이프라인 단계, 산출물(JSON/IR/샤드), 스토어는 단일 정규 스키마를 공유하며 임의의 ad-hoc 필드 분기나 암묵적 타입 대체를 금지합니다.
- **침묵 버그 위험**: 하위 소비자가 누락 필드를 기본값으로 오독하거나 레코드·리포트 간 스키마 드리프트가 발생합니다.
- **게이트**: `klaw-gov schema-check` | **근거**: `klaw-lean4/klaw-lean4#851`, `#856`, `#870`

### `INV-02` 단위 보존 (Unit & Count Conservation)
- **불변 조건**: 조·항·호·목·별표·부칙의 개수와 금액·기간·비율 단위는 수집·파싱·정규화·표 변환 과정에서 침묵 합산, 이중 계수, 유실, 변질되어서는 안 됩니다.
- **침묵 버그 위험**: 서로 다른 금액 단위가 합산되거나 링크·조문이 이중 계수되어 정합성 판정이 왜곡됩니다.
- **게이트**: `klaw-gov conservation-check` | **근거**: `klaw-lean4/klaw-lean4#822`, `#825`

### `INV-03` 공허 통과 금지 (No Vacuous Pass)
- **불변 조건**: 0건 비교, CPU 결과끼리 비교하는 GPU parity 테스트, 자체 캐시를 비교하는 0-Diff 게이트, 빈 입력으로 테스트/게이트가 통과하는 것을 금지합니다.
- **침묵 버그 위험**: 실제 검증이 한 번도 수행되지 않았는데도 CI가 녹색(PASS)을 보고합니다.
- **게이트**: `klaw-gov vacuous-pass-check` | **근거**: `klaw-lean4/klaw-lean4#955`, `#956`, `#784`

### `INV-04` 봉투 불변 (Envelope Immutability)
- **불변 조건**: 원문 메타데이터, 식별자, 시효, 판본 정보가 담긴 봉투(Envelope)는 하위 분석 단계에서 임의로 변조하거나 덮어쓸 수 없습니다.
- **침묵 버그 위험**: 구판·보조문서·시행 전 법령의 식별 정보가 현행 법령으로 오인됩니다.
- **게이트**: `klaw-gov envelope-check` | **근거**: `klaw-lean4/klaw-lean4#839`, `#860`

### `INV-05` 문맥 가림 금지 (No Context Shadowing)
- **불변 조건**: 단서, 예외, 부칙, 삭제된 호·목, 시행 전(`future`) 및 만료(`expired`) 조문이 본문 판정을 침묵 가림하거나 누수해서는 안 됩니다.
- **침묵 버그 위험**: 삭제된 조항이나 미시행 부칙이 현행 규범 충돌로 오탐되거나, 반대로 단서 예외가 무시됩니다.
- **게이트**: `klaw-gov context-scope-check` | **근거**: `klaw-lean4/klaw-lean4#839`, `#859`

### `INV-06` 결정론·달력 검증 (Determinism & Calendar Validity)
- **불변 조건**: 시간대, 로케일, 해시맵 반복 순서, 실행자 `HOME` 환경에 무관하게 동일 입력은 비트 단위로 동일한 출력을 생성해야 하며, 모든 날짜는 유효한 달력 날짜로 엄격히 검증합니다.
- **침묵 버그 위험**: 실행 머신이나 실행 시각에 따라 정렬·시효 판정 결과가 달라집니다.
- **게이트**: `klaw-gov determinism-check` | **근거**: `klaw-lean4/klaw-lean4#929`, `#860`

### `INV-07` 원자적 스테이징·동기화 등급·0건 잔재 정리 (Atomic Staging, Sync Tiers & Zero-Stale Cleanup)
- **불변 조건**: 산출물, 샤드, 색인, 캐시, 원격 배포물 교체는 동일 부모 디렉터리 내 고유 임시 파일(`create_new`) 스테이징(`flush` + `close`) 후 `rename`으로 원자 전환하며, 0건/삭제 대상의 이전 잔재나 스테일 `.tmp`가 남아서는 안 됩니다. 디스크 동기화(`fsync`)는 아래 3등급 계약을 따릅니다.
  - **등급 A (내구성 커밋 지점 — 매니페스트, `klaw-store` 세대 파일·`seal`·`CURRENT`, 최종 산출물)**: 파일 `sync_all` → `close` → `rename` → 부모 디렉터리 `sync_all`을 모두 수행합니다. 표본 해시(`seal.rs`)나 비가역 포인터(`CURRENT`)가 의존하는 파일은 등급 B·C로 낮출 수 없습니다.
  - **등급 B (불변 내용주소 1키-1파일 해시봉투 캐시)**: 파일 경로에 코드·옵션·입력 해시 전 축이 포함되고(고정 파일명 덮어쓰기 금지) 모든 로드 경로가 전체 페이로드 암호화 해시(`SHA-256`) 봉투를 선검증해 불일치 시 안전 Miss·퇴거하는 캐시에 한해 파일·디렉터리 `sync_all`을 생략하고 `create_new tmp` → `flush` → `close` → `rename`만 수행할 수 있습니다. 이때 봉투 검증은 페이로드 자기일관성(페이로드와 그 해시의 일치) 확인만으로는 부족하며, 봉투에 담긴 코드·옵션·입력 해시 전 축을 로드 시 기대 키 축과 대조해 모두 일치할 때만 Hit로 인정해야 합니다(다른 입력의 유효한 봉투가 이 경로에 놓인 순서 역전·구 파일 부활도 기대 키 불일치로 Miss·퇴거). 해시 봉투가 없는 캐시에는 등급 B 적용을 금지합니다.
  - **등급 C (매니페스트 확정 재빌드 가능 버킷군)**: 고정 버킷 파일군은 전체 버킷 `flush+close+rename` 완료 → 배치 동기화(`Linux syncfs` + 부모 디렉터리 `sync_all`) → 등급 A 매니페스트 커밋 순서를 엄격히 지키며, 재개·조회·스킵 전 경로에서 매니페스트의 전체 파일 `SHA-256`(또는 레코드 전체 페이로드 `SHA-256`)을 실바이트 대조해야 합니다(`mtime/size` 또는 경계 길이 단독 스킵 금지).
- **침묵 버그 위험**: 해시 봉투 없는 등급 B 적용, 고정 버킷에서의 구 파일 부활·비해시 존재 확인만으로 하는 스킵, 등급 C 순서 역전, 또는 `klaw-store` 표본 검증 세대 파일의 미동기화로 손상·구버전 데이터가 정상 Hit/서빙으로 둔갑합니다.
- **게이트 (규범 요구)**: 원자 전환·동기화 등급을 구현하는 각 크레이트는 `INV-07`/`INV-10` 4종 손상·절단·비순차 플러시 대조 단위 테스트를 갖추어야 하며, 이는 `scripts/check.sh`의 워크스페이스 테스트로 실행됩니다. 이는 현행 전 크레이트 커버리지가 이미 갖춰졌다는 주장이 아니라 규범적 요구이며, 미비한 크레이트는 보강 대상입니다. — *(참고: 기존 표기된 `klaw-gov atomic-staging-check` CLI 서브커맨드는 현재 미구현 상태이므로 `INV-09`에 따라 미구현임을 명시하며, 정적 검사기 신설 전까지 위 규범 요구와 리뷰 프로토콜로 강제함)* | **근거**: `klaw-lean4/klaw-lean4#915`, `#796`, `#822`, `#1054`, `#1061`

### `INV-08` 공급망 고정 (Supply-Chain Pinning)
- **불변 조건**: Rust/Cargo, Lean/Lake, Python/Node 의존성과 툴체인 버전은 lockfile(`Cargo.lock`, `lake-manifest.json`, `rust-toolchain.toml`, `lean-toolchain`)과 해시로 엄격히 고정합니다.
- **침묵 버그 위험**: 무고지 업스트림 변경으로 빌드 재현성이 깨지거나 보안 취약점이 유입됩니다.
- **게이트**: `klaw-gov supply-chain-check` | **근거**: `klaw-lean4/klaw-lean4#921`, `#833`

### `INV-09` 문서 경로 실재 (Document Path Existence)
- **불변 조건**: 문서, 에이전트 규칙, 스킬, 템플릿에 기재된 모든 저장소 내부 경로와 명령어는 실제 파일 및 엔트리포인트와 일치해야 합니다.
- **침묵 버그 위험**: 존재하지 않는 경로나 구버전 명령어를 에이전트가 참조하여 작업이 실패합니다.
- **게이트**: `klaw-gov doc-path-check` | **근거**: `klaw-lean4/klaw-lean4#781`, `#789`

### `INV-10` 음성·양성 대조 테스트 (Positive & Negative Control Tests)
- **불변 조건**: 모든 버그 수정과 규칙 추가는 탐지해야 할 **양성(Positive)** 케이스와 오탐하지 말아야 할 **음성(Negative)** 대조 케이스를 반드시 쌍으로 포함합니다.
- **침묵 버그 위험**: 과잉 탐지(오탐 폭발)나 과소 탐지(미탐 회귀)가 CI를 통과합니다.
- **게이트**: `klaw-gov control-test-check` | **근거**: `klaw-lean4/klaw-lean4#873`, `#859`
