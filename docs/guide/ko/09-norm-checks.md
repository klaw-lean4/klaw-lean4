---
id: norm-checks
order: 9
lang: ko
title: 규범 충돌 검사와 해소
summary: 같은 주체·행위에 반대 양상을 주는 규범 쌍을 찾고, 배타 조건·단서·특칙·적합·위임 범위·특별법·한정어·구간으로 걸러 낸 뒤 남은 후보를 B·C 등급과 Lean 정리로 내고, 판정을 보류한 쌍은 Abstained로 분리하는 과정을 단계별로 설명합니다. 정의 충돌과 법률유보 후보도 다룹니다.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - crates/klaw-build/src/main.rs
  - repos.lock.json
  - lean/KLawC/Core/Deontic.lean
  - lean/KLawC/Theories/Fit.lean
  - lean/KLawC/Theories/Restrict.lean
  - lean/KLawC/Theories/Specialis.lean
  - lean/KLawC/Theories/Cover.lean
  - lean/KLawC/Core/Arith.lean
  - lean/KLawC/Theories/LocalReserve.lean
keywords:
  - 규범 충돌
  - 해소
  - 무모순 인증서
  - 증인
  - 덮개
  - 정의 충돌
  - 법률유보
---

# 규범 충돌 검사와 해소

이 장은 klaw의 가장 핵심적인 의미 검사, 즉 **규범 충돌** 검사를 처음부터 끝까지 따라갑니다. 함께 정의 충돌과 법률유보 후보 검사도 설명합니다. 4장에서 본 법 해석 원칙들이 여기서 실제 코드와 Lean 정리로 쓰입니다.

## 1. 큰 그림: 후보를 넓게 찾고, 증명으로 걸러 낸다

```text
 규범 레코드 (주체, 행위, 양상, 조건, 예외, 한정어 …)
   │
   │ ① (법령 가족, 주체, 행위)로 묶기
   ▼
 같은 묶음 안의 긍정(의무·허용) × 부정(금지·권한 없음) 쌍
   │
   │ ② 조건이 서로 배타인가?  ── 예 ──►  무모순 인증서 (Checks/K*)
   │
   │ ③ 원문 표지·법 해석 원칙으로 해소되는가?
   │      단서, 불구하고 특칙            ──►  Checks/V*
   │      이 법에 적합, 위임 범위          ──►  Checks/F*
   │      묵시적 특별규정 (같은 위계)      ──►  Checks/S*
   │
   │ ④ 행위 한정어로 공존하는가?
   │      한정어 원자                     ──►  Checks/R*
   │      기간·금액 구간                  ──►  Checks/I*
   ▼
 남은 충돌 후보 ──► B 등급 (모든 상황) 또는 C 등급 (증인 상황)  ──►  Checks/C*
 판정 보류 쌍   ──► Abstained 등급 (충돌도 해소도 아님)        ──►  abstained.jsonl
```

해소된 쌍은 버리지 않고 근거와 함께 `resolved.jsonl`에 남기며, 해소 근거마다 Lean 정리가 붙습니다. 남은 후보는 `conflicts.jsonl`에 기록됩니다. 판정을 내리지 않은 쌍은 해소로도 충돌로도 세지 않고 **Abstained 등급**으로 분리해 `abstained.jsonl`에 남깁니다. 이 검사는 `klaw-verify` 저장소의 Rust `klaw-norm`이 맡고, 허브의 `klaw-build`가 실행합니다. `coverage.json`의 `abstained` 건수와 `abstained.jsonl` 줄 수가 맞지 않으면 산출물이 완성된 것으로 보지 않습니다.

## 2. ① 묶기: 같은 주체, 같은 행위

모든 규범 쌍을 비교하면 수천억 쌍이 됩니다. 그래서 klaw는 **(법령 가족, 주체, 행위)**가 같은 규범끼리만 묶어 비교합니다.

- **법령 가족**: 법률과 그 시행령·시행규칙, 조례와 그 시행규칙(`family_key`, 2장).
- **주체**: 정규화한 주체 명사구.
- **행위**: 술어 어간을 정규화한 것(`lemma`).

