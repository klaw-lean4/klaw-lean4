> 역사 기록 — 현행 절차 아님

# Lean 4 기법 노트: klaw에 어떻게 쓰는가

> 참고한 문서: *The Lean Language Reference* (Lean 4.36.0), *Theorem Proving in Lean 4* (Jeremy Avigad, Leonardo de Moura, Soonho Kong, Sebastian Ullrich), *Functional Programming in Lean* (David Thrane Christiansen). 모두 lean-lang.org에 있습니다.
>
> 문서 내용을 옮긴 것이 아니라, klaw의 Lean 커널과 생성 코드를 짤 때 지킬 규칙을 우리 말로 정리한 노트입니다. 항목 끝의 약칭은 근거를 찾아볼 페이지입니다.

약칭: REF=https://lean-lang.org/doc/reference/4.36.0/ , TPIL=https://lean-lang.org/theorem_proving_in_lean4/ , FPIL=https://lean-lang.org/functional_programming_in_lean/
주의: "(추정)"이 붙은 항목은 문서 발췌에서 확인하지 못한 내용이다. decide 도움말(docstring) 전문은 REF Tactic-Reference에서 읽지 못했다. 반드시 실제 툴체인으로 확인한다.

## 1. 커널에서 reduce 되는 정의
- 구조적 재귀(structural): 재귀자(brecOn)로 컴파일되어 커널 환원이 효율적이다. Core 함수(clash 등)는 모두 `match`와 구조적 재귀로 쓴다. REF Definitions/Recursive-Definitions
- 잘 정초된 재귀(well-founded): 정의상 등식이 아니라 명제상 등식만 주어지므로, 커널 환원이 아주 느리거나 막힌다. `decide`로 닫을 함수에는 쓰지 않는다. 꼭 필요하면 fuel(Nat) 인자를 더해 구조적 재귀로 바꾼다. 같은 문서
- `partial`/`opaque`: 커널이 펼치지 않는다. decide 경로에 있으면 실패한다. `if`, `==`, 뺄셈으로 재귀하면 구조적 재귀로 인식되지 않을 수 있으니 패턴 매칭을 쓴다. 같은 문서
- `theorem`은 환원되지 않고, `def`는 semireducible, `abbrev`는 reducible이다. 증명이 아닌 데이터와 판정 함수는 `def`로 둔다. TPIL Propositions-and-Proofs, REF Definitions/Definitions
- `Decidable` 인스턴스에 `propext`, `Quot.sound`, `Classical`이 끼면 커널 환원이 막힌다. TPIL Axioms-and-Computation. 이 단계에서는 `open Classical`을 쓰지 않는다.

## 2. 큰 리스트에서 decide 빠르게
- 판정은 Bool 함수 `f x = true`로 적고 `decide`/`decide +kernel`로 닫는다. +kernel은 elaborator 환원을 건너뛰고 커널에서 한 번만 평가한다. REF ValidatingProofs
- `decide +kernel`은 well-founded 재귀나 `Eq.rec`(rw/simp로 만든 인스턴스)에서 막힌다. `decidable_of_iff`로 돌아간다. 같은 문서
- 리스트는 Nat/Fin 기반 식별자(열거형 constructor, 인덱스)로 나타내고 문자열 비교를 피한다(추정: String 환원은 느리다). 비교는 derive한 DecidableEq보다 직접 짠 구조적 `Bool` 함수가 가볍다(추정).
- 한 증명에 큰 리스트 전체를 넣지 말고 모듈이나 조 단위로 나눈다. 일반 정리는 한 번만 증명한다. TPIL Tactics (분할 `case`, `<;>`)
- 꼬리재귀 누산기 버전이 빠르면, 명세 버전과 같다는 것을 한 번 증명한다(누산기를 일반화한 보조정리 `∀ n, ...`). FPIL Programs-Proofs/Tail-Recursion, Proving-Equivalence
- 런타임 특수 표현(Nat은 bignum, Bool과 열거형은 상수, 필드 하나짜리 structure는 그 필드와 같음)을 활용해 Mod, Level을 열거형으로 둔다. FPIL Special-Types

## 3. "모든 독해(reading)에 대해", "모든 값 배정(valuation)에 대해" 정리
- `∀ x, p x`는 의존 함수형이다. 정리는 `theorem fit_resolves : ∀ (r : Reading) (v : Valuation), ...`처럼 한 번 증명하고, 법령 인스턴스마다 적용만 한다. TPIL Quantifiers-and-Equality
- 암시 인자 `∀ {a b}`는 뒤의 가정에서 추론할 수 있을 때만 쓴다. 독해와 배정은 명시 인자로 둔다.
- 유한한 독해 집합은 `List Reading`에 대한 `∀ r ∈ rs, P r`로 쓰고, Bool 판정 `rs.all P`와 같다는 보조정리를 한 번 증명한다(`decide`는 이 `all` 꼴에서 환원된다). TPIL Induction-and-Recursion
- 귀납 증명이 막히면 누산기나 상태를 일반화해(`generalizing`, `intro n`) 가설을 강하게 만든다. FPIL Proving-Equivalence
- 구간 타입은 Subtype이나 증명 필드가 있는 구조체로 만든다. 증명 무관성 덕분에 값이 같으면 정의상 같다. TPIL Propositions-and-Proofs

