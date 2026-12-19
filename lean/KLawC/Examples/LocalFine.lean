import KLawC.Core.Fine
/-!
# 합성 예: 조례 과태료의 근거 상한 (#170, #889)

손으로 쓴 조례 과태료 합성 견본. 현행 Rust 파이프라인(`klaw-num` 추출 → `crates/klaw-emit` 생성기)이
내는 꼴에 맞추되, 원(KRW) 단위 상한(`goodWon`)과 면탈 배수 상한(`goodTimes`)을 별도 목록으로 분리하여
서로 다른 단위가 단일 `List FineA` 안에서 혼합 비교되지 않도록 한다 (#889).

- 정상(원 단위): 「갑법」을 근거로 든 조례의 2천만원(근거: 지방자치법 제34조제1항 1천만원, 갑법 제9조 2천만원·500만원),
  공공시설 부정사용 50만원(제156조제2항).
- 정상(배수 단위): 면탈 구절의 5배(제156조제2항, `Local.evasionTimes`).
- 결함(원 단위): 근거 법률 없이 1천5백만원. 제34조제1항의 1천만원을 넘는다.
-/
namespace KLawC.Examples.LocalFine

def goodWon : List FineA :=
  [⟨20000000, [5000000, Local.ordinanceCap, 20000000], 0⟩,
   ⟨500000, [Local.facilityCap], 1⟩]

def goodTimes : List FineA :=
  [⟨5, [Local.evasionTimes], 2⟩]

theorem goodWon_ok : goodWon.all FineA.ok = true := by decide +kernel
theorem goodTimes_ok : goodTimes.all FineA.ok = true := by decide +kernel

/-- 정상 견본(원 단위)의 모든 금액마다 그 금액을 덮는 원 단위 근거 상한이 있다. -/
theorem goodWon_within : ∀ f ∈ goodWon, ∃ c ∈ f.auths, f.amount ≤ c := by
  intro f hf
  rcases FineA.all_within goodWon goodWon_ok f hf with h0 | hx
  · simp [goodWon] at hf
    rcases hf with rfl | rfl <;> simp at h0
  · exact hx

/-- 정상 견본(배수 단위)의 모든 배수마다 그 배수를 덮는 배수 근거 상한이 있다. -/
theorem goodTimes_within : ∀ f ∈ goodTimes, ∃ c ∈ f.auths, f.amount ≤ c := by
  intro f hf
  rcases FineA.all_within goodTimes goodTimes_ok f hf with h0 | hx
  · simp [goodTimes] at hf
    subst hf; simp at h0
  · exact hx

def bad : FineA := ⟨15000000, [Local.ordinanceCap], 3⟩

/-- 결함 견본: 근거가 있고, 금액이 모든 근거 상한보다 크다. -/
theorem bad_over : bad.auths ≠ [] ∧ ∀ c ∈ bad.auths, c < bad.amount :=
  ⟨by decide +kernel, FineA.over _ (by decide +kernel)⟩

/-- 최댓값 비교와 같다: 근거 상한 가운데 가장 큰 것(1천만원)보다 크다. -/
theorem bad_over_max : maxCap bad.auths < bad.amount := by decide +kernel

end KLawC.Examples.LocalFine
