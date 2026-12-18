/-!
# 과징금 산정 단계의 합성

법률이 과징금 상한을 "기준액에 100분의 r을 곱한 금액을 초과하지 아니하는 범위"나 "N원을 초과하지 아니하는
범위"로 두고, 시행령 별표가 산정을 여러 단계로 나누는 경우를 다룬다(#224).

- 기본 단계: 기준액에 비율 ρ 를 곱한 금액의 범위(또는 금액 A 의 범위)에서 정한다.
- 조정 단계 i: 앞 단계 금액의 100분의 uᵢ 범위에서 가중한다. 한 걸음은 `v' ≤ v × (1 + uᵢ)` 이다.
- 자르는 문장: "과징금의 총액은 …를 초과할 수 없다", "법정 한도액을 넘으면 법정 한도액으로 한다".

단계 수는 법령마다 다르므로 단계 목록에 대한 귀납으로 한 번만 증명한다(`path_bound`). 법령마다는
생성기가 낸 숫자(인증서)만 커널이 확인한다. 모든 값은 자연수이고 분수는 (분자, 분모)로 두어 나눗셈 없이
엇갈려 곱해 비교한다. 감경 단계는 금액을 늘리지 않으므로 목록에 넣지 않는다(가중 상한 0 과 같다).
-/
namespace KLawC.Surcharge

/-- 분수 n/d. -/
structure Frac where
  n : Nat
  d : Nat
  deriving DecidableEq, Repr, Inhabited

