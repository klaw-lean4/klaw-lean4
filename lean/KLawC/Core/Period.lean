import KLawC.Core.Calendar
/-!
# 민법의 기간 계산 (제155조~제160조)

민법 제155조는 기간의 계산을 법령에 다른 정함이 없으면 이 장의 규정에 따르게 한다.
이 파일은 그 규정을 날짜 함수로 옮기고, 생성기가 쓰는 계산을 일반 정리로 묶는다.

- 제157조: 기간을 일·주·월·연으로 정하면 초일은 산입하지 않는다(오전 영시부터 시작하면 산입한다).
- 제159조: 기간 말일의 종료로 기간이 끝난다.
- 제160조: 주·월·연은 역(曆)으로 계산한다. 처음부터 기산하지 않으면 최후의 월·연에서 기산일에
  해당한 날의 전일로 끝나고(②), 그 월에 해당일이 없으면 그 월의 말일로 끝난다(③).

"공포 후 N개월이 경과한 날"은 기간이 끝난 날의 다음 날이다. 제161조(말일이 공휴일이면 다음 날)는
행위 기한에 관한 규정이어서 시행일 계산에는 넣지 않는다.

모든 함수는 `decide` 로 계산되도록 구조적 재귀나 재귀 없는 식으로만 정의한다.
-/
namespace KLawC.Period
open KLawC.Calendar

/-- 날짜 (연, 월, 일). -/
structure Day where
  y : Nat
  m : Nat
  d : Nat
deriving DecidableEq, Repr

/-- 달력에 있는 날짜. -/
def Day.valid (x : Day) : Bool := Date.valid x.y x.m x.d

