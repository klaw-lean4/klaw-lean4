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
  /-- 출석의원 (국회 표결의 재석 의원 수: 기권·무효로 표를 던지지 않은 재석 의원도 포함) -/
  | present
  /-- 선거권자 (국민투표: 국회의원선거권자) -/
  | electorate
  /-- 투표자 (국민투표) -/
  | voters
  deriving DecidableEq, Repr

/-- 비율 요건. `strict = true` 는 "과반수"(초과), `false` 는 "n분의 m 이상".
분모는 양수(`0 < den`)이고 분자는 분모를 넘지 않는다(`num ≤ den`). -/
structure Frac where
  num : Nat
  den : Nat
  strict : Bool
  den_pos : 0 < den := by decide
  num_le_den : num ≤ den := by decide
  -- `DecidableEq` 는 증명 필드(`den_pos`, `num_le_den`)를 무시하고 `num`·`den`·`strict` 만 비교한다(증명 무시).
  deriving DecidableEq

instance : Repr Frac where
  reprPrec f _ := s!"Frac.mk {f.num} {f.den} {f.strict}"

namespace Frac
/-- 과반수: 2분의 1 초과. -/
def majority : Frac := ⟨1, 2, true, by decide, by decide⟩
/-- 3분의 2 이상. -/
def twoThirds : Frac := ⟨2, 3, false, by decide, by decide⟩
/-- 3분의 1 이상. -/
def oneThird : Frac := ⟨1, 3, false, by decide, by decide⟩

/-- `base` 명 중 `v` 명이 요건을 채우는가. 정수 곱셈으로만 계산한다 (나눗셈·반올림 없음). -/
def meets (f : Frac) (base v : Nat) : Bool :=
  if f.strict then decide (f.num * base < v * f.den) else decide (f.num * base ≤ v * f.den)

/-- 요건을 채우는 최소 인원. -/
def need (f : Frac) (base : Nat) : Nat :=
  if f.strict then f.num * base / f.den + 1 else (f.num * base + f.den - 1) / f.den

/-- 필요 인원 계약: 분모가 양수인 모든 비율 `f` 와 기준 인원 `base` 에 대해
`f.meets base v = true ↔ f.need base ≤ v`. -/
theorem meets_iff_need (f : Frac) (base v : Nat) :
    f.meets base v = true ↔ f.need base ≤ v := by
  have hd : 0 < f.den := f.den_pos
  unfold meets need
  cases f.strict
  · simp only [Bool.false_eq_true, ↓reduceIte, decide_eq_true_eq]
    have hdiv : (f.num * base + f.den - 1) / f.den ≤ v ↔ f.num * base ≤ v * f.den := by
      constructor
      · intro h
        have h1 := Nat.div_add_mod (f.num * base + f.den - 1) f.den
        have h2 := Nat.mod_lt (f.num * base + f.den - 1) hd
        have h3 : f.den * ((f.num * base + f.den - 1) / f.den) ≤ f.den * v :=
          Nat.mul_le_mul_left f.den h
        have h4 : f.den * v = v * f.den := Nat.mul_comm f.den v
        omega
      · intro h
        have hle : f.num * base + f.den - 1 < f.den * (v + 1) := by
          have h4 : f.den * v = v * f.den := Nat.mul_comm f.den v
          have h5 : f.den * (v + 1) = f.den * v + f.den := Nat.mul_succ f.den v
          omega
        have hq : (f.num * base + f.den - 1) / f.den < v + 1 :=
          Nat.div_lt_of_lt_mul hle
        omega
    exact hdiv.symm
  · simp only [↓reduceIte, decide_eq_true_eq]
    constructor
    · intro h
      have h1 : f.num * base < f.den * v := by rwa [Nat.mul_comm v f.den] at h
      have hq : f.num * base / f.den < v := Nat.div_lt_of_lt_mul h1
      omega
    · intro h
      have h1 := Nat.div_add_mod (f.num * base) f.den
      have h2 := Nat.mod_lt (f.num * base) hd
      have h3 : f.den * (f.num * base / f.den + 1) ≤ f.den * v :=
        Nat.mul_le_mul_left f.den h
      have h4 : f.den * v = v * f.den := Nat.mul_comm f.den v
      have h5 : f.den * (f.num * base / f.den + 1) = f.den * (f.num * base / f.den) + f.den :=
        Nat.mul_succ _ _
      omega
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

