<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/banner-dark.svg" />
  <img src="assets/banner-light.svg" alt="klaw-lean4 — Korean Law Compiler &amp; Lean 4 Formal Verifier (한국 법령 컴파일러 및 Lean 4 형식 검증기)" width="100%" />
</picture>

# klaw-lean4

**대한민국 법령 컴파일러 · Lean 4 형식 검증기**

*Deterministic Compiler &amp; Lean 4 Formal Verifier for Korean Statutes, Regulations &amp; Ordinances — Zero LLM at Runtime*

[![CI](https://github.com/klaw-lean4/klaw-lean4/actions/workflows/ci.yml/badge.svg)](https://github.com/klaw-lean4/klaw-lean4/actions/workflows/ci.yml)
[![Lean 4](https://img.shields.io/badge/Lean_4-v4.35.0-blue.svg)](lean/lean-toolchain)
[![Python](https://img.shields.io/badge/Python-3.12+-3776AB.svg)](requirements.txt)
[![Proofs](https://img.shields.io/badge/sorry_%26_native__decide-0-brightgreen.svg)](scripts/check.sh)
[![Runtime LLM](https://img.shields.io/badge/Runtime_LLM-None_(Deterministic)-10B981.svg)](docs/RIGOR.md)
[![Axioms Audited](https://img.shields.io/badge/Axioms_Audited-350%2C952-blueviolet.svg)](lean/KLawC/Audit.lean)
[![License](https://img.shields.io/badge/License-Apache_2.0-orange.svg)](LICENSE)

**한국어** | [English](README.en.md)

[한눈에 보는 결과](#최신-전체-코퍼스-빌드) · [원문 대조 사례](#-원문-대조로-확인한-실제-사례) · [설계 원칙](#-왜-klaw인가-설계-원칙과-등급-체계) · [작동 원리](#-작동-원리-architecture) · [빠른 시작](#-빠른-시작-quick-start) · [기여하기](#-문서-안내--한계--기여와-감사)

</div>

---

법제처(`law.go.kr`) 법령 원문 XML을 **결정적 컴파일러**로 분석해 **Lean 4 정리**로 옮기고, Lean 커널로 **인용 구조, 규범 충돌, 수치 모순, 위임 범위**를 검사합니다. 실행 중에는 LLM을 쓰지 않으므로, 같은 입력에서는 언제나 같은 결과가 나옵니다.

> **TL;DR (English):** `klaw-lean4` is a deterministic compiler and formal verifier for Korean statutory law (`law.go.kr` XML → Earley+SPPF CFG → Norm IR → Lean 4 kernel). Across **29,512** integrated statutes &amp; administrative rules, it verified **1,094,422** valid cross-references and audited **350,952** Lean 4 declarations with **zero `sorry`**, **zero `native_decide`**, and **zero runtime LLMs**. See [README.en.md](README.en.md) for full English documentation.

> [!NOTE]
> 법령 원문 데이터는 이 저장소에 포함되어 있지 않습니다. `law.go.kr` Open API로 직접 받아 사용합니다(`tests/samples/`에는 시험용으로 손수 작성한 가상 법령 XML만 들어 있습니다).

---

## 📊 한눈에 보는 검증 결과 (코퍼스 데이터 스냅샷: 2026-12-09)

코드를 한 줄도 읽지 않아도 `klaw-lean4`가 대한민국 법령 전체를 대상으로 무엇을 얼마나 검증했는지 먼저 확인할 수 있습니다.

> 코퍼스 통계 기준일은 **2026-12-09**입니다. 전체 코드 검증 실행일: **<!-- AUTO_BUILD_DATE -->2026-12-11<!-- /AUTO_BUILD_DATE -->**. `scripts/check.sh`는 코퍼스를 다시 분석하지 않으므로 이 두 날짜는 별도로 관리합니다.


<!-- AUTO_CORPUS_REPORT_START -->
### 최신 전체 코퍼스 빌드

입력 스냅샷: **2026-12-09** · 코퍼스 재분석 완료: **2026-12-12**

| 코퍼스 | 법령 | 유효 인용 / 전체 | 원문 왕복 | IR 파싱 | 구조 신호(A) | 충돌 후보 | 해소 쌍 | 수치 충돌 | 정의 충돌 | 위임 미이행 후보(M) | 법률유보 후보 | Lean 감사 선언(실행 합계) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 법령·행정규칙 | 29,512 | 1,094,422/1,120,717 (97.65%) | 206,511/206,511 (100.000%) | 2,595,333/2,681,591 (96.78%) | 16,854 | 65 | 2,071 | 0 | 27 | 1,621 | 87,220 | 350,952 |
| 자치법규 | 167,988 | 1,621,916/1,677,620 (96.68%) | 2,467,327/2,467,327 (100.000%) | 8,261,367/8,513,861 (97.03%) | 145,307 | 179 | 2,088 | 11 | 60 | 0 | 261,103 | 1,346,799 |

#### 전체 원문 분류 처리 현황

| 원문 유형 | 카탈로그 항목 | 본문 XML 정상/전체 | 목록 XML 정상/전체 | 본문 미확보 추정 | XML 텍스트 문자 | 처리 범위 |
|---|---:|---:|---:|---:|---:|---|
| 행정규칙 | 24,367 | 24,367/24,367 | 244/244 | 0 | 656,880,840 | 규범 분석 |
| 행정심판례 | 35,352 | 35,352/35,352 | 354/354 | 0 | 194,098,716 | XML 구조·본문 점검 |
| 헌재결정례 | 38,760 | 38,760/38,760 | 388/388 | 0 | 119,093,380 | 헌재 대조 |
| 법령해석례 | 8,979 | 8,979/8,979 | 90/90 | 0 | 34,898,680 | XML 구조·본문 점검 |
| 법령 | 5,640 | 5,640/5,640 | 57/57 | 0 | 385,911,914 | 규범 분석 |
| licbyl 목록 | 40,085 | 0/0 | 401/401 | — | 9,636,211 | 목록 XML 점검 (본문 없음) |
| 자치법규 | 162,349 | 162,348/162,348 | 1,624/1,624 | 0 | 779,521,388 | XML 구조·본문 점검 |
| 판례 | 175,765 | 125,115/125,115 | 1,758/1,758 | 50,650 | 630,722,495 | XML 구조·본문 점검 |
| 조약 | 3,618 | 3,618/3,618 | 37/37 | 0 | 26,561,405 | XML 구조·본문 점검 |

XML 정상 수와 텍스트 문자는 원문 구조·입력 범위 점검값이며 법적 결론이 아닙니다. 규범 분석은 법령·행정규칙·자치법규에 적용하고, 그 밖의 유형은 XML 구조와 본문 가용성만 점검합니다. licbyl은 목록 XML만 있어 본문 분석을 하지 않습니다.

위임 미이행과 법률유보 수치는 기계적 후보이며, 법령상 결함으로 단정하지 않습니다. Lean 감사 선언은 각 빌드 실행의 검사 수를 합산합니다. 전체 코드 검증(`scripts/check.sh`)은 코퍼스 재분석을 수행하지 않으므로 별도로 기록합니다.
<!-- AUTO_CORPUS_REPORT_END -->

> [!WARNING]
> **구조 신호(A) 수에는 링커·파서 오탐이 섞여 있습니다.** A는 "생성기가 읽은 조문 표에 인용 대상이 없다"를 커널이 확인한 것이고, 표와 인용 연결을 옳게 읽었는지는 커널 밖입니다(아래 [등급 체계](#-왜-klaw인가-설계-원칙과-등급-체계)). 2026-12-09 스냅샷 빌드를 원문과 대조한 결과는 다음과 같습니다(#145).
> - 법령·행정규칙 A 인용 결함(없는 조·항·호·목) 13,419건에서 무작위 30건을 대조했습니다. 원문과 맞는 것은 8건, 다른 문서 인용을 자기 법으로 이은 것이 12건, 별표·표 안의 호를 잘못 읽은 것이 4건, 원문 조문이 빈 것이 1건, 가르기 어려운 것이 5건입니다(#265, #220).
> - 자치법규 A 145,307건 가운데 120,515건은 "별표 목록에 없는 인용"이고, 그 대부분은 자치법규 XML의 별표 구분·번호를 첨부 순번으로 읽은 탓입니다(#252).
>
> 이 이슈들을 고친 뒤 다시 빌드한 수로 위 표를 바꿉니다.





| 검증 대상 코퍼스 | 규모 | 원문 왕복·인용·IR | 구조·충돌 지표 | Lean 4 커널 검증 결과 |
|---|---|---|---|
| **법령·행정규칙 통합 (`law` + `admrul`)** | **29,512건** | 원문 왕복 **206,511 / 206,511** (100.000%)<br>유효 인용 **1,094,422 / 1,120,717** (97.65%)<br>문장·항목 IR **2,595,333 / 2,681,591** (96.78%) | 구조 결함 신호(A) **16,854**<br>규범 충돌 후보 **65** · 해소 **2,071**<br>수치 충돌 **0** · 정의 충돌 **27**<br>위임 미이행 후보(M) **1,621** · 법률유보 후보 **87,220** | Lean 감사 **350,952개 선언** 통과 |
| **헌법·국회법 시범판 ([`pilot/`](pilot/README.md))** | 정족수 조항 | 실제 탄핵 표결 **5건** 단위 테스트 | — | `sorry`·`native_decide` **0**, `#guard` 원문 역번역 검사 통과 |

<details>
<summary><b>전체 코퍼스의 논리·배타 조건 해소 세부 내역 (2,071건)</b></summary>

- `묵시적 특별규정`: **817건**
- `Restrict.coexist`: **973건**
- `같은 조 특칙`: **198건**
- `적합 조건`: **57건**
- `단서`: **18건**
- `배타 조건`: **2건**
- `위임 범위 요건`: **5건**
- `기타`: **1건**

</details>

---

## 🔍 원문 대조로 확인한 실제 사례

아래 사례는 최신 완료 전체 빌드의 입력 스냅샷(**2026-12-09**)에 포함된 원문 XML과 생성된 후보를 직접 대조한 것입니다. 사실 확인은 조문 문구에 한정하며, **M은 정의 불일치 신호, C는 Lean이 증인을 찾은 충돌 후보**이지 법적 결론이 아닙니다.

### 1. 법령·행정규칙 통합 코퍼스(29,512건)

| 유형 | 대상 법령·행정규칙 | 조문 | 원문 대조로 확인한 사실 |
|---|---|---|---|
| **M · 정의 불일치** | 국토교통부 부패신고 처리 및 신고자 보호 등에 관한 규정 | `제2조 제4호 · 제7호` (`공직자`) | 제4호는 국토교통부 소속 직원을, 제7호는 부패방지권익위법 제2조제3호의 자를 각각 `"공직자"`로 정의 |
| **M · 정의 불일치** | 강원지방우정청 CS강사 운영에 관한 지침 | `제2조 제1항 · 제2항` (`CS강사`) | 제1항은 현장 CS교육 담당자라 하고 총괄국 CS강사에 같은 약칭을 붙이며, 제2항은 일상교육 수행 강사라 정의 |
| **M · 정의 불일치** | 국립나주병원 의무기록관리규정 | `제2조 제1항 · 제11조 제1항` (`의무기록`) | 제2조는 진료·치료·결과를 기록한 문서·정보, 제11조는 진료 기록이 누락 없이 기록된 상태라 정의 |
| **M · 정의 불일치** | (새만금개발청) 기술자문위원회 운영규정 | `제11조 제2항 제3호 · 제39조 제2항 제3호` (`재심의`) | 제11조는 중대 결함을 재작성한 뒤 다시 심의하는 경우, 제39조는 원안 의결이 부적절해 유보하는 경우라 정의 |
| **C · 충돌 후보** | [문화유산 및 미술품 물납 심의에 관한 규정](https://www.law.go.kr/법령/%EB%AC%B8%ED%99%94%EC%9C%A0%EC%82%B0%EB%B0%8F%EB%AF%B8%EC%88%A0%ED%92%88%EB%AC%BC%EB%82%A9%EC%8B%AC%EC%9D%98%EC%97%90%EA%B4%80%ED%95%9C%EA%B7%9C%EC%A0%95) | `제5조 제1항 · 제2항` | 제1항은 필요하다고 인정하면 물납을 요청해야 한다고 하고, 제2항은 열거된 경우 요청할 수 없다고 함. 최신 빌드가 C 후보로 표시했으며, 적용 범위에 관한 법적 판단은 하지 않음 |

<details>
<summary><b>원문 대조 메모 펼치기 (5건)</b></summary>

- **국토교통부 규정 (`제2조 제4호 · 제7호`)**: 입력 XML에서 `"공직자"`를 제4호는 국토교통부 소속 공무원·무기계약직 등 소속 직원 전체로, 제7호는 「부패방지 및 국민권익위원회의 설치와 운영에 관한 법률」 제2조제3호의 어느 하나에 해당하는 자로 각각 정의함을 확인했습니다.
- **강원지방우정청 지침 (`제2조 제1항 · 제2항`)**: 제1항은 `"CS강사"`를 우체국 현장의 CS교육 담당자로 정의하고 총괄국 CS강사에 동일한 약칭을 부여합니다. 제2항은 `"CS강사"`를 총괄국 CS 일상교육을 수행하는 강사로 다시 정의합니다.
- **국립나주병원 규정 (`제2조 제1항 · 제11조 제1항`)**: 제2조는 의사·간호사·의료기사 등이 진료·치료 및 결과에 관해 기록한 문서 또는 정보로, 제11조는 입원기록부터 퇴원기록까지 진료 기록이 누락 없이 기록된 상태로 `"의무기록"`을 정의합니다.
- **새만금개발청 규정 (`제11조 제2항 제3호 · 제39조 제2항 제3호`)**: 제11조는 중대한 결함으로 일부 또는 전부를 재작성한 뒤 다시 심의할 의안, 제39조는 원안대로 의결하는 것이 부적절해 유보할 경우를 각각 `"재심의"`로 정의합니다.
- **문화유산·미술품 물납 규정 (`제5조 제1항 · 제2항`)**: 입력 XML에 제1항의 `"물납이 필요하다고 인정"`한 경우의 요청 의무와 제2항 각 호에 해당하는 경우의 요청 금지가 함께 있습니다. 이 문구 대조는 C 후보의 근거를 확인한 것이며, 요건의 해석이나 실제 법 적용을 판정한 것은 아닙니다.

</details>

### 2. 자치법규 전체 코퍼스(167,988건)

| 유형 | 대상 자치법규 | 조문 | 원문 대조로 확인한 사실 |
|---|---|---|---|
| **M · 정의 불일치** | 고흥군 100원 택시 운행 및 이용주민 지원에 관한 조례·시행규칙 | 조례 `제2조 제3호`, 시행규칙 `제8조` (`마을 대표자`) | 조례는 100원 택시 운영위원회 위원장, 시행규칙은 마을의 이·반장 등을 대표자로 설명 |
| **M · 정의 불일치** | 계룡시 상수도 급수 조례·시행규칙 | 조례 `제2조 제2호`, 시행규칙 `제2조 제2항` (`급수공사`) | 조례는 급수설비의 신설·개조·수선·철거 공사를, 시행규칙은 급수관 분기부터 계량기·급수전까지의 설치 일체를 정의 |

두 사례 모두 2026-12-09 스냅샷의 자치법규 정의 불일치 후보에서 확인했습니다. 원문 문구가 다른 사실을 기록하며, 그 차이가 실제 적용에서 어떤 법적 효과를 갖는지는 여기서 판정하지 않습니다.

### 3. Lean 4 증명 예시 — 약사법 제21조의2 제2항 ([`lean/KLawC/Examples/Yaksa.lean`](lean/KLawC/Examples/Yaksa.lean))

문법이 여러 해석(읽기 `R1`, `R2`)을 낼 때 `klaw-lean4`는 하나를 임의로 고르지 않습니다. 원자를 독립으로 보면 충돌 증인이 존재하지만(`witness_R1`), `'이 법에 적합'`이라는 조건이 같은 법의 금지 조건과 양립할 수 없다는 제약을 넣으면 **문법이 내는 모든 읽기·모든 상황**에서 충돌이 없음을 일반 정리 `fit_resolves_all`로 증명합니다.

```lean
/-- 1. 원자를 독립으로 보면: 두 읽기 모두에 충돌 증인이 있다 (신고 받음, 적합, 비약사·비한약사). -/
theorem witness_R1 : ∃ b ∈ R1, clash A b (ofList [0, 1]) = true := ⟨B11, by simp [R1], by decide +kernel⟩
theorem witness_R2 : ∃ b ∈ R2, clash A b (ofList [0, 1]) = true := ⟨B22, by simp [R2], by decide +kernel⟩

/-- 2. 적합 제약 아래에서는 모든 읽기, 모든 상황, 모든 금지 규범에 대해 충돌이 없다. -/
theorem no_conflict_all_readings :
    ∀ bs ∈ readings, ∀ v : Val, sat (bs.map (fitClause 1)) v = true → ∀ b ∈ bs, clash A b v = false :=
  fun bs _ v hs => fit_resolves_all A bs 1 (by decide) v hs
```

### 4. 헌법·국회법 정족수 시범판 ([`pilot/README.md`](pilot/README.md))

- **`records_pick_readings`**: 남겨 둔 해석 12가지 가운데 2004·2016·2024(2회)·2024 한덕수 다섯 표결의 실제 결과와 모두 맞는 해석이 정확히 2개임을 증명
- **`acting_zone` / `han2024_depends`**: 재적 300명 기준 권한대행 탄핵 정족수 두 해석(과반수 vs 3분의 2)이 갈리는 구간이 정확히 **151~199표**임을 증명
- **`tie_already_fails`**: "가부동수인 때에는 부결된 것으로 본다"가 "출석의원 과반수의 찬성"에서 따라 나오는 확인적 규정임을 증명
- **`minority_chooses` / `two_step_literal`**: 국회법 제92조 일사부재의 구조와 헌법 제128조 제2항 두 단계 우회(`Findings/Amend.lean`) 형식화

---

## 🎯 왜 klaw인가? (설계 원칙과 등급 체계)

| 원칙 | 내용 |
|---|---|
| **1. 실행 중 무(無) LLM · 결정적 컴파일** | 원문 XML → 렉서/Earley 파서 → Norm IR → Lean 4 코드 생성까지 전 과정이 결정적 코드입니다. 같은 입력에서는 늘 같은 결과가 나옵니다. |
| **2. 해석 모호성 보존** | 문법상 해석이 갈릴 때 하나를 추측해 고르지 않고 가능한 모든 읽기(`Reading`)를 매개변수로 남겨 **"모든 읽기에서"** 또는 **"어떤 읽기에서"**로 증명합니다. 읽지 못한 문장은 채우지 않고 **"형식화 실패"**로 따로 셉니다. |
| **3. Lean 4 커널 증명 & 공리 감사** | `sorry`, `native_decide`, `admit`, 새 `axiom` 없이 커널 `decide`와 일반 정리로 닫습니다. `AuditCmd.lean`과 `leanchecker --fresh`가 표준 공리(`propext`, `Classical.choice`, `Quot.sound`)만 쓰는지 확인합니다. |
| **4. 공식 자료 & 가치중립적 사실** | 근거는 법령 원문, 판례, 헌재결정례, 법령해석례만 쓰며 학설은 쓰지 않습니다. "부당하다", "허점" 같은 평가 대신 `"인용 대상 조문이 없다"`, `"상황 W에서 두 규범이 같은 행위에 반대 양상을 준다"`처럼 사실만 적습니다. |

- **대상 위계**: `헌법 → 법률 → 시행령 → 시행규칙 → 행정규칙 → 조례·규칙`
- **발견 등급**:
  - **A**: 구조 결함 (없는 조·항·호·목·별표 인용 등). 생성기가 원문에서 추출한 법령 표에서 인용 대상이 없거나 삭제로 표시돼 있음을 Lean 커널이 계산해 확인합니다. 표를 원문에서 옳게 추출했는지와 인용을 옳게 이었는지는 커널 밖(Python 앞단)이며, 회귀 테스트와 N-버전 교차검증으로 측정합니다([신뢰 기반](docs/RIGOR.md#9-신뢰-기반-tcb-정리)).
  - **B**: 모든 상황에서 충돌합니다(`clash_all`).
  - **C**: 증인 상황에서 충돌하거나, 읽기에 따라 충돌합니다.
  - **M**: 기계적 신호입니다. 결함이라고 단정하지 않습니다.

---

## ⚙️ 작동 원리 (Architecture)

```mermaid
flowchart LR
    XML["법령 원문 XML<br/>(law.go.kr)"] --> P["1. Parse<br/>조·항·호·목 트리 + 왕복 검증"]
    P --> R["2. Resolve (링커)<br/>약칭·범위·조문 참조 해석"]
    R --> C["3. Check (구조)<br/>누락 인용·준용 순환·헌재 대조"]
    C --> L1["Lean: Refs/R*.lean<br/>Laws/B*.lean"]
    P --> LX["5. Lex<br/>인용·술어·조사 토큰화"]
    LX --> EP["6. Earley + SPPF<br/>읽기(reading) 보존 파서 + C 가속"]
    EP --> IR["7. IR 검사<br/>주체·양상·수치·과태료·Farkas·법률유보"]
    IR --> L2["Lean: Checks/C,F,R,K,Q,P,W,Z,T*.lean"]
    L1 --> SH["Shards/S*.lean (400모듈 샤드)<br/>#audit_axioms · leanchecker --fresh"]
    L2 --> SH
```

### 저장소 구성

| 디렉터리 | 내용 |
|---|---|
| `ksem/` | 주 파이프라인(클라우드 판). 전처리, 링커, 문장 문법, IR 검사, Lean 생성 |
| `ksem/_ksem_fast.c` | Earley·SPPF·의미 평가 가속용 C 확장. 순수 파이썬 경로와 동치이며 툴체인이 없으면 자동으로 파이썬 경로로 폴백합니다 |
| `ksem/knp.py`, `ksem/kfine.py` | Kiwi 0.25.1 기반 형태소 명사구 층(템플릿·디스크 캐시), 본문·별표 과태료 금액과 상한 추출·대조 |
| `ksem/kamend.py`, `ksem/fidelity.py` | 개정문을 이전 본문에 적용해 통합본과 대조, 규범 레코드가 원문 절과 맞는지 검사 |
| `ksem/analysis.py` | 컴파일러 분석 기법 모음(문법 린트, SCC, 지배자, 도달 정의, Datalog, Farkas 인증서 등). 기법별 상태는 [docs/RIGOR.md](docs/RIGOR.md) 11절 |
| [`compiler/`](compiler/README.md) | 맥 판 앞단과 링커. `--jobs` 병렬 실행을 지원하고 골격 인식률은 99.86%입니다. `ksem/merge_report.py`로 인용 오류·조문 수·위임·정의 충돌 4종 교차검증을 합니다 |
| `lean/` | 손으로 쓴 Lean 커널과 증명 예시. `lake build` |
| [`pilot/`](pilot/README.md) | v0.1 시범판. 헌법·국회법의 의결 정족수를 손으로 형식화했고, 실제 탄핵 표결 5건을 테스트로 씁니다 |
| `tests/` | 회귀 테스트, 기법별 시험, 손으로 쓴 견본 XML. `test_benchmark.py`, `test_audit_counterexamples.py`, `test_perf_equiv.py` 포함 |
| `scripts/check.sh` | 전체 검사. CI도 이 스크립트를 돌립니다 |
| `scripts/render_review.py` | 발견을 검토 카드로 만들고, 두 스냅샷의 발견 차이를 보고합니다 |
| `docs/` | [ROADMAP.md](docs/ROADMAP.md)(로드맵), [RIGOR.md](docs/RIGOR.md)(엄밀성 설계), [REVIEW.md](docs/REVIEW.md)(검토 흐름), `reading/`(컴파일러·Lean 기법 노트) |

<details>
<summary><b>컴파일러 로직 상세 안내 (<code>ksem/</code>)</b></summary>

| 단계 | 하는 일 | 코드 |
|---|---|---|
| 1 parse | 법령·자치법규·행정규칙 XML과 별표를 조/항/호/목 트리로 읽습니다. 호가지번호(제1호의2), 6자리 조례 조문번호, 본문만 있는 조문, 조문별 시행일(`--date`) 필터를 처리하고 Text 층 원문 왕복(`roundtrip`)을 검증합니다 | `klawc.py: parse_law_xml`, `articles_from_text`, `parse_annex` |
| 2 resolve (링커) | "「민법」 제3조", "같은 법", "이 영", "「X」 중 제N조", "제2항제3호", 목(目)·항 없는 조의 호·별표 인용과 "제1조부터 제3조까지 및" 범위(`art_range`)·목록을 해석합니다. 대상 법이 모호하면 후보를 남깁니다 | `klawc.py: resolve`, `CITE`, `REL_PI`, `LIST_GAP`, `bare_law_before` |
| 3 check (구조) | 없는 조·항·호·목·별표나 삭제된 조·항 인용(A), 항 없는 조의 호 인용, 중복 조문, 지배자 트리 위임 사슬과 위임 미이행 후보, 준용 순환(항 단위, "~를 준용한다"의 목적어만), 부칙 시행일 충돌, 부칙이 정한 효력 기한이 지난 조항 | `klawc.py: check`, `tarjan` |
| 헌재 대조 | 결정 주문에서 위헌·헌법불합치 대상 조를 뽑아, 아직 원문에 있는지, 개선입법 시한이 지났는지 봅니다. 결정 뒤 개정 표지가 있는 조는 `unconstitutionalAmendedAfter`로 따로 셉니다 | `klawc.py: detc_check` |
| 5 lex | 인용, 괄호, 서술어 패턴을 정규식으로 토큰으로 나눕니다. 술어 표(`PRED_RULES`)와 조사(받침)를 분석합니다 | `ksem.py: lex_refs`, `lex_pred`, `tags` |
| 6 parse | 격자(lattice) 단어 태깅 → 문맥자유문법 + Earley → 이진화 SPPF → 집합 값 속성 평가(lazy K-best). `_ksem_fast.c` C 확장(순수 파이썬 동치·자동 폴백)으로 가속하고, 비용이 같고 IR이 다른 해는 **읽기(reading)**로 남기며 절단 시 `readings_truncated`를 기록합니다 | `ksem.py: R`(문법), `earley`, `evaluate`, `rank`, `_ksem_fast.c` |
| 7 IR 검사 | `knp.py` 명사구 층(범위 모호성 읽기 보존)을 포함해 규범 IR(주체, 양상, 행위, 조건, 예외)을 LPT 스케줄링 병렬로 검사합니다. `다음 각 호` 열거·조응어·준용 치환(`"A"는 "B"로 본다`), 스코프 도달 정의·호 라벨 동치, 수치 구간, 과태료 상한(`kfine.py`), 기한 차이 제약 Farkas 인증서(`Checks/Z*`), 법률유보를 봅니다 | `ksemcheck.py: check_norm_shard`, `resolved`, `check_qty_shard`, `check_def_shard`, `deadlines` |
| emit | 법령·인용을 버킷(`Laws/B*`, `Refs/R*`)으로 묶고 400모듈 단위 샤드(`Shards/S*`)마다 공리 감사를 둡니다. `--incremental`은 무변경 건너뛰기와 `--detc`·인자 변화를 감지합니다 | `klawc.py: emit`, `ksemcheck.py: emit_checks` |

</details>

<details>
<summary><b>Lean 로직 상세 안내 (<code>lean/KLawC/</code>)</b></summary>

| 파일 | 내용 |
|---|---|
| `Core/Level.lean` | 위계(`Level`)와 상하 관계 `above`. 비반사성, 이행성 증명 |
| `Core/Refs.lean` | 조문 트리(균형 BST `ATree`), 인용 `Ref`, `Ref.ok`(목·항 없는 조의 호·삭제된 항·별표 존재와 발신 조문 생존 확인), 단형 생성 보조자(`mkP2`, `cA`, `appA` 등). 링커 출력 전체를 이 판정으로 커널이 검사합니다 |
| `Core/Deontic.lean` | 규범 = 양상, 행위, 조건 원자, 예외 원자. `clash`(충돌), `clash_all`(무조건 충돌), `consistent_of_check`(2^n 배정 열거로 "모든 상황에서 무모순" 증명), `clash_false_of_contra`·`clash_false_of_cond_exc`·`clash_false_of_exc_cond`·`clash_false_of_self_contra`(서로 반대인 조건·예외 리터럴이 있으면 원자 수와 무관하게 무모순) |
| `Core/Arith.lean` | 수치 구간 `Iv`, `disjoint_sound`, 유리수 열린·닫힌 구간 `memQ`·`disjointQ_sound`(겹치지 않는 두 구간은 동시에 만족할 수 없음), 위계별 법률유보 타입 |
| `Core/Farkas.lean` | 선형 제약의 Farkas 인증서 검사 `check`와 건전성 정리 `check_sound`. 파이썬이 찾은 기한·금액 모순을 커널이 다시 확인합니다 |
| `Core/Fine.lean` | 과태료 금액과 상한 `Fine`, `Fine.all_within` |
| `Core/Readings.lean` | "모든 읽기에서", "어떤 읽기에서" 진술 |
| `Core/OpenTexture.lean` | 불확정 개념을 해석하지 않은 상수로 두는 곳. `opaque`는 이 파일에서만 씁니다 |
| `Theories/Fit.lean` | **일반 정리 `fit_resolves`**: "이 법에 적합하면 ~하여야 한다"는, '적합'이 금지 조건과 양립할 수 없다는 제약 아래서는 같은 법의 금지 규범과 *어떤 상황에서도* 충돌하지 않습니다. 열거 없이 한 번 증명하고, 생성된 `Checks/F*.lean`은 이 정리를 적용만 합니다 |
| `Theories/Restrict.lean` | 행위 한정어 정리. 금지 쪽에만 있는 한정어가 있으면 의무를 지키면서 금지를 피하는 이행이 있고(`coexist`), 금지의 한정어가 모두 의무 쪽에 있으면 피할 수 없습니다(`unavoidable`) |
| `Theories/DutyClash.lean` | 동시 이행 불가: 두 의무가 함께 적용되고 두 행위가 함께 이행될 수 없다는 제약이 있으면 두 의무를 모두 지키는 이행은 없습니다 |
| `Theories/GraphCheck.lean` | 도달·고립 계산의 결정 함수. `check.sh` 7c가 파이썬 Datalog 결과와 맞대어 봅니다 |
| `Theories/Consistency.lean` | 충돌은 `Bool` 계산 결과일 뿐입니다. 언제나 충돌하는 규범 쌍이 있어도(`conflicting_pair_exists`) Lean 논리에는 모순이 들어오지 않습니다 |
| `Examples/Yaksa.lean` | 실제 예: 약사법 제21조의2제2항. ① 원자를 서로 독립으로 보면 충돌 증인이 있고, ② 적합 제약 아래서는 문법이 내는 **모든 읽기**에서 충돌이 없습니다 |
| `AuditCmd.lean`, `Audit.lean` | 공리 감사. `KLawC`의 모든 선언(`private` 포함)이 `propext`, `Classical.choice`, `Quot.sound`만 쓰는지 빌드 중에 확인합니다. `Init`/`Std`/`Lean` 모듈 스캔을 건너뛰어 샤드별 감사를 가속하며, 생성 프로젝트는 모듈을 400개씩 샤드(`KLawC/Shards/S*.lean`)로 묶고 샤드마다 감사합니다 |

모든 증명은 `sorry`와 `native_decide` 없이 커널 `decide`나 일반 정리로 닫힙니다.

</details>

---

## 🚀 빠른 시작 (Quick Start)

### 요구 사항

- **Python 3.12+** (`pip install -r requirements.txt`)
- **Lean 4 `v4.35.0`** (`elan`으로 설치 — [lean/lean-toolchain](lean/lean-toolchain), [pilot/lean-toolchain](pilot/lean-toolchain))

### 실행

```bash
# 전체 검사 (테스트, Lean 빌드, 공리 감사, 견본 끝에서 끝까지)
bash scripts/check.sh

# 소스 변경 시 전체 검사를 자동으로 다시 실행
python3 scripts/auto_build.py

# 감시하지 않고 전체 검사를 한 번만 실행
python3 scripts/auto_build.py --once

# 전체 빌드 결과를 README에 반영하지 않고 한 번만 실행
python3 scripts/auto_build.py --once --no-report

# 변경 파일에 따라 Lean, 해설서, 전체 코퍼스 재분석 또는 검사 빌드를 선택
python3 scripts/auto_build.py --mode auto

# 원문 스냅샷 전체를 처리해 통계를 다시 산출하고 README를 갱신
python3 scripts/auto_build.py --mode corpus \
  --snapshot /path/to/snapshot \
  --corpus-out build/corpus \
  --python .venv/bin/python

# 부분 빌드와 전체 빌드 실패 로그를 지정 이슈에 댓글로 등록
python3 scripts/auto_build.py --mode auto --issue 124

# Python 시험 직렬 실행 (실패 원인 진단)
CHECK_JOBS=1 bash scripts/check.sh

# 견본으로 끝에서 끝까지
python3 ksem/klawc.py all --raw tests/samples/sample --out /tmp/kx
cd /tmp/kx/lean && lake build

# 커널·예시만
cd lean && lake build

# 검증 세분도와 규범 레코드 충실도 측정
python3 ksem/granularity.py /tmp/kx

# 이전 실행과 견줘 바뀐 법령과 그것을 인용하는 법령만 알리고, 바뀐 것이 없으면 건너뜀
python3 ksem/klawc.py all --raw tests/samples/sample --out /tmp/kx --incremental

# 발견을 검토 카드로, 두 실행의 발견 차이를 보고서로
python3 scripts/render_review.py --build /tmp/kx --out /tmp/kx/REVIEW_CARDS.md
python3 scripts/render_review.py --diff /tmp/old /tmp/kx --out /tmp/diff.md

# 앞단(compiler/) 병렬 실행과 ksem 교차 검증 리포트
python3 compiler/build.py --snapshot /tmp/snap --out /tmp/fe --jobs 4
python3 ksem/merge_report.py --fe /tmp/fe --sem /tmp/kx --out /tmp/kx/REPORT.md
```

자동 감시기는 빌드 보고서를 직접 갱신하는 저장소 루트 `README.md`는 감시하지 않습니다.

`--mode corpus`는 스냅샷에 있는 모든 유형의 본문·목록 XML을 점검합니다. 규범 분석은 모든 원문 유형에 적용합니다(#258). 법령·행정규칙·자치법규를 먼저 빌드하고, 나머지 여섯 유형은 법령을 문맥으로 놓고 같은 단계(인용 해석 → 문장 문법 → 충돌 검사 → Lean)를 탑니다(`--no-docs`로 생략). `licbyl`은 목록에 본문이 없어 법령 XML 안의 별표를 읽습니다.

감시 중 빌드가 실행되는 동안 바뀐 파일도 다음 빌드에서 처리합니다. 실패 로그는 이슈에 자동 등록되며, 로그와 명령에 포함된 로컬 절대 경로는 가려집니다.

전체 검사는 독립 시험을 기본 2개씩 병렬 실행합니다(`CHECK_JOBS=1`~`4`). Python 시험별 종료 상태·시간과 검사 단계별 시간을 출력하고, 실패를 모아 마지막에 비정상 종료합니다. 실패한 실행의 임시 로그와 산출물을 보존하려면 `CHECK_KEEP_TMP=1 bash scripts/check.sh`를 실행합니다. `CHECK OK`는 스크립트에 명시된 검사 통과를 뜻하며, 모든 가능한 결함이 없음을 보증하지는 않습니다.

실데이터는 `--raw <법령 body 디렉터리>`로 넣습니다. 자치법규는 `--context <법률 body>`로 상위법을 문맥으로 줍니다. 문장층 결과는 `ksem.py`, `_ksem_fast.c`, 표기 규칙 표(`knorm.py`, `norm_rules.json`)의 해시를 키로 캐시되므로, 검사 단계만 고치면 캐시를 그대로 다시 씁니다.

### 최근 전체 빌드 결과

전체 코드 검증 실행일: **2026-12-11**. 코퍼스 통계 기준일은 상단 스냅샷 날짜를 따르며 전체 빌드에서 재산출되지 않습니다.

전체 검증은 `bash scripts/check.sh`로 실행해 `CHECK OK`를 확인했습니다.

| 항목 | 검증 결과 |
|---|---|
| 결과 | 전체 검증 성공 |
| 실행 시간 | 전체 140초 |
| 독립 Python/분석 시험 | 성공한 `PASS:` 항목 15개 |
| Lean 공리 감사 | 837개 선언 통과 |
| Lean 경고 | 3개 |
| 인용 구조 | 없는 조·항·호·목·별표, 삭제 항목, 항 없는 조의 호, 준용 순환과 지배자 위임 사슬 검사 |
| 규범 충돌 | 양상 반대 규범과 모든 상황 충돌 또는 증인 상황 충돌을 Lean 커널로 재검사 |
| 수치 모순 | 수치 구간과 기한 차이를 Farkas/수치 검사로 재검사하고 세법 견본 경계를 확인 |
| 위임 범위 | 세법 견본의 위임 한도와 국세·지방세 위치 대응 검사 |
| 단계 결과 | 아래 단계별 실행 시간을 이 실행의 로그에서 자동 추출 |

완료 단계:

- `1. Lean 소스의 금지 토큰`: 0초
- `2. opaque 는 Core/OpenTexture.lean 에서만`: 0초
- `3. 모든 모듈이 루트에서 import 됨`: 0초
- `4. Python 회귀·분석·동치 시험 (CHECK_JOBS=4)`: 6초
- `5. Lean 커널 빌드 + 공리 감사`: 0초
- `6. 견본으로 끝에서 끝까지 (생성 코드도 공리 감사)`: 117초
- `6b. 세법 견본: 누진 구간표, 위임 한도, 국세↔지방 위치 대응`: 4초
- `6c. 검사 모듈 견본 생성·빌드`: 4초
- `6d. Lean 게이트 변이 시험`: 8초
- `7. 시범판 빌드`: 1초
- `7b. Farkas 인증서 Lean 재검사`: 0초
- `7c. Datalog와 Lean 결과 대조`: 0초
- `8. REVIEW 태그 이슈 번호 검사`: 0초
- `9. Lean 경고 기록 (실패로 치지 않음, #26)`: 0초


---

## 📚 문서 안내 · 한계 · 기여와 감사

| 문서 | 설명 |
|---|---|
| [docs/guide/README.md](docs/guide/README.md) | 법·논리·Lean을 모르는 독자를 위한 해설서 (한국어·English, PDF는 CI `guide-pdf` 산출물) |
| [docs/RIGOR.md](docs/RIGOR.md) | 컴파일러 이론 대응표, 불변식, 신뢰 경계 |
| [docs/ROADMAP.md](docs/ROADMAP.md) | Phase 1~4 구현 내역 및 한계 기록 |
| [docs/RELEASING.md](docs/RELEASING.md) · [CHANGELOG.md](CHANGELOG.md) | 버전 체계, 릴리스 기준과 주기, 리눅스 설치(컨테이너·`install.sh`), 변경 기록 |
| [docs/REVIEW.md](docs/REVIEW.md) | Lean을 몰라도 참여할 수 있는 원문 대조 검토 절차 |
| [CONTRIBUTING.md](CONTRIBUTING.md) | 검토·오탐 신고·코드/Lean 기여 안내 |
| [AGENTS.md](AGENTS.md) | AI 에이전트와 사람 기여자가 함께 따르는 규칙 |

### 한계

원문을 논리식으로 옮기는 단계가 충실한지는 증명하지 않고 측정합니다. 판례와 해석례를 테스트로 쓰고, 문법이 읽지 못한 문장은 "형식화 실패"로 따로 셉니다. 위임 미이행처럼 인용 번호만으로 판단할 수 없는 유형은 M 등급 후보로만 냅니다.

### 기여와 감사

기여 방법은 [CONTRIBUTING.md](CONTRIBUTING.md)에 있습니다. Lean을 몰라도 발견 사항을 원문과 대조해 "예/아니오"로 검토할 수 있습니다.

금지 토큰 검사, `opaque` 위치 제한, 공리 감사, `-- REVIEW` 태그와 이슈를 잇는 검토 흐름은 [kuil09/korea-constitution-lean](https://github.com/kuil09/korea-constitution-lean)에서 배웠습니다. 그 저장소의 코드는 가져오지 않았고 생각만 빌렸습니다. 영감을 준 [lexifina/lean-us-law](https://github.com/lexifina/lean-us-law)와 [Catala](https://catala-lang.org/)에도 감사합니다.

### 라이선스

[Apache License 2.0](LICENSE)을 따릅니다. Copyright 2026 klaw-lean4 contributors. 기여한 코드와 문서도 같은 라이선스로 들어옵니다(라이선스 제5조).

`tests/samples/`의 XML은 시험용으로 손으로 쓴 가짜 법령입니다. 실제 법령 원문은 저장소에 넣지 않습니다. 법령 원문 자체는 저작권법 제7조에 따라 보호받지 않는 저작물이지만, 수집한 데이터는 각자 `law.go.kr` Open API로 받아 씁니다.
