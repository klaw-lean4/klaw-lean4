/-!
# 금액 상한 (과태료·벌칙)

하위 규범이 정한 금액이 위임한 상위 규범의 상한 이내인지.
`Fine` 한 건 = (금액, 상한, 출처 번호). 말뭉치 전체 목록에 대해
`∀ f ∈ fines, f.amount ≤ f.cap` 를 `decide` 로 닫고, 어긋난 건은 따로 반례 정리로 낸다.
금액 단위는 원.
-/
namespace KLawC

structure Fine where
  /-- 하위 규범의 금액 (원) -/
  amount : Nat
  /-- 상위 규범의 상한 (원) -/
  cap : Nat
  /-- 출처 표의 행 번호 (생성기가 매김) -/
  id : Nat
  deriving DecidableEq, Repr

def Fine.ok (f : Fine) : Bool := decide (f.amount ≤ f.cap)

/-- 목록 전체가 상한 이내라는 Bool 판정에서 명제를 얻는다. -/
theorem Fine.all_within (fs : List Fine) (h : fs.all Fine.ok = true) : ∀ f ∈ fs, f.amount ≤ f.cap := by
  intro f hf
  have := List.all_eq_true.mp h f hf
  simpa [Fine.ok] using this

/-- 반례 한 건: 금액이 상한을 넘는다. -/
theorem Fine.over (f : Fine) (h : f.ok = false) : f.cap < f.amount := by
  simp [Fine.ok] at h; omega

end KLawC
