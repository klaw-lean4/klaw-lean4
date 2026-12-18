import KLawC.Core.Farkas
/-!
# 결의·보유 비율 요건의 포함 관계

"재적위원 과반수의 출석과 출석위원 3분의 2 이상의 찬성", "발행주식총수의 100분의 90 이상을 소유",
"신주의 총수가 발행주식총수의 100분의 20 이하" 같은 요건은 정수 변수(재적·출석·찬성 수, 주식 수 등)에 대한
선형 부등식의 논리곱이고, "총주주의 동의가 있거나 …" 처럼 갈래가 있으면 논리합이다.

특칙("제N조에도 불구하고 …")의 요건 `S` 와 그 특칙이 인용한 원칙의 요건 `G` 를 견준다.

- `covers_sound`: 인증서가 통과하면 변수 사이의 기본 관계 `W` 가 성립하는 모든 배정에서 `G` 가 `S` 를 함의한다.
  `G` 의 갈래마다 `S` 의 한 갈래를 고르고, 그 갈래의 부등식마다 Farkas 승수를 둔다
  (`W ∧ g ∧ ¬a` 가 해가 없음 → `W ∧ g → a`). 승수는 파이썬 Fourier–Motzkin 이 찾고 커널은 `decide` 로 다시 센다.
- 함의가 성립하지 않으면 생성 코드는 구체적 배정 하나(증인)를 내고 `decide` 로 `W ∧ G ∧ ¬S` 를 확인한다.

부등식은 `Farkas.Lin` (`a·x ≤ b`) 를 그대로 쓴다. 정수에서 `¬(a·x ≤ b)` 는 `(-a)·x ≤ -b - 1` 이다(`neg`).
-/
namespace KLawC.Quorum
open KLawC.Farkas

/-- 논리곱 -/
abbrev Cond := List Lin
/-- 논리합 (갈래) -/
abbrev Req := List Cond

def holds (x : Nat → Int) (c : Cond) : Prop := ∀ l ∈ c, sat x l
def holdsR (x : Nat → Int) (r : Req) : Prop := ∃ c ∈ r, holds x c

instance (x : Nat → Int) (l : Lin) : Decidable (sat x l) := by unfold sat; infer_instance
instance (x : Nat → Int) (c : Cond) : Decidable (holds x c) := by unfold holds; infer_instance
instance (x : Nat → Int) (r : Req) : Decidable (holdsR x r) := by unfold holdsR; infer_instance

/-- 정수에서의 부정: `¬(a·x ≤ b)` ↔ `(-a)·x ≤ -b - 1`. -/
def neg (c : Lin) : Lin := ⟨smul (-1) c.a, -c.b - 1⟩

theorem sat_neg_of_not (x : Nat → Int) (c : Lin) (h : ¬ sat x c) : sat x (neg c) := by
  simp only [sat, neg, dot_smul] at *
  omega

/-- 증인 배정: 목록의 `i` 번째 값, 목록 밖은 0. -/
def env (l : List Int) : Nat → Int := fun i => l.getD i 0

/-- 인증서 하나: `W ∧ g ∧ ¬a` 가 해가 없으면 `W ∧ g → a`. -/
theorem entail_one (W g : Cond) (a : Lin) (k : List Nat) (h : check k (W ++ g ++ [neg a]) = true)
    (x : Nat → Int) (hW : holds x W) (hg : holds x g) : sat x a := by
  apply Decidable.byContradiction
  intro hn
  apply check_sound k _ x h
  intro c hc
  simp only [List.mem_append, List.mem_singleton] at hc
  rcases hc with (hc | hc) | hc
  · exact hW c hc
  · exact hg c hc
  · exact hc ▸ sat_neg_of_not x a hn

/-- `W ∧ g` 가 갈래 `s` 의 부등식을 모두 함의한다 (부등식마다 승수 목록 하나). -/
def entails (W g : Cond) : Cond → List (List Nat) → Bool
  | [], [] => true
  | a :: s, k :: ks => check k (W ++ g ++ [neg a]) && entails W g s ks
  | _, _ => false

