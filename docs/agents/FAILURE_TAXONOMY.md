# FAILURE_TAXONOMY.md — 실패 분류 체계 (7대 카테고리)

이 문서는 기존 통합 저장소(`klaw-lean4/klaw-lean4`)의 오픈 이슈 35건, 클로즈 이슈 60건, 그리고 QA 결함 `BUG-01..89`에서 반복 관측된 실패 패턴을 **7대 카테고리**로 구조화한 회귀 방지 지도입니다.

---

## 1. 7대 실패 카테고리 총괄표

| # | 카테고리 | 핵심 근본 원인 | 대표 레거시 이슈 (`klaw-lean4/klaw-lean4`) | 예방 가드레일 | 소유 저장소 |
|---|----------|----------------|--------------------------------------------|---------------|-------------|
| 1 | **파싱·정규화 경계** | XML/텍스트 인코딩·날짜·별표·어절 경계 처리 누락 및 침묵 타입 대체 | `#860`, `#868`, `#825`, `#858` | `INV-01`, `INV-02`, `INV-04`, `INV-06` (`klaw-gov conservation-check`, `envelope-check`) | `klaw-ingest`, `klaw-parser` |
| 2 | **인용·준용·위임 연결** | 참조/위임 그래프 해석 누락, 준용 사슬 단절, 캐시 키 불일치 | `#846`, `#824`, `#956` | `INV-03`, `INV-10` (`klaw-gov vacuous-pass-check`, `control-test-check`) | `klaw-verify` |
| 3 | **시효·판본·삭제 누수** | 삭제 호·목, 시행 전(`future`)/만료(`expired`), 구판·부칙·시간대 경계 누수 | `#839`, `#929`, `#784` | `INV-04`, `INV-05`, `INV-06` (`klaw-gov context-scope-check`, `determinism-check`) | `klaw-verify`, `klaw` |
| 4 | **산출물 스키마·샤드 계약** | 크레이트 간 JSON/IR/표 스키마 드리프트, 증분 부분 샤드·워터마크 잔류 | `#851`, `#856`, `#865`, `#870`, `#915` | `INV-01` (`klaw-gov schema-check`), `INV-07` (`scripts/check.sh` (`INV-07` 손상·원자 전환 대조 테스트; `klaw-gov atomic-staging-check` 미구현)) | `klaw`, `klaw-parser`, `klaw-verify` |
| 5 | **수치·규범 충돌 오탐·미탐** | 역전 구간·경계 무검사, 금액 단위 침묵 합산, 부칙/단일항 오판, 공허 parity 테스트 | `#859`, `#822`, `#955`, `#873` | `INV-02`, `INV-03`, `INV-05`, `INV-10` (`klaw-gov conservation-check`, `vacuous-pass-check`) | `klaw-verify` |
| 6 | **Lean 커널·인증서** | 커널·이론·인증서 계약 불일치, 공리 감사 침묵 통과 | `#889`, `#856`, `#784` | `INV-01`, `INV-03`, `INV-08` (`klaw-gov schema-check`, `vacuous-pass-check`) | `klaw`, `klaw-verify` |
| 7 | **스토어·운영** | 비원자적 교체·롤백 손실, 환경/정규식 방언 의존, 공급망·CI·문서 드리프트 | `#950`, `#827`, `#364`, `#778`, `#795`, `#796`, `#803`, `#807`, `#961`, `#917`, `#921`, `#833`, `#781`, `#789`, `#730` | `INV-06`, `INV-07`, `INV-08`, `INV-09` (`scripts/check.sh` (`INV-07` 손상·원자 전환 대조 테스트; `klaw-gov atomic-staging-check` 미구현), `klaw-gov supply-chain-check`, `klaw-gov doc-path-check`) | `klaw-store`, `klaw-infra`, `klaw-web`, `klaw` |

---

## 2. 카테고리별 상세 분석

### 1. 파싱·정규화 경계 (`klaw-ingest`, `klaw-parser`)
- **근본 원인**: 법령 XML 메타·날짜·별표 계약 불일치, 인코딩 양방향 오판, 본문 링크 이중 계수, `serial` 타입 침묵 대체, 어절/문장 파서 경계 실패.
- **대표 이슈**: `klaw-lean4/klaw-lean4#860`, `#868`, `#825`, `#858`
- **예방 가드레일**: `INV-01`, `INV-02`, `INV-04`, `INV-06` 및 구조 오류의 결과 JSON 명시 기록.

