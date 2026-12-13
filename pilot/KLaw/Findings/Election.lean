import KLaw.Fidelity
import KLaw.Text.Election

/-!
# 발견: 대통령선거일 (#233)

헌법 제68조 ①은 "임기만료 70일 내지 40일 전에" 선거한다고 정하고, 공직선거법 제34조는 그 날을 계산하는 규칙
(① 1. 임기만료일전 70일 이후 첫번째 수요일, ② 공휴일 등이면 그 다음주의 수요일)을 둔다.
법률 규칙이 내는 날이 헌법 구간에 드는지는 임기만료일의 요일과 공휴일 배치에 달려 있다.
여기서는 임기만료일, 요일 기준, 공휴일 배치를 모두 매개변수로 두고 증명한다.

날짜는 날 번호(자연수)로 둔다. `days` 는 그레고리력 날짜를 0000-03-01 = 0 인 날 번호로 바꾸고,
이 기준에서 수요일은 `d % 7 = 0` 이다. 일반 정리는 요일 기준 `o` 도 매개변수로 둔다(`(d + o) % 7 = 0` 이 수요일).

문언이 갈리는 곳은 고르지 않고 `Reading` 으로 남긴다.
* `Count`: "70일 이후"가 임기만료일 전 70일째 날을 넣는지(`incl`), 그다음 날부터인지(`excl`).
* `Shift`: ②의 이동을 한 번만 하는지(`once`), 옮긴 날이 다시 ②에 걸리면 또 옮기는지(`repeat`, 이동 횟수 상한 `k`).
* 관공서의 공휴일에 관한 규정 제2조 제10호의2는 임기만료 선거의 선거일 자체를 공휴일로 둔다. 이것을 ②의 "공휴일"에
  넣는 읽기는 공휴일 술어 `hol` 가 후보일에서 늘 참인 경우다. 정리가 모든 `hol` 에 대해 성립하므로 따로 다루지 않고,
  `repeat` 읽기에서 그 경우 이동이 끝나지 않는다는 사실만 `allHol_never_stops` 로 적는다.
-/

namespace KLaw.Election

/-- 그레고리력 날짜 → 날 번호 (0000-03-01 = 0). 1년 이상에서 쓴다. -/
def days (y m d : Nat) : Nat :=
  let y' := if m ≤ 2 then y - 1 else y
  let era := y' / 400
  let yoe := y' - era * 400
  let mp := (m + 9) % 12
  let doy := (153 * mp + 2) / 5 + d - 1
  era * 146097 + (yoe * 365 + yoe / 4 - yoe / 100 + doy)

/-- 요일 기준 `o` 에서 날 `s` 와 같거나 뒤인 첫 수요일. -/
def firstWed (o s : Nat) : Nat := s + (7 - (s + o) % 7) % 7

theorem firstWed_ge (o s : Nat) : s ≤ firstWed o s := by unfold firstWed; omega
theorem firstWed_le (o s : Nat) : firstWed o s ≤ s + 6 := by unfold firstWed; omega
theorem firstWed_wed (o s : Nat) : (firstWed o s + o) % 7 = 0 := by unfold firstWed; omega

inductive Count where
  | incl
  | excl
  deriving DecidableEq, Repr

/-- 제34조 ① 1.의 셈 시작일. 임기만료일 `e` 는 70 이상(날 번호가 음수가 되지 않게). -/
def start : Count → Nat → Nat
  | .incl, e => e - 70
  | .excl, e => e - 69

/-- 제34조 ②가 걸리는 날: 그날이나 전날이나 다음날이 공휴일(민속절 포함은 `hol` 에 넣는다). -/
def bad (hol : Nat → Bool) (d : Nat) : Bool := hol d || hol (d - 1) || hol (d + 1)

/-- 한 번만 옮기는 읽기. -/
def shiftOnce (hol : Nat → Bool) (d : Nat) : Nat := if bad hol d then d + 7 else d

/-- 걸리면 또 옮기는 읽기. 최대 `k` 번. -/
def shiftRep : Nat → (Nat → Bool) → Nat → Nat
  | 0, _, d => d
  | k + 1, hol, d => if bad hol d then shiftRep k hol (d + 7) else d

/-- 헌법 제68조 ①의 구간: 임기만료 70일 내지 40일 전. -/
def inWindow (e d : Nat) : Prop := e - 70 ≤ d ∧ d ≤ e - 40

theorem shiftRep_form (k : Nat) (hol : Nat → Bool) (d : Nat) : ∃ j, j ≤ k ∧ shiftRep k hol d = d + 7 * j := by
  induction k generalizing d with
  | zero => exact ⟨0, Nat.le_refl _, by simp [shiftRep]⟩
  | succ k ih =>
    unfold shiftRep
    split
    · obtain ⟨j, hj, h⟩ := ih (d + 7)
      exact ⟨j + 1, by omega, by rw [h]; omega⟩
    · exact ⟨0, by omega, by simp⟩

