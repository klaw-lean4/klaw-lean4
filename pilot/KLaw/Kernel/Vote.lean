/-!
# 표결의 커널: 정족수, 표결 집계, 결과

손으로 쓴 파일. 헌법·국회법의 의결 조항은 모두 이 어휘로 적는다.

설계 원칙 (Lexifina `lean-us-law` 와의 차이):
* 조문 하나가 여러 뜻으로 읽힐 수 있으면, 하나를 고르지 않고 `Reading` 매개변수로 남긴다.
  정리는 "모든 해석에서" 또는 "어떤 해석에서는" 의 형태로 증명한다.
* 결함·모호성 주장은 반드시 구체적 집계(`Tally`)를 증인으로 제시하는 정리여야 한다.
  AI 의 판단은 정리가 아니다.
-/

namespace KLaw

/-- 정족수를 세는 기준. -/
inductive Basis where
  /-- 재적의원 -/
  | enrolled
  /-- 출석의원 (표결에서는 투표에 참여한 의원) -/
  | present
  /-- 선거권자 (국민투표: 국회의원선거권자) -/
  | electorate
  /-- 투표자 (국민투표) -/
  | voters
  deriving DecidableEq, Repr

/-- 비율 요건. `strict = true` 는 "과반수"(초과), `false` 는 "n분의 m 이상". -/
structure Frac where
  num : Nat
  den : Nat
  strict : Bool
  deriving DecidableEq, Repr

namespace Frac
/-- 과반수: 2분의 1 초과. -/
def majority : Frac := ⟨1, 2, true⟩
/-- 3분의 2 이상. -/
def twoThirds : Frac := ⟨2, 3, false⟩
/-- 3분의 1 이상. -/
def oneThird : Frac := ⟨1, 3, false⟩

/-- `base` 명 중 `v` 명이 요건을 채우는가. 정수 곱셈으로만 계산한다 (나눗셈·반올림 없음). -/
def meets (f : Frac) (base v : Nat) : Bool :=
  if f.strict then decide (f.num * base < v * f.den) else decide (f.num * base ≤ v * f.den)

/-- 요건을 채우는 최소 인원. -/
def need (f : Frac) (base : Nat) : Nat :=
  if f.strict then f.num * base / f.den + 1 else (f.num * base + f.den - 1) / f.den
end Frac

/-- 요건 하나: 어떤 기준의 몇 분의 몇. -/
structure Req where
  frac : Frac
  basis : Basis
  deriving DecidableEq, Repr

/-- 의결 규칙: 출석 요건(없을 수 있음)과 찬성 요건. -/
structure VoteRule where
  attend : Option Req
  approve : Req
  deriving DecidableEq, Repr

/-- 한 번의 표결. `enrolled` 재적, `present` 출석(투표 참여), `yes` 찬성.
국민투표에서는 `electorate` 선거권자, `present` 가 투표자. -/
structure Tally where
  enrolled : Nat
  present : Nat
  yes : Nat
  electorate : Nat := 0
  deriving DecidableEq, Repr

/-- 집계가 말이 되는가: 찬성 ≤ 출석 ≤ 재적. -/
def Tally.sane (t : Tally) : Bool :=
  decide (t.yes ≤ t.present) && decide (t.present ≤ t.enrolled)

def Tally.base (t : Tally) : Basis → Nat
  | .enrolled => t.enrolled
  | .present => t.present
  | .electorate => t.electorate
  | .voters => t.present

def Req.count (r : Req) (t : Tally) (v : Nat) : Bool := r.frac.meets (t.base r.basis) v

def VoteRule.attendOk (r : VoteRule) (t : Tally) : Bool :=
  match r.attend with
  | none => true
  | some a => a.count t t.present

def VoteRule.approveOk (r : VoteRule) (t : Tally) : Bool := r.approve.count t t.yes

/-- 가결. -/
def VoteRule.passes (r : VoteRule) (t : Tally) : Bool := r.attendOk t && r.approveOk t

/-- 찬성 요건을 채우는 최소 찬성 수. -/
def VoteRule.needYes (r : VoteRule) (t : Tally) : Nat := r.approve.frac.need (t.base r.approve.basis)

/-! ## 표결 결과 -/

/-- 표결의 결과. 헌법은 `가결`과 `부결`만 말한다(제49조). `불성립`은 국회 관행이 쓰는 말이다. -/
inductive Outcome where
  | passed     -- 가결
  | rejected   -- 부결
  | void       -- (투표) 불성립
  deriving DecidableEq, Repr

/-- 가결되지 않은 표결을 무엇으로 볼 것인가: 텍스트가 정하지 않은 부분이라 해석으로 남긴다. -/
inductive FailReading where
  /-- 가결이 아니면 모두 부결 (헌법 제49조 문언만 보는 해석) -/
  | allRejected
  /-- 출석 요건을 못 채우면 불성립, 그 밖에는 부결 -/
  | attendVoid
  /-- 투표 참여자 수가 필요한 찬성 수에도 못 미치면 불성립 (2024.12.7. 국회의장의 처리) -/
  | needVoid
  deriving DecidableEq, Repr

def outcome (rd : FailReading) (r : VoteRule) (t : Tally) : Outcome :=
  if r.passes t then .passed else
  match rd with
  | .allRejected => .rejected
  | .attendVoid => if r.attendOk t then .rejected else .void
  | .needVoid => if r.attendOk t && decide (r.needYes t ≤ t.present) then .rejected else .void

end KLaw
