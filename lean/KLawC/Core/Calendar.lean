/-!
# 그레고리력 날짜 (#142)

원문의 "YYYY년 M월 D일", "YYYY. M. D." 가 실제 달력에 있는지 본다.
생성기는 달력에 없는 날짜마다 `Date.valid y m d = false` 를 `decide` 로 닫는다.
모든 함수는 재귀 없이(달 번호에 대한 match) 정의해 커널 `decide` 로 바로 계산된다.
-/
namespace KLawC.Calendar

/-- 윤년: 서기 1년 이상이며 4로 나누어떨어지고, 100으로 나누어떨어지면 400으로도 나누어떨어지는 해 (#889: 연도 0 제외). -/
def leap (y : Nat) : Bool := 1 ≤ y && y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)

/-- 그 해 그 달의 날 수. 연도 0 또는 1~12 밖의 달은 0 (#889). -/
def daysIn (y m : Nat) : Nat :=
  if y == 0 then 0
  else match m with
    | 1 => 31 | 2 => if leap y then 29 else 28 | 3 => 31 | 4 => 30
    | 5 => 31 | 6 => 30 | 7 => 31 | 8 => 31 | 9 => 30
    | 10 => 31 | 11 => 30 | 12 => 31 | _ => 0

/-- 달력에 있는 날짜. 연도 0은 없다(서기 1년부터, #771). -/
def Date.valid (y m d : Nat) : Bool := 1 ≤ y && 1 ≤ d && d ≤ daysIn y m

theorem leap_zero : leap 0 = false := rfl

theorem daysIn_zero_year (m : Nat) : daysIn 0 m = 0 := rfl

/-- 달 밖이면 어떤 날도 없다. -/
theorem valid_false_of_month (y m d : Nat) (h : daysIn y m = 0) : Date.valid y m d = false := by
  unfold Date.valid; rw [h]; cases d <;> simp

/-- 날이 그 달의 날 수보다 크면 달력에 없다. -/
theorem valid_false_of_gt (y m d : Nat) (h : daysIn y m < d) : Date.valid y m d = false := by
  unfold Date.valid; simp; intro _; omega

example : Date.valid 2024 2 29 = true := by decide
example : Date.valid 2023 2 29 = false := by decide
example : Date.valid 1900 2 29 = false := by decide
example : Date.valid 2000 2 29 = true := by decide
example : Date.valid 2008 6 31 = false := by decide
example : Date.valid 0 2 29 = false := by decide
example : leap 0 = false ∧ daysIn 0 2 = 0 := by decide

end KLawC.Calendar