/-! ## 발견 1. 한 번만 옮기는 읽기에서는 늘 헌법 구간 안이다

모든 임기만료일, 모든 요일 기준, 모든 공휴일 배치, "70일 이후"의 두 셈법에서
제34조가 내는 선거일은 임기만료 70일 전과 40일 전 사이에 있다. -/
theorem once_in_window (c : Count) (o e : Nat) (hol : Nat → Bool) (he : 70 ≤ e) :
    inWindow e (shiftOnce hol (firstWed o (start c e))) := by
  have h1 := firstWed_ge o (start c e)
  have h2 := firstWed_le o (start c e)
  unfold shiftOnce
  split <;> (unfold inWindow; cases c <;> simp only [start] at h1 h2 ⊢ <;> omega)

/-! ## 발견 2. 또 옮기는 읽기에서는 세 번까지는 구간 안, 네 번이면 구간 밖이 되는 배치가 있다 -/
theorem rep3_in_window (c : Count) (o e : Nat) (hol : Nat → Bool) (he : 70 ≤ e) :
    inWindow e (shiftRep 3 hol (firstWed o (start c e))) := by
  have h1 := firstWed_ge o (start c e)
  have h2 := firstWed_le o (start c e)
  obtain ⟨j, hj, h⟩ := shiftRep_form 3 hol (firstWed o (start c e))
  unfold inWindow
  rw [h]
  cases c <;> simp only [start] at h1 h2 ⊢ <;> omega

/-- 증인: 요일 기준 0, 임기만료일 71(셈 시작 1, 첫 수요일 7 = 만료 64일 전), 네 주 연달아 ②에 걸리는 배치.
네 번 옮긴 날 35는 구간 [1, 31] 밖이다. 두 셈법 모두. -/
theorem rep4_out_witness :
    ¬ inWindow 71 (shiftRep 4 (fun _ => true) (firstWed 0 (start .incl 71))) ∧
    ¬ inWindow 72 (shiftRep 4 (fun _ => true) (firstWed 0 (start .excl 72))) := by
  unfold inWindow; decide

/-- 공휴일 술어가 늘 참이면(선거일 자체를 ②의 "공휴일"에 넣는 읽기) 또 옮기는 읽기의 이동은 끝나지 않는다:
상한 `k` 를 몇으로 두든 `k` 번을 다 옮긴다. -/
theorem allHol_never_stops (k d : Nat) : shiftRep k (fun _ => true) d = d + 7 * k := by
  induction k generalizing d with
  | zero => simp [shiftRep]
  | succ k ih => simp [shiftRep, bad, ih]; omega

/-! ## 계산 예: 2022. 5. 9. 임기만료

법령 원문만으로 계산한다. 임기만료일 전 70일은 2022. 2. 28.(월), 첫 수요일은 3. 2.(두 셈법 모두).
3. 1.은 3·1절로 국경일이고(국경일에 관한 법률 제2조), 국경일은 공휴일이다(관공서의 공휴일에 관한 규정 제2조 제2호).
3. 2.의 전날이 공휴일이므로 ②에 따라 3. 9.가 된다. 다른 날의 공휴일 배치와 관계없다. -/
theorem y2022 (c : Count) (hol : Nat → Bool) (h31 : hol (days 2022 3 1) = true) :
    shiftOnce hol (firstWed 0 (start c (days 2022 5 9))) = days 2022 3 9 := by
  have hw : firstWed 0 (start c (days 2022 5 9)) = days 2022 3 2 := by cases c <;> decide
  have hp : days 2022 3 2 - 1 = days 2022 3 1 := by decide
  rw [hw]
  simp [shiftOnce, bad, hp, h31]
  decide

example : days 2022 3 9 % 7 = 0 := by decide   -- 2022. 3. 9.은 수요일
example : days 2022 2 28 = days 2022 5 9 - 70 := by decide

/-! ## 원문 대조: 형식화가 쓰는 수와 낱말이 원문에 있다 -/
open Text
#guard isInfix (squash "70일 내지 40일 전") (squash c68_1.quote)
#guard isInfix (squash "70일 이후 첫번째 수요일") (squash e34_1_1.quote)
#guard isInfix (squash "선거일전일이나 그 다음날이 공휴일인 때") (squash e34_2.quote)
#guard isInfix (squash "그 다음주의 수요일로 한다") (squash e34_2.quote)
#guard isInfix (squash "임기만료에 의한 선거의 선거일") (squash h2_10_2.quote)
-- 음성 대조군: 잘못 옮긴 수는 걸러진다
#guard !isInfix (squash "60일 내지 40일 전") (squash c68_1.quote)
#guard !isInfix (squash "50일 이후 첫번째 수요일") (squash e34_1_1.quote)

end KLaw.Election
