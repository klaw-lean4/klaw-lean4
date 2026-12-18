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

/-! ## 근거 상한이 여럿인 금액

조례 과태료는 지방자치법 제34조제1항(조례 위반 1천만원), 같은 법 제156조제2항(공공시설 부정사용 50만원,
징수를 면한 금액의 5배), 조례가 근거로 든 법률의 과태료 조처럼 근거가 여럿일 수 있다. 근거는 해석이 갈린
읽기가 아니라 각각 따로 주어진 권한이므로, 금액이 어느 한 근거 상한 이하이면 이내이고 모든 근거 상한보다
커야 초과다. 생성기는 근거 상한 목록만 적고 판정은 아래 정리가 한다. 파이썬이 쓰던 최댓값 비교는
`FineA.ok_iff_max` 로 이 정의와 같다. -/

-- 지방자치법이 조례에 준 과태료 상한. 생성 코드는 숫자 대신 이 상수를 적는다.
namespace Local
/-- 지방자치법 제34조제1항: 조례 위반 과태료 1천만원 이하 -/
def ordinanceCap : Nat := 10000000
/-- 지방자치법 제156조제2항: 공공시설 부정사용 과태료 50만원 이하 -/
def facilityCap : Nat := 500000
/-- 지방자치법 제156조제2항: 징수를 면한 금액의 5배 이내 (배수) -/
def evasionTimes : Nat := 5
end Local

structure FineA where
  /-- 하위 규범의 금액 (원, 배수 대조면 배) -/
  amount : Nat
  /-- 근거 상한들 -/
  auths : List Nat
  /-- 출처 표의 행 번호 (생성기가 매김) -/
  id : Nat
  deriving DecidableEq, Repr

/-- 금액이 0이거나 어떤 근거 상한 이하다. 근거가 없어도 금액 0은 초과가 아니다 (#771). -/
def FineA.ok (f : FineA) : Bool :=
  decide (f.amount == 0) || f.auths.any (fun c => decide (f.amount ≤ c))

/-- 목록의 최댓값 (빈 목록은 0). 구조적 재귀. -/
def maxCap : List Nat → Nat
  | [] => 0
  | c :: cs => max c (maxCap cs)

theorem FineA.ok_iff (f : FineA) :
    f.ok = true ↔ f.amount = 0 ∨ ∃ c ∈ f.auths, f.amount ≤ c := by
  simp [FineA.ok]

theorem le_maxCap_iff (a : Nat) : ∀ (l : List Nat), l ≠ [] → ((∃ c ∈ l, a ≤ c) ↔ a ≤ maxCap l)
  | [], h => absurd rfl h
  | [c], _ => by simp [maxCap]
  | c :: d :: cs, _ => by
    have ih := le_maxCap_iff a (d :: cs) (by simp)
    simp only [List.mem_cons, exists_eq_or_imp] at ih ⊢
    simp only [maxCap] at ih ⊢
    rw [ih]; omega

/-- 근거가 하나라도 있으면, 이내 판정은 최댓값 비교와 같다. -/
theorem FineA.ok_iff_max (f : FineA) (h : f.auths ≠ []) : f.ok = true ↔ f.amount ≤ maxCap f.auths := by
  rw [FineA.ok_iff]
  constructor
  · rintro (h0 | hx)
    · rw [h0]; exact Nat.zero_le _
    · exact (le_maxCap_iff _ _ h).mp hx
  · intro hx
    exact Or.inr ((le_maxCap_iff _ _ h).mpr hx)

/-- 반례 건전성: 이내가 아니면 금액은 모든 근거 상한 각각보다 크다. -/
theorem FineA.over (f : FineA) (h : f.ok = false) : ∀ c ∈ f.auths, c < f.amount := by
  intro c hc
  have : ¬ ∃ c ∈ f.auths, f.amount ≤ c := by
    intro hx
    have : f.ok = true := (FineA.ok_iff f).mpr (Or.inr hx)
    simp [this] at h
  exact Nat.lt_of_not_le (fun hle => this ⟨c, hc, hle⟩)

/-- 목록 전체가 이내라는 Bool 판정에서, 각 금액마다 0이거나 그것을 덮는 근거 상한이 있다는 명제를 얻는다. -/
theorem FineA.all_within (fs : List FineA) (h : fs.all FineA.ok = true) :
    ∀ f ∈ fs, f.amount = 0 ∨ ∃ c ∈ f.auths, f.amount ≤ c := by
  intro f hf
  exact (FineA.ok_iff f).mp (List.all_eq_true.mp h f hf)

-- 근거 상한이 없어도 금액 0은 이내이고, 양의 금액은 초과다 (#771).
example : FineA.ok ⟨0, [], 0⟩ = true ∧ FineA.ok ⟨1, [], 0⟩ = false := by decide

end KLawC
