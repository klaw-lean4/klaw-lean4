---
id: lean-basics
order: 5
lang: ko
title: Lean과 증명 검사기
summary: Lean 4가 무엇인지, 커널이 무엇을 보장하는지, decide와 일반 정리, 금지 토큰과 공리 감사가 왜 필요한지를 Lean을 처음 보는 독자 기준으로 설명합니다.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - lean/KLawC/AuditCmd.lean
  - lean/KLawC/Audit.lean
  - lean/lakefile.toml
  - lean/lean-toolchain
  - scripts/check.sh
  - scripts/check_runner.sh
  - scripts/lake_gate.sh
  - tests/test_check_gate.sh
  - tests/test_check_runner.sh
  - crates/klaw-emit/src/checks.rs
keywords:
  - Lean 4
  - 커널
  - decide
  - 공리 감사
  - sorry
  - native_decide
---

# Lean과 증명 검사기

## 1. Lean이란

**Lean 4**는 프로그래밍 언어이면서 **증명 보조기**(proof assistant)입니다. 사람이 수학 정리와 그 증명을 Lean 문법으로 쓰면, Lean이 증명의 모든 단계가 논리 규칙에 맞는지 기계적으로 확인합니다. 하나라도 맞지 않으면 "증명 실패"로 거부합니다.

klaw는 Lean 4 `v4.35.0`을 씁니다(`lean/lean-toolchain`). 손으로 쓴 Lean 코드는 `lean/KLawC/` 아래에 있고, 생성된 Lean 코드는 실행할 때마다 출력 디렉터리(`--out`) 아래 `lean/`에 만들어집니다.

### 왜 증명 검사기를 쓰나

보통 프로그램도 "이 두 조문은 충돌한다"고 출력할 수 있습니다. 그런데 프로그램에는 버그가 있을 수 있습니다. 프로그램이 "충돌하지 않는다"고 출력했다면, 그것이 정말 사실인지 버그 때문인지 알 수 없습니다.

Lean을 쓰면 판단의 **신뢰 근거**가 바뀝니다. Rust 생성기는 "이 정리를 증명해 보라"는 Lean 코드를 생성할 뿐이고, 정리가 참인지는 Lean이 확인합니다. 생성기에 버그가 있어 틀린 진술을 생성하면 Lean이 증명을 거부하거나, 진술 자체가 사람이 읽기에 이상해집니다. 어느 경우든 틀린 결론이 조용히 "증명됨"으로 통과하지는 않습니다.

## 2. 커널: 마지막으로 믿는 작은 부분

Lean 안에서도 모든 부분을 믿을 필요는 없습니다. Lean에는 **커널**(kernel)이라는 작은 핵심이 있고, 최종적으로는 커널만 믿으면 됩니다.

```text
 사람이 쓴 증명 / 생성된 증명
          │
          ▼
 ┌───────────────────────────┐
 │ Lean 앞단: 문법 해석, 자동화  │  ← 크고 복잡하지만 틀려도 괜찮음
 │ (simp, omega, decide 전술 …)│     (결과는 커널이 다시 확인)
 └───────────────────────────┘
          │  증명 항(proof term)
          ▼
 ┌───────────────────────────┐
 │ 커널: 타입 검사기            │  ← 작고 단순함, 이것만 믿음
 └───────────────────────────┘
```

전술(tactic)이라고 부르는 자동화 도구(`simp`, `omega`, `decide` 등)는 증명을 찾아 주는 도구입니다. 전술에 버그가 있어도 상관없습니다. 전술이 만든 증명을 커널이 다시 확인하기 때문입니다. 이렇게 "작은 검사기만 믿으면 되는" 설계를 증명 보조기 분야에서는 de Bruijn 기준이라고 부릅니다.

klaw는 여기서 한 걸음 더 갑니다. CI는 Lean 툴체인에 들어 있는 `leanchecker --fresh`로 빌드된 결과(`.olean` 파일)를 커널에 처음부터 다시 넣어 확인합니다(`docs/RIGOR.md` 9절).

## 3. Lean 코드 읽는 법

Lean 문법을 다 알 필요는 없습니다. 이 해설서와 klaw의 Lean 파일을 읽는 데 필요한 것만 정리합니다.

### 정의와 정리

```lean
def Fine.ok (f : Fine) : Bool := decide (f.amount ≤ f.cap)

theorem Fine.over (f : Fine) (h : f.ok = false) : f.cap < f.amount := by
  ...
```

