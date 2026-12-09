import KLawC.Core.Deontic
import KLawC.Theories.Fit
/-!
# 동시 이행 불가 (RIGOR.md 7.6 (다))

두 의무가 함께 적용되는 상황에서, 두 행위를 함께 이행할 수 없다는 배경 제약(절 ¬A ∨ ¬B)이 있으면
두 의무를 모두 지키는 이행은 없다. 행위가 서로 배타인지는 해석하지 않은 원자 제약으로 받는다.
-/
namespace KLawC.Deontic

/-- 이행 `w` 에서 두 규범의 행위가 모두 이행되는가. -/
def both (w : Val) (a b : Norm) : Bool := w a.act && w b.act

/-- 두 규범이 모두 의무이고 상황 `v` 에서 함께 적용되는가. -/
def dutyPair (a b : Norm) (v : Val) : Bool := a.mod == .obl && b.mod == .obl && a.applies v && b.applies v

/-- 배경 제약: 두 행위는 함께 이행할 수 없다. -/
def mutex (a b : Norm) : List CNFClause := [[(a.act, true), (b.act, true)]]

theorem mutex_not_both (a b : Norm) (w : Val) (h : sat (mutex a b) w = true) : both w a b = false := by
  simp only [sat, mutex, List.all_cons, List.all_nil, Bool.and_true, List.any_cons, List.any_nil,
    Bool.or_false, lit, ite_true] at h
  simp only [both]
  cases h1 : w a.act <;> cases h2 : w b.act <;> simp_all

/-- 상황 `v` 에서 규범 `n` 이 요구하는 의무를 이행 `w` 가 지키는가 (의무가 아니거나 적용되지 않으면 참). -/
def fulfills (v w : Val) (n : Norm) : Bool := !(n.mod == .obl && n.applies v) || w n.act

/-- 두 의무가 상황 `v` 에서 함께 적용되고 배경 제약이 성립하면, 두 의무를 모두 지키는 이행 `w` 는 없다. -/
theorem duty_clash (a b : Norm) (v : Val) (hp : dutyPair a b v = true) :
    ∀ w : Val, sat (mutex a b) w = true → ¬ (fulfills v w a = true ∧ fulfills v w b = true) := by
  intro w h ⟨fa, fb⟩
  have hm := mutex_not_both a b w h
  simp only [dutyPair, Bool.and_eq_true, beq_iff_eq] at hp
  obtain ⟨⟨⟨hma, hmb⟩, ha⟩, hb⟩ := hp
  simp only [fulfills, hma, hmb, ha, hb, beq_self_eq_true, Bool.and_self, Bool.not_true, Bool.false_or] at fa fb
  simp [both, fa, fb] at hm

end KLawC.Deontic
