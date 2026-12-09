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
  /-- true: 한도 이하 (범위에서·이내에서), false: 한도 이상 (이상의 범위에서) -/
  upper : Bool
  deriving DecidableEq, Repr, Inhabited

def Item.ok (i : Item) : Bool :=
  if i.upper then decide (i.vn * i.cd ≤ i.cn * i.vd) else decide (i.cn * i.vd ≤ i.vn * i.cd)

/-- 목록이 모두 ok 이면 각 항목이 한도 쪽에 있다. -/
theorem all_ok (is : List Item) (h : is.all Item.ok = true) :
    ∀ i ∈ is, (i.upper = true → i.vn * i.cd ≤ i.cn * i.vd) ∧ (i.upper = false → i.cn * i.vd ≤ i.vn * i.cd) := by
  intro i hi
  have := List.all_eq_true.mp h i hi
  cases hu : i.upper <;> simp_all [Item.ok]

/-- 반례: 상한 위임인데 시행령 값이 한도를 넘는다. -/
theorem over_upper (i : Item) (hu : i.upper = true) (h : i.ok = false) : i.cn * i.vd < i.vn * i.cd := by
  simp [Item.ok, hu] at h; omega

end KLawC.Cap