- `def 이름 (인자 : 타입) : 결과타입 := 본문` — 함수나 값을 **정의**합니다. 위 `Fine.ok`는 과태료 한 건을 받아 "금액이 상한 이하인가"를 `true`/`false`로 돌려줍니다.
- `theorem 이름 (가정들) : 진술 := 증명` — **정리**를 선언합니다. 위 `Fine.over`는 "f.ok가 false이면 상한이 금액보다 작다"는 정리입니다.
- `by …` 뒤는 전술로 쓴 증명입니다. 증명의 내용을 몰라도 진술(콜론과 `:=` 사이)만 읽으면 무엇이 증명되었는지 알 수 있습니다.

### 기호

| 기호 | 읽는 법 | 예 |
|---|---|---|
| `∀ x, P x` | 모든 x에 대해 P x | `∀ v, clash a b v = false` (모든 상황에서 충돌 없음) |
| `∃ x, P x` | P x인 x가 있다 | `∃ b ∈ R1, …` (R1 안에 …인 b가 있다) |
| `x ∈ l` | x가 목록 l에 들어 있다 | `b ∈ bs` |
| `P → Q` | P이면 Q | `sat … v = true → clash a b v = false` |
| `¬ P` | P가 아니다 | `¬ (a.mem x ∧ b.mem x)` |
| `P ∧ Q` | P 그리고 Q | |
| `P ∨ Q` | P 또는 Q | |
| `⟨a, b⟩` | 짝 / 구조체 값 / 존재의 증인 | `⟨B11, …, …⟩` (증인은 B11) |
| `A × B` | A와 B의 짝 타입 | `Nat × Bool` |
| `List α` | α의 목록 | `List Norm` |
| `Nat → Bool` | 자연수를 받아 참·거짓을 주는 함수 | 상황 `Val` |
| `==`, `&&`, `||`, `!` | Bool 계산의 같음·그리고·또는·아님 | `a.act == b.act && …` |

### Bool과 Prop

Lean에는 참·거짓을 나타내는 방법이 두 가지 있습니다.

- `Bool`: 계산할 수 있는 값 `true`, `false`
- `Prop`: 명제. "모든 자연수에 대해 …" 같은, 계산으로 끝나지 않을 수 있는 진술

klaw의 판정 함수들은 모두 `Bool`을 돌려줍니다(계산할 수 있어야 하니까요). 그리고 "`Bool` 계산이 `true`이면 원하는 `Prop`이 성립한다"는 다리 정리를 한 번 증명해 둡니다. 예를 들어 `Fine.all_within`은 "목록의 모든 과태료에 대해 `Fine.ok`를 계산한 결과가 `true`이면, 목록의 모든 f에 대해 `f.amount ≤ f.cap`이다"라는 정리입니다.

## 4. decide: 계산으로 증명하기

`decide`는 klaw에서 가장 많이 쓰는 증명 방법입니다. **참·거짓을 계산할 수 있는 진술**이면 Lean 커널이 직접 계산해서 `true`가 나오는지 확인합니다.

```lean
theorem p0_over : p0.cap < p0.amount := Fine.over _ (by decide)
```

여기서 `by decide`는 "`p0.ok = false`를 계산으로 확인하라"는 뜻입니다. 커널은 `p0`의 금액과 상한을 넣어 `decide (amount ≤ cap)`를 실제로 계산하고 `false`가 나오는 것을 확인합니다.

klaw는 두 가지 꼴만 씁니다.

- `decide`: 기본 꼴
- `decide +kernel`: 앞단의 평가를 건너뛰고 커널이 바로 계산하게 하는 꼴. 큰 계산에서 빠릅니다

### 금지된 지름길: native_decide

Lean에는 `native_decide`(또는 `decide +native`)라는 꼴도 있습니다. 커널이 계산하는 대신, 진술을 기계어로 **컴파일해서 실행한** 결과를 믿습니다. 훨씬 빠르지만, 이때는 Lean 컴파일러와 그 실행 환경 전체를 믿어야 합니다. 기술적으로는 `Lean.ofReduceBool`과 `Lean.trustCompiler`라는 공리가 증명에 들어옵니다.

klaw는 이것을 **금지**합니다(`docs/RIGOR.md` 7.2). 믿어야 할 부분을 커널 하나로 줄이는 것이 목적인데, 컴파일러를 믿게 되면 그 목적이 무너지기 때문입니다.

### 계산하려면 구조적 재귀로

커널이 계산하려면 함수가 **커널이 펼칠 수 있는 방식**으로 정의되어 있어야 합니다. klaw의 규칙은 이렇습니다(`docs/RIGOR.md` 7.1).

