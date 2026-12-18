import KLawC.Core.Deontic
namespace KLawC.Arith

/-- 자연수 구간 [lo, hi] (hi 가 none 이면 위로 열림). loOpen / hiOpen 이 true 면 열린 끝점(<). -/
structure Iv where
  lo : Nat
  hi : Option Nat
  loOpen : Bool := false
  hiOpen : Bool := false
  deriving Repr, DecidableEq

def Iv.mem (i : Iv) (x : Nat) : Prop :=
  (if i.loOpen then i.lo < x else i.lo ≤ x) ∧
  ∀ h, i.hi = some h → (if i.hiOpen then x < h else x ≤ h)

/-- 유리수 p/q (q > 0) 가 구간에 드는가. 엄격 부등호(<, >)를 정수 이산화 없이 다룬다. -/
def Iv.memQ (i : Iv) (p q : Nat) : Prop :=
  0 < q ∧
  (if i.loOpen then i.lo * q < p else i.lo * q ≤ p) ∧
  ∀ h, i.hi = some h → (if i.hiOpen then p < h * q else p ≤ h * q)

def Iv.meet (a b : Iv) : Iv :=
  let (lo, loOpen) :=
    if a.lo < b.lo then (b.lo, b.loOpen)
    else if b.lo < a.lo then (a.lo, a.loOpen)
    else (a.lo, a.loOpen || b.loOpen)
  let (hi, hiOpen) := match a.hi, b.hi with
    | some x, some y =>
      if x < y then (some x, a.hiOpen)
      else if y < x then (some y, b.hiOpen)
      else (some x, a.hiOpen || b.hiOpen)
    | some x, none => (some x, a.hiOpen)
    | none, some y => (some y, b.hiOpen)
    | none, none => (none, false)
  ⟨lo, hi, loOpen, hiOpen⟩

/-- 유리수 구간이 비었는가. 열린 인접 구간 `(0, 1)` 은 유리수로는 비어 있지 않다. -/
def Iv.isEmptyQ (i : Iv) : Bool := match i.hi with
  | some h => decide (h < i.lo) || (decide (h == i.lo) && (i.loOpen || i.hiOpen))
  | none => false

