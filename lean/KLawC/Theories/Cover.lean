import KLawC.Core.Deontic
/-!
# 덮개: 모든 조문 단위를 빠짐없이 판정한다

말뭉치의 단위는 문법이 읽은 규범(`parsed`)이거나 읽지 못한 문장(`opaque`)이다. 읽지 못한 문장은 버리지 않고
"아무 규범이나 될 수 있는 것(또는 규범이 아닌 것)"으로 둔다. 그 뜻은 해석 `I`가 정한다.

`classify`는 두 단위에 대해 늘 답을 내는 전체 함수이고, 답마다 건전성 정리가 있다(`classify_sound`).
양화는 모든 상황 `v`와, 읽지 못한 문장의 모든 해석 `I`에 대해 한다.

| 판정 | 뜻 |
|---|---|
| `clashAll` | 모든 해석, 모든 상황에서 충돌 |
| `clashSome` | 충돌하는 상황도 있고 충돌하지 않는 상황도 있다 (모든 해석에서) |
| `free` | 모든 해석, 모든 상황에서 충돌 없음 |
| `undetermined` | 읽지 못한 문장의 뜻에 달림: 충돌하게 하는 해석과 상황이 있고, 어떤 상황에서도 충돌하지 않게 하는 해석도 있다 |

규범 쌍의 판정은 원자 수와 무관한 선형 검사다. 두 규범이 함께 적용될 수 있는지는 "요구 리터럴 목록에
같은 원자가 참과 거짓으로 함께 나오지 않는가"와 같다(`sat_iff_consistent`, 양방향).
-/
namespace KLawC.Cover
open KLawC.Deontic

/-- 규범이 적용되려면 성립해야 하는 리터럴 (원자, 요구 진리값). 조건은 그대로, 예외는 거짓이어야 한다. -/
def lits (n : Norm) : List (Nat × Bool) := n.conds.map (fun c => (c.1, !c.2)) ++ n.excs.map (fun x => (x, false))

def holds (v : Val) (L : List (Nat × Bool)) : Bool := L.all (fun p => v p.1 == p.2)

theorem lit_eq (v : Val) (c : Nat × Bool) : lit v c = (v c.1 == !c.2) := by
  obtain ⟨x, b⟩ := c
  cases b <;> cases h : v x <;> simp [lit, h]

theorem applies_eq (n : Norm) (v : Val) : n.applies v = holds v (lits n) := by
  simp only [Norm.applies, holds, lits, List.all_append, List.all_map]
  congr 1
  · exact all_congr_mem _ _ _ (fun c _ => by simp [Function.comp, lit_eq])
  · induction n.excs with
    | nil => rfl
    | cons y ys ih => cases h : v y <;> simp_all [Function.comp]

/-- 같은 원자를 참과 거짓으로 함께 요구하지 않는다. -/
def consistent (L : List (Nat × Bool)) : Bool := L.all (fun p => !(L.contains (p.1, !p.2)))

/-- 참을 요구받은 원자만 참인 상황. -/
def witness (L : List (Nat × Bool)) : Val := fun x => L.contains (x, true)