- `decide`로 닫는 함수는 **구조적 재귀**로만 정의합니다. 목록을 앞에서부터 하나씩 줄여 가는 식의 재귀입니다. 커널이 정의를 그대로 펼쳐 계산할 수 있습니다.
- **정초 재귀**(well-founded recursion, "어떤 크기가 줄어드니 끝난다"를 따로 증명하는 재귀)는 결정 절차에 쓰지 않습니다. 커널 환원이 느리거나 막힐 수 있습니다.
- `partial`(끝난다는 보장 없는 함수), `unsafe`, `implemented_by`, `extern`은 쓰지 않습니다. 커널이 펼치지 못하거나 커널 밖의 코드를 믿게 만듭니다.
- 자료 구조는 `List`, `Nat`, `Int`, `Bool`, 균형 이진 트리(`ATree`)만 씁니다. 해시맵은 커널에서 환원되지 않습니다.

예를 들어 그래프 도달 계산(`lean/KLawC/Theories/GraphCheck.lean`)은 반복 횟수를 "연료"라는 자연수로 주고, 연료를 하나씩 줄여 가는 구조적 재귀로 씁니다.

## 5. 일반 정리와 열거

3장에서 본 것처럼 "모든 상황에서"를 증명하는 방법은 두 가지입니다.

| 방법 | 어떻게 | 장점 | 단점 |
|---|---|---|---|
| 열거 | 2^n개 상황을 모두 계산 (`consistent_of_check`) | 기계적으로 언제나 가능 | 원자가 늘면 계산 폭발. klaw는 원자 64개(`ATOM_CAP`, `crates/klaw-emit/src/checks.rs`)를 넘으면 쓰지 않음 |
| 일반 정리 | 성질을 한 번 증명하고 적용 (`clash_false_of_contra`, `fit_resolves` 등) | 원자 수와 무관, 빠름, 이해하기 쉬움 | 사람이 정리를 생각해 내고 증명해야 함 |

klaw는 "일반 정리 우선"을 원칙으로 삼습니다. 손으로 쓴 정리는 `lean/KLawC/Core/`와 `lean/KLawC/Theories/`에 있고, 생성 코드는 그것을 적용만 합니다. `docs/ROADMAP.md`에 따르면 Phase 1에서 `clash_false_of_contra`를 증명해 무모순 인증서의 원자 수 상한 문제를 없앴습니다.

이 구조의 좋은 점은 **사람이 검토해야 할 범위가 작다**는 것입니다. 수십만 개의 생성 정리를 사람이 다 읽을 수는 없지만, 그것들이 기대는 일반 정리 수십 개는 읽을 수 있습니다. 11장이 그 정리들을 하나씩 해설합니다.

## 6. sorry, admit, axiom: 증명하지 않은 것

Lean에는 증명을 건너뛰는 방법이 있습니다.

- `sorry`, `admit`: "증명은 나중에"라는 표시. 빌드는 되지만 경고가 나고, 그 정리는 사실 증명되지 않은 것입니다.
- `axiom`: 증명 없이 참으로 받아들이는 새 명제를 선언합니다.

klaw는 이것들을 모두 금지합니다. `scripts/check.sh` 2단계는 손으로 쓴 Lean 소스(`lean/KLawC/`, `lean/KLawC.lean`)에서 줄머리의 `axiom`·`opaque` 선언과 `sorry`, `admit`, `implemented_by`를 찾으면 실패합니다. `opaque`에는 예외 파일이 없습니다.

글자 검사가 닿지 않는 우회(`native_decide`가 남기는 `Lean.ofReduceBool`·`Lean.trustCompiler`, `sorry`가 남기는 `sorryAx`)는 다음 절의 공리 감사가 의미로 잡습니다.

## 7. 공리 감사

금지 낱말 검사는 글자를 찾는 검사라서 빠져나갈 틈이 있을 수 있습니다. 그래서 klaw는 Lean 안에서 **의미로** 한 번 더 검사합니다.

Lean의 모든 정리는 증명에 쓰인 공리를 추적할 수 있습니다. Lean 표준 라이브러리 자체가 쓰는 공리는 세 개입니다.

| 공리 | 뜻 (쉬운 말) |
|---|---|
| `propext` | 서로를 함의하는 두 명제는 같다 |
| `Classical.choice` | 비어 있지 않은 타입에서 원소 하나를 고를 수 있다 (고전 논리) |
| `Quot.sound` | 같다고 본 원소들은 몫(quotient) 안에서 같다 |