/-- 가중 상한 u 를 지키는 한 걸음: v' ≤ v × (1 + u/d), 곧 v' × d ≤ v × (d + n).
분모가 0인 단계는 무제한 걸음이 아니라 무효로 거부한다 (#771). -/
def step (u : Frac) (v v' : Nat) : Bool :=
  decide (0 < u.d) && decide (v' * u.d ≤ v * (u.d + u.n))

/-- 단계 목록의 곱 Π(1 + uᵢ) 를 (분자, 분모)로. 구조적 재귀. -/
def grow : List Frac → Nat × Nat
  | [] => (1, 1)
  | u :: us => ((u.d + u.n) * (grow us).1, u.d * (grow us).2)

/-- 궤적: v₀ 에서 시작해 단계마다 한 걸음씩, 걸음 뒤 금액 목록 vs. 길이가 단계 수와 같아야 한다. -/
def path : List Frac → Nat → List Nat → Bool
  | [], _, [] => true
  | u :: us, v, v' :: vs => step u v v' && path us v' vs
  | _, _, _ => false

/-- 궤적의 마지막 금액. -/
def last : Nat → List Nat → Nat
  | v, [] => v
  | _, v :: vs => last v vs

/-- 핵심 정리(재귀는 정리로): 모든 단계를 지킨 궤적의 마지막 금액은 v₀ × Π(1 + uᵢ) 이하다. -/
theorem path_bound : ∀ (us : List Frac) (v : Nat) (vs : List Nat),
    path us v vs = true → last v vs * (grow us).2 ≤ v * (grow us).1
  | [], v, [], _ => by simp [last, grow]
  | [], _, _ :: _, h => by simp [path] at h
  | _ :: _, _, [], h => by simp [path] at h
  | u :: us, v, v' :: vs, h => by
    simp only [path, Bool.and_eq_true, step, decide_eq_true_eq] at h
    have ih := path_bound us v' vs h.2
    simp only [last, grow]
    -- last × (d × B) = d × (last × B) ≤ d × (v' × A) = (v' × d) × A ≤ v × (d + n) × A
    have h1 : last v' vs * (u.d * (grow us).2) = u.d * (last v' vs * (grow us).2) := by
      rw [Nat.mul_left_comm]
    have h2 : u.d * (v' * (grow us).1) = (v' * u.d) * (grow us).1 := by
      rw [← Nat.mul_assoc, Nat.mul_comm u.d v']
    have h3 : v * (u.d + u.n) * (grow us).1 = v * ((u.d + u.n) * (grow us).1) := by
      rw [Nat.mul_assoc]
    rw [h1, ← h3]
    calc u.d * (last v' vs * (grow us).2) ≤ u.d * (v' * (grow us).1) := Nat.mul_le_mul_left _ ih
      _ = (v' * u.d) * (grow us).1 := h2
      _ ≤ v * (u.d + u.n) * (grow us).1 := Nat.mul_le_mul_right _ h.1.2

/-- 모든 단계 분모가 양수면 곱의 분모도 양수다. -/
theorem grow_pos : ∀ (us : List Frac), us.all (fun u => decide (0 < u.d)) = true → 0 < (grow us).2
  | [], _ => by simp [grow]
  | u :: us, h => by
    simp only [List.all_cons, Bool.and_eq_true, decide_eq_true_eq] at h
    simp only [grow]
    exact Nat.mul_pos h.1 (grow_pos us h.2)

/-- 사슬 하나(인증서). 금액은 원, 비율은 기준액에 대한 분수. -/
structure Item where
  /-- 기본 단계 상한. none: 시행령이 기본 단계에 상한을 두지 않음(부과기준율을 고시에 맡김 등). -/
  basic : Option Frac
  /-- true: 기본 단계 상한이 기준액에 곱하는 비율, false: 금액(원) -/
  basicRel : Bool
  /-- 법률 상한 -/
  cap : Frac
  /-- true: 법률 상한이 기준액에 곱하는 비율·배수, false: 금액(원) -/
  capRel : Bool
  /-- 가중 단계 상한 목록 -/
  ups : List Frac
  /-- 법률 상한으로 자르는 문장이 (이 읽기에서) 사슬 안에 있다 -/
  clamp : Bool
  deriving DecidableEq, Repr

/-- 기준액 b 에서 비율이면 b, 금액이면 1 을 곱한다. -/
def scale (rel : Bool) (b : Nat) : Nat := if rel then b else 1

/-- 기본 단계 조건: v₀ 이 기본 단계 상한 안에 있다. 상한이 없으면 조건도 없다. -/
def basicOk (i : Item) (b v₀ : Nat) : Bool :=
  match i.basic with
  | none => true
  | some ρ => decide (0 < ρ.d) && decide (v₀ * ρ.d ≤ scale i.basicRel b * ρ.n)

/-- 최종 금액 x 가 법률 상한 안이다. 법률 상한 분모가 0 이면 무효이므로 거짓 (#607). -/
def within (i : Item) (b x : Nat) : Bool :=
  decide (0 < i.cap.d) && decide (x * i.cap.d ≤ scale i.capRel b * i.cap.n)

/-- 단계 곱만으로 닫힌다: 기본 단계 상한이 있고, 분모가 모두 양수이며, 기본과 법률 상한의 기준이 같고, ρ × Π(1+u) ≤ 상한. -/
def closedByStages (i : Item) : Bool :=
  match i.basic with
  | none => false
  | some ρ =>
    decide (0 < i.cap.d) && (i.basicRel == i.capRel) && decide (0 < ρ.d) &&
      i.ups.all (fun u => decide (0 < u.d)) &&
      decide (ρ.n * (grow i.ups).1 * i.cap.d ≤ i.cap.n * (ρ.d * (grow i.ups).2))

/-- 사슬이 닫힌다: 분모가 모두 양수이고, 자르는 문장이 있거나 단계 곱만으로 닫힌다 (#607). -/
def Item.ok (i : Item) : Bool :=
  decide (0 < i.cap.d) &&
    (match i.basic with | none => true | some ρ => decide (0 < ρ.d)) &&
    i.ups.all (fun u => decide (0 < u.d)) &&
    (i.clamp || closedByStages i)

/-- 자르는 문장이 적용한 최종 금액: 상한 `scale × cap.n / cap.d` 로 자른다.
비율 상한(분모 ≠ 1)에서도 절단값이 상한을 넘지 않게 나눗셈까지 포함한다 (#771). -/
def clampAmount (i : Item) (b x : Nat) : Nat :=
  min x (scale i.capRel b * i.cap.n / i.cap.d)

/-- 자르는 문장이 있으면 절단한 최종 금액은 언제나 상한 안이다. -/
theorem clamp_within (i : Item) (b x : Nat) (hd : 0 < i.cap.d) :
    within i b (clampAmount i b x) = true := by
  simp only [within, clampAmount, Bool.and_eq_true, decide_eq_true_eq]
  refine ⟨hd, decide_eq_true_eq.mpr ?_⟩
  calc min x (scale i.capRel b * i.cap.n / i.cap.d) * i.cap.d
      ≤ (scale i.capRel b * i.cap.n / i.cap.d) * i.cap.d :=
        Nat.mul_le_mul_right _ (Nat.min_le_right _ _)
    _ ≤ scale i.capRel b * i.cap.n := Nat.div_mul_le_self _ _

/-- `Item.ok` 인 사슬에 자르는 문장이 있으면 절단값이 상한 안이다 (`ok` 가 분모 양수를 보장). -/
theorem Item.ok_clamp_within (i : Item) (h : i.ok = true) (_hc : i.clamp = true) (b x : Nat) :
    within i b (clampAmount i b x) = true := by
  simp only [Item.ok, Bool.and_eq_true, decide_eq_true_eq] at h
  exact clamp_within i b x h.1.1.1

/-- 단계 곱으로 닫히면, 모든 기준액 b 와 기본 단계·가중 단계를 지킨 모든 궤적에서 최종 금액이 법률 상한 안이다. -/
theorem stages_within (i : Item) (h : closedByStages i = true) (b v₀ : Nat) (vs : List Nat)
    (hb : basicOk i b v₀ = true) (hp : path i.ups v₀ vs = true) : within i b (last v₀ vs) = true := by
  cases hρ : i.basic with
  | none => simp [closedByStages, hρ] at h
  | some ρ =>
    simp only [closedByStages, hρ, Bool.and_eq_true, beq_iff_eq, decide_eq_true_eq] at h
    obtain ⟨⟨⟨⟨hcd, hrel⟩, hd⟩, hall⟩, hle⟩ := h
    simp only [basicOk, hρ, Bool.and_eq_true, decide_eq_true_eq] at hb
    simp only [within, Bool.and_eq_true, decide_eq_true_eq]
    refine ⟨hcd, ?_⟩
    have hb2 := hb.2
    have hB := grow_pos i.ups hall
    have hpb := path_bound i.ups v₀ vs hp
    rw [← hrel] at *
    -- s = scale 를 고정해 두고 엇갈려 곱한다.
    generalize scale i.basicRel b = s at *
    generalize (grow i.ups).1 = A at *
    generalize (grow i.ups).2 = B at *
    generalize last v₀ vs = x at *
    have hk : 0 < B * ρ.d := Nat.mul_pos hB hd
    apply Nat.le_of_mul_le_mul_right _ hk
    -- x × c.d × (B × ρ.d) = (x × B) × ρ.d × c.d ≤ (v₀ × A) × ρ.d × c.d = (v₀ × ρ.d) × (A × c.d)
    --   ≤ (s × ρ.n) × (A × c.d) = s × (ρ.n × A × c.d) ≤ s × (c.n × (ρ.d × B))
    calc x * i.cap.d * (B * ρ.d) = (x * B) * (ρ.d * i.cap.d) := by
          simp only [Nat.mul_left_comm, Nat.mul_comm]
      _ ≤ (v₀ * A) * (ρ.d * i.cap.d) := Nat.mul_le_mul_right _ hpb
      _ = (v₀ * ρ.d) * (A * i.cap.d) := by simp only [Nat.mul_left_comm, Nat.mul_comm]
      _ ≤ (s * ρ.n) * (A * i.cap.d) := Nat.mul_le_mul_right _ hb2
      _ = s * (ρ.n * A * i.cap.d) := by simp only [Nat.mul_left_comm, Nat.mul_comm]
      _ ≤ s * (i.cap.n * (ρ.d * B)) := Nat.mul_le_mul_left _ hle
      _ = s * i.cap.n * (B * ρ.d) := by simp only [Nat.mul_left_comm, Nat.mul_comm]

/-- 증인(인증서): 기준액, 기본 단계 금액, 단계별 금액. -/
structure Wit where
  b : Nat
  v₀ : Nat
  vs : List Nat
  deriving DecidableEq, Repr

/-- 증인이 기본 단계와 모든 가중 단계를 지키면서 법률 상한을 넘는다. 자르는 문장이 없는 읽기에서만 의미가 있다. -/
def Wit.breaks (i : Item) (w : Wit) : Bool :=
  !i.clamp && decide (0 < i.cap.d) && i.ups.all (fun u => decide (0 < u.d)) &&
    basicOk i w.b w.v₀ && path i.ups w.v₀ w.vs && !within i w.b (last w.v₀ w.vs)

/-- 반례: 증인이 확인되면 시행령(과 고시)의 단계만으로는 그 기준액에서 최종 금액이 법률 상한을 넘을 수 있다. -/
theorem Wit.exceeds (i : Item) (w : Wit) (h : w.breaks i = true) :
    i.clamp = false ∧ basicOk i w.b w.v₀ = true ∧ path i.ups w.v₀ w.vs = true ∧
      scale i.capRel w.b * i.cap.n < last w.v₀ w.vs * i.cap.d := by
  simp only [Wit.breaks, Bool.and_eq_true, Bool.not_eq_true', within, Bool.and_eq_false_imp,
    decide_eq_true_eq, decide_eq_false_iff_not, Nat.not_le] at h
  exact ⟨h.1.1.1.1.1, h.1.1.2, h.1.2, h.2 h.1.1.1.1.2⟩

/-- 증인이 있으면 단계 곱만으로는 닫히지 않는다(두 판정이 서로 어긋나지 않는다). -/
theorem Wit.not_closed (i : Item) (w : Wit) (h : w.breaks i = true) : closedByStages i = false := by
  obtain ⟨_, hb, hp, hx⟩ := Wit.exceeds i w h
  cases hc : closedByStages i with
  | false => rfl
  | true =>
    have := stages_within i hc w.b w.v₀ w.vs hb hp
    simp only [within, Bool.and_eq_true, decide_eq_true_eq] at this
    exact absurd this.2 (Nat.not_le.mpr hx)

-- 법률 상한 분모 0 은 닫힘·상한 내 판정을 통과하지 못한다 (#607).
example :
    let bad : Item := ⟨some ⟨1, 10⟩, true, ⟨1, 0⟩, true, [], false⟩
    closedByStages bad = false ∧ bad.ok = false ∧ within bad 100 10 = false := by decide
example :
    let badClamp : Item := ⟨none, true, ⟨1, 0⟩, true, [], true⟩
    badClamp.ok = false ∧ within badClamp 100 10 = false := by decide

-- 분모 0 가중 단계는 증인을 통과시키지 못하고, 비율 상한 절단값은 상한 안이다 (#771).
example : step ⟨1, 0⟩ 1 1000000000 = false := by decide
example :
    let i : Item := ⟨some ⟨1, 1⟩, false, ⟨1, 1⟩, false, [⟨1, 0⟩], false⟩
    Wit.breaks i ⟨0, 1, [1000000]⟩ = false := by decide
example :
    let i : Item := ⟨none, true, ⟨1, 2⟩, true, [], true⟩
    i.ok = true ∧ clampAmount i 100 80 = 50 ∧ within i 100 (clampAmount i 100 80) = true := by decide

end KLawC.Surcharge