## 4. 공리 피하기
- 허용하는 공리는 propext, Classical.choice, Quot.sound뿐이고 sorryAx는 금지한다. `native_decide`/`decide +native`는 호출마다 별도 공리(_native)를 만들고 컴파일러를 신뢰한다. 4.29 이후 기준. REF Axioms, ValidatingProofs
- 데이터 정의에는 Classical.choice를 쓰지 않는다(쓰면 `noncomputable`이 강제된다). 데이터는 모두 계산할 수 있어야 한다. TPIL Axioms-and-Computation
- 새 `axiom`은 일관성을 검사받지 않는다. 위임 같은 "가정"은 axiom이 아니라 정리의 가설(hypothesis)이나 Norm 데이터 필드로 둔다. REF Axioms
- `sorry` 대신 `decide +kernel` 증거나 가설을 쓴다.

## 5. Core 어휘 구조
- `structure Norm`은 생성자가 하나인 귀납형이다. 필드 기본값과 `{ n with ... }` 갱신을 쓴다. TPIL Structures-and-Records
- `inductive Mod | OBL | PERM | PROH | NOPOWER deriving DecidableEq, Repr, BEq, Hashable, Ord, Inhabited`. 지원 목록: REF Type-Classes/Deriving-Instances
- Prop 판정은 `Decidable` 인스턴스가 맡는다(`if`와 `decide`의 근거). REF Type-Classes/Basic-Classes
- `deriving`은 정의 바로 뒤에 선언해, 나중에 인스턴스가 충돌하지 않게 한다. 중첩·상호 귀납형은 한계가 있을 수 있으므로(추정) 평평한 구조를 쓴다.
- 인스턴스 우선순위, `local`, `scoped instance`로 범위를 통제한다. TPIL Type-Classes

## 6. `opaque`가 안전한 곳
- `opaque`는 커널이 δ환원하지 않는 상수다(Inhabited가 필요하다). 증명할 로직에는 쓰지 않는다. REF Definitions/Definitions
- 안전한 곳: 파서, 렉서, IO 같은 런타임 코드, 그리고 `implemented_by`로 빠른 컴파일 구현을 붙이는 경우(커널은 원래 정의를 유지한다). 같은 문서, Recursive-Definitions
- 위험한 곳: decide 경로의 `partial`/`opaque`(막힌다), 원래 정의와 다른 `unsafe`/`implemented_by`(`ofReduceBool`류 불일치가 생길 수 있다).

## 7. CI에서 공리 감사
- 정리마다 뒤에 `#print axioms`를 두고, `sorryAx`, `_native`, 그 밖의 공리가 보이면 실패시킨다. `#guard_msgs`로 기대 출력을 고정하면, 라이브러리를 올리다가 공리가 늘 때 빌드가 깨진다. REF Axioms
- 순서: ① `lake build`(경고도 실패로: `--wfail`은 추정) ② `#print axioms` ③ `lean4checker --fresh <Module>`로 .olean을 커널에 다시 넣는다. 4.36 REF ValidatingProofs; lean-action `lean4checker: true`.
- 위험이 큰 코드(외부 기여, AI 생성)는 `lake comparator`(샌드박스 + nanoda 외부 검사기)로 본다. native 증명은 이 검사기가 보지 못한다. REF ValidatingProofs, External-Kernels
- 정리의 "진술"이 뜻하는 바(표기나 인스턴스가 해석을 바꾸는지)는 따로 검토해야 한다.

## 8. 생성 모듈 수천 개 조직하기
- 모듈 시스템: 파일 첫 줄에 `module`을 쓰면 기본이 private이 된다. 하류에서 unfold/decide하려면 본문을 `@[expose]`나 `public section`에 둬야 한다. 증명과 주석만 바꾸면 하류를 다시 빌드하지 않는다. 공개면(public/expose)을 최소로 두면 재빌드가 줄어든다. REF Source-Files-and-Modules
- Core 정의는 한 모듈에 모아 `@[expose]`하고, 법령별 모듈은 Core만 import해(얕고 넓은 import 그래프) 병렬로 빌드한다. 법령 모듈끼리는 import하지 않는다.
- `lean_lib`의 `roots`/glob과 `srcDir`로 생성 디렉터리를 나누고, `lake build` 타깃을 법령 그룹별로 나눈다. REF Build-Tools/Lake
- 캐시: `LAKE_ARTIFACT_CACHE`(실험적), `lake cache get`, 트레이스 해시로 증분 빌드한다. 생성기는 바뀐 법령만 다시 만든다(출력이 결정적이어야 해시가 안정된다). 같은 문서
- `lake test` 드라이버에서는 `#guard` 실패가 오류다. 생성 모듈 검증에 쓴다. 같은 문서
- 외부의 결정적 생성기가 `.lean` 텍스트를 쓰는 방식이 안전하다(메타프로그램 `elab`은 상태를 우회할 위험이 있고, lean4checker가 이를 잡는다). 커맨드 엘라보레이터 문서 REF Notations-and-Macros/Elaborators에는 addDecl 설명이 없다.

## 읽지 못한 부분
FPIL Structures/Type-Classes 페이지(4xx 오류), REF decide 도움말, Lake -j 상세는 확보하지 못했다.