theorem holds_witness (L : List (Nat × Bool)) (h : consistent L = true) : holds (witness L) L = true := by
  simp only [consistent, holds, List.all_eq_true] at h ⊢
  intro p hp
  obtain ⟨x, b⟩ := p
  have hc := h (x, b) hp
  cases b
  · simp only [Bool.not_false, Bool.not_eq_true'] at hc
    have : ¬ (x, true) ∈ L := by
      intro hm
      have := List.contains_iff_mem.mpr hm
      rw [hc] at this; exact absurd this (by decide)
    simp [witness, this]
  · simp [witness, hp]

theorem consistent_of_holds (L : List (Nat × Bool)) (v : Val) (h : holds v L = true) : consistent L = true := by
  simp only [holds, consistent, List.all_eq_true, beq_iff_eq] at h ⊢
  intro p hp
  simp only [Bool.not_eq_true']
  cases hm : decide ((p.1, !p.2) ∈ L)
  · simpa using hm
  · have h1 := h p hp
    have h2 := h (p.1, !p.2) (by simpa using hm)
    simp only at h2
    rw [h1] at h2
    cases hb : p.2 <;> simp [hb] at h2

theorem sat_iff_consistent (L : List (Nat × Bool)) : (∃ v, holds v L = true) ↔ consistent L = true :=
  ⟨fun ⟨v, h⟩ => consistent_of_holds L v h, fun h => ⟨witness L, holds_witness L h⟩⟩

/-- 첫 리터럴을 어기는 상황. -/
theorem not_holds_of_cons (p : Nat × Bool) (L : List (Nat × Bool)) :
    holds (fun _ => !p.2) (p :: L) = false := by
  cases hb : p.2 <;> simp [holds, hb]

theorem clash_eq (a b : Norm) (v : Val) :
    clash a b v = (a.act == b.act && opposed a.mod b.mod && holds v (lits a ++ lits b)) := by
  simp only [clash, applies_eq, holds, List.all_append, Bool.and_assoc]

/-! ## 말뭉치 단위와 해석 -/

inductive Unit | parsed (n : Norm) | opaque (id : Nat)

/-- 읽지 못한 문장의 해석: 규범이거나, 규범이 아니다(`none`). -/
abbrev Interp := Nat → Option Norm

def Unit.meaning (I : Interp) : Unit → Option Norm
  | .parsed n => some n
  | .opaque k => I k

def clashU (I : Interp) (u w : Unit) (v : Val) : Bool :=
  match u.meaning I, w.meaning I with
  | some a, some b => clash a b v
  | _, _ => false

inductive Verdict | clashAll | clashSome | free | undetermined
  deriving DecidableEq, Repr

/-- 반대 양상 하나. -/
def opp : Mod → Mod
  | .obl => .proh | .perm => .proh | .proh => .obl | .nopower => .obl

theorem opposed_opp (m : Mod) : opposed (opp m) m = true := by cases m <;> rfl
theorem opposed_opp' (m : Mod) : opposed m (opp m) = true := by cases m <;> rfl

/-- 그 규범과 무조건 충돌하는 규범. -/
def foil (n : Norm) : Norm := { mod := opp n.mod, act := n.act, conds := [], excs := [] }

@[simp] theorem foil_act (n : Norm) : (foil n).act = n.act := rfl
@[simp] theorem foil_mod (n : Norm) : (foil n).mod = opp n.mod := rfl
@[simp] theorem foil_lits (n : Norm) : lits (foil n) = [] := rfl

def classifyNorms (a b : Norm) : Verdict :=
  if a.act == b.act && opposed a.mod b.mod && consistent (lits a ++ lits b) then
    (if (lits a ++ lits b).isEmpty then .clashAll else .clashSome)
  else .free

/-- 전체 함수: 어떤 두 단위에도 답한다. -/
def classify : Unit → Unit → Verdict
  | .parsed a, .parsed b => classifyNorms a b
  | .opaque _, .parsed b => if consistent (lits b) then .undetermined else .free
  | .parsed a, .opaque _ => if consistent (lits a) then .undetermined else .free
  | .opaque i, .opaque j => if i == j then .free else .undetermined

/-- 판정의 뜻. -/
def Means (u w : Unit) : Verdict → Prop
  | .clashAll => ∀ I v, clashU I u w v = true
  | .clashSome => ∀ I, (∃ v, clashU I u w v = true) ∧ (∃ v, clashU I u w v = false)
  | .free => ∀ I v, clashU I u w v = false
  | .undetermined => (∃ I v, clashU I u w v = true) ∧ (∃ I, ∀ v, clashU I u w v = false)

theorem holds_append (v : Val) (L M : List (Nat × Bool)) : holds v (L ++ M) = (holds v L && holds v M) := by
  simp [holds, List.all_append]

theorem not_holds_of_inconsistent (L : List (Nat × Bool)) (h : consistent L = false) (v : Val) : holds v L = false := by
  cases hv : holds v L
  · rfl
  · have := consistent_of_holds L v hv
    rw [h] at this; exact absurd this (by decide)

theorem opposed_irrefl (m : Mod) : opposed m m = false := by cases m <;> rfl

theorem sound_norms (a b : Norm) : Means (.parsed a) (.parsed b) (classifyNorms a b) := by
  unfold classifyNorms
  by_cases hc : (a.act == b.act && opposed a.mod b.mod && consistent (lits a ++ lits b)) = true
  · rw [ite_cond_eq_true _ _ (eq_true hc)]
    simp only [Bool.and_eq_true] at hc
    obtain ⟨⟨h1, h2⟩, h3⟩ := hc
    cases hL : lits a ++ lits b with
    | nil =>
      simp only [List.isEmpty_nil, ite_true, Means]
      intro I v
      simp [clashU, Unit.meaning, clash_eq, h1, h2, hL, holds]
    | cons p rest =>
      simp only [List.isEmpty_cons, Bool.false_eq_true, ite_false, Means]
      intro I
      refine ⟨⟨witness (lits a ++ lits b), ?_⟩, ⟨fun _ => !p.2, ?_⟩⟩
      · simp [clashU, Unit.meaning, clash_eq, h1, h2, holds_witness _ h3]
      · simp only [clashU, Unit.meaning, clash_eq, hL, not_holds_of_cons, Bool.and_false]
  · rw [ite_cond_eq_false _ _ (eq_false hc)]
    simp only [Means]
    intro I v
    simp only [clashU, Unit.meaning, clash_eq]
    simp only [Bool.not_eq_true] at hc
    cases h12 : (a.act == b.act && opposed a.mod b.mod)
    · simp
    · rw [h12, Bool.true_and] at hc
      simp [not_holds_of_inconsistent _ hc v]

theorem sound_opaque_left (i : Nat) (b : Norm) :
    Means (.opaque i) (.parsed b) (if consistent (lits b) then .undetermined else .free) := by
  by_cases hc : consistent (lits b) = true
  · rw [ite_cond_eq_true _ _ (eq_true hc)]
    refine ⟨⟨fun _ => some (foil b), witness (lits b), ?_⟩, ⟨fun _ => none, fun v => rfl⟩⟩
    simp [clashU, Unit.meaning, clash_eq, opposed_opp, holds_witness _ hc]
  · rw [ite_cond_eq_false _ _ (eq_false hc)]
    intro I v
    simp only [clashU, Unit.meaning]
    cases I i with
    | none => rfl
    | some a =>
      simp only [Bool.not_eq_true] at hc
      simp [clash_eq, holds_append, not_holds_of_inconsistent _ hc v]

theorem sound_opaque_right (a : Norm) (j : Nat) :
    Means (.parsed a) (.opaque j) (if consistent (lits a) then .undetermined else .free) := by
  by_cases hc : consistent (lits a) = true
  · rw [ite_cond_eq_true _ _ (eq_true hc)]
    refine ⟨⟨fun _ => some (foil a), witness (lits a), ?_⟩, ⟨fun _ => none, fun v => ?_⟩⟩
    · simp [clashU, Unit.meaning, clash_eq, opposed_opp', holds_witness _ hc]
    · simp [clashU, Unit.meaning]
  · rw [ite_cond_eq_false _ _ (eq_false hc)]
    intro I v
    simp only [clashU, Unit.meaning]
    cases I j with
    | none => rfl
    | some b =>
      simp only [Bool.not_eq_true] at hc
      simp [clash_eq, holds_append, not_holds_of_inconsistent _ hc v]

theorem sound_opaque_both (i j : Nat) :
    Means (.opaque i) (.opaque j) (if i == j then .free else .undetermined) := by
  by_cases h : i = j
  · subst h
    simp only [beq_self_eq_true, ite_true, Means]
    intro I v
    simp only [clashU, Unit.meaning]
    cases I i with
    | none => rfl
    | some n => simp [clash, opposed_irrefl]
  · have hb : (i == j) = false := by simpa using h
    rw [hb]
    simp only [Bool.false_eq_true, ite_false, Means]
    let n : Norm := { mod := .obl, act := 0, conds := [], excs := [] }
    refine ⟨⟨fun k => if k = i then some n else some (foil n), fun _ => true, ?_⟩, ⟨fun _ => none, fun v => rfl⟩⟩
    simp [clashU, Unit.meaning, h, Ne.symm h, n, foil, opp, clash, opposed, Norm.applies]

/-- 덮개 정리: `classify`가 내는 모든 판정은 그 뜻대로 성립한다. 모든 단위 쌍, 모든 해석, 모든 상황에 대해. -/
theorem classify_sound (u w : Unit) : Means u w (classify u w) := by
  cases u <;> cases w
  · exact sound_norms _ _
  · exact sound_opaque_right _ _
  · exact sound_opaque_left _ _
  · exact sound_opaque_both _ _

/-- 생성 코드용: 규범 쌍의 판정이 `free`면 어떤 상황에서도 충돌하지 않는다 (원자 수 상한 없음). -/
theorem free_sound (a b : Norm) (h : classifyNorms a b = .free) : ∀ v, clash a b v = false := by
  intro v
  have := sound_norms a b
  rw [h] at this
  exact this (fun _ => none) v

/-- 생성 코드용: 판정이 `clashSome`이면 충돌하는 상황과 충돌하지 않는 상황이 모두 있다. -/
theorem some_sound (a b : Norm) (h : classifyNorms a b = .clashSome) :
    (∃ v, clash a b v = true) ∧ (∃ v, clash a b v = false) := by
  have := sound_norms a b
  rw [h] at this
  exact this (fun _ => none)

/-- 생성 코드용: 판정이 `clashAll`이면 모든 상황에서 충돌한다. -/
theorem all_sound (a b : Norm) (h : classifyNorms a b = .clashAll) : ∀ v, clash a b v = true := by
  have := sound_norms a b
  rw [h] at this
  exact this (fun _ => none)

end KLawC.Cover
