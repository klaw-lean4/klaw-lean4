import KLawC.Core.Fine
/-!
# 합성 예: 조례 과태료의 근거 상한 (#170)

손으로 쓴 가짜 조례 셋(`tests/test_regressions.py` 의 견본과 같은 값). 생성기(`ksemcheck.emit_checks`)가
내는 꼴 그대로 적는다: 금액 한 건에 근거 상한 목록을 붙이고, 판정은 `FineA` 일반 정리가 한다.

- 정상: 「갑법」을 근거로 든 조례의 2천만원(근거: 지방자치법 제34조제1항 1천만원, 갑법 제9조 2천만원·500만원),
  공공시설 부정사용 50만원(제156조제2항), 면탈 구절의 5배(제156조제2항, 배수).
- 결함: 근거 법률 없이 1천5백만원. 제34조제1항의 1천만원을 넘는다.
-/
namespace KLawC.Examples.LocalFine

def good : List FineA :=
  [⟨20000000, [5000000, Local.ordinanceCap, 20000000], 0⟩,
   ⟨500000, [Local.facilityCap], 1⟩,
   ⟨5, [Local.evasionTimes], 2⟩]

theorem good_ok : good.all FineA.ok = true := by decide +kernel

/-- 정상 견본의 모든 금액마다 그 금액을 덮는 근거 상한이 있다. -/
theorem good_within : ∀ f ∈ good, ∃ c ∈ f.auths, f.amount ≤ c := by
  intro f hf
  rcases FineA.all_within good good_ok f hf with h0 | hx
  · simp [good] at hf
    rcases hf with rfl | rfl | rfl <;> simp at h0
  · exact hx

def bad : FineA := ⟨15000000, [Local.ordinanceCap], 3⟩

/-- 결함 견본: 근거가 있고, 금액이 모든 근거 상한보다 크다. -/
theorem bad_over : bad.auths ≠ [] ∧ ∀ c ∈ bad.auths, c < bad.amount :=
  ⟨by decide +kernel, FineA.over _ (by decide +kernel)⟩

/-- 최댓값 비교와 같다: 근거 상한 가운데 가장 큰 것(1천만원)보다 크다. -/
theorem bad_over_max : maxCap bad.auths < bad.amount := by decide +kernel

end KLawC.Examples.LocalFine