/-- 한 번의 표결. `enrolled` 재적, `present` 재석(국회 표결에서는 출석 의원 수),
`yes` 찬성. 국민투표에서는 `present` 가 투표자 수 역할을 하고, `voters?` 가 있으면 그쪽을 투표자로 쓴다. -/
structure Tally where
  enrolled : Nat
  present : Nat
  yes : Nat
  electorate : Nat := 0
  /-- 투표 참여 수(기권·무효·불참 등으로 재석 `present` 와 다를 수 있음). `none` 이면 `present` 와 같다고 본다. -/
  voters? : Option Nat := none
  deriving DecidableEq, Repr

/-- 실제 투표 참여 수. `voters?` 가 없으면 `present` 를 쓴다. -/
def Tally.voters (t : Tally) : Nat := t.voters?.getD t.present

/-- 출석 요건의 값: 국회 기준(`.enrolled`/`.present`)은 재석 `present`, 국민투표 기준(`.electorate`/`.voters`)은 투표자.
`.present`·`.voters` 기준 출석 요건은 분모와 값이 같아 사실상 항상 참이 된다(현행 규칙은 쓰지 않는다). -/
def Tally.attendCount (t : Tally) : Basis → Nat
  | .enrolled | .present => t.present
  | .electorate | .voters => t.voters

def Basis.isNational : Basis → Bool
  | .electorate | .voters => true
  | .enrolled | .present => false

/-- 집계가 말이 되는가 — 규칙 `r` 이 참조하는 기준으로 판정한다:
항상 `찬성 ≤ 투표자` 이며, 국민투표 기준(`.electorate`/`.voters`)을 쓰면 `투표자 ≤ 선거권자`,
국회 기준(`.enrolled`/`.present`)을 쓰면 `투표자 ≤ 출석 ≤ 재적` 을 요구한다.
순수 국민투표 규칙에서는 재석 `present` 가 의미 없는 자리이므로 검사하지 않는다
(국민투표 집계를 `present = 0, voters? = some 투표자` 로 적어도 된다).
국회 표결에 선거권자 값이 잘못 들어가도 규칙이 쓰지 않는 기준이므로 재적 검사는 그대로 남는다. -/
def VoteRule.saneFor (r : VoteRule) (t : Tally) : Bool :=
  let usesNat := r.approve.basis.isNational ||
    match r.attend with | some a => a.basis.isNational | none => false
  let usesEnr := !r.approve.basis.isNational ||
    match r.attend with | some a => !a.basis.isNational | none => false
  decide (t.yes ≤ t.voters) &&
  (!usesEnr || decide (t.voters ≤ t.present)) &&
  (!usesNat || decide (t.voters ≤ t.electorate)) &&
  (!usesEnr || decide (t.present ≤ t.enrolled))

def Tally.base (t : Tally) : Basis → Nat
  | .enrolled => t.enrolled
  | .present => t.present
  | .electorate => t.electorate
  | .voters => t.voters

def Req.count (r : Req) (t : Tally) (v : Nat) : Bool := r.frac.meets (t.base r.basis) v

def VoteRule.attendOk (r : VoteRule) (t : Tally) : Bool :=
  match r.attend with
  | none => true
  | some a => a.frac.meets (t.base a.basis) (t.attendCount a.basis)

def VoteRule.approveOk (r : VoteRule) (t : Tally) : Bool := r.approve.count t t.yes

/-- 가결. 불가능한 집계(`!r.saneFor t`)는 가결되지 않는다. -/
def VoteRule.passes (r : VoteRule) (t : Tally) : Bool :=
  r.saneFor t && r.attendOk t && r.approveOk t

/-- 가결된 집계는 항상 규칙의 정합성 조건을 만족한다. -/
theorem VoteRule.passes_implies_saneFor (r : VoteRule) (t : Tally) :
    r.passes t = true → r.saneFor t = true := by
  unfold passes
  intro h
  simp only [Bool.and_eq_true] at h
  exact h.1.1

/-- 찬성 요건을 채우는 최소 찬성 수. -/
def VoteRule.needYes (r : VoteRule) (t : Tally) : Nat := r.approve.frac.need (t.base r.approve.basis)

/-! ## 표결 결과 -/

