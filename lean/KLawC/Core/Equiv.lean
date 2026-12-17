import KLawC.Core.Bracket

/-!
# 국세·지방세 세율표 함수 동치

`Bracket.Row`의 유리수 값을 분자·분모 쌍으로 평가한다. R1은 같은 입력에서 국세가
지방세의 10배, R2는 국세 입력도 10배로 바꿨을 때 출력이 10배인 관계다.
-/

namespace KLawC.Equiv

open KLawC.Bracket

/-- 행의 구간에 입력이 드는가. -/
def contains (r : Row) (x : Nat) : Bool :=
  (if r.loIn then decide (r.lo ≤ x) else decide (r.lo < x)) &&
  match r.hi with
  | some h => if r.hiIn then decide (x ≤ h) else decide (x < h)
  | none => true

/-- 표의 첫 적용 행을 `(값×분모, 분모)`로 평가한다. -/
def Table.eval : List Row → Nat → Option (Nat × Nat)
  | [], _ => none
  | r :: rs, x => if contains r x then some (r.scaled x, r.den) else eval rs x

/-- 두 선택적 유리수 값이 유효한 양의 분모를 가지고 `outputScale` 배 관계다 (#607). -/
def related (outputScale : Nat) : Option (Nat × Nat) → Option (Nat × Nat) → Prop
  | none, none => True
  | some n, some l => 0 < n.2 ∧ 0 < l.2 ∧ n.1 * l.2 = outputScale * l.1 * n.2
  | _, _ => False

instance (k : Nat) (n l : Option (Nat × Nat)) : Decidable (related k n l) := by
  cases n <;> cases l <;> simp [related] <;> infer_instance

/-- 한 행의 R1 구조 대응. -/
def RelR1 (n l : Row) : Prop :=
  0 < n.den ∧ 0 < l.den ∧
  n.lo = l.lo ∧ n.hi = l.hi ∧ n.loIn = l.loIn ∧ n.hiIn = l.hiIn ∧
  n.base = 10 * l.base ∧ n.thr = l.thr ∧
  n.num * l.den = 10 * l.num * n.den

/-- 한 행의 R2 구조 대응. -/
def RelR2 (n l : Row) : Prop :=
  0 < n.den ∧ 0 < l.den ∧
  n.lo = 10 * l.lo ∧ n.hi = l.hi.map (10 * ·) ∧ n.loIn = l.loIn ∧ n.hiIn = l.hiIn ∧
  n.base = 10 * l.base ∧ n.thr = 10 * l.thr ∧
  10 * n.num * l.den = 10 * l.num * n.den

instance (n l : Row) : Decidable (RelR1 n l) := by unfold RelR1; infer_instance
instance (n l : Row) : Decidable (RelR2 n l) := by unfold RelR2; infer_instance

def correspondsR1 (n l : Row) : Bool := decide (RelR1 n l)
def correspondsR2 (n l : Row) : Bool := decide (RelR2 n l)

/-- 두 표의 행들이 순서대로 R1 대응한다. -/
def Table.correspondsR1 : List Row → List Row → Bool
  | [], [] => true
  | n :: ns, l :: ls => KLawC.Equiv.correspondsR1 n l && correspondsR1 ns ls
  | _, _ => false

/-- 두 표의 행들이 순서대로 R2 대응한다. -/
def Table.correspondsR2 : List Row → List Row → Bool
  | [], [] => true
  | n :: ns, l :: ls => KLawC.Equiv.correspondsR2 n l && correspondsR2 ns ls
  | _, _ => false

private theorem relR1_contains (n l : Row) (h : RelR1 n l) (x : Nat) :
    contains n x = contains l x := by
  rcases h with ⟨_, _, hlo, hhi, hloIn, hhiIn, _⟩
  simp only [contains]
  rw [hlo, hhi, hloIn, hhiIn]

private theorem relR2_contains (n l : Row) (h : RelR2 n l) (x : Nat) :
    contains n (10 * x) = contains l x := by
  rcases h with ⟨_, _, hlo, hhi, hloIn, hhiIn, hb, ht, hr⟩
  clear hb ht hr
  simp only [contains]
  rw [hlo, hhi, hloIn, hhiIn]
  have hle (a b : Nat) : 10 * a ≤ 10 * b ↔ a ≤ b :=
    ⟨fun h => Nat.le_of_mul_le_mul_left h (by decide), Nat.mul_le_mul_left 10⟩
  have hlt (a b : Nat) : 10 * a < 10 * b ↔ a < b := Nat.mul_lt_mul_left (by decide)
  cases l.loIn <;> cases l.hiIn <;> cases l.hi <;> simp [hle, hlt]

private theorem relR1_value (n l : Row) (h : RelR1 n l) (x : Nat) :
    related 10 (some (n.scaled x, n.den)) (some (l.scaled x, l.den)) := by
  rcases h with ⟨hnd, hld, _, _, _, _, hb, ht, hr⟩
  refine ⟨hnd, hld, ?_⟩
  simp only [Row.scaled]
  rw [hb, ht]
  calc
    (10 * l.base * n.den + (x - l.thr) * n.num) * l.den =
        10 * l.base * l.den * n.den + (x - l.thr) * (n.num * l.den) := by
      rw [Nat.add_mul]
      ac_rfl
    _ = 10 * l.base * l.den * n.den + (x - l.thr) * (10 * l.num * n.den) := by rw [hr]
    _ = 10 * (l.base * l.den + (x - l.thr) * l.num) * n.den := by
      symm
      rw [Nat.mul_add, Nat.add_mul]
      ac_rfl

private theorem relR2_value (n l : Row) (h : RelR2 n l) (x : Nat) :
    related 10 (some (n.scaled (10 * x), n.den)) (some (l.scaled x, l.den)) := by
  rcases h with ⟨hnd, hld, _, _, _, _, hb, ht, hr⟩
  refine ⟨hnd, hld, ?_⟩
  simp only [Row.scaled]
  rw [hb, ht]
  have hs : 10 * x - 10 * l.thr = 10 * (x - l.thr) := by omega
  rw [hs]
  calc
    (10 * l.base * n.den + 10 * (x - l.thr) * n.num) * l.den =
        10 * l.base * l.den * n.den + (x - l.thr) * (10 * n.num * l.den) := by
      rw [Nat.add_mul]
      ac_rfl
    _ = 10 * l.base * l.den * n.den + (x - l.thr) * (10 * l.num * n.den) := by rw [hr]
    _ = 10 * (l.base * l.den + (x - l.thr) * l.num) * n.den := by
      symm
      rw [Nat.mul_add, Nat.add_mul]
      ac_rfl

/-- R1 행 대응을 커널 계산으로 확인하면 모든 자연수 입력에서 함수 관계가 성립한다. -/
theorem r1_sound (national localTable : List Row) (h : Table.correspondsR1 national localTable = true) :
    ∀ x, related 10 (Table.eval national x) (Table.eval localTable x) := by
  induction national generalizing localTable with
  | nil => cases localTable <;> simp [Table.correspondsR1, Table.eval, related] at h ⊢
  | cons n ns ih =>
      cases localTable with
      | nil => simp [Table.correspondsR1] at h
      | cons l ls =>
          simp only [Table.correspondsR1, Bool.and_eq_true] at h
          have hr : RelR1 n l := of_decide_eq_true h.1
          intro x
          rw [Table.eval, Table.eval]
          by_cases hl : contains l x = true
          · have hn : contains n x = true := by rw [relR1_contains n l hr x]; exact hl
            simp only [hl, hn, ↓reduceIte]
            exact relR1_value n l hr x
          · have hn : contains n x = false := by
              rw [relR1_contains n l hr x]
              cases hle : contains l x <;> simp_all
            simp only [hl, hn, Bool.false_eq_true, ↓reduceIte]
            exact ih ls h.2 x

/-- R2 행 대응을 커널 계산으로 확인하면 모든 자연수 입력에서 함수 관계가 성립한다. -/
theorem r2_sound (national localTable : List Row) (h : Table.correspondsR2 national localTable = true) :
    ∀ x, related 10 (Table.eval national (10 * x)) (Table.eval localTable x) := by
  induction national generalizing localTable with
  | nil => cases localTable <;> simp [Table.correspondsR2, Table.eval, related] at h ⊢
  | cons n ns ih =>
      cases localTable with
      | nil => simp [Table.correspondsR2] at h
      | cons l ls =>
          simp only [Table.correspondsR2, Bool.and_eq_true] at h
          have hr : RelR2 n l := of_decide_eq_true h.1
          intro x
          rw [Table.eval, Table.eval]
          by_cases hl : contains l x = true
          · have hn : contains n (10 * x) = true := by rw [relR2_contains n l hr x]; exact hl
            simp only [hl, hn, ↓reduceIte]
            exact relR2_value n l hr x
          · have hn : contains n (10 * x) = false := by
              rw [relR2_contains n l hr x]
              cases hle : contains l x <;> simp_all
            simp only [hl, hn, Bool.false_eq_true, ↓reduceIte]
            exact ih ls h.2 x

/-- 특정 입력의 계산 결과가 관계를 만족하지 않으면 전칭 함수 동치는 성립하지 않는다. -/
theorem counterexample_sound (national localTable : List Row) (inputScale outputScale x : Nat)
    (h : ¬ related outputScale (Table.eval national (inputScale * x)) (Table.eval localTable x)) :
    ¬ (∀ y, related outputScale (Table.eval national (inputScale * y)) (Table.eval localTable y)) := by
  intro hall
  exact h (hall x)

-- 분모 0 행은 교차곱 0=0 으로 동치·대응을 통과하지 못한다 (#607).
example : ¬ related 10 (some (5, 0)) (some (0, 0)) := by decide
example : correspondsR1 ⟨0, none, 0, 0, 10, 0, true, false⟩ ⟨0, none, 0, 0, 1, 100, true, false⟩ = false := by decide
example : correspondsR2 ⟨0, none, 0, 0, 10, 0, true, false⟩ ⟨0, none, 0, 0, 1, 100, true, false⟩ = false := by decide

end KLawC.Equiv