### 2. 인용·준용·위임 연결 (`klaw-verify`)
- **근본 원인**: `refs`·`deleg`·`faults` 계약 불일치, 준용 사슬·캐시 경계 오류, 실제 `resolve` 캐시가 아닌 자체 캐시를 검사하여 적중률 0이 통과하는 공허 게이트.
- **대표 이슈**: `klaw-lean4/klaw-lean4#846`, `#824`, `#956`
- **예방 가드레일**: `INV-03` (`klaw-gov vacuous-pass-check`), `INV-10` (양성/음성 준용 대조 테스트).

### 3. 시효·판본·삭제 누수 (`klaw-verify`, `klaw`)
- **근본 원인**: 삭제된 호·목과 시행 전(`future`)/만료(`expired`)·보조문서·구판(`no_sem`)이 현행 검증 범위에 누수, 시간대·정렬·달력 경계 비결정성, 개정(`Amend`) 이력 소실.
- **대표 이슈**: `klaw-lean4/klaw-lean4#839`, `#929`, `#784`
- **예방 가드레일**: `INV-04` (봉투 불변), `INV-05` (문맥 가림 금지), `INV-06` (결정론·달력 검증).

### 4. 산출물 스키마·샤드 계약 (`klaw`, `klaw-parser`, `klaw-verify`)
- **근본 원인**: `klaw-rec`/`klaw-kb`/`klaw-norm`/`klaw-emit`/`klaw-tools` 간 산출물 계약 드리프트, `build.rs` 캐시 서명 및 샤드 병합 불일치, 증분 부분 샤드·색인 워터마크·`unavailable` 잔류.
- **대표 이슈**: `klaw-lean4/klaw-lean4#851`, `#856`, `#865`, `#870`, `#915`
- **예방 가드레일**: `INV-01` (`klaw-gov schema-check`), `INV-07` (`scripts/check.sh` (`INV-07` 손상·원자 전환 대조 테스트; `klaw-gov atomic-staging-check` 미구현)).

### 5. 수치·규범 충돌 오탐·미탐 (`klaw-verify`)
- **근본 원인**: 표/구간 역전 및 첫·마지막 경계 무검사, 금액 표기 침묵 합산, 부칙·단일항 오판, GPU 없는 머신에서 CPU 결과끼리 비교해 항상 통과하는 parity 테스트.
- **대표 이슈**: `klaw-lean4/klaw-lean4#859`, `#822`, `#955`, `#873`
- **예방 가드레일**: `INV-02` (단위 보존), `INV-03` (공허 통과 금지), `INV-10` (음성·양성 대조 테스트).

### 6. Lean 커널·인증서 (`klaw`, `klaw-verify`)
- **근본 원인**: `KLawC`·Core·Theories·Lake 검증·FineA 간 인터페이스 드리프트, 규범 충돌 인증서 계약 불일치, 공리 감사(axiom audit)의 침묵 통과.
- **대표 이슈**: `klaw-lean4/klaw-lean4#889`, `#856`, `#784`
- **예방 가드레일**: `INV-01`, `INV-03`, `INV-08` 및 Lean 커널 결정론적 빌드·공리 감사 강제.

### 7. 스토어·운영 (`klaw-store`, `klaw-infra`, `klaw-web`, `klaw`)
- **근본 원인**: 스토어 중심 전환 과도기, `klaw-db`/ES 색인/백업 절차 경계, 비원자적 원격 동기화·롤백 손실, 실행자 `HOME`·정규식 방언·서버 runner 환경 의존, 공급망·CI·문서 경로 드리프트.
- **대표 이슈**: `klaw-lean4/klaw-lean4#950`, `#827`, `#364`, `#778`, `#795`, `#796`, `#803`, `#807`, `#961`, `#917`, `#921`, `#833`, `#781`, `#789`, `#730`
- **예방 가드레일**: `INV-06`, `INV-07`, `INV-08`, `INV-09`.

---

## 3. 이슈·PR 작성 시 Failure Taxonomy 활용 체크리스트

- [ ] 현재 이슈가 위 7대 카테고리 중 어디에 속하는지 명시했는가?
- [ ] 해당 카테고리의 대표 레거시 이슈(`klaw-lean4/klaw-lean4#N`)와 동일한 근본 원인이 재발한 것은 아닌가?
- [ ] 매핑된 예방 가드레일(`INV-01`~`INV-10` 및 `klaw-gov` 게이트)을 로컬에서 실행해 통과했는가?
- [ ] 재발 방지를 위한 음성·양성 대조 테스트(`INV-10`)를 추가했는가?
