<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/banner-dark.svg" />
  <img src="assets/banner-light.svg" alt="klaw-lean4 — 대한민국 법령 컴파일러 및 Lean 4 형식 검증기" width="100%" />
</picture>

<br />

[![CI](https://github.com/klaw-lean4/klaw-lean4/actions/workflows/ci.yml/badge.svg)](https://github.com/klaw-lean4/klaw-lean4/actions/workflows/ci.yml)
[![Lean 4](https://img.shields.io/badge/Lean_4-v4.35.0-blue.svg)](lean/lean-toolchain)
[![Axioms Audited (law+admrul)](https://img.shields.io/badge/Axioms_Audited_law%2Badmrul-350%2C952-blueviolet.svg)](lean/KLawC/Audit.lean)
[![License](https://img.shields.io/badge/License-Apache_2.0-orange.svg)](LICENSE)

**한국어** · [English](README.en.md) · [프로젝트 웹사이트](https://klaw-lean4.github.io/klaw-lean4/) · [비전공자 해설서](https://github.com/klaw-lean4/klaw-web/blob/develop/docs/guide/README.md) · [개발자 가이드](docs/DEVELOPER.md)

[핵심 검증 결과](#핵심-검증-결과) · [네 가지 검증 영역](#네-가지-검증-영역) · [실제 확인 사례](#원문-대조로-확인한-실제-사례) · [검증 원리](#검증-원리와-등급-체계) · [코퍼스 통계](#전체-코퍼스-상세-통계) · [빠른 시작](#빠른-시작) · [모듈형 생태계](#모듈형-생태계와-안내)

</div>

---

**`klaw-lean4`** 는 대한민국의 헌법·법률·시행령·시행규칙·행정규칙·자치법규와 판례·헌재결정례·국회 발의 법률안을 결정론적 컴파일러로 읽고, 조문 간 인용 단절과 규범 충돌을 **Lean 4 증명 커널**로 검증하는 오픈소스 프로젝트입니다.

검증 실행 중에는 생성형 AI(LLM)를 전혀 사용하지 않습니다. 같은 법령 원문을 입력하면 언제, 어떤 장비에서 실행하더라도 바이트 단위까지 동일한 검증 결과를 재현합니다.

> [!NOTE]
> 이 저장소에는 실제 법령 원문 XML이 포함되어 있지 않습니다. 아래 결과는 법제처(`law.go.kr`) 공식 원문 스냅샷을 검증한 집계이며, 조문 문구와 논리 구조에서 확인한 기계적·형식적 사실만을 기록합니다. 법적 효력이나 정책적 당부에 관한 법률 판단은 하지 않습니다.

---

## 핵심 검증 결과

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/kpi-strip-dark.svg" />
  <img src="assets/kpi-strip-light.svg" alt="klaw-lean4 핵심 검증 지표: 규범 분석 191,860건, 유효 인용 2,716,338건, Lean 4 공리 감사 1,697,751선언, 3-Way 바이트 0-Diff" width="100%" />
</picture>

<!-- AUTO_KPI_START -->
<table width="100%">
  <tr>
    <td align="center" width="25%">
      <h3>191,860건</h3>
      <strong>규범 분석 완료 법령</strong><br />
      <sub>법령·행정규칙 29,512 + 자치법규 162,348</sub>
    </td>
    <td align="center" width="25%">
      <h3>2,716,338건</h3>
      <strong>유효 인용 연결 (97.07%)</strong><br />
      <sub>전체 2,798,337건 중 실제 조문 연결</sub>
    </td>
    <td align="center" width="25%">
      <h3>10,856,700문장</h3>
      <strong>규범 IR 파싱 (96.97%)</strong><br />
      <sub>원문 왕복 일치 2,673,838 / 2,673,838 (100.000%)</sub>
    </td>
    <td align="center" width="25%">
      <h3>1,697,751선언</h3>
      <strong>Lean 4 공리 감사 통과</strong><br />
      <sub>실행 합계 · sorry 0 · native_decide 0 · LLM 0</sub>
    </td>
  </tr>
</table>

> 입력 스냅샷 기준일: **2026-12-09** · 코퍼스 재분석 완료: **2026-12-12**  
> 전체 원문 9개 유형 **494,915건**, 총 **2,837,325,029자(약 28.37억 자)** XML 구조·본문 점검 완료.
<!-- AUTO_KPI_END -->

<!-- klaw-results:start -->
## 빌드·분석 결과 (자동 갱신)

입력 스냅샷 기준일: **2026-12-18** · 상태: **코퍼스 빌드 완료** · 지표 갱신: 2026-12-31

### 문서 종류별 건수

| 종류 | 건수 | coverage | 비고 |
|---|---:|---:|---|
| 법령·행정규칙 (law) | 29,546 | 0.9981 | 2026-12-18 스냅샷 확정치 |
| 자치법규 (ordin) | 168,111 | 0.9993 | 2026-12-18 스냅샷 확정치 · 최신 빌드 건수 재확인 중 |
| 판례 (포털 연결) | 176,102 | — | 포털 배포 세대 기준 · 판례 메타데이터 138,896건과는 다른 집계 |

### 탐지된 문제 통계

| 문제 유형 | 건수 |
|---|---:|
| itemJump | 5,694 |
| danglingArticle | 3,707 |
| danglingMok | 3,423 |
| danglingItem | 3,270 |
| danglingPara | 3,199 |
| delegationUnreceived | 1,891 |
| danglingAnnex | 1,418 |
| deletedArticle | 1,408 |
| paraJump | 1,114 |
| deletedItem | 547 |
| deletedPara | 514 |
| addendumDangling | 389 |
| duplicateArticle | 260 |
| unconstitutionalAmendedAfter | 154 |
| citeOrder | 88 |
| provisionExpired | 41 |
| unconstitutionalInForce | 27 |
| deletedMok | 20 |
| junyongCycle | 17 |
| repeatedWord | 13 |
| effectiveDate | 6 |
| invalidDate | 6 |
| treatyCiteMissing | 3 |

전체 탐지 **27,209건**, 문제 탐지 법령 **7,177개**, 인용 단절 15,017건, 삭제 조항 인용 2,489건 (grade A 18,000건, grade M 9,209건), 인용 간선 2,414건.

> 탐지 단위 기준 집계다. 범위 인용은 단위별로 펼쳐져 건수가 부풀 수 있고, 구법·부칙 경과규정 인용처럼 맥락상 정상인 인용도 포함될 수 있다. 법률적 판단이 아니라 탐지 결과의 집계다.

### 법령별 문제 건수 상위

| 순위 | 법령 | 건수 |
|---:|---|---:|
| 1 | 제주특별자치도 설치 및 국제자유도시 조성을 위한 특별법 | 465 |
| 2 | 위험물안전관리에 관한 세부기준 | 163 |
| 3 | 전남광주통합특별시 설치를 위한 특별법 | 135 |
| 4 | 조세특례제한법 시행령 | 127 |
| 5 | 통합공고 | 120 |
| 6 | 자본시장과 금융투자업에 관한 법률 시행령 | 117 |
| 7 | 어선설비기준 | 106 |
| 8 | 민간임대주택에 관한 특별법 | 105 |
| 9 | 해상업무용 무선설비의 기술기준 | 93 |
| 10 | 교통ㆍ에너지ㆍ환경세법 시행령 | 92 |
| 11 | 통신비밀보호법 | 86 |
| 12 | 관세청과 그 소속기관 직제 시행규칙 | 84 |
| 13 | 조세특례제한법 | 82 |
| 14 | 상법 | 77 |
| 15 | 행정권한의 위임 및 위탁에 관한 규정 | 76 |

### 원문 대조로 확인된 대표 사례

| 대상 법령 | 조문 | 확인된 사실 |
|---|---|---|
| 주류제조관리사에 관한 규칙 | `제5조` | 「주세법」 제19조 제6항 단서를 인용하지만 제19조는 제5항까지만 존재 |
| 국제상표등록출원 심사사무취급규정 | `제20조의4 제1항` | 「상표법 시행규칙」 제34조 제3항을 인용하지만 제34조는 제2항까지만 존재 |
| 과학기술기본법 시행규칙 | `제9조 제1항` | 시행령 제49조 제3호 라목을 인용하지만 제49조 제3호에는 목이 없음 |

> 출처: 법제처 공식 원문 스냅샷(2026-12-18) 집계. 2026-12-31 빌드 완료·포털 승격 완료 기준이며, 자치법규 건수는 재확인 중이라 기존 확정치를 유지한다.
<!-- klaw-results:end -->

> **최신 분산 검증 하이라이트 (2026-12-14 스냅샷)**: 현행 법령 `5,643`건과 헌재결정례 `38,760`건 대상 문장층 IR 변환율 **`99.96%`** (`1,141,779 / 1,142,216`, 오류 `0`건), **CPU · NVIDIA CUDA · AMD ROCm 3-Way 바이트 0-Diff 결정성** 확인. 시점별 법령 저장소(`DB-V2`)에 총 **`203,375`개 법령 · `3,263,132`개 조문 · `3,151`개 다중 판본** 적재 완료.

---

## 네 가지 검증 영역

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/missions-grid-dark.svg" />
  <img src="assets/missions-grid-light.svg" alt="klaw-lean4 4대 검증 영역: 법령 간 상충, 판결·헌재결정 대조, 시행예정 입법, 국회 신규 발의안" width="100%" />
</picture>

| 영역 | 다루는 문제 | 검증 방식 |
|---|---|---|
| **1. 현행 법령 간 상충** | 상위법·시행령·행정규칙·자치법규 사이의 없는 조문 인용, 의무와 금지 중첩, 과태료·세율 구간 모순, 위임 미이행 | 조문 트리·인용 그래프·Farkas 선형 인증서 및 Lean 4 커널 증명 |
| **2. 판결·결정례 대조** | 헌법재판소 위헌·헌법불합치 결정, 대법원 판례, 법령해석례와 현행 조문 문구 사이의 괴리 | 결정 주문·판례 이유와 현행 조문 좌표 교차 대조 |
| **3. 신규 입법 시점 충돌** | 공포 후 시행 예정 법령(`eflaw_upcoming`)과 부칙 타법개정·경과조치로 인한 시행일 당일 인용 단절 | 기준일(`as-of`) 가상 스냅샷 투영 및 효력 구간 검증 |
| **4. 국회 신규 발의안** | 발의·계류 중인 법률안이 통과될 경우 연쇄적으로 깨지는 타법 조문과 위임 공백 | 열린국회정보 의안 수집·개정지시문 패치(`klaw.bill_patch.v1`)·반사실 시뮬레이션 |

---

## 원문 대조로 확인한 실제 사례

아래 사례는 파이프라인이 검출한 후보를 사람이 **2026-12-09** 법령 원문 XML과 직접 대조해 사실로 확인한 기록입니다([`docs/ir-report/findings.jsonl`](docs/ir-report/findings.jsonl)).

### 1. 존재하지 않는 조·항·목 인용 (등급 A · 원문 대조 확인)

| 대상 법령·행정규칙 | 발신 조문 | 인용 대상 | 원문 대조로 확인한 사실 |
|---|---|---|---|
| **주류제조관리사에 관한 규칙** | `제5조` | 「주세법」 `제19조 제6항` 단서 | 규칙 제5조가 제19조제6항 단서를 인용하지만, 「주세법」 제19조는 제5항까지만 존재함 |
| **국제상표등록출원 심사사무취급규정** | `제20조의4 제1항` | 「상표법 시행규칙」 `제34조 제3항` | 규정 제20조의4가 제34조제3항을 인용하지만, 「상표법 시행규칙」 제34조는 제2항까지만 존재함 |
| **과학기술기본법 시행규칙** | `제9조 제1항` | 시행령 `제49조 제3호 라목` | 시행규칙 제9조가 시행령 제49조제3호 라목을 인용하지만, 시행령 제49조제3호에는 목이 없음 |

### 2. 같은 용어를 다르게 정의한 사례 (등급 M · 원문 대조 확인)

| 구분 | 대상 법령·자치법규 | 조문 (정의 용어) | 원문 대조로 확인한 사실 |
|---|---|---|---|
| 행정규칙 | **국토교통부 부패신고 처리 및 신고자 보호 등에 관한 규정** | `제2조 제4호 · 제7호` (`공직자`) | 제4호는 국토교통부 소속 직원 전체로, 제7호는 부패방지권익위법 제2조제3호의 자로 각각 정의 |
| 행정규칙 | **국립나주병원 의무기록관리규정** | `제2조 제1항 · 제11조 제1항` (`의무기록`) | 제2조는 진료·치료·결과 기록 문서로, 제11조는 누락 없이 기록된 상태로 정의 |
| 자치법규 | **고흥군 100원 택시 운행 및 이용주민 지원에 관한 조례·시행규칙** | 조례 `제2조 제3호` · 시행규칙 `제8조` (`마을 대표자`) | 조례는 운영위원회 위원장으로, 시행규칙은 이·반장 및 군수 인정 선정자로 정의 |
| 자치법규 | **계룡시 상수도 급수 조례·시행규칙** | 조례 `제2조 제2호` · 시행규칙 `제2조 제2항` (`급수공사`) | 조례는 신설·개조·수선·철거 공사로, 시행규칙은 분기부터 계량기·급수전 설치 일체로 정의 |

### 3. 의무와 금지가 겹치는 증인 상황 (등급 C · 원문 대조 확인)

- **[문화유산 및 미술품 물납 심의에 관한 규정](https://www.law.go.kr/법령/%EB%AC%B8%ED%99%94%EC%9C%A0%EC%82%B0%EB%B0%8F%EB%AF%B8%EC%88%A0%ED%92%88%EB%AC%BC%EB%82%A9%EC%8B%AC%EC%9D%98%EC%97%90%EA%B4%80%ED%95%9C%EA%B7%9C%EC%A0%95)** (`제5조 제1항 · 제2항`): 제1항의 물납 요청 의무와 제2항 각 호의 요청 금지 조건이 동시에 성립하는 증인 상황에서 같은 행위에 반대 양상이 겹침을 확인했습니다.

### 4. Lean 4 커널로 증명한 수학적 정리 사례

- **헌법·국회법 의결 정족수 ([`pilot/README.md`](pilot/README.md))**:
  - `records_pick_readings`: 가능한 해석 12가지 가운데 2004·2016·2024 실제 탄핵 표결 5건의 결과와 모두 부합하는 해석이 정확히 **2개**임을 증명했습니다.
  - `acting_zone`: 재적 300명 기준 권한대행 탄핵 정족수의 두 해석(과반수 vs 3분의 2)이 갈리는 구간이 정확히 **151~199표**임을 증명했습니다.
  - `tie_already_fails`: "가부동수인 때에는 부결된 것으로 본다"가 과반수 찬성 요건에서 자동 도출되는 확인적 규정임을 증명했습니다.
- **약사법 제21조의2 제2항 ([`lean/KLawC/Examples/Yaksa.lean`](lean/KLawC/Examples/Yaksa.lean))**:
  - 문법상 복수 해석(`R1`, `R2`)을 임의로 고르지 않고 모두 유지한 채, `'이 법에 적합'` 제약 아래에서는 **모든 해석·모든 상황**에서 충돌이 없음을 커널 정리 `no_conflict_all_readings`로 증명했습니다.

```lean
theorem witness_R1 : ∃ b ∈ R1, clash A b (ofList [0, 1]) = true := ⟨B11, by simp [R1], by decide +kernel⟩
theorem no_conflict_all_readings :
    ∀ bs ∈ readings, ∀ v : Val, sat (bs.map (fitClause 1)) v = true → ∀ b ∈ bs, clash A b v = false :=
  fun bs _ v hs => fit_resolves_all A bs 1 (by decide) v hs
```

---

## 검증 원리와 등급 체계

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/proof-flow-dark.svg" />
  <img src="assets/proof-flow-light.svg" alt="klaw-lean4 결정론적 검증 파이프라인: 공식 원문 수집 → 조문 트리 컴파일 → 다중 해석 파싱 → 규범·영향 분석 → Lean 4 커널 감사" width="100%" />
</picture>

<table>
  <tr>
    <td width="50%" valign="top">
      <strong>신뢰 원칙</strong><br />
      <ul>
        <li><strong>런타임 무(無) LLM</strong>: 파싱부터 증명 생성까지 전 과정이 결정적 코드입니다.</li>
        <li><strong>해석 모호성 보존</strong>: 문법이 여러 해석을 내면 하나를 추측하지 않고 모든 읽기를 보존합니다.</li>
        <li><strong>독립 커널 공리 감사</strong>: <code>sorry</code>·<code>native_decide</code> 없이 <code>leanchecker --fresh</code>로 표준 공리만 검증합니다.</li>
        <li><strong>가치중립 사실 기록</strong>: 공식 원문만 근거로 삼고 형식적 사실만 보고합니다.</li>
      </ul>
    </td>
    <td width="50%" valign="top">
      <strong>검증 등급 체계</strong><br />
      <ul>
        <li><strong>등급 A (구조 결함)</strong>: 없는 조·항·호·목·별표 인용, 삭제 조문 인용 등 구조적 불일치</li>
        <li><strong>등급 B (무조건 충돌)</strong>: 가능한 모든 상황에서 두 규범이 같은 행위에 반대 양상을 부여</li>
        <li><strong>등급 C (조건부 충돌 후보)</strong>: 특정 증인 상황이나 특정 문법 해석에서 두 규범이 중첩</li>
        <li><strong>등급 M (기계적 신호)</strong>: 용어 정의 불일치·위임 미이행·법률유보 등 추가 검토 후보</li>
      </ul>
    </td>
  </tr>
</table>

---

## 전체 코퍼스 상세 통계

| 검증 대상 코퍼스 | 규모 | 원문 왕복 · 인용 · IR | 구조 · 충돌 지표 | Lean 4 커널 감사 |
|---|---|---|---|---|
| **법령·행정규칙 통합 (`law` + `admrul`)** | **29,512건** | 원문 왕복 **206,511 / 206,511** (100.000%)<br>유효 인용 **1,094,422 / 1,120,717** (97.65%)<br>문장·항목 IR **2,595,333 / 2,681,591** (96.78%) | 구조 신호(A) **16,854** · 충돌 후보 **65**<br>해소 **2,071** · 정의 충돌 **27**<br>위임 미이행 후보(M) **1,621** | **350,952개 선언** 통과 |
| **자치법규 전체 (`ordin`)** | **162,348건** | 원문 왕복 **2,467,327 / 2,467,327** (100.000%)<br>유효 인용 **1,621,916 / 1,677,620** (96.68%)<br>문장·항목 IR **8,261,367 / 8,513,861** (97.03%) | 구조 신호(A) **145,307** · 충돌 후보 **179**<br>해소 **2,088** · 정의 충돌 **60**<br>수치 충돌 **11** | **1,346,799개 선언** 통과 |
| **헌법·국회법 시범판 ([`pilot/`](pilot/README.md))** | 정족수 조항 | 실제 탄핵 표결 **5건** 단위 테스트 | — | `sorry`·`native_decide` **0** |

<details>
<summary><b>9개 원문 분류별 상세 통계 및 측정 주의사항 펼치기</b></summary>

<!-- AUTO_CORPUS_REPORT_START -->
### 최신 전체 코퍼스 빌드

입력 스냅샷: **2026-12-09** · 코퍼스 재분석 완료: **2026-12-12**

| 코퍼스 | 법령 | 유효 인용 / 전체 | 원문 왕복 | IR 파싱 | 구조 신호(A) | 충돌 후보 | 해소 쌍 | 수치 충돌 | 정의 충돌 | 위임 미이행 후보(M) | 법률유보 후보 | Lean 감사 선언(실행 합계) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 법령·행정규칙 | 29,512 | 1,094,422/1,120,717 (97.65%) | 206,511/206,511 (100.000%) | 2,595,333/2,681,591 (96.78%) | 16,854 | 65 | 2,071 | 0 | 27 | 1,621 | 87,220 | 350,952 |
| 자치법규 | 162,348 | 1,621,916/1,677,620 (96.68%) | 2,467,327/2,467,327 (100.000%) | 8,261,367/8,513,861 (97.03%) | 145,307 | 179 | 2,088 | 11 | 60 | 0 | 261,103 | 1,346,799 |

#### 전체 원문 분류 처리 현황

| 원문 유형 | 카탈로그 항목 | 본문 XML 정상/전체 | 목록 XML 정상/전체 | 본문 미확보 추정 | XML 텍스트 문자 | 처리 범위 |
|---|---:|---:|---:|---:|---:|---|
| 행정규칙 | 24,367 | 24,367/24,367 | 244/244 | 0 | 656,880,840 | 규범 분석 |
| 행정심판례 | 35,352 | 35,352/35,352 | 354/354 | 0 | 194,098,716 | XML 구조·본문 점검 |
| 헌재결정례 | 38,760 | 38,760/38,760 | 388/388 | 0 | 119,093,380 | 헌재 대조 |
| 법령해석례 | 8,979 | 8,979/8,979 | 90/90 | 0 | 34,898,680 | XML 구조·본문 점검 |
| 법령 | 5,640 | 5,640/5,640 | 57/57 | 0 | 385,911,914 | 규범 분석 |
| licbyl 목록 | 40,085 | 0/0 | 401/401 | — | 9,636,211 | 목록 XML 점검 (본문 없음) |
| 자치법규 | 162,349 | 162,348/162,348 | 1,624/1,624 | 0 | 779,521,388 | 규범 분석 |
| 판례 | 175,765 | 125,115/125,115 | 1,758/1,758 | 50,650 | 630,722,495 | XML 구조·본문 점검 |
| 조약 | 3,618 | 3,618/3,618 | 37/37 | 0 | 26,561,405 | XML 구조·본문 점검 |

XML 정상 수와 텍스트 문자는 원문 구조·입력 범위 점검값이며 법적 결론이 아닙니다. 규범 분석은 법령·행정규칙·자치법규에 적용하고, 그 밖의 유형은 XML 구조와 본문 가용성만 점검합니다. licbyl은 목록 XML만 있어 본문 분석을 하지 않습니다.

위임 미이행과 법률유보 수치는 기계적 후보이며, 법령상 결함으로 단정하지 않습니다. Lean 감사 선언은 각 빌드 실행의 검사 수를 합산합니다. 전체 코드 검증(`scripts/check.sh`)은 코퍼스 재분석을 수행하지 않으므로 별도로 기록합니다.
<!-- AUTO_CORPUS_REPORT_END -->

> [!WARNING]
> **구조 신호(A) 수에는 링커·파서 오탐이 섞여 있습니다.** A는 생성기가 읽은 조문 표에 인용 대상이 없음을 커널이 확인한 결과이며, 표와 인용 연결의 정확성은 원문 대조와 회귀 시험으로 별도 추적합니다([신뢰 기반](docs/RIGOR.md)).

> [!NOTE]
> 아래 수치는 2026-12-12 코퍼스 재분석 기준입니다. 상단 배지의 `350,952`는 법령·행정규칙 몫이고, `1,697,751`은 자치법규 분할 실행 감사분 `1,346,799`를 더한 실행 합계입니다. 법령·행정규칙 분석 완료 수(`29,512`)와 카탈로그 합계(`30,007` = `5,640` + `24,367`)의 495건 차이는 `kind:id` 분리(`#410`) 이전 중복 ID 건너뜀(`duplicate_skipped`) 때문이며, 자치법규는 카탈로그 `162,349`건 중 API에서 본문 XML을 확보한 `162,348`건을 모두 규범 분석했습니다(`--context`로 읽은 상위 법령 `5,640`건은 이중 계수하지 않음).

<details>
<summary><b>법령·행정규칙의 논리·배타 조건 해소 세부 내역 (2,071건)</b></summary>

다음 코퍼스 재분석 시 `klaw-tools readme-sync corpus` 가 세부 내역으로 채웁니다.
</details>

</details>

<details>
<summary><b>코드 및 커널 게이트 실행 기록 펼치기</b></summary>

### 최근 전체 빌드 결과

전체 코드 검증(`scripts/check.sh`) 실행일: **<!-- AUTO_BUILD_DATE -->2026-12-19<!-- /AUTO_BUILD_DATE -->** *(코퍼스 재분석 기준일과 별도 관리)*.

- Rust 워크스페이스(`klaw-build`, `klaw-emit`, `klaw-tools`) 빌드·시험 통과 (`CHECK OK`)
- Lean 4 `KLawC` 커널 및 `pilot/` 시범판 빌드·공리 감사·`leanchecker --fresh` 통과

</details>

---

## 빠른 시작

처음 온 사람도 클론 후 한 번의 명령으로 코드 빌드와 테스트를 성공시킬 수 있습니다.

> [!IMPORTANT]
> 코퍼스(법령 원본·스냅샷·빌드 산출물)는 비공개이며 공개 빌드 범위 밖입니다.
> 이 저장소만으로 동작하는 범위는 코드 빌드, 단위 테스트, 골든 케이스 검증입니다.
> 위 통계는 집계 결과만 공개한 것입니다.

### 전제 조건

- Git, gcc, jq, curl, Python 3
- Rust: `rust-toolchain.toml`에 고정된 채널 (rustup이 있으면 자동 설치)
- Lean 4: 전체 검증(`--full`)을 돌릴 때만 필요 (`lean/lean-toolchain` 고정판, elan 사용)

Linux에서는 `bash scripts/install.sh`가 고정판 해시를 검증한 뒤 Rust·Lean 툴체인을 자동 설치합니다.
macOS는 Homebrew와 Xcode Command Line Tools로 전제 조건을 갖추세요.
Windows는 WSL2(Ubuntu) 안에서 실행하세요. 네이티브 Windows 셸은 지원하지 않습니다.

### 빌드와 테스트

```bash
git clone https://github.com/klaw-lean4/klaw-lean4.git
cd klaw-lean4
bash scripts/bootstrap.sh
```

전제 조건 검사, Rust 워크스페이스 빌드(`cargo build --locked --workspace`),
빠른 테스트(`cargo test --locked --workspace`)까지 한 번에 실행합니다.
부족한 도구가 있으면 설치 안내와 함께 멈춥니다.

선택 단계:

```bash
bash scripts/bootstrap.sh --full   # Lean 커널 빌드 + scripts/check.sh 전체 게이트
bash scripts/bootstrap.sh --deps   # repos.lock.json 고정 바이너리를 .klaw-bin/bin에 설치
bash scripts/bootstrap.sh --check-only  # 전제 조건만 검사
```

모드 플래그(`--full`/`--deps`/`--check-only`)는 하나만 지정할 수 있습니다.
둘 이상 함께 주면 조용히 덮어쓰지 않고 종료 코드 2로 거부합니다.

Docker가 있으면 툴체인 설치 없이도 됩니다.

```bash
docker build -t klaw-lean4 .
docker run --rm klaw-lean4 bash scripts/check.sh
```

### 흔한 실패와 해결

- **`cargo`가 없음**: https://rustup.rs 에서 rustup을 설치한 뒤 다시 실행하세요. Linux에서는 `bash scripts/install.sh`가 대신 설치합니다.
- **rustc 판이 다름**: `rust-toolchain.toml` 채널과 일치해야 합니다. rustup이 있으면 bootstrap이 자동 설치하고, 없으면 안내대로 설치하세요.
- **`lake`가 없음 (`--full`)**: elan을 설치하세요. 빠른 시작 기본 모드는 Lean 없이 동작합니다.
- **Windows에서 셸 스크립트 오류**: WSL2(Ubuntu) 안에서 클론부터 다시 하세요. 줄바꿈이 CRLF로 바뀐 클론은 `git config core.autocrlf false` 후 다시 클론하세요.
- **메모리 부족으로 빌드 중단**: `CARGO_BUILD_JOBS=2 bash scripts/bootstrap.sh`처럼 병렬도를 낮추세요.

자세한 개발 안내는 [개발자 가이드](docs/DEVELOPER.md)와 [기여 안내](CONTRIBUTING.md)를 보세요.

---

## 모듈형 생태계와 안내

`klaw-lean4`는 핵심 Lean 4 증명 커널과 파이프라인 오케스트레이터를 담당하는 메인 허브이며, 불변 데이터 명세(`klaw-spec` v1)를 경계로 6개 전문 저장소와 연결됩니다.

| 저장소 | 역할 |
|---|---|
| **[`klaw-lean4`](https://github.com/klaw-lean4/klaw-lean4)** | 메인 허브 · Lean 4 증명 커널 · 파이프라인 오케스트레이터 · 통합 검증 결과 |
| **[`klaw-spec`](https://github.com/klaw-lean4/klaw-spec)** | 리포 간 불변 데이터 명세(`v1` 스키마·골든 벡터·OpenAPI) 및 거버넌스 검증기 |
| **[`klaw-ingest`](https://github.com/klaw-lean4/klaw-ingest)** | 법령·판례·국회 발의안 원문 수집 및 무손실 XML AST 파싱 |
| **[`klaw-parser`](https://github.com/klaw-lean4/klaw-parser)** | 한국어 법률 문장 형태소·Earley 문법 파서 (다중 해석 보존) |
| **[`klaw-verify`](https://github.com/klaw-lean4/klaw-verify)** | 인용·위임·수치·규범 충돌·개정안 반사실 영향도 분석 엔진 |
| **[`klaw-store`](https://github.com/klaw-lean4/klaw-store)** | 시점별(`as-of`) 법령 그래프 저장소 및 조회 HTTP API |
| **[`klaw-web`](https://github.com/klaw-lean4/klaw-web)** | 검증 결과 포털 · 비전공자 해설서 · 원문 대조 뷰어 |

### 한계

원문을 논리식으로 옮기는 단계의 충실도는 수학적으로 증명하지 않고, 판례·해석례 회귀 시험과 원문 왕복 일치율로 측정합니다. 문법이 읽지 못한 문장은 임의로 채우지 않고 "형식화 실패"로 분리 집계하며, 위임 미이행·법률유보 등은 기계적 후보(M)로만 남깁니다.

### 문서 안내와 참여

- **비전공자·법률 독자**: [비전공자 해설서](https://github.com/klaw-lean4/klaw-web/blob/develop/docs/guide/README.md) · [원문 대조 검토 절차](docs/REVIEW.md) · [엄밀성과 신뢰 경계](docs/RIGOR.md)
- **개발자·기여자**: [개발자 및 로컬 재현 가이드](docs/DEVELOPER.md) · [기여 안내](CONTRIBUTING.md) · [에이전트 거버넌스](AGENTS.md) · [보안 정책](SECURITY.md)

### 라이선스

[Apache License 2.0](LICENSE)을 따릅니다. Copyright 2026 klaw-lean4 contributors. 제3자 저작물 고지는 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)에 있습니다.