묶음 안에서는 양상을 긍정(`OBL`, `PERM`)과 부정(`PROH`, `NOPOWER`)으로 나누고, 긍정 × 부정 쌍만 봅니다. 4장에서 본 "반대 양상" 짝이 모두 이 안에 들어갑니다.

묶음이 아주 크면 쌍의 수가 폭발합니다. klaw는 같은 **서명**(양상·조건·예외가 같은 것, `sig`)의 규범을 한 번만 판정하고, 한 서명 쌍에서 내는 후보 수에 상한(`PAIR_CAP`)을 둡니다. 상한을 넘은 쌍은 개수만 셉니다(실행 로그의 "상한 초과로 개수만 센 쌍").

> 참고: 이 묶기 방식은 **같은 낱말로 쓰인 주체와 행위**만 비교한다는 뜻이기도 합니다. "사업자"와 "제2조제3호의 자"는 같은 대상이어도 다른 묶음에 들어갑니다. `docs/RIGOR.md` 12절의 과거 측정에서는 주체가 정의어와 정확히 같은 경우가 14.3%뿐이었습니다. 현재값은 해당 실행의 측정 출력으로 확인합니다. 이것이 15장에서 다룰 "세분도의 한계"입니다.

## 3. ② 조건이 서로 배타: 무모순 인증서

두 규범의 조건이 함께 참일 수 없으면 두 규범은 어떤 상황에서도 함께 적용되지 않습니다. 예를 들어 한쪽은 "허가를 받은 경우", 다른 쪽은 "허가를 받지 아니한 경우"이면 둘은 배타입니다.

klaw는 이것을 Lean에서 원자 수와 무관한 일반 정리로 닫습니다(`lean/KLawC/Core/Deontic.lean`).

| 정리 | 조건 | 결론 |
|---|---|---|
| `clash_false_of_contra` | 한쪽 조건에 x, 다른 쪽 조건에 x의 부정 | 모든 상황에서 충돌 없음 |
| `clash_false_of_cond_exc` | 한쪽 조건에 x, 다른 쪽 예외에 x | 모든 상황에서 충돌 없음 |
| `clash_false_of_exc_cond` | 한쪽 예외에 x, 다른 쪽 조건에 x | 모든 상황에서 충돌 없음 |
| `clash_false_of_self_contra` | 한 규범 안의 조건끼리 또는 조건과 예외가 모순 | 모든 상황에서 충돌 없음 |

이런 짝을 찾지 못했을 때는 원자 64개(`ATOM_CAP = 64`)까지 선형 Resolution 반박 사슬을 합성해 `Theories/ResolutionCert.lean`의 `consistent_of_res`(추가 도메인 절이 있으면 `consistent_of_res_extra`)로 선형 시간에 닫고, 12개 이하의 단순 열거 폴백에는 `consistent_of_check`를 씁니다. 생성 코드(`Checks/K*.lean`)는 이렇게 생겼습니다.

```lean
/-- 무모순: 「…」 제N조 와 「…」 제M조 는
  조건이 서로 배타라 어떤 상황에서도 함께 적용되지 않는다. -/
def k0a : Norm := { mod := .obl, act := 0, conds := [(3, false)], excs := [] }
def k0b : Norm := { mod := .proh, act := 0, conds := [(3, true)], excs := [] }
theorem k0_consistent : ∀ v, clash k0a k0b v = false :=
  clash_false_of_contra _ _ 3 false (by decide) (by decide)
```

`docs/ROADMAP.md`에 따르면 Phase 1에서 `clash_false_of_contra`가 들어오면서 원자 수가 많은 쌍도 인증서를 낼 수 있게 되었습니다. 조건과 예외는 같은 원자 공간을 씁니다(감사 후 보강 `[C1]–[C8]`).

## 4. ③ 해소 규칙: 원문 표지와 법 해석 원칙

배타가 아닌 쌍은 `resolved(a, b)`가 다음 순서로 해소 근거를 찾습니다. 4장 3절의 표를 코드 관점에서 다시 정리합니다.

### 4.1 같은 항의 단서