/-- 다음 날. 무효 날짜는 그럴듯한 날짜로 정규화하지 않고 무효 날짜 `⟨0, 0, 0⟩` 으로 거부한다 (#771). -/
def succ (x : Day) : Day :=
  if !x.valid then ⟨0, 0, 0⟩
  else if x.d < daysIn x.y x.m then ⟨x.y, x.m, x.d + 1⟩
  else if x.m < 12 then ⟨x.y, x.m + 1, 1⟩ else ⟨x.y + 1, 1, 1⟩

/-- 전날. 무효 날짜와 서기 1년 1월 1일(전날이 연도 0)은 `⟨0, 0, 0⟩` 으로 거부한다 (#771). -/
def pred (x : Day) : Day :=
  if !x.valid then ⟨0, 0, 0⟩
  else if 1 < x.d then ⟨x.y, x.m, x.d - 1⟩
  else if 1 < x.m then ⟨x.y, x.m - 1, daysIn x.y (x.m - 1)⟩
  else if 1 < x.y then ⟨x.y - 1, 12, 31⟩ else ⟨0, 0, 0⟩

/-- n 일 뒤. 무효 날짜는 `⟨0, 0, 0⟩` 으로 거부한다 (#771). -/
def addDays : Nat → Day → Day
  | 0, x => if !x.valid then ⟨0, 0, 0⟩ else x
  | n + 1, x => addDays n (succ x)

/-- k 개월 뒤의 "해당한 날". 그 달에 그 날이 없을 수 있다(날 번호는 그대로 둔다).
무효 날짜는 `⟨0, 0, 0⟩` 으로 거부한다 (#771). -/
def shiftMonths (x : Day) (k : Nat) : Day :=
  if !x.valid then ⟨0, 0, 0⟩
  else ⟨x.y + (x.m - 1 + k) / 12, (x.m - 1 + k) % 12 + 1, x.d⟩

/-- 기간의 단위. 주는 7일로 적는다(제160조①의 역 계산과 같다). -/
inductive Span where
  | days | months | years
deriving DecidableEq, Repr

/-- 제160조②③: 기산일 `s` 부터 `k` 개월 기간의 말일. `k = 0` 이나 무효 날짜는 `⟨0, 0, 0⟩` 으로 거부한다 (#771). -/
def monthEnd (s : Day) (k : Nat) : Day :=
  if k == 0 || !s.valid then ⟨0, 0, 0⟩
  else
    let c := shiftMonths s k
    if c.d ≤ daysIn c.y c.m then pred c else ⟨c.y, c.m, daysIn c.y c.m⟩

/-- 기산일 `s` 부터 `n` 단위 기간의 말일(제159조: 그 날의 종료로 끝난다). `n = 0` 은 무효 날짜 `⟨0, 0, 0⟩` 으로 거부한다 (#607). -/
def expiry (s : Day) (n : Nat) (u : Span) : Day :=
  if n == 0 || !s.valid then ⟨0, 0, 0⟩
  else match u with
    | .days => addDays (n - 1) s
    | .months => monthEnd s n
    | .years => monthEnd s (12 * n)

/-- 제157조: 사건이 일어난 날 `p`. 오전 영시부터 시작하는 기간(`zeroHour`)이 아니면 다음 날부터 센다.
무효 날짜는 `⟨0, 0, 0⟩` 으로 거부한다 (#771). -/
def start (p : Day) (zeroHour : Bool) : Day :=
  if !p.valid then ⟨0, 0, 0⟩ else if zeroHour then p else succ p

/-- "p 후 n 단위가 경과한 날": 초일을 빼고 센 기간의 말일 다음 날 (`n = 0` 은 무효 날짜 `⟨0, 0, 0⟩`). -/
def elapsedDay (p : Day) (n : Nat) (u : Span) : Day :=
  if n == 0 || !p.valid then ⟨0, 0, 0⟩ else succ (expiry (succ p) n u)

/-- 제157조 단서(오전 영시 기산 `zeroHour`)를 매개변수로 받는 경과일 판정 (#889). -/
def elapsedDayAt (p : Day) (n : Nat) (u : Span) (zeroHour : Bool) : Day :=
  if n == 0 || !p.valid then ⟨0, 0, 0⟩ else succ (expiry (start p zeroHour) n u)

/-- "p 부터 n 단위간": 기간의 말일. 초일 산입 여부는 읽기(`zeroHour`)로 남긴다. -/
def lastDay (p : Day) (n : Nat) (u : Span) (zeroHour : Bool) : Day := expiry (start p zeroHour) n u

/-- 날짜 순서: 유효한 두 날짜에서 `x` 가 `y` 보다 앞선다 (#607). -/
def before (x y : Day) : Bool :=
  x.valid && y.valid &&
    (x.y < y.y || (x.y == y.y && (x.m < y.m || (x.m == y.m && x.d < y.d))))

/-! ## 일반 정리 -/

theorem daysIn_ge (y m : Nat) (hy : 1 ≤ y) (h1 : 1 ≤ m) (h2 : m ≤ 12) : 28 ≤ daysIn y m := by
  have hy0 : (y == 0) = false := beq_false_of_ne (by omega)
  have : m = 1 ∨ m = 2 ∨ m = 3 ∨ m = 4 ∨ m = 5 ∨ m = 6 ∨ m = 7 ∨ m = 8 ∨ m = 9 ∨ m = 10 ∨ m = 11 ∨ m = 12 := by omega
  rcases this with rfl|rfl|rfl|rfl|rfl|rfl|rfl|rfl|rfl|rfl|rfl|rfl <;>
    simp only [daysIn, hy0, Bool.false_eq_true, ↓reduceIte] <;> (try split) <;> omega

theorem daysIn_out (y m : Nat) (h : m < 1 ∨ 12 < m) : daysIn y m = 0 := by
  unfold daysIn; split
  · rfl
  · split <;> (try split) <;> simp_all <;> omega

theorem month_of_valid {x : Day} (h : x.valid = true) : 1 ≤ x.m ∧ x.m ≤ 12 := by
  unfold Day.valid Date.valid at h; simp at h
  rcases Nat.lt_or_ge x.m 1 with h0 | h0
  · have := daysIn_out x.y x.m (Or.inl h0); omega
  · rcases Nat.lt_or_ge 12 x.m with h3 | h3
    · have := daysIn_out x.y x.m (Or.inr h3); omega
    · exact ⟨h0, h3⟩

theorem year_of_valid {x : Day} (h : x.valid = true) : 1 ≤ x.y := by
  unfold Day.valid Date.valid at h; simp at h
  exact Nat.pos_of_ne_zero fun hy0 => by simp [daysIn, hy0] at h

/-- 다음 날도 달력에 있다. -/
theorem succ_valid (x : Day) (h : x.valid = true) : (succ x).valid = true := by
  have hy_pos := year_of_valid h
  have ⟨h1, h2⟩ := month_of_valid h
  obtain ⟨y, m, d⟩ := x
  have hv : (⟨y, m, d⟩ : Day).valid = true := h
  unfold Day.valid Date.valid at h
  simp at h h1 h2 hy_pos
  by_cases hd : d < daysIn y m
  · have e : succ ⟨y, m, d⟩ = ⟨y, m, d + 1⟩ := by simp [succ, hv, hd]
    rw [e]; simp [Day.valid, Date.valid]; omega
  · by_cases hm : m < 12
    · have e : succ ⟨y, m, d⟩ = ⟨y, m + 1, 1⟩ := by simp [succ, hv, hd, hm]
      have := daysIn_ge y (m + 1) (by omega) (by omega) (by omega)
      rw [e]; simp [Day.valid, Date.valid]; omega
    · have e : succ ⟨y, m, d⟩ = ⟨y + 1, 1, 1⟩ := by simp [succ, hv, hd, hm]
      have hy1 : ((y + 1) == 0) = false := beq_false_of_ne (by omega)
      rw [e]; simp [Day.valid, Date.valid, daysIn, hy1]

/-- 전날 다음 날은 그 날이다(서기 1년 1월 1일 뒤의 날짜). -/
theorem succ_pred (x : Day) (h : x.valid = true) (hy : 1 < x.y ∨ 1 < x.m ∨ 1 < x.d) : succ (pred x) = x := by
  have hy_pos := year_of_valid h
  have ⟨h1, h2⟩ := month_of_valid h
  obtain ⟨y, m, d⟩ := x
  have hv : (⟨y, m, d⟩ : Day).valid = true := h
  unfold Day.valid Date.valid at h
  simp at h h1 h2 hy hy_pos
  by_cases hd : 1 < d
  · have e1 : pred ⟨y, m, d⟩ = ⟨y, m, d - 1⟩ := by simp [pred, hv, hd]
    rw [e1]
    have hlt : d - 1 < daysIn y m := by omega
    have hvp : (⟨y, m, d - 1⟩ : Day).valid = true := by
      simp [Day.valid, Date.valid]; omega
    simp [succ, hvp, hlt]; omega
  · have hd1 : d = 1 := by omega
    subst hd1
    by_cases hm : 1 < m
    · have e1 : pred ⟨y, m, 1⟩ = ⟨y, m - 1, daysIn y (m - 1)⟩ := by simp [pred, hv, hm]
      rw [e1]
      have hm2 : m - 1 < 12 := by omega
      have hge := daysIn_ge y (m - 1) (by omega) (by omega) (by omega)
      have hvp : (⟨y, m - 1, daysIn y (m - 1)⟩ : Day).valid = true := by
        simp [Day.valid, Date.valid]; omega
      simp [succ, hvp, hm2]; omega
    · have hm1 : m = 1 := by omega
      subst hm1
      have hy1 : 1 < y := by omega
      have hy0 : ((y - 1) == 0) = false := beq_false_of_ne (by omega)
      have e1 : pred ⟨y, 1, 1⟩ = ⟨y - 1, 12, 31⟩ := by simp [pred, hv, hy1]
      rw [e1]
      have hdi : daysIn (y - 1) 12 = 31 := by simp [daysIn, hy0]
      have hvp : (⟨y - 1, 12, 31⟩ : Day).valid = true := by
        simp [Day.valid, Date.valid, hdi]; omega
      simp [succ, hvp, hdi]; omega

theorem addDays_succ (n : Nat) (x : Day) : succ (addDays n x) = addDays n (succ x) := by
  induction n generalizing x with
  | zero =>
    by_cases hv : x.valid = true
    · simp [addDays, hv, succ_valid x hv]
    · have hvf : x.valid = false := Bool.eq_false_iff.mpr hv
      have h0 : (⟨0, 0, 0⟩ : Day).valid = false := by decide
      simp [addDays, succ, hvf, h0]
  | succ k ih => simp [addDays, ih]

/-- 일 단위: "공포 후 n일이 경과한 날"은 공포일의 n+1일 뒤. -/
theorem elapsed_days (p : Day) (n : Nat) (hn : 1 ≤ n) (hv : p.valid = true) : elapsedDay p n .days = addDays (n + 1) p := by
  obtain ⟨k, rfl⟩ : ∃ k, n = k + 1 := ⟨n - 1, by omega⟩
  simp [elapsedDay, expiry, hv, succ_valid p hv, addDays_succ, addDays]

/-- 월 단위(제160조②): 해당일이 있으면 "n개월이 경과한 날"은 기산일의 n개월 뒤 해당일이다. -/
theorem elapsed_months_of_exists (p : Day) (n : Nat) (hn : 1 ≤ n) (hp : p.valid = true)
    (hv : (shiftMonths (succ p) n).valid = true)
    (hy : 1 < (shiftMonths (succ p) n).y ∨ 1 < (shiftMonths (succ p) n).m ∨
      1 < (shiftMonths (succ p) n).d) :
    elapsedDay p n .months = shiftMonths (succ p) n := by
  have hne : (n == 0) = false := beq_false_of_ne (by omega)
  have hc : (shiftMonths (succ p) n).d ≤ daysIn (shiftMonths (succ p) n).y (shiftMonths (succ p) n).m := by
    unfold Day.valid Date.valid at hv; simp at hv; exact hv.2
  simp only [elapsedDay, expiry, hne, hp, succ_valid p hp, monthEnd, hc, ↓reduceIte,
    Bool.false_eq_true, Bool.or_false, Bool.not_true]
  exact succ_pred _ hv hy

/-- 월 단위(제160조③): 해당일이 없으면 그 달 말일로 끝나므로 "경과한 날"은 그 말일의 다음 날이다. -/
theorem elapsed_months_of_missing (p : Day) (n : Nat) (hn : 1 ≤ n) (hp : p.valid = true)
    (hm : daysIn (shiftMonths (succ p) n).y (shiftMonths (succ p) n).m < (shiftMonths (succ p) n).d) :
    elapsedDay p n .months =
      succ ⟨(shiftMonths (succ p) n).y, (shiftMonths (succ p) n).m, daysIn (shiftMonths (succ p) n).y (shiftMonths (succ p) n).m⟩ := by
  have hne : (n == 0) = false := beq_false_of_ne (by omega)
  have hc : ¬ (shiftMonths (succ p) n).d ≤ daysIn (shiftMonths (succ p) n).y (shiftMonths (succ p) n).m := by omega
  simp only [elapsedDay, expiry, hne, hp, succ_valid p hp, monthEnd, hc, ↓reduceIte,
    Bool.false_eq_true, Bool.or_false, Bool.not_true]

/-- 연 단위는 12n 개월과 같다. -/
theorem elapsed_years (p : Day) (n : Nat) : elapsedDay p n .years = elapsedDay p (12 * n) .months := by
  cases n <;> simp [elapsedDay, expiry]

/-- 초일 불산입(`zeroHour = false`)일 때 `elapsedDayAt`은 `elapsedDay`와 일치한다 (#889). -/
theorem elapsedDayAt_false (p : Day) (n : Nat) (u : Span) :
    elapsedDayAt p n u false = elapsedDay p n u := by
  cases hv : p.valid <;> simp [elapsedDayAt, elapsedDay, start, hv]

/-- 오전 영시 기산(`zeroHour = true`) 일 단위 경과일은 기산일의 n일 뒤다 (#889). -/
theorem elapsed_days_zeroHour (p : Day) (n : Nat) (hn : 1 ≤ n) (hv : p.valid = true) :
    elapsedDayAt p n .days true = addDays n p := by
  obtain ⟨k, rfl⟩ : ∃ k, n = k + 1 := ⟨n - 1, by omega⟩
  simp [elapsedDayAt, start, expiry, hv, addDays_succ, addDays]

example : elapsedDayAt ⟨2024, 1, 1⟩ 1 .days true = ⟨2024, 1, 2⟩ := by decide
example : elapsedDayAt ⟨2024, 1, 1⟩ 1 .days false = ⟨2024, 1, 3⟩ := by decide
example : elapsedDayAt ⟨2024, 1, 1⟩ 0 .days true = ⟨0, 0, 0⟩ := by decide
-- 월 단위 오전 영시 기산·초일 불산입 대조 (#889)
example : elapsedDayAt ⟨2024, 1, 1⟩ 1 .months true = ⟨2024, 2, 1⟩ := by decide
example : elapsedDayAt ⟨2024, 1, 1⟩ 1 .months false = ⟨2024, 2, 2⟩ := by decide

/-! ## 계산 예 (손으로 확인한 값) -/

-- 2020.1.1. 공포, "6개월이 경과한 날" → 기산일 1.2., 말일 7.1., 시행 7.2.
example : elapsedDay ⟨2020, 1, 1⟩ 6 .months = ⟨2020, 7, 2⟩ := by decide
-- 8.30. 공포, 6개월: 기산일 8.31., 2월에 31일이 없어 2월 말일 만료(제160조③), 시행 3.1.
example : elapsedDay ⟨2023, 8, 30⟩ 6 .months = ⟨2024, 3, 1⟩ := by decide
-- 30일: 2024.1.1. 공포 → 기산일 1.2., 말일 1.31., 시행 2.1.
example : elapsedDay ⟨2024, 1, 1⟩ 30 .days = ⟨2024, 2, 1⟩ := by decide +kernel
-- 1년: 2023.12.31. 공포 → 기산일 2024.1.1.(월의 처음), 말일 2024.12.31., 시행 2025.1.1.
example : elapsedDay ⟨2023, 12, 31⟩ 1 .years = ⟨2025, 1, 1⟩ := by decide
-- 윤년: 2024.2.28. 공포, 1년 → 기산일 2.29., 2025.2.29. 없음 → 2.28. 만료, 시행 3.1.
example : elapsedDay ⟨2024, 2, 28⟩ 1 .years = ⟨2025, 3, 1⟩ := by decide

-- 유효기간: 2020.3.1.부터 2년간 → 초일 불산입이면 2022.3.1., 산입이면 2022.2.28. 끝. 둘 다 2026.12.9. 앞.
example : ∀ z : Bool, before (lastDay ⟨2020, 3, 1⟩ 2 .years z) ⟨2026, 12, 9⟩ = true := by decide
example : lastDay ⟨2020, 3, 1⟩ 2 .years false = ⟨2022, 3, 1⟩ := by decide
example : lastDay ⟨2020, 3, 1⟩ 2 .years true = ⟨2022, 2, 28⟩ := by decide

-- n = 0 기간은 모든 단위에서 동일한 무효 날짜로 거부되어 단위 불일치나 허위 만료가 생기지 않는다 (#607).
example :
    elapsedDay ⟨2024, 1, 1⟩ 0 .days = ⟨0, 0, 0⟩ ∧
    elapsedDay ⟨2024, 1, 1⟩ 0 .months = ⟨0, 0, 0⟩ ∧
    elapsedDay ⟨2024, 1, 1⟩ 0 .years = ⟨0, 0, 0⟩ ∧
    (elapsedDay ⟨2024, 1, 1⟩ 0 .days).valid = false ∧
    before (lastDay ⟨2024, 1, 1⟩ 0 .days false) ⟨2026, 12, 9⟩ = false := by decide

-- 무효 날짜는 정규화되지 않고 `⟨0, 0, 0⟩` 으로 거부된다 (#771).
example :
    succ ⟨2024, 13, 40⟩ = ⟨0, 0, 0⟩ ∧ succ ⟨2023, 2, 30⟩ = ⟨0, 0, 0⟩ ∧
    succ ⟨2024, 1, 0⟩ = ⟨0, 0, 0⟩ ∧ pred ⟨2024, 0, 1⟩ = ⟨0, 0, 0⟩ ∧
    pred ⟨0, 1, 1⟩ = ⟨0, 0, 0⟩ ∧ pred ⟨1, 1, 1⟩ = ⟨0, 0, 0⟩ ∧
    elapsedDay ⟨2023, 2, 30⟩ 1 .months = ⟨0, 0, 0⟩ ∧
    elapsedDay ⟨2024, 13, 1⟩ 30 .days = ⟨0, 0, 0⟩ ∧
    expiry ⟨2024, 2, 31⟩ 1 .months = ⟨0, 0, 0⟩ ∧
    lastDay ⟨2024, 2, 31⟩ 1 .months false = ⟨0, 0, 0⟩ ∧
    lastDay ⟨2024, 2, 31⟩ 1 .months true = ⟨0, 0, 0⟩ ∧
    addDays 0 ⟨2024, 13, 40⟩ = ⟨0, 0, 0⟩ ∧
    monthEnd ⟨2024, 5, 10⟩ 0 = ⟨0, 0, 0⟩ ∧
    start ⟨2024, 2, 30⟩ true = ⟨0, 0, 0⟩ := by decide

end KLawC.Period