theorem entails_sound (W g : Cond) : ∀ (s : Cond) (ks : List (List Nat)), entails W g s ks = true →
    ∀ x, holds x W → holds x g → holds x s
  | [], [], _, _, _, _ => by simp [holds]
  | a :: s, k :: ks, h, x, hW, hg => by
    simp only [entails, Bool.and_eq_true] at h
    intro c hc
    simp only [List.mem_cons] at hc
    rcases hc with hc | hc
    · exact hc ▸ entail_one W g a k h.1 x hW hg
    · exact entails_sound W g s ks h.2 x hW hg c hc
  | [], _ :: _, h, _, _, _ => by simp [entails] at h
  | _ :: _, [], h, _, _, _ => by simp [entails] at h

/-- `G` 의 갈래마다 (`S` 의 갈래 번호, 승수들). -/
def covers (W : Cond) (S : Req) : Req → List (Nat × List (List Nat)) → Bool
  | [], [] => true
  | g :: G, (j, ks) :: st =>
    (match S[j]? with
     | some s => entails W g s ks
     | none => false) && covers W S G st
  | _, _ => false

/-- 건전성: 인증서가 통과하면 `W` 가 성립하는 모든 정수 배정에서 원칙 `G` 가 성립하면 특칙 `S` 도 성립한다. -/
theorem covers_sound (W : Cond) (S : Req) : ∀ (G : Req) (st : List (Nat × List (List Nat))),
    covers W S G st = true → ∀ x, holds x W → holdsR x G → holdsR x S
  | [], [], _, _, _, hG => by
    obtain ⟨c, hc, _⟩ := hG
    simp at hc
  | g :: G, (j, ks) :: st, h, x, hW, hG => by
    simp only [covers, Bool.and_eq_true] at h
    obtain ⟨c, hc, hx⟩ := hG
    simp only [List.mem_cons] at hc
    rcases hc with hc | hc
    · subst hc
      cases hj : S[j]? with
      | none => simp [hj] at h
      | some s =>
        simp only [hj] at h
        exact ⟨s, List.mem_of_getElem? hj, entails_sound W c s ks h.1 x hW hx⟩
    · exact covers_sound W S G st h.2 x hW ⟨c, hc, hx⟩
  | [], _ :: _, h, _, _, _ => by simp [covers] at h
  | _ :: _, [], h, _, _, _ => by simp [covers] at h

/-- 합성 예시 (실제 조문 아님). 변수 0: 재적 M, 1: 출석 A, 2: 찬성 Y.
기본 관계 W: 0 ≤ Y ≤ A ≤ M, M ≥ 1.
원칙 G: 재적 과반수 출석(2A > M)과 출석 3분의 2 이상 찬성(3Y ≥ 2A).
특칙 S: 출석 과반수 찬성(2Y > A). G 가 S 를 함의한다(승수는 Fourier–Motzkin 결과). -/
def exW : Cond := [⟨[0, 0, -1], 0⟩, ⟨[0, -1, 1], 0⟩, ⟨[-1, 1, 0], 0⟩, ⟨[-1, 0, 0], -1⟩]
def exG : Req := [[⟨[1, -2, 0], -1⟩, ⟨[0, 2, -3], 0⟩]]
def exS : Req := [[⟨[0, 1, -2], -1⟩]]

theorem example_covers : ∀ x, holds x exW → holdsR x exG → holdsR x exS :=
  covers_sound exW exS exG [(0, [[0, 0, 2, 0, 2, 4, 6]])] (by decide)

/-- 반대 방향은 성립하지 않는다: 재적 10, 출석 3, 찬성 2 (출석 과반수 찬성이지만 재적 과반수 출석이 아니다). -/
theorem example_witness : holds (env [10, 3, 2]) exW ∧ holdsR (env [10, 3, 2]) exS ∧ ¬ holdsR (env [10, 3, 2]) exG := by
  decide

end KLawC.Quorum
