/-!
# Farkas 인증서 (선형 제약의 공집합)

정수 변수에 대한 선형 부등식 `a·x ≤ b` 여러 개가 함께 만족될 수 없다는 것을
음이 아닌 승수 `λ` 로 보인다: `Σ λᵢ aᵢ = 0` 이고 `Σ λᵢ bᵢ < 0` 이면 해가 없다.
인증서는 파이썬 Fourier–Motzkin 소거나 Bellman–Ford 음의 순환 탐지(`ksem/analysis.py`)가 만들고,
여기서는 커널이 `decide` 로 승수 계산만 다시 확인한다. 건전성 정리는 한 번만 증명한다.
기한·시행일(차이 제약)과 금액 범위가 이 꼴로 들어온다.
-/
namespace KLawC.Farkas

/-- `a·x ≤ b`. `a` 의 `i` 번째 계수는 변수 `x i` 에 곱한다. -/
structure Lin where
  a : List Int
  b : Int
  deriving DecidableEq, Repr

def dot : List Int → (Nat → Int) → Int
  | [], _ => 0
  | c :: cs, x => c * x 0 + dot cs (fun i => x (i + 1))

def addv : List Int → List Int → List Int
  | [], ys => ys
  | xs, [] => xs
  | x :: xs, y :: ys => (x + y) :: addv xs ys

def smul (k : Int) : List Int → List Int
  | [] => []
  | c :: cs => (k * c) :: smul k cs

def sat (x : Nat → Int) (c : Lin) : Prop := dot c.a x ≤ c.b

/-- 승수로 묶은 결합 제약. 승수가 모자라거나 남으면 나머지는 버린다(승수 0 과 같다). -/
def comb : List Nat → List Lin → List Int × Int
  | k :: ks, c :: cs =>
    let r := comb ks cs
    (addv (smul k c.a) r.1, k * c.b + r.2)
  | _, _ => ([], 0)

/-- 승수 길이가 제약 수와 같고, 결합 제약의 모든 변수 계수가 0이며 상수항이 음수인가 (#771). -/
def check (ks : List Nat) (cs : List Lin) : Bool :=
  decide (ks.length == cs.length) &&
    let r := comb ks cs
    r.1.all (· == 0) && decide (r.2 < 0)

theorem dot_addv : ∀ (u v : List Int) (x : Nat → Int), dot (addv u v) x = dot u x + dot v x
  | [], v, x => by simp [addv, dot]
  | _ :: _, [], x => by simp [addv, dot]
  | a :: u, b :: v, x => by
    simp only [addv, dot, dot_addv u v]
    rw [Int.add_mul]; omega

theorem dot_smul (k : Int) : ∀ (u : List Int) (x : Nat → Int), dot (smul k u) x = k * dot u x
  | [], x => by simp [smul, dot]
  | a :: u, x => by
    simp only [smul, dot, dot_smul k u, Int.mul_add, Int.mul_assoc]

theorem dot_zero : ∀ (u : List Int) (x : Nat → Int), u.all (· == 0) = true → dot u x = 0
  | [], _, _ => rfl
  | a :: u, x, h => by
    simp only [List.all_cons, Bool.and_eq_true, beq_iff_eq] at h
    simp [dot, h.1, dot_zero u _ h.2]

theorem comb_le (x : Nat → Int) : ∀ (ks : List Nat) (cs : List Lin),
    (∀ c ∈ cs, sat x c) → dot (comb ks cs).1 x ≤ (comb ks cs).2
  | k :: ks, c :: cs, h => by
    have h1 : dot c.a x ≤ c.b := h c (List.mem_cons_self ..)
    have h2 := comb_le x ks cs (fun d hd => h d (List.mem_cons_of_mem _ hd))
    have h3 : (k : Int) * dot c.a x ≤ k * c.b := Int.mul_le_mul_of_nonneg_left h1 (Int.natCast_nonneg k)
    simp only [comb, dot_addv, dot_smul]
    omega
  | [], _, _ => by simp [comb, dot]
  | _ :: _, [], _ => by simp [comb, dot]

/-- 건전성: 인증서가 통과하면 모든 제약을 함께 만족하는 정수 배정은 없다. -/
theorem check_sound (ks : List Nat) (cs : List Lin) (x : Nat → Int) (h : check ks cs = true) :
    ¬ ∀ c ∈ cs, sat x c := by
  intro hall
  simp only [check, Bool.and_eq_true, decide_eq_true_eq] at h
  have := comb_le x ks cs hall
  rw [dot_zero _ x h.2.1] at this
  omega

-- 승수 길이가 제약 수와 어긋나면 인증서는 통과하지 못한다 (#771).
example : check [1] [⟨[-1, 1], -10⟩, ⟨[1, -1], 5⟩] = false ∧
    check [1, 1, 1] [⟨[-1, 1], -10⟩, ⟨[1, -1], 5⟩] = false := by decide

/-- 합성 예시 (실제 조문 아님): 통지일 t₁ 은 시행일 t₀ 보다 10일 이상 앞서야 하고(t₁ - t₀ ≤ -10),
시행일은 통지 뒤 5일 이내여야 한다(t₀ - t₁ ≤ 5). 음의 순환 = 승수 [1, 1]. -/
theorem example_deadline_clash :
    ∀ x : Nat → Int, ¬ ∀ c ∈ ([⟨[-1, 1], -10⟩, ⟨[1, -1], 5⟩] : List Lin), sat x c :=
  fun x => check_sound [1, 1] _ x (by decide)

end KLawC.Farkas