같은 법령·조·항에서 한쪽이 본문, 다른 쪽이 단서이면 해소합니다. 단서 쪽이 "특별", 본문 쪽이 "일반"이 되고, 생성 코드 `Checks/V*.lean`은 `Specialis.resolves`를 적용합니다. 예외 관계는 레코드의 `exception_of` 칸으로 어느 규범의 예외인지 명시해 남깁니다(#933). 이 칸은 예외 관계를 드러내는 기록이며, 해소 여부는 이 절의 규칙과 붙은 Lean 정리로 판단합니다.

```lean
theorem v0_resolved : ∀ v, KLawC.Specialis.effClash v0g v0s v = false := KLawC.Specialis.resolves _ _
```

"일반이 특별에 양보한 뒤의 충돌(`effClash`)은 어떤 상황에서도 없다." 양보한다는 것 자체는 원문 표지가 정한다는 것이 전제로 드러나 있습니다.

### 4.2 "불구하고"·"제외하고" 특칙

한쪽 규범에 "제N조에도 불구하고", "…을 제외하고" 같은 표지(`overrides`)가 있고, 그 인용이 상대 조문을 가리키면 해소합니다. 다른 법령의 조문을 가리킬 때는 특칙 쪽 위계가 상대보다 같거나 높아야 합니다. 같은 조 안에서 특칙 표지가 있는 경우도 해소합니다. 모두 `Checks/V*.lean`으로 나갑니다.

### 4.3 "이 법에 적합"

의무·허용 쪽 규범이 "이 법에 적합하면" 같은 조건(`fit_atom`)을 갖고, 상대가 같은 법의 금지이면 해소합니다. 생성 코드 `Checks/F*.lean`은 `fit_resolves`를 적용합니다.

```lean
theorem f0_resolved : ∀ v, sat [fitClause 7 f0b] v = true → clash f0a f0b v = false :=
  fun v h => fit_resolves _ _ 7 (by decide) v h
```

"적합 제약(원자 7)을 만족하는 모든 상황에서 충돌이 없다." 1장의 「약사법」 예가 이 경우입니다.

### 4.4 위임 범위

상위 법령의 "대통령령으로 정하는 범위에서 할 수 있다"와, 같은 가족 하위 법령의 금지가 짝이면 해소합니다. 다만 위임받는 법령 종류와 상대 법령의 위계가 같고, 상대 조가 이 조를 **근거로 인용할 때만** 해소합니다(코드 주석: "#45 리뷰: 다른 근거 조의 금지는 남긴다"). '적합' 자리에 "위임 범위 요건" 원자를 넣어 같은 `fit_resolves`를 씁니다.

### 4.5 묵시적 특별규정

같은 위계에서 한쪽 요건·예외(조건 리터럴과 예외 원자 집합)가 다른 쪽 요건·예외를 **모두 포함하고 더 있으면**, 더 구체적인 쪽이 우선합니다. 생성 코드 `Checks/S*.lean`은 조건·예외 포함 관계를 커널이 확인하게 합니다.

```lean
theorem s0_special : KLawC.Specialis.subsumes s0g s0s = true := by decide
theorem s0_resolved : ∀ v, KLawC.Specialis.effClash s0g s0s v = false := KLawC.Specialis.resolves _ _
```

위계가 다르면 이 규칙으로 해소하지 않습니다(상위법 우선이 먼저라는 코드 주석). 이런 쌍은 충돌 후보로 남고 `scope`가 "상위법 충돌"로 기록됩니다.

## 5. ④ 행위 한정어: 같은 동사, 다른 방법

해소 규칙에 걸리지 않은 쌍은 **한정어**(곳·때·방법을 나타내는 부사어)를 비교합니다(`covers_detail`).

- 금지 쪽에 의무·허용 쪽에 없는 한정어가 있으면, 그 한정어를 만족하지 않는 방법으로 이행해 둘 다 지킬 수 있습니다. `Checks/R*.lean`이 `Restrict.coexist`를 적용합니다.
- 한정어가 기간·금액이고 수치를 지운 틀(`qual_template`, 예: "30일 이내에" → "#에")이 같으면 **구간**으로 비교합니다. 의무 구간이 금지 구간에 포함되지 않으면, 검사 단계가 "의무 구간 안, 금지 구간 밖"인 정수 하나를 고르고 `Checks/I*.lean`에서 커널이 확인합니다.

```lean
theorem w0_window : KLawC.Restrict.inW 0 (some 30) 20 = true ∧ KLawC.Restrict.inW 0 (some 10) 20 = false := by decide
```

(예: "30일 이내에 신고하여야 한다"와 "10일 이내에는 신고할 수 없다" — 20일째에 신고하면 둘 다 지킵니다. 견본 `tests/samples/sample_checks/law_K.xml` 제5조가 이 경우를 냅니다.)

한정어 해소는 **한정어 원자를 해석하지 않을 때의 결과**입니다. 실제 뜻으로 한 한정어가 다른 한정어를 함의하면 공존 증인을 쓸 수 없습니다(4장 6절).

### 효력 기한이 지난 조항

여기까지 남은 쌍이라도 한쪽이 **부칙이 정한 효력 기한이 기준일 전에 지난 조항**이면 충돌 후보로 내지 않습니다(#214, [7장](07-structure-checks.md) 7절 `provisionExpired`). 이미 효력이 끝난 조항과 지금 효력이 있는 조항은 함께 지킬 일이 없기 때문입니다. 이 쌍은 버리지 않고 `resolved.jsonl`에 두 기한(`a_expires`, `b_expires`)과 함께 남깁니다. 다른 해소 규칙을 모두 본 뒤에 확인하므로, 이 사유의 개수가 곧 기한 표지로 빠진 충돌 후보 수입니다. 날짜 비교는 `Periods.lean`의 정리가 닫습니다.

수치·정의·기한 검사는 값이 같은 문장 가운데 대표 하나를 뽑아 견줍니다. 기한이 지난 값이 대표가 되어 살아 있는 값을 가리지 않도록 이 검사들에서는 처음부터 빼고, 뺀 수를 `coverage.json`의 `expired_records`에 남깁니다.

## 6. 남은 후보: B 등급과 C 등급, 그리고 Abstained

여기까지 걸러지지 않은 쌍이 **충돌 후보**입니다. 등급은 다음 조건으로 정합니다(`check_norm_shard`).

**B 등급** (모든 상황에서 충돌)은 다음이 **모두** 참일 때만 줍니다.

1. 두 규범 모두 조건·예외·특칙 표지가 없다 (무조건).
2. 목적어 문구가 같다 (같은 행위를 말한다).
3. 어느 쪽도 읽기가 둘 이상이 아니다.
4. 어느 쪽도 읽기 절단(`readings_truncated`) 표지가 없다.
5. 어느 쪽도 풀리지 않은 조응어("이 경우", "그 경우")로 시작하지 않는다.

이때 Lean 정리는 전칭 정리입니다.

```lean
theorem c0_all : ∀ v, clash c0a c0b v = true := clash_all _ _ rfl rfl rfl rfl rfl rfl
```

**C 등급**은 그 밖의 모든 후보입니다. Lean 정리는 **증인 정리**입니다. 조건 리터럴 가운데 부정이 아닌 원자만 참인 상황을 증인으로 씁니다.

```lean
/-- 증인 상황: 원자 [0, 1] 만 참. -/
theorem c0_witness : clash c0a c0b (ofList [0, 1]) = true := by decide +kernel
```

이 정리가 말하는 것은 "원자를 서로 독립으로 볼 때, 두 규범이 함께 적용되는 상황이 **있다**"입니다. 실제 세계에서 그 상황이 일어날 수 있는지(원자 사이에 숨은 관계가 없는지)는 말하지 않습니다. 그래서 C 등급은 사람이 원문과 대조해 검토할 대상입니다.

`docs/RIGOR.md` 12절은 B 등급이 거짓으로 나왔던 사례를 기록합니다. 산림보호법 제21조의12 제2항의 "자기가 직접 진료하지 아니하고는"이라는 문장 안 예외를 검사 단계가 버리고 있어서 무조건 금지로 읽혔고, B 등급이 하나 나왔습니다. 문장 안 예외를 예외 원자로 넣도록 고치고(`INLINE_EXC_RX`) 회귀 테스트를 남겼으며, 그 뒤 B 등급은 0건입니다.

### 후보의 칸

`conflicts.jsonl`의 후보 하나에는 다음이 들어갑니다. 판정을 보류한 쌍은 여기에 섞지 않고 `abstained.jsonl`에 따로 들어갑니다. Abstained는 "충돌이 없다"는 뜻도 "충돌이 있다"는 뜻도 아니며, B·C 후보 수와 해소 수 어느 쪽에도 넣지 않습니다. 현재 건수는 해당 실행의 `coverage.json`의 `abstained`로 확인합니다.

| 칸 | 뜻 |
|---|---|
| `grade` | `B` 또는 `C` |
| `kind` | `의무-금지`, `허용-금지`, `권한 충돌` |
| `scope` | `같은 위계` 또는 `상위법 충돌` |
| `subj`, `act` | 묶음 열쇠의 주체와 행위 |
| `a`, `b` / `a_full`, `b_full` | 두 규범의 요약과 전체 레코드 (법령, 조·항·호, 원문, 조건, 예외 …) |
| `reading_dependent` | 읽기가 둘 이상이라 읽기에 따라 달라짐 |
| `same_act` | 목적어 문구가 같음 |
| `readings_truncated` | 읽기 절단 표지 |
| `anaphoric` | 풀리지 않은 조응어 |
| `lean` | 붙은 Lean 정리 이름 |
| `cover` | 덮개 판정 (아래 7절) |
| `pair_group` | 조문 쌍 묶음 번호 (아래 8절) |

`docs/RIGOR.md` 7.6절의 충돌 분류로 보면, `kind`가 의무-금지인 것이 "(가) 적법 수행 불가"(하지 않으면 의무 위반, 하면 금지 위반)이고, 위계·관할이 다른 것이 "(나) 관할 간 충돌", 두 의무가 함께 이행될 수 없는 것이 "(다) 동시 이행 불가"입니다. (다)는 정리(`duty_clash`)만 있고 추출은 아직 하지 않습니다.

## 7. 덮개 판정

후보마다 덮개 판정(`Cover.classifyNorms`)도 붙습니다. 4장 10절에서 본 네 판정 가운데, 읽은 규범 두 개 사이에서는 `clashAll`, `clashSome`, `free` 셋이 나올 수 있습니다.

```lean
/-- 덮개 판정(clashSome): 원자 수와 무관한 선형 검사, 뜻은 Cover.classify_sound. -/
theorem c0_cover : KLawC.Cover.classifyNorms c0a c0b = .clashSome := by decide
```

검사 단계의 `cover_verdict`는 Lean의 `classifyNorms`를 그대로 옮긴 것입니다. 두 규범이 요구하는 리터럴 목록에 같은 원자가 참과 거짓으로 함께 나오면 `free`, 요구 리터럴이 하나도 없으면 `clashAll`, 그 밖에는 `clashSome`입니다. `docs/RIGOR.md` 15절에 따르면 법률 4,506건의 후보 27건과 자치법규 1차분의 후보 13건이 모두 `clashSome`이고 기존 C 등급과 일치합니다.

## 8. 조문 쌍으로 묶어 보고하기

같은 두 조문이 읽기·항·호마다 여러 후보를 낼 수 있습니다. 보고서를 읽기 쉽게 하려고 klaw는 후보를 **조문 쌍** 단위로 묶습니다(`group_conflicts`, 이슈 #7). 같은 두 조(항·호·읽기 무관)와 같은 종류·범위면 한 그룹이고, 그룹마다 대표 후보와 전개 건수를 `conflict_groups.jsonl`에 씁니다. 후보 자체를 줄이는 것은 아니고 판정은 그대로입니다. README의 "충돌 후보 435건(조문 쌍 147)"이 이 두 단위의 수입니다.

## 9. 결과로 본 해소의 비율

아래 수치는 출처에 적힌 과거 측정이며 현재 코퍼스의 값이 아닙니다. 현재값은 해당 실행의 `coverage.json`과 `conflicts.jsonl`·`resolved.jsonl`·`abstained.jsonl` 줄 수로 확인합니다.

| 대상 | 수치 (출처) |
|---|---|
| 법률 4,506건 | 충돌 후보 435건(조문 쌍 147) → 한정어 비교 후 27건(조문 쌍 15), 모두 C. 한정어 공존 해소 138쌍 (`docs/RIGOR.md` 12절) |
| 법률 등 5,637건 | `fit_resolves` 46건 해소, `Restrict.coexist` 138쌍 증명 (README) |
| 법률 4,506건 | 해소 997건 가운데 Lean 정리로 닫힌 비율 62% → 100% (`Specialis` 도입 뒤, `docs/RIGOR.md` 12.5절) |
| 통합 코퍼스 29,512건 | 해소 2,070건: `Restrict.coexist` 973, 묵시적 특별규정 817, 같은 조 특칙 203, `fit_resolves` 57, 단서 18 등. 무모순 인증서 1개 (README) |

## 10. 정의 충돌

정의 검사는 (법령 가족, 정의어, 범위)로 묶습니다(`check_def_shard`). 한 묶음에 정의가 둘 이상이고, 문구를 정규화해도(유사도 0.9 이상은 같은 정의로 봄) 서로 다르면 정의 충돌 후보로 `definition_conflicts.jsonl`에 남깁니다. 등급은 M(정의 불일치)입니다. 같은 낱말의 두 정의가 실제로 다른 대상을 가리키는지는 문구 비교만으로 확정할 수 없기 때문입니다.

README가 원문과 대조해 확인한 사례:

- 국토교통부 부패신고 처리 및 신고자 보호 등에 관한 규정: 같은 제2조의 제4호와 제7호가 "공직자"를 다르게 정의
- 강원지방우정청 CS강사 운영에 관한 지침: 제2조 제1항과 제2항이 "CS강사"의 범위를 다르게 정의
- 고흥군 100원 택시 조례와 같은 조례 시행규칙: "마을 대표자"를 운영위원장 / 이·반장으로 다르게 정의
- 계룡시 상수도 급수 조례와 같은 조례 시행규칙: "급수공사"를 공사 / 설비로 다르게 정의

klaw가 적는 것은 "두 정의가 다르다"는 사실뿐입니다. 어느 정의가 맞는지, 어떤 결과가 생기는지는 적지 않습니다.

## 11. 법률유보 후보 (타입 검사)

법률보다 아래 위계의 규범이 의무·금지·권한 없음을 정하는데, 상위법의 위임 근거를 인용하지 않으면 법률유보 타입 오류 후보입니다(`typing.jsonl`). 생성 코드 `Checks/T*.lean`:

```lean
/-- [M·법률유보 타입 오류 후보] 「…시행령」 제2조 (위계 2): 상위법 인용 없이 OBL -/
def t0 : Clause := ⟨2, .obl, false⟩
theorem t0_illtyped : wellTyped t0 = false := by decide
```

Lean이 확인하는 것은 "이 자료(위계 2, 의무, 근거 없음)에 대해 `wellTyped`가 거짓"이라는 계산입니다. 위임 문구 인식이 완전하지 않으므로 등급은 M입니다. 위임 사슬을 지배자 트리로 분석해 `chain`(사슬), `rooted`(법률에 뿌리를 두는가)를 함께 남깁니다. `docs/ROADMAP.md`의 실데이터 조각(법률 79건)에서는 법률유보 후보가 107건(M) 나왔습니다.

### 자치법규: 지방자치법 제28조제1항 단서 (#212)

조례에 대해서는 지방자치법 제28조제1항 단서가 대상을 좁힙니다. "주민의 권리 제한 또는 의무 부과에 관한 사항이나 벌칙을 정할 때에는 법률의 위임이 있어야 한다." 규칙은 제29조대로 "법령 또는 조례의 범위에서" 정합니다. 그래서 위계 5·6은 따로 판정합니다.

- 받는 쪽: 어휘 표(`local_addr`)가 주어를 행정 내부(`official`), 수익·계약 상대방(`benef`), 주민·사인(`resident`), 사물(`thing`), 표가 모르는 주어(`other`, "민원인"·"방문객" 등)로 나눕니다. `official`·`thing`이 아니면 후보입니다.
- 근거: 조례는 그 조가 법령을 인용해야 근거로 칩니다. 자치법규 인용(이름에 '조례'가 들었거나 그 지자체 이름으로 시작하는 「…규칙」)은 근거가 아니고, 국가 부령(「주차장법 시행규칙」)은 법령이라 근거입니다. 규칙은 법령이나 조례 인용을 칩니다(`local_basis`).
- 읽기: 수익 상대방의 의무도 주민의 의무 부과인가, 제1조(목적)가 든 법령을 조마다의 근거로 볼 것인가, 훈시 문장("노력하여야", "협조하여야")도 의무인가, 표가 모르는 사람 주어를 주민으로 볼 것인가. 넷을 고르지 않고 매개변수로 둡니다(`lean/KLawC/Theories/LocalReserve.lean`의 `Reading`). 모르는 것을 "주민 아님"으로 고르지 않기 위해서입니다(PR #248 리뷰).

```lean
/-- [M·조례 법률유보 후보·모든 읽기] 「갑시 질서 조례」 제3조 (위계 5): 받는 쪽 resident, 조 안 위임 근거 인용 없음 -/
def t0 : KLawC.LocalReserve.Clause := ⟨.proh, .resident, false, false, false⟩
theorem t0_unreserved : ∀ r, KLawC.LocalReserve.reserved r t0 = false :=
  KLawC.LocalReserve.all_unreserved _ (by decide)
```

어떤 읽기에서만 걸리는 후보는 가장 엄한 읽기(`strict`)에서 어긋남과, 지키는 읽기가 있음을 함께 냅니다. `strict_least`(엄한 읽기에서 지키면 모든 읽기에서 지킴)가 있어서 엄한 읽기 하나로 "어떤 읽기에서 어긋남"이 판정됩니다. 받는 쪽·근거별 분모는 `coverage.json`의 `local_reserve`에 남습니다.

Lean이 여기서 맡는 몫은 작습니다. 분류가 주어졌을 때 읽기마다의 판정을 증명할 뿐이고, 주어를 어느 갈래에 넣을지는 어휘 표가 정합니다. 2026-12-09 자치법규 빌드 기준의 과거 측정에서는 옛 후보를 새 표로 나눈 분포와 주민·사인 표본의 오분류가 #212에 기록되어 있습니다. 현재값은 해당 실행의 `coverage.json`의 `local_reserve`로 확인합니다. 등급은 M입니다.

## 12. 이 검사가 말하지 않는 것

- C 등급 후보는 "모순"이 아닙니다. 원자를 독립으로 볼 때 함께 적용되는 상황이 있다는 사실입니다.
- 해소된 쌍은 "문제없음"이 아닙니다. 특정 원칙(전제)을 받아들이면 충돌이 없다는 사실입니다.
- 묶기 열쇠(주체·행위 문자열)가 다르면 아예 비교되지 않습니다. 비교되지 않은 쌍에 대해서는 아무것도 말하지 않습니다.
- 읽지 못한 문장이 끼는 쌍은 판정하지 않습니다(덮개의 `undetermined`).

## 정리

| 단계 | 판정 | Lean | 결과 파일 |
|---|---|---|---|
| 배타 조건 | 함께 적용 불가 | `clash_false_of_*`, `consistent_of_check` (`K*`) | `resolved.jsonl` |
| 단서·특칙 | 원문 표지가 우선순위 결정 | `Specialis.resolves` (`V*`) | `resolved.jsonl` |
| 적합·위임 범위 | 제약 아래 충돌 없음 | `fit_resolves` (`F*`) | `resolved.jsonl` |
| 묵시적 특별규정 | 요건·예외 포함, 같은 위계 | `subsumes`, `resolves` (`S*`) | `resolved.jsonl` |
| 효력 기한 지남 | 부칙이 정한 기한이 기준일 전 | `Period.before` (`Periods.lean`) | `resolved.jsonl` |
| 한정어 | 공존 이행 존재 | `Restrict.coexist` (`R*`), `inW` (`I*`) | `resolved.jsonl` |
| 남은 후보 | B: 모든 상황 / C: 증인 | `clash_all` / `clash` + `decide` (`C*`) | `conflicts.jsonl` |
| 판정 보류 | Abstained: 충돌도 해소도 아님 | — | `abstained.jsonl` |
| 정의 | 같은 낱말, 다른 정의 | — | `definition_conflicts.jsonl` |
| 법률유보 | 근거 없는 하위 법령 의무 (M) | `wellTyped` (`T*`) | `typing.jsonl` |