klaw는 이 셋 말고 다른 공리를 쓰는 선언이 하나라도 있으면 **빌드를 실패**시킵니다. `lean/KLawC/AuditCmd.lean`이 정의한 `#audit_axioms` 명령이 모든 `KLawC` 선언(`private` 포함)을 훑어 각 선언이 쓰는 공리를 모으고, 허용 목록 밖의 공리가 있으면 오류를 냅니다. 성공하면 다음 줄을 출력합니다.

```text
axiom audit ok: N declarations
```

`sorry`를 쓴 증명은 `sorryAx`라는 공리를, `native_decide`를 쓴 증명은 `Lean.ofReduceBool`을 남기므로, 글자 검사를 빠져나가도 여기서 걸립니다.

생성 프로젝트에서는 모듈 수가 매우 많아서, 모듈을 400개씩 **샤드**(`KLawC/Shards/S*.lean`)로 묶고 샤드마다 감사를 돌립니다. `README.md`의 2026-12-09 입력 스냅샷(2026-12-12 재분석)에서는 법령·행정규칙 350,952개, 자치법규 1,346,799개 선언이 이 감사를 통과했습니다. 현재 값은 `README.md`의 자동 갱신 표에서 확인합니다.

## 8. 빌드 도구 lake

Lean 프로젝트는 `lake`라는 도구로 빌드합니다.

```bash
cd lean && lake build          # 손으로 쓴 커널·정리·예시 빌드 + 공리 감사
```

`lake build`가 성공하고 공리 감사가 `ok`를 내면, `lean/KLawC/` 아래 모든 정리가 커널에서 확인되고 허용된 공리만 쓴다는 뜻입니다.

`scripts/check.sh`는 빌드 로그의 마지막 문구만 보지 않습니다. 공통 게이트 `scripts/lake_gate.sh`가 명령 종료 코드, 빌드 완료, 오류·`sorry`, 공리 감사 결과를 확인합니다. 기본 견본의 생성 프로젝트는 `leanchecker --fresh`로 다시 검사하고, 원본 전체 커널은 CI의 별도 `kernel-replay` 단계에서 재검사합니다. `tests/test_check_gate.sh`와 `tests/test_check_runner.sh`는 게이트와 검사 실행기의 실패 감지를 시험합니다.

## 9. Lean이 보장하지 않는 것

Lean 커널은 **정리가 진술대로 증명되었는지**만 확인합니다. 다음은 보장하지 않습니다.

- **진술이 법을 옳게 옮겼는가.** "약사법 제21조의2 제2항의 두 문장"을 `A`와 `B11`로 옮긴 것이 맞는지는 Lean이 모릅니다. 이것은 사람이 원문과 대조해 검토합니다(`docs/REVIEW.md`, 13장).
- **Rust 앞단이 원문을 옳게 읽었는가.** XML 파싱(`klaw-xml`), 인용 연결(`klaw-resolve` 하나), 문장 문법은 신뢰 기반 밖에 있는 가장 큰 부분입니다. 회귀 테스트, 원문 왕복 검사, 원문 대조로 **측정**합니다(15장).
- **법 해석 원칙이 옳은가.** 4장에서 본 것처럼 원칙은 정리의 전제로 드러나 있을 뿐입니다.

`docs/REVIEW.md`의 첫 문장이 이것을 잘 요약합니다. "Lean 커널은 정리가 맞게 증명됐는지 확인합니다. 그 정리가 법을 옳게 옮겼는지는 확인하지 못합니다. 이 틈은 사람이 원문과 비교해 메웁니다."

## 정리

| 질문 | 답 |
|---|---|
| Lean은 무엇을 하나 | 정리의 증명이 논리 규칙에 맞는지 기계적으로 확인 |
| 무엇을 믿어야 하나 | Lean 커널(과 CI의 `leanchecker --fresh` 재검사) |
| `decide`는 | 커널이 직접 계산해 참임을 확인하는 증명 |
| `native_decide`는 왜 금지 | 컴파일러를 믿게 되기 때문 (`Lean.trustCompiler`) |
| `sorry`, `axiom`은 | 증명하지 않은 것. 금지, 글자 검사와 공리 감사로 막음 |
| 허용 공리 | `propext`, `Classical.choice`, `Quot.sound` |
| 일반 정리 우선이란 | 성질을 한 번 증명하고 생성 코드는 적용만 |
| Lean이 보장하지 않는 것 | 진술이 법을 옳게 옮겼는지, 앞단이 옳게 읽었는지 |