/-- 자연수 구간이 비었는가. 양쪽이 열린 인접 구간 `(0, 1)`·`(5, 6)` 도 자연수가 없어 비어 있다 (#771). -/
def Iv.isEmptyNat (i : Iv) : Bool := match i.hi with
  | some h => decide (h < i.lo) || (decide (h == i.lo) && (i.loOpen || i.hiOpen)) ||
      (decide (h == i.lo + 1) && i.loOpen && i.hiOpen)
  | none => false

/-- 자연수 구간 공집합 판정. 유리수 판정은 `isEmptyQ` 를 쓴다 (#771). -/
def Iv.isEmpty (i : Iv) : Bool := i.isEmptyNat

/-- 교집합에 든 자연수 하나 = 두 조문을 함께 만족하는 증인. -/
theorem meet_mem (a b : Iv) (x : Nat) (ha : a.mem x) (hb : b.mem x) : (a.meet b).mem x := by
  rcases a with ⟨alo, ahi, aloO, ahiO⟩
  rcases b with ⟨blo, bhi, bloO, bhiO⟩
  obtain ⟨la, ha⟩ := ha; obtain ⟨lb, hb⟩ := hb
  refine ⟨?_, ?_⟩
  · simp only [Iv.meet]
    by_cases h1 : alo < blo
    · simp only [h1, ↓reduceIte]; exact lb
    · by_cases h2 : blo < alo
      · simp only [h1, ↓reduceIte, h2]; exact la
      · have heq : alo = blo := by omega
        simp only [h1, ↓reduceIte, h2]
        cases aloO <;> cases bloO <;> simp_all <;> omega
  · intro h e
    simp only [Iv.meet] at e ⊢
    cases ahi with
    | none =>
      cases bhi with
      | none => simp_all
      | some y =>
        simp only at e ⊢; injection e with hy; subst hy
        exact hb y rfl
    | some x0 =>
      cases bhi with
      | none =>
        simp only at e ⊢; injection e with hx; subst hx
        exact ha x0 rfl
      | some y0 =>
        simp only at e ⊢
        by_cases h1 : x0 < y0
        · simp only [h1, ↓reduceIte] at e ⊢; injection e with hx; subst hx; exact ha x0 rfl
        · by_cases h2 : y0 < x0
          · simp only [h1, ↓reduceIte, h2] at e ⊢; injection e with hy; subst hy; exact hb y0 rfl
          · have heq : x0 = y0 := by omega
            simp only [h1, ↓reduceIte, h2] at e ⊢
            injection e with hx; subst hx
            have ha' := ha x0 rfl; have hb' := hb y0 rfl
            cases ahiO <;> cases bhiO <;> simp_all <;> omega

/-- 교집합에 든 유리수 p/q (q > 0) 하나 = 두 조문을 함께 만족하는 증인. -/
theorem meet_memQ (a b : Iv) (p q : Nat) (ha : a.memQ p q) (hb : b.memQ p q) : (a.meet b).memQ p q := by
  rcases a with ⟨alo, ahi, aloO, ahiO⟩
  rcases b with ⟨blo, bhi, bloO, bhiO⟩
  obtain ⟨hq, la, ha⟩ := ha; obtain ⟨_, lb, hb⟩ := hb
  refine ⟨hq, ?_, ?_⟩
  · simp only [Iv.meet]
    by_cases h1 : alo < blo
    · simp only [h1, ↓reduceIte]; exact lb
    · by_cases h2 : blo < alo
      · simp only [h1, ↓reduceIte, h2]; exact la
      · have heq : alo = blo := by omega
        simp only [h1, ↓reduceIte, h2]
        cases aloO <;> cases bloO <;> simp_all <;> omega
  · intro h e
    simp only [Iv.meet] at e ⊢
    cases ahi with
    | none =>
      cases bhi with
      | none => simp_all
      | some y =>
        simp only at e ⊢; injection e with hy; subst hy
        exact hb y rfl
    | some x0 =>
      cases bhi with
      | none =>
        simp only at e ⊢; injection e with hx; subst hx
        exact ha x0 rfl
      | some y0 =>
        simp only at e ⊢
        by_cases h1 : x0 < y0
        · simp only [h1, ↓reduceIte] at e ⊢; injection e with hx; subst hx; exact ha x0 rfl
        · by_cases h2 : y0 < x0
          · simp only [h1, ↓reduceIte, h2] at e ⊢; injection e with hy; subst hy; exact hb y0 rfl
          · have heq : x0 = y0 := by omega
            simp only [h1, ↓reduceIte, h2] at e ⊢
            injection e with hx; subst hx
            have ha' := ha x0 rfl; have hb' := hb y0 rfl
            cases ahiO <;> cases bhiO <;> simp_all <;> omega

theorem isEmptyNat_not_mem (i : Iv) (h : i.isEmptyNat = true) : ∀ x, ¬ i.mem x := by
  rcases i with ⟨lo, hi, loO, hiO⟩
  intro x ⟨hl, hh⟩
  cases hi with
  | none => simp [Iv.isEmptyNat] at h
  | some u =>
    have hhi := hh u rfl
    simp only [Iv.isEmptyNat, Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq, beq_iff_eq] at h
    cases loO <;> cases hiO <;> simp_all <;> omega

theorem isEmptyQ_not_memQ (i : Iv) (h : i.isEmptyQ = true) : ∀ p q, ¬ i.memQ p q := by
  rcases i with ⟨lo, hi, loO, hiO⟩
  intro p q ⟨hq, hl, hh⟩
  cases hi with
  | none => simp [Iv.isEmptyQ] at h
  | some u =>
    have hhi := hh u rfl
    simp only [Iv.isEmptyQ, Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq, beq_iff_eq] at h
    have hlt : ∀ a b : Nat, a < b → a * q + q ≤ b * q := by
      intro a b hab; simpa [Nat.succ_mul] using Nat.mul_le_mul_right q hab
    rcases h with hlt' | ⟨rfl, ho⟩
    · have hmul : u * q + q ≤ lo * q := hlt u lo hlt'
      cases loO <;> cases hiO <;> simp at hl hhi <;> omega
    · cases loO <;> cases hiO <;> simp at hl hhi ho <;> omega

/-- 교집합이 비면, 두 조문을 함께 만족하는 자연수는 없다 (수치 모순). -/
theorem disjoint_sound (a b : Iv) (h : (a.meet b).isEmptyNat = true) : ∀ x, ¬ (a.mem x ∧ b.mem x) :=
  fun x ⟨ha, hb⟩ => isEmptyNat_not_mem (a.meet b) h x (meet_mem a b x ha hb)

/-- 교집합이 비면, 두 조문을 함께 만족하는 유리수 p/q (q > 0) 도 없다 (유리수 수치 모순). -/
theorem disjointQ_sound (a b : Iv) (h : (a.meet b).isEmptyQ = true) :
    ∀ p q : Nat, ¬ (a.memQ p q ∧ b.memQ p q) :=
  fun p q ⟨ha, hb⟩ => isEmptyQ_not_memQ (a.meet b) h p q (meet_memQ a b p q ha hb)

-- 열린 인접 구간은 자연수로는 비고 유리수로는 비지 않는다 (#771).
example : (⟨0, some 1, true, true⟩ : Iv).isEmptyNat = true ∧
    (⟨0, some 1, true, true⟩ : Iv).isEmptyQ = false ∧
    (⟨5, some 6, true, true⟩ : Iv).isEmptyNat = true ∧
    (⟨0, some 1, true, false⟩ : Iv).isEmptyNat = false ∧
    (⟨0, some 2, true, true⟩ : Iv).isEmptyNat = false := by decide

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
  decide (c.level ≤ 6) &&
    (decide (c.level ≤ 1) || c.basis || !(c.mod == .obl || c.mod == .proh || c.mod == .nopower))

-- 존재하지 않는 위계(7 이상)는 근거·양상과 무관하게 통과하지 못한다 (#771).
example : wellTyped ⟨99, .obl, true⟩ = false ∧ wellTyped ⟨99, .perm, false⟩ = false ∧
    wellTyped ⟨6, .perm, false⟩ = true := by decide

end KLawC.Typing