/-- 표결의 결과. 헌법은 `가결`과 `부결`만 말한다(제49조). `불성립`은 국회 관행이 쓰는 말이다. -/
inductive Outcome where
  | passed     -- 가결
  | rejected   -- 부결
  | void       -- (투표) 불성립
  | invalid    -- 불가능한 집계(찬성 > 투표자 등): 부결·불성립 어느 쪽도 아니다
  deriving DecidableEq, Repr

/-- 가결되지 않은 표결을 무엇으로 볼 것인가: 텍스트가 정하지 않은 부분이라 해석으로 남긴다. -/
inductive FailReading where
  /-- 가결이 아니면 모두 부결 (헌법 제49조 문언만 보는 해석) -/
  | allRejected
  /-- 출석 요건을 못 채우면 불성립, 그 밖에는 부결 -/
  | attendVoid
  /-- 출석 요건을 못 채우거나 투표 참여자 수가 필요한 찬성 수에도 못 미치면 불성립
  (2024.12.7. 국회의장의 처리를 출석 요건이 있는 규칙으로 일반화한 해석) -/
  | needVoid
  deriving DecidableEq, Repr

def outcome (rd : FailReading) (r : VoteRule) (t : Tally) : Outcome :=
  if !r.saneFor t then .invalid else
  if r.passes t then .passed else
  match rd with
  | .allRejected => .rejected
  | .attendVoid => if r.attendOk t then .rejected else .void
  | .needVoid => if r.attendOk t && decide (r.needYes t ≤ t.voters) then .rejected else .void

/-- `attendVoid` 에서 불성립인 표결은 `needVoid` 에서도 불성립이다. -/
theorem attendVoid_implies_needVoid (r : VoteRule) (t : Tally) :
    outcome .attendVoid r t = .void → outcome .needVoid r t = .void := by
  unfold outcome
  by_cases hs : r.saneFor t
  · by_cases hp : r.passes t
    · simp [hs, hp]
    · by_cases ha : r.attendOk t <;> simp [hs, hp, ha]
  · simp [hs]

