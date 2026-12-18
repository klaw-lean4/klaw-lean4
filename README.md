<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/banner-dark.svg" />
  <img src="assets/banner-light.svg" alt="klaw-lean4: 대한민국 법령 컴파일러 및 Lean 4 형식 검증기 (Korean Law Compiler and Lean 4 Formal Verifier)" width="100%" />
</picture>

# klaw-lean4

**대한민국 법령·행정규칙·자치법규를 컴파일해 인용 구조와 규범 충돌을 Lean 4 커널로 검증합니다**

*Deterministic Compiler and Lean 4 Formal Verifier for Korean Statutes, Regulations, and Ordinances — Zero LLM at Runtime*

[![CI](https://github.com/klaw-lean4/klaw-lean4/actions/workflows/ci.yml/badge.svg)](https://github.com/klaw-lean4/klaw-lean4/actions/workflows/ci.yml)
[![Lean 4](https://img.shields.io/badge/Lean_4-v4.35.0-blue.svg)](lean/lean-toolchain)
[![Rust](https://img.shields.io/badge/Engine-Rust-CE422B.svg)](rust/Cargo.toml)
[![Axioms Audited (law+admrul)](https://img.shields.io/badge/Axioms_Audited_law%2Badmrul-350%2C952-blueviolet.svg)](lean/KLawC/Audit.lean)
[![License](https://img.shields.io/badge/License-Apache_2.0-orange.svg)](LICENSE)

**한국어** · [English](README.en.md) · [프로젝트 웹사이트](https://klaw-lean4.github.io/klaw-lean4/) · [비전공자 해설서](docs/guide/README.md)

[무엇을 검사하나](#무엇을-검사하나) · [핵심 검증 결과](#핵심-검증-결과) · [원문 대조 사례](#원문-대조로-확인한-실제-사례) · [전체 통계](#전체-코퍼스-상세-통계) · [설계 원칙](#설계-원칙과-등급-체계) · [작동 구조](#작동-구조) · [빠른 시작](#빠른-시작) · [자주 묻는 질문](#자주-묻는-질문)

</div>

---

`klaw-lean4`는 법제처(`law.go.kr`) 대한민국 법령 원문 XML을 **결정적 Rust 컴파일러**로 읽어 **Lean 4 정리**로 옮긴 뒤, **인용 구조(없는 조·항·호·목 인용), 규범 충돌, 수치·과태료·기한 모순, 위임 범위**를 Lean 4 커널로 검사하는 오픈소스 형식 검증기입니다. 검증 실행 중에는 LLM을 전혀 쓰지 않으므로, 같은 법령 원문을 넣으면 언제나 바이트까지 같은 결과가 나옵니다.

**English Overview:** `klaw-lean4` is a deterministic computational law compiler and Lean 4 formal verifier for South Korean statutory law (`law.go.kr` XML to Lean 4 kernel, Rules as Code). Across **191,860** statutes, administrative rules, and local ordinances, it verified **2,716,338** cross-references and audited **1,697,751** Lean 4 declarations across build runs with zero `sorry`, zero `native_decide`, and zero runtime LLMs. See [README.en.md](README.en.md) or the [English site](https://klaw-lean4.github.io/klaw-lean4/en/).

> [!NOTE]
> 실제 법령 원문 XML은 이 저장소에 포함되어 있지 않습니다. 사용자가 `law.go.kr` Open API로 직접 내려받아 입력하며, [`tests/samples/`](tests/samples/)에는 시험용으로 손수 작성한 가상 법령 XML만 들어 있습니다. 이 저장소가 내는 결과는 조문 문구와 논리 구조에서 확인한 기계적·형식적 사실이며, 법적 효력이나 정책적 당부에 관한 법률 판단이 아닙니다.

---

## 무엇을 검사하나

대한민국 법령은 `헌법 → 법률 → 시행령 → 시행규칙 → 행정규칙 → 조례·규칙`의 위계로 이어집니다. `klaw-lean4`는 이 전체 위계를 컴파일러처럼 읽고 네 가지를 검사합니다.

<table>
  <tr>
    <td width="50%" valign="top">
      <strong>1. 인용 구조 (없는 조문 · 순환 인용)</strong><br />
      <code>「민법」 제3조</code>, <code>같은 법 제2항제3호</code>, <code>별표 1</code> 같은 인용이 실제로 존재하는 조·항·호·목·별표를 가리키는지, 삭제된 조문이나 자기 자신을 순환 준용하지 않는지 검사합니다.
    </td>
    <td width="50%" valign="top">
      <strong>2. 규범 충돌 · 정의 불일치</strong><br />
      같은 상황에서 한 조문은 <code>하여야 한다</code>(의무), 다른 조문은 <code>하여서는 아니 된다</code>(금지)로 겹치는지, 한 법령 안에서 같은 용어를 두 곳에서 다르게 정의하지 않았는지 찾습니다.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <strong>3. 수치 · 과태료 · 기한 모순</strong><br />
      하위 법령의 금액·비율·기한이 상위법이 정한 구간 밖에 있는지, 본문과 별표의 과태료 상한이나 세법 누진 구간표 경계가 어긋나지 않는지 Farkas 인증서와 구간 검사로 확인합니다.
    </td>
    <td width="50%" valign="top">
      <strong>4. 위임 범위 · 법률유보 후보</strong><br />
      상위법의 <code>대통령령으로 정한다</code> 위임을 하위 법령이 이행했는지 지배자 트리로 추적하고, 조례 등이 상위법 근거 없이 의무를 두는지 기계적 후보로 표시합니다.
    </td>
  </tr>
</table>

---

## 핵심 검증 결과

코드를 읽지 않아도 `klaw-lean4`가 대한민국 법령 코퍼스 전체를 대상으로 무엇을 얼마나 검증했는지 먼저 확인할 수 있습니다.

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

> 전체 코드 검증(`scripts/check.sh`) 실행일: **<!-- AUTO_BUILD_DATE -->2026-12-11<!-- /AUTO_BUILD_DATE -->** *(코퍼스 재분석과 별도 관리)*.

| 검증 대상 코퍼스 | 규모 | 원문 왕복·인용·IR | 구조·충돌 지표 | Lean 4 커널 검증 결과 |
|---|---|---|---|---|
| **법령·행정규칙 통합 (`law` + `admrul`)** | **29,512건** | 원문 왕복 **206,511 / 206,511** (100.000%)<br>유효 인용 **1,094,422 / 1,120,717** (97.65%)<br>문장·항목 IR **2,595,333 / 2,681,591** (96.78%) | 구조 결함 신호(A) **16,854**<br>규범 충돌 후보 **65** · 해소 **2,071**<br>수치 충돌 **0** · 정의 충돌 **27**<br>위임 미이행 후보(M) **1,621** · 법률유보 후보 **87,220** | Lean 감사 **350,952개 선언** 통과 |
| **자치법규 전체 (`ordin`)** | **162,348건** | 원문 왕복 **2,467,327 / 2,467,327** (100.000%)<br>유효 인용 **1,621,916 / 1,677,620** (96.68%)<br>문장·항목 IR **8,261,367 / 8,513,861** (97.03%) | 구조 결함 신호(A) **145,307**<br>규범 충돌 후보 **179** · 해소 **2,088**<br>수치 충돌 **11** · 정의 충돌 **60**<br>위임 미이행 후보(M) **0** · 법률유보 후보 **261,103** | Lean 감사 **1,346,799개 선언** 통과 (실행 합계) |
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

## 원문 대조로 확인한 실제 사례

아래 사례는 **2026-12-09** 스냅샷의 원문 XML과 파이프라인이 찾은 후보를 사람이 직접 대조해 `확인`으로 기록한 목록입니다([`docs/ir-report/findings.jsonl`](docs/ir-report/findings.jsonl)). 사실 확인은 조문 문구 자체에 한정하며, **A는 구조 결함 신호, C는 Lean이 증인 상황을 찾은 충돌 후보, M은 정의 불일치 등 기계적 신호**이지 법적 결론이 아닙니다.

### 1. 존재하지 않는 조·항·목 인용 (등급 A · 원문 대조 확인)

| 대상 법령·행정규칙 | 발신 조문 | 인용 대상 | 원문 대조로 확인한 사실 |
|---|---|---|---|
| **주류제조관리사에 관한 규칙** | `제5조` | 「주세법」 `제19조 제6항` 단서 | 규칙 제5조가 「주세법」 제19조제6항 단서를 인용하지만, 「주세법」 제19조는 제5항까지만 존재함 |
| **국제상표등록출원 심사사무취급규정** | `제20조의4 제1항` | 「상표법 시행규칙」 `제34조 제3항` | 규정 제20조의4가 「상표법 시행규칙」 제34조제3항을 인용하지만, 제34조는 제2항까지만 존재함 |
| **과학기술기본법 시행규칙** | `제9조 제1항` | 시행령 `제49조 제3호 라목` | 시행규칙 제9조가 시행령 제49조제3호 라목을 인용하지만, 시행령 제49조제3호에는 목이 없음 |

### 2. 같은 용어를 다르게 정의한 사례 (등급 M · 원문 대조 확인)

| 구분 | 대상 법령·규칙·자치법규 | 조문 (정의 용어) | 원문 대조로 확인한 사실 |
|---|---|---|---|
| 법령·행정규칙 | **국토교통부 부패신고 처리 및 신고자 보호 등에 관한 규정** | `제2조 제4호 · 제7호` (`공직자`) | 제4호는 국토교통부 소속 직원을, 제7호는 부패방지권익위법 제2조제3호의 자를 각각 `"공직자"`로 정의 |
| 법령·행정규칙 | **강원지방우정청 CS강사 운영에 관한 지침** | `제2조 제1항 · 제2항` (`CS강사`) | 제1항은 현장 CS교육 담당자라 하고 총괄국 CS강사에 같은 약칭을 붙이며, 제2항은 일상교육 수행 강사라 정의 |
| 법령·행정규칙 | **국립나주병원 의무기록관리규정** | `제2조 제1항 · 제11조 제1항` (`의무기록`) | 제2조는 진료·치료·결과를 기록한 문서·정보로, 제11조는 진료 기록이 누락 없이 기록된 상태로 정의 |
| 법령·행정규칙 | **(새만금개발청) 기술자문위원회 운영규정** | `제11조 제2항 제3호 · 제39조 제2항 제3호` (`재심의`) | 제11조는 중대 결함을 재작성한 뒤 다시 심의할 의안을, 제39조는 원안 의결이 부적절해 유보할 경우를 정의 |
| 자치법규 | **고흥군 100원 택시 운행 및 이용주민 지원에 관한 조례·시행규칙** | 조례 `제2조 제3호` · 시행규칙 `제8조` (`마을 대표자`) | 조례는 100원 택시 운영위원회 위원장, 시행규칙은 마을의 이·반장과 군수가 인정할 때 선정된 사람으로 정의 |
| 자치법규 | **계룡시 상수도 급수 조례·시행규칙** | 조례 `제2조 제2호` · 시행규칙 `제2조 제2항` (`급수공사`) | 조례는 급수설비의 신설·개조·수선·철거 공사를, 시행규칙은 급수관 분기부터 계량기·급수전까지의 설치 일체를 정의 |

### 3. 의무와 금지가 겹치는 충돌 후보 (등급 C · 원문 대조 확인)

- **[문화유산 및 미술품 물납 심의에 관한 규정](https://www.law.go.kr/법령/%EB%AC%B8%ED%99%94%EC%9C%A0%EC%82%B0%EB%B0%8F%EB%AF%B8%EC%88%A0%ED%92%88%EB%AC%BC%EB%82%A9%EC%8B%AC%EC%9D%98%EC%97%90%EA%B4%80%ED%95%9C%EA%B7%9C%EC%A0%95)** (`제5조 제1항 · 제2항`): 제1항은 제4조 심의·의결에 따라 물납이 필요하다고 인정하면 관할 세무서장에게 물납을 요청해야 한다고 정하고, 제2항은 열거된 각 호에 해당하면 요청할 수 없다고 정합니다. 두 요건이 함께 성립하는 증인 상황에서 같은 행위에 의무와 금지(권한 없음)가 겹쳐 C 후보로 표시했으며, 실제 요건의 해석이나 법 적용은 판정하지 않습니다.

<details>
<summary><b>원문 대조 인용 메모 펼치기 (10건)</b></summary>

1. **주류제조관리사에 관한 규칙 (`제5조`)**: `"제19조제6항 단서에 따라 학과시험을 면제받으려는 사람은"` / 「주세법」 `제19조`는 `⑤ 이미 납부하였거나 납부하여야 할 가산세는`까지 있음.
2. **국제상표등록출원 심사사무취급규정 (`제20조의4 제1항`)**: `"상표법시행규칙 제34조제3항의 규정에 따라 추첨에 참여할 3인의 심사관을"` / 「상표법 시행규칙」 `제34조`는 `② 심사관은 제1항에 따른 결정을 하려는 경우에는 지식재산처장에게 보고하고`까지 있음.
3. **과학기술기본법 시행규칙 (`제9조 제1항`)**: `"영 제49조제3호 라목의 규정에 따라 육성대상으로 지정하는 법인 또는 단체는"` / 시행령 `제49조 제3호`에는 목이 없음.
4. **국토교통부 규정 (`제2조 제4호 · 제7호`)**: `"공직자"`를 제4호는 국토교통부 소속 공무원·무기계약직 등 소속 직원 전체로, 제7호는 「부패방지 및 국민권익위원회의 설치와 운영에 관한 법률」 제2조제3호의 어느 하나에 해당하는 자로 각각 정의.
5. **강원지방우정청 지침 (`제2조 제1항 · 제2항`)**: 제1항은 `"CS강사"`를 우체국 현장의 CS교육 담당자로 정의하고 총괄국 CS강사에 같은 약칭을 붙이며, 제2항은 총괄국 CS 일상교육을 수행하는 강사로 다시 정의.
6. **국립나주병원 규정 (`제2조 제1항 · 제11조 제1항`)**: 제2조는 진료·치료 및 결과에 관해 기록한 문서 또는 정보로, 제11조는 입원기록에서 퇴원기록까지 누락 없이 기록된 상태로 `"의무기록"`을 정의.
7. **새만금개발청 규정 (`제11조 제2항 제3호 · 제39조 제2항 제3호`)**: 제11조는 중대한 결함으로 일부·전부를 재작성한 뒤 다시 심의할 의안, 제39조는 원안 의결이 부적절해 유보할 경우를 `"재심의"`로 정의.
8. **고흥군 100원 택시 조례·시행규칙 (`제2조 제3호` · `제8조`)**: 조례는 `"마을 대표자"`를 100원 택시 운영위원회 위원장으로, 시행규칙은 마을의 이·반장과 군수가 인정할 때 선정된 사람으로 정의.
9. **계룡시 상수도 급수 조례·시행규칙 (`제2조 제2호` · `제2조 제2항`)**: 조례는 `"급수공사"`를 급수설비의 신설·개조·수선·철거 공사로, 시행규칙은 급수관 분기부터 계량기·급수전까지의 설치 일체로 정의.
10. **문화유산 및 미술품 물납 심의에 관한 규정 (`제5조 제1항 · 제2항`)**: 제1항의 물납 요청 의무와 제2항 각 호의 요청 금지 문구가 함께 존재해 증인 상황에서 충돌 후보(C)로 확인.

</details>

### 4. Lean 4 수학적 증명 사례

- **헌법·국회법 정족수 시범판 ([`pilot/README.md`](pilot/README.md))**:
  - `records_pick_readings`: 남겨 둔 해석 12가지 가운데 2004·2016·2024(2회)·2024 한덕수 다섯 표결의 실제 결과와 모두 맞는 해석이 정확히 2개임을 증명.
  - `acting_zone` / `han2024_depends`: 재적 300명 기준 권한대행 탄핵 정족수 두 해석(과반수 vs 3분의 2)이 갈리는 구간이 정확히 **151~199표**임을 증명.
  - `tie_already_fails`: "가부동수인 때에는 부결된 것으로 본다"가 "출석의원 과반수의 찬성"에서 따라 나오는 확인적 규정임을 증명.
  - `minority_chooses` / `two_step_literal`: 국회법 제92조 일사부재의 구조와 헌법 제128조 제2항 두 단계 우회([`pilot/KLaw/Findings/Amend.lean`](pilot/KLaw/Findings/Amend.lean)) 형식화.
- **약사법 제21조의2 제2항 ([`lean/KLawC/Examples/Yaksa.lean`](lean/KLawC/Examples/Yaksa.lean))**: 문법이 여러 해석(`R1`, `R2`)을 낼 때 하나를 임의로 고르지 않습니다. 원자를 독립으로 보면 충돌 증인이 존재하지만(`witness_R1`, `witness_R2`), `'이 법에 적합'`이라는 조건이 같은 법의 금지 조건과 양립할 수 없다는 제약을 넣으면 **문법이 내는 모든 읽기·모든 상황**에서 충돌이 없음을 일반 정리 `fit_resolves_all`로 증명합니다.

```lean
/-- 1. 원자를 독립으로 보면: 두 읽기 모두에 충돌 증인이 있다 (신고 받음, 적합, 비약사·비한약사). -/
theorem witness_R1 : ∃ b ∈ R1, clash A b (ofList [0, 1]) = true := ⟨B11, by simp [R1], by decide +kernel⟩
theorem witness_R2 : ∃ b ∈ R2, clash A b (ofList [0, 1]) = true := ⟨B22, by simp [R2], by decide +kernel⟩

/-- 2. 적합 제약 아래에서는 모든 읽기, 모든 상황, 모든 금지 규범에 대해 충돌이 없다. -/
theorem no_conflict_all_readings :
    ∀ bs ∈ readings, ∀ v : Val, sat (bs.map (fitClause 1)) v = true → ∀ b ∈ bs, clash A b v = false :=
  fun bs _ v hs => fit_resolves_all A bs 1 (by decide) v hs
```

---

## 전체 코퍼스 상세 통계

아래 표는 Rust `klaw-tools readme-sync corpus`가 갱신하며 [웹사이트 결과 페이지](https://klaw-lean4.github.io/klaw-lean4/results/)에도 그대로 반영됩니다.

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

위임 미이행과 법률유보 수치는 기계적 후보이며, 법령상 결함으로 단정하지 않습니다. Lean 감사 선언은 각 빌드 실행의 검사 수를 합산합니다(상단 배지의 `350,952`는 법령·행정규칙 몫이고, `1,697,751`은 자치법규 분할 실행 감사분 `1,346,799`를 더한 실행 합계입니다). 법령·행정규칙 분석 건수(`29,512`)와 카탈로그 합계(`30,007` = 법령 `5,640` + 행정규칙 `24,367`)의 차이 `495건`은 2026-12-09 빌드 당시 `법령ID` 중복 건너뜀(`duplicate_skipped`, `#410`에서 `kind:id` 분리)이며, 자치법규는 카탈로그 `162,349건` 중 API 미제공 1건을 제외한 본문 XML `162,348건`을 분석합니다(상위 법령 문맥 `--context` `5,640건`은 법령 수에 중복 합산하지 않음). 전체 코드 검증(`scripts/check.sh`)은 코퍼스 재분석을 수행하지 않으므로 별도로 기록합니다.
<!-- AUTO_CORPUS_REPORT_END -->

> [!WARNING]
> **구조 신호(A) 수에는 링커·파서 오탐이 섞여 있습니다.** A는 "생성기가 읽은 조문 표에 인용 대상이 없다"를 커널이 확인한 것이고, 표와 인용 연결을 옳게 읽었는지는 커널 밖입니다(아래 [등급 체계](#설계-원칙과-등급-체계)). 2026-12-09 스냅샷 빌드를 원문과 대조한 결과는 다음과 같습니다(#145).
> - 법령·행정규칙 A 인용 결함(없는 조·항·호·목) 13,419건에서 무작위 30건을 대조했습니다. 원문과 맞는 것은 8건, 다른 문서 인용을 자기 법으로 이은 것이 12건, 별표·표 안의 호를 잘못 읽은 것이 4건, 원문 조문이 빈 것이 1건, 가르기 어려운 것이 5건입니다(#265, #220).
> - 자치법규 A 145,307건 가운데 120,515건은 "별표 목록에 없는 인용"이고, 그 대부분은 자치법규 XML의 별표 구분·번호를 첨부 순번으로 읽은 탓입니다(#252).
>
> 이 이슈들을 고친 뒤 다시 빌드한 수로 위 표를 바꿉니다.

---

## 설계 원칙과 등급 체계

| 원칙 | 설명 |
|---|---|
| **1. 실행 중 무(無) LLM · 결정적 컴파일** | 원문 XML 파싱 → 렉서/Earley 문법 파서 → 규범 IR → Lean 4 코드 생성까지 전 과정이 결정적 코드입니다. 같은 입력에서는 언제나 같은 결과가 나옵니다. |
| **2. 해석 모호성 보존** | 문법상 해석이 갈릴 때 하나를 추측해 고르지 않고 가능한 모든 읽기(`Reading`)를 매개변수로 남겨 **"모든 읽기에서"** 또는 **"어떤 읽기에서"**로 증명합니다. 읽지 못한 문장은 채우지 않고 **"형식화 실패"**로 따로 셉니다. |
| **3. Lean 4 커널 증명 & 공리 감사** | `sorry`, `native_decide`, `admit`, 새 `axiom` 없이 커널 `decide`와 일반 정리로 닫습니다. `AuditCmd.lean`과 `leanchecker --fresh`가 표준 공리(`propext`, `Classical.choice`, `Quot.sound`)만 쓰는지 확인합니다. |
| **4. 공식 자료 & 가치중립적 사실** | 근거는 법령 원문, 판례, 헌재결정례, 법령해석례만 쓰며 학설과 논문은 쓰지 않습니다. 가치 판단 대신 `"인용 대상 조문이 없다"`, `"상황 W에서 두 규범이 같은 행위에 반대 양상을 준다"`처럼 사실만 적습니다. |

| 등급 | 의미 | 검증 경계 |
|---|---|---|
| **A** | **구조 결함** (없는 조·항·호·목·별표 인용 등) | 생성기가 추출한 조문 표에서 대상이 없거나 삭제로 표시돼 있음을 Lean 커널이 확인합니다. 표·인용 추출 자체는 커널 밖이며 원문 왕복(`roundtrip`)·변이 시험·회귀 시험으로 측정합니다([신뢰 기반](docs/RIGOR.md#9-신뢰-기반-tcb-정리)). |
| **B** | **무조건 충돌** (`clash_all`) | 가능한 모든 상황에서 두 규범이 같은 행위에 반대 양상을 줍니다. |
| **C** | **조건부 충돌 후보** | 증인 상황에서 충돌하거나, 문법상 특정 읽기(`Reading`)에 따라 충돌합니다. |
| **M** | **기계적 신호** | 정의 불일치·위임 미이행 후보·법률유보 후보 등 기계적 탐지 신호이며 결함으로 단정하지 않습니다. |

---

## 작동 구조

현재 기본 실행·개발 파이프라인은 [`rust/`](rust/README.md) 워크스페이스(18개 크레이트)이며, `lean/`(Lean 4 `v4.35.0`) 커널이 모든 증명을 독립적으로 감사합니다.

```mermaid
flowchart LR
    XML["법령 원문 XML<br/>(law.go.kr)"] --> P["1. Parse (klaw-xml)<br/>조·항·호·목 트리 + 왕복 검증"]
    P --> R["2. Resolve (klaw-resolve)<br/>약칭·범위·조문 참조 해석"]
    R --> C["3. Check (klaw-check)<br/>누락 인용·준용 순환·헌재 대조"]
    C --> L1["Lean: Refs/R*.lean<br/>Laws/B*.lean"]
    P --> LX["4. Sentence (ksem-front / klaw-sem)<br/>렉싱 + Earley·SPPF 읽기 보존"]
    LX --> IR["5. IR 검사 (klaw-norm · klaw-num)<br/>양상 충돌·수치·과태료·Farkas·법률유보"]
    IR --> L2["Lean: Checks/C,F,R,K,Q,P,W,Z,T*.lean"]
    L1 --> SH["6. Shards/S*.lean (400모듈 샤드)<br/>#audit_axioms · leanchecker --fresh"]
    L2 --> SH
```

### 저장소 구성

| 디렉터리 | 역할 |
|---|---|
| [`rust/`](rust/README.md) | 기본 실행 파이프라인·구동기·도구(`klaw-build`, `klaw-xml`, `klaw-resolve`, `klaw-check`, `klaw-emit`, `klaw-tables`, `klaw-num`, `klaw-audit`, `klaw-knp`, `klaw-rec`, `klaw-sem`, `klaw-norm`, `ksem-earley`, `ksem-front`, `klaw-tools`, `klaw-fetch`, `klaw-kb`, `klaw-db`) |
| `lean/` | 손으로 작성한 Lean 4 커널(`KLawC/Core/`, `KLawC/Theories/`, `Audit.lean`)과 증명 예시(`Examples/Yaksa.lean`) |
| [`pilot/`](pilot/README.md) | v0.1 시범판. 헌법·국회법 의결 정족수를 형식화하고 실제 탄핵 표결 5건으로 검증 |
| [`db/`](db/README.md) | 조회·검색·개정 이력 보관용 PostgreSQL 17+ 원본 스키마 및 Elasticsearch(`nori`) 동기화 |
| `tests/` | 가상 법령 견본(`samples/`)과 문장·세법·근로시간 회귀 입력 |
| `docs/` | [해설서](docs/guide/README.md), [RIGOR.md](docs/RIGOR.md), [ROADMAP.md](docs/ROADMAP.md), [REVIEW.md](docs/REVIEW.md), [RELEASING.md](docs/RELEASING.md) |
| `site/` | GitHub Pages Jekyll 정적 사이트 소스([klaw-lean4.github.io/klaw-lean4](https://klaw-lean4.github.io/klaw-lean4/)) |
| `scripts/` | 전체 검사(`check.sh`), 설치(`install.sh`), 보고서·수집 보조 스크립트 |
| `ops/` | 작업 큐·현황판·원격 워커(`check.sh` 4단계 시험 대상) |

<details>
<summary><b>파이프라인 단계별 상세 (<code>rust/</code>)</b></summary>

| 단계 | 하는 일 | Rust 구현 |
|---|---|---|
| 1 parse | 법령·자치법규·행정규칙 XML과 별표를 조/항/호/목 트리로 읽고 Text 층 원문 왕복(`roundtrip`)을 검증합니다 | `klaw-xml` |
| 2 resolve | `"「민법」 제3조"`, `"같은 법"`, `"이 영"`, `"제1조부터 제3조까지"` 범위(`art_range`)·별표 인용을 잇고 모호하면 후보를 남깁니다 | `klaw-resolve` |
| 3 check | 없는 조·항·호·목·별표(A), 삭제 조문, 지배자 트리 위임 사슬, 항 단위 준용 순환, 부칙 시행일·효력 기한, 결정 주문에서 위헌·헌법불합치 대상 조를 뽑아 대조 | `klaw-check` |
| 4 sentence | 인용·괄호·술어 표(`PRED_RULES`) 렉싱 후 격자 단어 태깅 → CFG + Earley + SPPF로 모든 읽기 보존 | `ksem-front`, `ksem-earley`, `klaw-sem` |
| 5 IR 검사 | 명사구 층(`klaw-knp`), 양상 충돌, 스코프 도달 정의, 수치 구간, 과태료 상한(`klaw-num`), Farkas 기한 인증서, 법률유보 | `klaw-norm`, `klaw-num`, `klaw-knp` |
| 6 emit | 법령·인용을 버킷(`Laws/B*`, `Refs/R*`)과 400모듈 샤드(`Shards/S*`)로 묶어 공리 감사를 둡니다 | `klaw-emit` |

</details>

<details>
<summary><b>Lean 4 커널 모듈 상세 (<code>lean/KLawC/</code>)</b></summary>

| 파일 | 내용 |
|---|---|
| `Core/Level.lean` | 위계(`Level`)와 상하 관계 `above`. 비반사성, 이행성 증명 |
| `Core/Refs.lean` | 조문 트리(균형 BST `ATree`), 인용 `Ref`, `Ref.ok`(목·항 없는 조의 호·삭제된 항·별표 존재와 발신 조문 생존 확인) |
| `Core/Deontic.lean` | 규범(양상·행위·조건·예외 원자), `clash`, `clash_all`, `consistent_of_check`, 모순 리터럴 기반 무모순 정리 |
| `Core/Arith.lean` | 수치 구간 `Iv`, 유리수 열린·닫힌 구간 `memQ`·`disjointQ_sound`, 위계별 법률유보 타입 |
| `Core/Farkas.lean` | 선형 제약 Farkas 인증서 검사 `check`와 건전성 정리 `check_sound` |
| `Core/Fine.lean` | 과태료 금액과 상한 `Fine`, `Fine.all_within` |
| `Core/Readings.lean` | "모든 읽기에서", "어떤 읽기에서" 진술 |
| `Core/OpenTexture.lean` | 불확정 개념을 해석하지 않은 상수로 두는 곳(`opaque`는 이 파일에서만 허용) |
| `Theories/Fit.lean` | 일반 정리 `fit_resolves`: `'이 법에 적합'` 제약 아래 같은 법 금지 규범과 모든 상황에서 충돌 없음을 증명 |
| `Theories/Restrict.lean` | 행위 한정어 정리(`coexist` · `unavoidable`) |
| `Theories/DutyClash.lean` | 두 의무의 동시 이행 불가 정리 |
| `Theories/GraphCheck.lean` | 도달·고립 결정 함수 |
| `Theories/Consistency.lean` | 충돌은 `Bool` 계산 결과이므로 언제나 충돌하는 쌍이 있어도 Lean 논리에 모순이 들어오지 않음을 증명 |
| `Examples/Yaksa.lean` | 약사법 제21조의2제2항 실제 예시 |
| `AuditCmd.lean`, `Audit.lean` | `KLawC` 전체 선언이 표준 공리(`propext`, `Classical.choice`, `Quot.sound`)만 쓰는지 빌드 중 감사 |

</details>

---

## 빠른 시작

### 실행 환경 및 사전 조건

- **지원 OS**: 현재 공식 빌드·설치는 **Linux (x86_64)** 기준입니다.
- **필요 도구**: **Rust stable** (`cargo`), **Lean 4 `v4.35.0`** (`elan`으로 설치 — [lean/lean-toolchain](lean/lean-toolchain), [pilot/lean-toolchain](pilot/lean-toolchain)).
- **인증키 불필요 범위**: [`tests/samples/sample`](tests/samples/sample) 가상 견본 실행, Rust 워크스페이스 시험(`cargo test`), 전체 검증(`scripts/check.sh`)은 외부 API 키나 DB 없이 오프라인으로 바로 실행됩니다.
- **실제 법령 스냅샷 실행**: `law.go.kr` Open API 인증키(`OC`)를 받아 [`rust/klaw-fetch/`](rust/klaw-fetch/README.md)로 내려받은 뒤 실행합니다. 자치법규 의미 단계 포함 전체 빌드는 작업 하나당 약 6GB 메모리를 사용하므로 `--jobs`를 가용 메모리에 맞춰 설정합니다.

### 1. 컨테이너로 실행

첫 릴리스(`0.1.0`) 전이라 공개 컨테이너 이미지는 아직 없습니다(`VERSION`은 `0.0.0`). 저장소의 `Dockerfile`로 직접 빌드해 실행합니다.

```bash
docker build -t klaw-lean4 .
docker run --rm klaw-lean4 bash scripts/check.sh
```

### 2. Rust 빌드 및 검증 실행

```bash
git clone https://github.com/klaw-lean4/klaw-lean4.git
cd klaw-lean4

# 1) Rust 워크스페이스 릴리스 빌드 및 단위·통합 시험
cargo build --manifest-path rust/Cargo.toml --release -j 2
cargo test --manifest-path rust/Cargo.toml -j 2

# 2) Lean 4 커널 빌드 및 공리 감사
(cd lean && lake build)

# 3) README 자동 동기화 계약·링크·민감정보 검사 (Rust klaw-tools)
./rust/target/release/klaw-tools readme-sync check --root .

# 4) 저장소 전체 검사 (Rust, Lean 커널, 회귀·벤치마크)
bash scripts/check.sh
```

<details>
<summary><b>고급 실행 명령어 (전체 코퍼스 빌드 · Rust README 자동 동기화 · 법령 수집)</b></summary>

```bash
# Rust 수집기(klaw-fetch)로 law.go.kr 원문 스냅샷 수집
./rust/target/release/klaw-fetch --help

# Rust 구동기로 전체 스냅샷 빌드 (헌재 대조 포함)
./rust/target/release/klaw-build --help

# Rust klaw-tools 로 코퍼스/빌드 결과를 README.md · README.en.md 에 자동 반영
./rust/target/release/klaw-tools readme-sync corpus --snapshot /path/to/snapshot --out build/corpus --readme README.md --readme-en README.en.md
./rust/target/release/klaw-tools readme-sync build --log check.log --elapsed 140 --readme README.md --readme-en README.en.md

# 리눅스 일괄 설치 + 전체 검사
bash scripts/install.sh --check
```

</details>

### 최근 전체 빌드 결과

전체 코드 검증 실행일: **2026-12-11**. 코퍼스 통계 기준일은 상단 스냅샷 날짜를 따르며 전체 빌드에서 재산출되지 않습니다. 아래 단계 시간은 2026-12-11 실행 로그 기록이며, 이후 `scripts/check.sh`는 Rust + Lean 단일 스택(`0`, `0b`, `1`~`5`, `6`, `6b`, `6ba`~`6bg`, `6c`, `6d`, `7`~`9`, 파이썬 미사용)으로 확장되어 다음 전체 검증 시 `klaw-tools readme-sync build`가 갱신합니다.

전체 검증은 `bash scripts/check.sh`로 실행해 `CHECK OK`를 확인했습니다.

| 항목 | 검증 결과 |
|---|---|
| 결과 | 전체 검증 성공 |
| 실행 시간 | 전체 140초 |
| Lean 공리 감사 | 837개 선언 통과 |
| Lean 경고 | 3개 |
| 인용 구조 | 없는 조·항·호·목·별표, 삭제 항목, 항 없는 조의 호, 준용 순환과 지배자 위임 사슬 검사 |
| 규범 충돌 | 양상 반대 규범과 모든 상황 충돌 또는 증인 상황 충돌을 Lean 커널로 재검사 |
| 수치 모순 | 수치 구간과 기한 차이를 Farkas/수치 검사로 재검사하고 세법 견본 경계를 확인 |
| 위임 범위 | 세법 견본의 위임 한도와 국세·지방세 위치 대응 검사 |
| 단계 결과 | 아래 단계별 실행 시간을 이 실행의 로그에서 자동 추출 |

완료 단계 (2026-12-11 실행 기록; 현행 단계 구성은 `scripts/check.sh` 참고):

- `1. Lean 소스의 금지 토큰`: 0초
- `2. opaque 는 Core/OpenTexture.lean 에서만`: 0초
- `3. 모든 모듈이 루트에서 import 됨`: 0초
- `4. Rust 워크스페이스·큐·도구 빌드 및 시험`: 6초 (기록 당시 단계명과 다를 수 있음)
- `5. Lean 커널 빌드 + 공리 감사`: 0초
- `6. 견본 + 헌재결정례 끝에서 끝까지 (Rust klaw-build + 공리 감사)`: 117초 (기록 당시 `6. 견본으로 끝에서 끝까지`)
- `6b. 세법 견본: 누진 구간표, 위임 한도, 위임 근거 대조, 국세↔지방 위치 대응`: 4초
- `6c. 검사 모듈 견본 생성·빌드`: 4초
- `6d. Lean 게이트 변이 시험`: 8초
- `7. 시범판 빌드 + 공리 감사 + 커널 리플레이`: 1초
- `8. REVIEW 태그 이슈 번호 검사`: 0초
- `9. Lean 경고 기록 (실패로 치지 않음, #26)`: 0초

---

## 자주 묻는 질문

**Q. 왜 검증 실행 중에 LLM(생성형 AI)을 쓰지 않나요?**  
법령 검증은 같은 조문을 넣었을 때 언제나 같은 근거와 같은 결과가 나와야 합니다. `klaw-lean4`는 원문 파싱부터 Lean 4 정리 생성까지 전 과정을 결정적 코드로 실행합니다. LLM은 파싱에 실패한 문장의 규칙 표 갱신안을 제안하는 오프라인 단계에만 제한적으로 참고할 수 있으며, 그 결과도 전체 회귀·동치 게이트(`scripts/check.sh`)를 통과해야만 반영됩니다.

**Q. C나 M 등급 후보로 나오면 그 법령이 위법하거나 무효라는 뜻인가요?**  
아닙니다. **M**은 같은 용어가 두 곳에 다르게 정의된 경우처럼 기계가 포착한 신호이고, **C**는 문법상 특정 해석이나 증인 상황에서 두 규범이 겹친다는 형식적 후보입니다. 실제 법 적용에서 어느 규정이 우선하는지 또는 위법인지에 관한 판단은 하지 않습니다.

**Q. 법학이나 Lean 4를 몰라도 프로젝트에 기여할 수 있나요?**  
네. [기여 안내](CONTRIBUTING.md)와 [검토 절차](docs/REVIEW.md)에 따라, 도구가 찾은 후보를 법령 원문과 대조해 "예/아니오"로 확인하거나 오탐을 제보하는 것만으로도 큰 도움이 됩니다. 확인된 오탐은 해당 크레이트의 회귀 시험(`rust/<크레이트>/tests/`)으로 고정합니다.

**Q. 왜 Rust와 Lean 4를 함께 쓰나요?**  
`rust/`는 대규모 대한민국 법령·행정규칙·자치법규 코퍼스(191,860건)를 빠르고 일관된 메모리 사용량으로 컴파일·파싱·집계하는 단일 실행 엔진(`#366`)이며, `lean/`(Lean 4)은 생성된 정리와 일반 법 해석 원칙에 `sorry` 없이 수학적 공리 감사를 수행합니다.

**Q. 저장소에 실제 대한민국 법령 XML 파일이 들어 있나요?**  
아니요. 저장소에는 손으로 쓴 시험용 가상 XML(`tests/samples/`)만 들어 있습니다. 실제 법령 원문은 각 사용자가 `law.go.kr` Open API로 내려받아 사용합니다.

---

## 문서 안내 · 한계 · 기여와 라이선스

| 문서 | 설명 |
|---|---|
| [프로젝트 웹사이트](https://klaw-lean4.github.io/klaw-lean4/) | 검증 결과 요약, 원문 대조 사례 카드, 설치 안내 (GitHub Pages) |
| [docs/guide/README.md](docs/guide/README.md) | 법·논리·Lean을 모르는 독자를 위한 해설서 (한국어·English, PDF는 CI `guide-pdf` 산출물) |
| [docs/RIGOR.md](docs/RIGOR.md) | 컴파일러 이론 대응표, 불변식, 신뢰 경계 |
| [docs/ROADMAP.md](docs/ROADMAP.md) | Phase 1~4 구현 내역 및 한계 기록 |
| [docs/RELEASING.md](docs/RELEASING.md) · [CHANGELOG.md](CHANGELOG.md) | 버전 체계, 릴리스 기준과 주기, 리눅스 설치, 변경 기록 |
| [docs/REVIEW.md](docs/REVIEW.md) | Lean을 몰라도 참여할 수 있는 원문 대조 검토 절차 |
| [CONTRIBUTING.md](CONTRIBUTING.md) | 검토·오탐 신고·코드/Lean 기여 안내 |
| [AGENTS.md](AGENTS.md) | AI 에이전트와 사람 기여자가 함께 따르는 규칙 |

### 한계

원문을 논리식으로 옮기는 단계가 충실한지는 증명하지 않고 측정합니다. 판례와 해석례를 테스트로 쓰고, 문법이 읽지 못한 문장은 "형식화 실패"로 따로 셉니다. 위임 미이행처럼 인용 번호만으로 판단할 수 없는 유형은 M 등급 후보로만 냅니다.

### 기여와 감사

기여 방법은 [CONTRIBUTING.md](CONTRIBUTING.md)에 있습니다. Lean을 몰라도 발견 사항을 원문과 대조해 "예/아니오"로 검토할 수 있습니다.

금지 토큰 검사, `opaque` 위치 제한, 공리 감사, `-- REVIEW` 태그와 이슈를 잇는 검토 흐름은 [kuil09/korea-constitution-lean](https://github.com/kuil09/korea-constitution-lean)에서 배웠습니다. 그 저장소의 코드는 가져오지 않았고 생각만 빌렸습니다. 영감을 준 [lexifina/lean-us-law](https://github.com/lexifina/lean-us-law)와 [Catala](https://catala-lang.org/)에도 감사합니다.

### 라이선스

[Apache License 2.0](LICENSE)을 따릅니다. Copyright 2026 klaw-lean4 contributors. 기여한 코드와 문서도 같은 라이선스로 들어옵니다(라이선스 제5조). 제3자 저작물의 고지는 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)에 있습니다.

`tests/samples/`의 XML은 시험용으로 손으로 쓴 가짜 법령입니다. 실제 법령 원문은 저장소에 넣지 않습니다. 법령 원문 자체는 저작권법 제7조에 따라 보호받지 않는 저작물이지만, 수집한 데이터는 각자 `law.go.kr` Open API로 받아 씁니다.
