/-!
# 국세 ↔ 개인지방소득세 대응

지방세특례제한법의 개인지방소득세 공제·감면 조문은 대응하는 국세(소득세법·조세특례제한법) 조문을
옮겨 쓰고 세액을 10분의 1로 줄인다. 지방 값 `a` 와 국세 값 `b` 는 `a = b` (기준 금액·비율이 같음)
또는 `10 · a = b` (세액·공제율이 10분의 1) 일 때 대응한다.

값은 분수 (분자, 분모) 로 두고 나눗셈 없이 엇갈려 곱해 비교한다. 금액이면 분모가 1 이다.
`Item` 하나는 한쪽 값 하나와 다른 쪽 값 목록이다. `localSide = true` 면 값이 지방 쪽이고 목록이 국세 쪽,
`false` 면 값이 국세 쪽이고 목록이 지방 쪽이다.
-/
namespace KLawC.Mirror

/-- 지방 값 a = an/ad 가 국세 값 b = bn/bd 와 같거나 그 10분의 1 이다. -/
def corr (an ad bn bd : Nat) : Bool :=
  decide (an * bd = bn * ad) || decide (10 * an * bd = bn * ad)

inductive Role where
  | rate | cap | threshold | amount | other
  deriving DecidableEq, Repr, Inhabited

structure Pos where
  art : Nat
  para : Nat
  item : Nat
  mok : Nat
  deriving DecidableEq, Repr, Inhabited

structure Item where
  vn : Nat
  vd : Nat
  /-- 다른 쪽 값들 (분자, 분모) -/
  xs : List (Nat × Nat)
  role : Role
  localPos : Pos
  nationalPos : List Pos
  localSide : Bool
  deriving DecidableEq, Repr, Inhabited

def Item.wf (i : Item) : Bool := decide (0 < i.vd) && i.xs.all (fun x => decide (0 < x.2))

/-- 다른 쪽 목록에 대응하는 값이 있다. -/
def Item.matched (i : Item) : Bool :=
  i.xs.any fun x => if i.localSide then corr i.vn i.vd x.1 x.2 else corr x.1 x.2 i.vn i.vd

def Item.ok (i : Item) : Bool := i.wf && i.matched

theorem all_ok (is : List Item) (h : is.all Item.ok = true) : ∀ i ∈ is, i.wf = true ∧ i.matched = true := by
  intro i hi
  have := List.all_eq_true.mp h i hi
  simpa [Item.ok] using this

/-- 반례: 지방 값이 ok 가 아니면 국세 목록의 어느 값과도 같지 않고 그 10분의 1 도 아니다. -/
theorem local_unmatched (i : Item) (hw : i.wf = true) (hs : i.localSide = true) (h : i.ok = false) :
    ∀ x ∈ i.xs, i.vn * x.2 ≠ x.1 * i.vd ∧ 10 * i.vn * x.2 ≠ x.1 * i.vd := by
  intro x hx
  simp only [Item.ok, hw, Bool.true_and, Item.matched, hs, ite_true, List.any_eq_false] at h
  have := h x hx
  simp [corr] at this
  exact this

/-- 반례: 국세 값이 ok 가 아니면 지방 목록의 어느 값도 그 값과 같거나 그 10분의 1 이 아니다. -/
theorem national_unmatched (i : Item) (hw : i.wf = true) (hs : i.localSide = false) (h : i.ok = false) :
    ∀ x ∈ i.xs, x.1 * i.vd ≠ i.vn * x.2 ∧ 10 * x.1 * i.vd ≠ i.vn * x.2 := by
  intro x hx
  simp only [Item.ok, hw, Bool.true_and, Item.matched, hs, Bool.false_eq_true, ite_false, List.any_eq_false] at h
  have := h x hx
  simp [corr] at this
  exact this

end KLawC.Mirror