-- 경계 검증: 불가능한 집계는 가결되지 않으며, 규칙이 쓰는 기준(`saneFor`)으로 정합성을 판정한다
#guard !(VoteRule.mk (some ⟨Frac.majority, .enrolled⟩) ⟨Frac.majority, .present⟩).saneFor ⟨300, 151, 200, 0, none⟩
#guard !(VoteRule.mk (some ⟨Frac.majority, .electorate⟩) ⟨Frac.majority, .voters⟩).saneFor ⟨300, 300, 200, 100, none⟩
#guard (VoteRule.mk (some ⟨Frac.majority, .electorate⟩) ⟨Frac.majority, .voters⟩).saneFor ⟨0, 80, 50, 100, none⟩
-- 국회 규칙은 선거권자 값이 잘못 들어가도(여기서는 1000) 재적 기준(400 ≤ 300)을 계속 검사한다
#guard !(VoteRule.mk (some ⟨Frac.majority, .enrolled⟩) ⟨Frac.majority, .present⟩).saneFor ⟨300, 400, 100, 1000, none⟩
#guard !(VoteRule.mk (some ⟨Frac.majority, .enrolled⟩) ⟨Frac.majority, .present⟩).passes ⟨300, 151, 200, 0, none⟩
#guard !(VoteRule.mk (some ⟨Frac.majority, .electorate⟩) ⟨Frac.majority, .voters⟩).passes ⟨300, 300, 200, 100, none⟩
#guard !(VoteRule.mk (some ⟨Frac.majority, .electorate⟩) ⟨Frac.majority, .voters⟩).passes ⟨300, 100, 60, 0, none⟩
#guard (VoteRule.mk (some ⟨Frac.majority, .electorate⟩) ⟨Frac.majority, .voters⟩).passes ⟨0, 80, 50, 100, none⟩
-- `needVoid`: 일반의결에서 출석(140)이 재적(300) 과반수에 미달하면 참여자 ≥ 필요 찬성(71)이어도 불성립
#guard outcome .needVoid ⟨some ⟨Frac.majority, .enrolled⟩, ⟨Frac.majority, .present⟩⟩ ⟨300, 140, 60, 0, none⟩ == .void
-- 재석(200)과 투표(140)가 다른 일반의결: 출석 요건과 찬성 과반수는 모두 출석의원(재석 200) 기준이라 필요 찬성 수는 101
#guard outcome .needVoid ⟨some ⟨Frac.majority, .enrolled⟩, ⟨Frac.majority, .present⟩⟩ ⟨300, 200, 101, 0, some 140⟩ == .passed
-- `needVoid` 구분 경계: 재석 200·투표 90·찬성 90이면 출석 요건은 채우지만 필요 찬성 101이 투표자 90을 넘어
-- `needVoid` 에서는 불성립, `attendVoid` 에서는 부결이다. 찬성 분모가 투표자로 낮아지면 이 구분이 사라진다.
#guard outcome .needVoid ⟨some ⟨Frac.majority, .enrolled⟩, ⟨Frac.majority, .present⟩⟩ ⟨300, 200, 90, 0, some 90⟩ == .void
#guard outcome .attendVoid ⟨some ⟨Frac.majority, .enrolled⟩, ⟨Frac.majority, .present⟩⟩ ⟨300, 200, 90, 0, some 90⟩ == .rejected
-- 찬성 과반수는 투표자가 아니라 출석(재석) 기준이다: 재석 200이면 투표 140뿐이어도 찬성 101부터 가결, 100이면 부결
#guard (VoteRule.mk none ⟨Frac.majority, .present⟩).passes ⟨300, 200, 101, 0, some 140⟩
#guard !(VoteRule.mk none ⟨Frac.majority, .present⟩).passes ⟨300, 200, 100, 0, some 140⟩
#guard (VoteRule.mk none ⟨Frac.majority, .present⟩).needYes ⟨300, 200, 0, 0, some 140⟩ == 101
-- 재의결 3분의 2도 출석(재석) 기준이다: 재석 200이면 필요 찬성 134
#guard (VoteRule.mk none ⟨Frac.twoThirds, .present⟩).needYes ⟨300, 200, 0, 0, some 140⟩ == 134
#guard (VoteRule.mk none ⟨Frac.twoThirds, .present⟩).passes ⟨300, 200, 134, 0, some 140⟩
#guard !(VoteRule.mk none ⟨Frac.twoThirds, .present⟩).passes ⟨300, 200, 133, 0, some 140⟩
-- 국민투표 출석 요건은 투표자 수로 판정한다: 재석(present) 80이라도 투표 50이면 선거권자 100 과반수 미달
#guard !(VoteRule.mk (some ⟨Frac.majority, .electorate⟩) ⟨Frac.majority, .voters⟩).passes ⟨0, 80, 50, 100, some 50⟩
-- 불가능한 투표 수(투표 210 > 재석 200)는 가결되지 않음
#guard !(VoteRule.mk (some ⟨Frac.majority, .enrolled⟩) ⟨Frac.majority, .present⟩).saneFor ⟨300, 200, 101, 0, some 210⟩
-- 국민투표 집계의 자연스러운 인코딩: 재석 자리는 0, 투표자는 `voters?` 에 적는다
#guard (VoteRule.mk (some ⟨Frac.majority, .electorate⟩) ⟨Frac.majority, .voters⟩).passes ⟨0, 0, 50, 100, some 80⟩
#guard !(VoteRule.mk (some ⟨Frac.majority, .electorate⟩) ⟨Frac.majority, .voters⟩).passes ⟨0, 0, 50, 100, some 40⟩
-- 불가능한 집계(찬성 150 > 투표 140)는 부결이 아니라 `invalid` 다. 일사부재의 같은 후속 판단이
-- 불가능한 집계를 실제 부결로 오인하지 않게 한다
#guard outcome .needVoid ⟨some ⟨Frac.majority, .enrolled⟩, ⟨Frac.majority, .present⟩⟩ ⟨300, 200, 150, 0, some 140⟩ == .invalid
#guard outcome .allRejected ⟨some ⟨Frac.majority, .enrolled⟩, ⟨Frac.majority, .present⟩⟩ ⟨300, 200, 150, 0, some 140⟩ == .invalid
-- 대조: 가능한 집계의 부결은 그대로 부결이다
#guard outcome .needVoid ⟨some ⟨Frac.majority, .enrolled⟩, ⟨Frac.majority, .present⟩⟩ ⟨300, 200, 90, 0, some 140⟩ == .rejected

end KLaw
