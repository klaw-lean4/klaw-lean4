import KLawC.Core.Deontic
namespace KLawC.Arith

/-- 자연수 구간 [lo, hi] (hi 가 none 이면 위로 열림). 기간·금액·인원·비율(공통 분모로 맞춘 분자)을 담는다. -/
structure Iv where
  lo : Nat
  hi : Option Nat
  deriving Repr, DecidableEq

def Iv.mem (i : Iv) (x : Nat) : Prop := i.lo ≤ x ∧ ∀ h, i.hi = some h → x ≤ h

def Iv.meet (a b : Iv) : Iv :=
  ⟨max a.lo b.lo, match a.hi, b.hi with
    | some x, some y => some (min x y)
    | some x, none => some x
    | none, y => y⟩

def Iv.isEmpty (i : Iv) : Bool := match i.hi with
  | some h => decide (h < i.lo)
  | none => false

/-- 두 수치 조건의 교집합이 비면, 두 조문을 함께 만족하는 값은 없다 (수치 모순). -/
theorem disjoint_sound (a b : Iv) (h : (a.meet b).isEmpty = true) : ∀ x, ¬ (a.mem x ∧ b.mem x) := by
  intro x ⟨⟨la, ha⟩, ⟨lb, hb⟩⟩
  revert h ha hb
  cases ea : a.hi <;> cases eb : b.hi <;> simp [Iv.meet, Iv.isEmpty, ea, eb] <;> omega

/-- 교집합에 든 값 하나 = 두 조문을 함께 만족하는 증인. -/
theorem meet_mem (a b : Iv) (x : Nat) (ha : a.mem x) (hb : b.mem x) : (a.meet b).mem x := by
  obtain ⟨la, ha⟩ := ha; obtain ⟨lb, hb⟩ := hb
  constructor
  · simp [Iv.meet]; omega
  · intro h e
    cases ea : a.hi <;> cases eb : b.hi <;> simp_all [Iv.meet] <;> omega

end KLawC.Arith

namespace KLawC.Typing
open KLawC.Deontic

/-- 위계 = 타입 레벨: 0 헌법, 1 법률, 2 대통령령, 3 총리령·부령, 4 행정규칙, 5 조례, 6 규칙. -/
structure Clause where
  level : Nat
  mod : Mod
  /-- 상위법의 위임 근거를 인용하는가 -/
  basis : Bool
  deriving Repr

/-- 법률유보: 법률보다 아래 위계가 의무를 지우거나 금지하려면 위임 근거가 있어야 한다. -/
def wellTyped (c : Clause) : Bool :=
  decide (c.level ≤ 1) || c.basis || !(c.mod == .obl || c.mod == .proh || c.mod == .nopower)

end KLawC.Typing
