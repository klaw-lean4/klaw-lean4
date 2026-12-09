# Lean 4 문서 독서 노트 (klaw)

약칭: REF=https://lean-lang.org/doc/reference/4.36.0/ , TPIL=https://lean-lang.org/theorem_proving_in_lean4/ , FPIL=https://lean-lang.org/functional_programming_in_lean/
주의: 아래 중 "(추정)"은 문서 발췌에서 확인 못 한 내용이다. decide 도크스트링 전문은 REF Tactic-Reference에서 못 읽었다. 반드시 실제 툴체인으로 검증할 것.

## 1. 커널에서 reduce 되는 정의
- 구조적 재귀(structural): 재귀자(brecOn)로 컴파일되어 커널 환원이 효율적. 모든 Core 함수(clash 등)는 `match`+구조적 재귀로 쓴다. REF Definitions/Recursive-Definitions
- 잘 정초된 재귀(well-founded): 정의적 등식이 아니라 명제적 등식, 커널 환원이 매우 느리거나 막힘. `decide` 대상 함수에는 금지, 필요하면 fuel(Nat) 인자로 구조적 재귀화. 같은 문서
- `partial`/`opaque`: 커널이 풀지 않는다. decide 경로에 있으면 실패. `if`/`==`/뺄셈 재귀는 구조적 인식이 깨질 수 있으니 패턴매칭으로. 같은 문서
- `theorem`은 환원 불가, `def`는 semireducible, `abbrev`는 reducible. 증명이 아니라 데이터/판정 함수는 `def`로 둘 것. TPIL Propositions-and-Proofs, REF Definitions/Definitions
- `Decidable` 인스턴스에 `propext`/`Quot.sound`/`Classical`이 끼면 커널 환원이 막힌다. TPIL Axioms-and-Computation. 해당 단계에 `open Classical` 금지.

## 2. 큰 리스트에서 decide 빠르게
- 판정은 Bool 함수 `f x = true`로 서술하고 `decide`/`decide +kernel`로 닫는다. +kernel은 elaborator 환원을 건너뛰고 커널에서 한 번만 평가. REF ValidatingProofs
- `decide +kernel`은 well-founded 재귀나 `Eq.rec`(rw/simp로 만든 인스턴스)에서 막힌다. `decidable_of_iff`로 우회. 같은 문서
- 리스트는 Nat/Fin 기반 식별자(열거형 constructor, 인덱스)로 표현하고 문자열 비교를 피한다(추정: String 환원은 느림). 비교는 derive한 DecidableEq 대신 직접 짠 구조적 `Bool` 함수가 더 가볍다(추정).
- 한 증명에 큰 리스트 전체를 넣지 말고 모듈/조 단위로 분할, 일반 정리는 한 번만 증명. TPIL Tactics (분할 `case`, `<;>`).
- 꼬리재귀 누산기 버전이 빠르면 명세 버전과의 동치를 한 번 증명(누산기를 일반화한 보조정리 `∀ n, ...`). FPIL Programs-Proofs/Tail-Recursion, Proving-Equivalence
- 런타임 특수 표현(Nat은 bignum, Bool/열거형은 상수, 단일필드 structure는 필드와 동일): 열거형 Mod, Level 활용. FPIL Special-Types

## 3. "모든 독해(reading)에 대해", "모든 값 배정(valuation)에 대해" 정리
- `∀ x, p x`는 의존 함수형. 정리는 `theorem fit_resolves : ∀ (r : Reading) (v : Valuation), ...`로 한 번 증명하고 각 법령 인스턴스에서는 적용만 한다. TPIL Quantifiers-and-Equality
- 암시 인자 `∀ {a b}`는 후속 가정에서 추론 가능할 때만. 독해/배정은 명시 인자로 둔다.
- 유한 독해 집합은 `List Reading`에 대한 `∀ r ∈ rs, P r`로 쓰고, 그 Bool 판정 `rs.all P`와의 동치 보조정리를 한 번 증명(`decide`는 이 `all` 형태에서 환원). TPIL Induction-and-Recursion
- 귀납 증명이 막히면 누산기/상태를 일반화해서(`generalizing`, `intro n`) 가설을 강화. FPIL Proving-Equivalence
- 구간 타입은 Subtype/구조체+증명필드로. 증명 무관성 덕에 같은 값이면 정의적 동일. TPIL Propositions-and-Proofs

