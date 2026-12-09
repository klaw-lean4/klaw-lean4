/-!
# 위임 한도

법률이 "100분의 30의 범위에서 대통령령으로 정하는 비율"처럼 한도를 두고 위임했을 때,
시행령이 채운 값이 그 한도 안에 있는지. 값과 한도는 분수 (분자, 분모) 로 두고
나눗셈 없이 곱해서 비교한다. 금액이면 분모가 1 이다.
-/
namespace KLawC.Cap

structure Item where
  /-- 시행령 값 -/
  vn : Nat
  vd : Nat
  /-- 법률 한도 -/
  cn : Nat
  cd : Nat
  /-- true: 상한 (범위에서·이내에서·이하·미만), false: 하한 (이상·초과) -/
  upper : Bool
  /-- true: 한도 값 자체는 안 됨 (미만·초과) -/
  strict : Bool
  deriving DecidableEq, Repr, Inhabited

/-- 분모가 0 이 아니다. -/
def Item.wf (i : Item) : Bool := decide (0 < i.vd) && decide (0 < i.cd)

/-- 한도 쪽에 있다. 비교는 v/vd 와 c/cd 를 엇갈려 곱한 것. -/
def Item.within (i : Item) : Bool :=
  match i.upper, i.strict with
  | true, false => decide (i.vn * i.cd ≤ i.cn * i.vd)
  | true, true => decide (i.vn * i.cd < i.cn * i.vd)
  | false, false => decide (i.cn * i.vd ≤ i.vn * i.cd)
  | false, true => decide (i.cn * i.vd < i.vn * i.cd)

def Item.ok (i : Item) : Bool := i.wf && i.within

/-- 목록이 모두 ok 이면 각 항목은 분모가 양수이고 한도 쪽에 있다. -/
theorem all_ok (is : List Item) (h : is.all Item.ok = true) : ∀ i ∈ is, i.wf = true ∧ i.within = true := by
  intro i hi
  have := List.all_eq_true.mp h i hi
  simpa [Item.ok] using this

/-- 반례: 분모가 양수인 상한 위임에서 ok 가 아니면 시행령 값이 한도를 넘는다 (상한이 엄격하면 한도와 같거나 넘는다). -/
theorem over_upper (i : Item) (hw : i.wf = true) (hu : i.upper = true) (h : i.ok = false) :
    (i.strict = false → i.cn * i.vd < i.vn * i.cd) ∧ (i.strict = true → i.cn * i.vd ≤ i.vn * i.cd) := by
  simp only [Item.ok, hw, Bool.true_and] at h
  constructor <;> intro hs <;> simp [Item.within, hu, hs] at h <;> omega

/-- 반례: 분모가 양수인 하한 위임에서 ok 가 아니면 시행령 값이 한도에 못 미친다. -/
theorem under_lower (i : Item) (hw : i.wf = true) (hu : i.upper = false) (h : i.ok = false) :
    (i.strict = false → i.vn * i.cd < i.cn * i.vd) ∧ (i.strict = true → i.vn * i.cd ≤ i.cn * i.vd) := by
  simp only [Item.ok, hw, Bool.true_and] at h
  constructor <;> intro hs <;> simp [Item.within, hu, hs] at h <;> omega

end KLawC.Cap
