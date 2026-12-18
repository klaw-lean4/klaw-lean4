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
| `INV-07` | 원자적 스테이징·0건 잔재 정리 (Atomic Staging & Zero-Stale Cleanup) | `klaw-gov atomic-staging-check` | `klaw-lean4/klaw-lean4#915`, `#796`, `#822` |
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

### `INV-07` 원자적 스테이징·0건 잔재 정리 (Atomic Staging & Zero-Stale Cleanup)
- **불변 조건**: 산출물, 샤드, 색인, 원격 배포물 교체는 임시 스테이징 후 원자적으로 전환해야 하며, 0건/삭제 대상의 이전 잔재(stale artifact)가 남아서는 안 됩니다.
- **침묵 버그 위험**: 부분 실패 후 낡은 샤드나 이전 파일이 남아 증분 빌드와 검색 결과가 오염됩니다.
- **게이트**: `klaw-gov atomic-staging-check` | **근거**: `klaw-lean4/klaw-lean4#915`, `#796`, `#822`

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