## 4. 공리 회피
- 허용되는 공리는 propext, Classical.choice, Quot.sound뿐이며 sorryAx는 금지. `native_decide`/`decide +native`는 호출마다 별도 공리(_native)를 만들고 컴파일러를 신뢰한다. 4.29+ 기준. REF Axioms, ValidatingProofs
- 데이터 정의에 Classical.choice 금지(`noncomputable` 강제). 데이터는 전부 계산 가능하게. TPIL Axioms-and-Computation
- 새 `axiom`은 일관성 검사가 없다. 위임 같은 "가정"은 axiom이 아니라 정리의 가설(hypothesis)이나 Norm 데이터 필드로. REF Axioms
- `sorry` 대신 `decide +kernel` 증거 또는 가설.

## 5. Core 어휘 구조
- `structure Norm`은 단일 생성자 귀납형, 필드 기본값과 `{ n with ... }` 갱신 사용. TPIL Structures-and-Records
- `inductive Mod | OBL | PERM | PROH | NOPOWER deriving DecidableEq, Repr, BEq, Hashable, Ord, Inhabited`. 지원 목록: REF Type-Classes/Deriving-Instances
- Prop 판정은 `Decidable` 인스턴스(`if`와 `decide`의 근거). REF Type-Classes/Basic-Classes
- `deriving`은 정의 직후 선언해 하류 인스턴스 충돌을 막는다. 중첩/상호 귀납형은 한계가 있을 수 있어(추정) 평탄한 구조를 쓴다.
- 인스턴스 우선순위/`local`/`scoped instance`로 범위 통제. TPIL Type-Classes

## 6. `opaque`가 안전한 곳
- `opaque`는 커널이 δ환원하지 않는 상수(Inhabited 필요). 증명 대상 로직에는 쓰지 않는다. REF Definitions/Definitions
- 안전한 곳: 파서/렉서/IO 같은 런타임 코드, `implemented_by`로 빠른 컴파일 구현을 붙이는 경우(커널은 원 정의를 유지). 같은 문서, Recursive-Definitions
- 위험: decide 경로의 `partial`/`opaque`(막힘), `unsafe`/`implemented_by`가 원 정의와 다르면 `ofReduceBool`류 불일치 위험.

## 7. CI에서 공리 감사
- 각 정리 뒤 `#print axioms`; `sorryAx`, `_native`, 기타 공리가 보이면 실패. `#guard_msgs`로 기대 출력을 고정하면 라이브러리 갱신으로 공리가 늘 때 빌드가 깨진다. REF Axioms
- 순서: ① `lake build`(경고도 실패: `--wfail`는 추정) ② `#print axioms` ③ `lean4checker --fresh <Module>`로 .olean 커널 재생. 4.36 REF ValidatingProofs; lean-action `lean4checker: true`.
- 고위험(외부 기여/AI 생성)은 `lake comparator`(샌드박스+nanoda 외부 검사). native 증명은 이 검사기가 못 본다. REF ValidatingProofs, External-Kernels
- 정리 "진술"의 의미 검토(표기/인스턴스가 해석을 바꿈)는 별도 필요.

## 8. 수천 개 생성 모듈 조직
- 모듈 시스템: 파일 첫 줄 `module`, 기본 private, 본문은 `@[expose]`/`public section`에 둬야 하류에서 unfold/decide 가능. 증명·주석 변경은 하류 재빌드를 안 일으킨다. 공개면(public/expose) 최소화로 재빌드 감소. REF Source-Files-and-Modules
- Core 정의는 한 모듈에 모아 `@[expose]`, 법령별 모듈은 Core만 import(얕고 넓은 import 그래프)로 병렬화. 법령 모듈 간 import 금지.
- `lean_lib`의 `roots`/glob, `srcDir`로 생성 디렉터리 분리; 생성물은 `lake build` 단위로 법령 그룹 타깃 분할. REF Build-Tools/Lake
- 캐시: `LAKE_ARTIFACT_CACHE`(실험적), `lake cache get`, 트레이스 해시로 증분 빌드. 생성기는 바뀐 법령만 재생성(결정적 출력으로 해시 안정). 같은 문서
- `lake test` 드라이버에서 `#guard` 실패는 오류. 생성 모듈 검증에 사용. 같은 문서
- 생성은 외부 결정적 생성기가 `.lean` 텍스트를 쓰는 방식이 안전(메타프로그램 `elab`은 상태 우회 위험, lean4checker가 이를 잡음). 커맨드 엘라보레이터 문서 REF Notations-and-Macros/Elaborators에는 addDecl 설명 없음.

## 읽지 못한 부분
FPIL Structures/Type-Classes 페이지 4xx, REF decide 도크스트링, Lake -j 상세는 확보 실패.
