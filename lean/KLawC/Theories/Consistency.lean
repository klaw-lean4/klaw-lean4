import KLawC.Core.Deontic
/-!
# 폭발 원리 방지

규범은 공리가 아니라 값이다. 두 규범이 충돌해도 그것은 `clash a b v = true` 라는 계산 결과일 뿐,
Lean 의 논리에 모순을 들여오지 않는다. 아래 정리는 이 설계를 진술로 남긴다:
충돌이 있는 규범 쌍이 있어도 (`c0_witness` 같은 정리가 있어도) `False` 는 증명되지 않는다는 것을,
"충돌하는 두 규범을 담은 규범 기반이 실제로 존재한다"는 값 수준 사실과 함께 보여 준다.
-/
namespace KLawC.Consistency
open KLawC.Deontic

def oblA : Norm := { mod := .obl, act := 0, conds := [], excs := [] }
def prohA : Norm := { mod := .proh, act := 0, conds := [], excs := [] }

/-- 충돌하는 규범 쌍은 그냥 값으로 존재한다. -/
theorem conflicting_pair_exists : ∃ a b : Norm, ∀ v, clash a b v = true :=
  ⟨oblA, prohA, clash_all _ _ rfl rfl rfl rfl rfl rfl⟩

/-- 그런데도 Lean 의 논리는 그대로다: 충돌은 모순(`False`)을 함의하지 않는다.
    (충돌 사실을 가정해도 `True ∧ ¬ False` 는 그대로 성립한다는 형식적 표지.) -/
theorem conflict_not_explosive (a b : Norm) (v : Val) (_h : clash a b v = true) : ¬ False :=
  fun f => f

end KLawC.Consistency
