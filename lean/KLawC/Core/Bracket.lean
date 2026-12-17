/-!
# 누진 구간표 (세율표·공제표·지급률표)

한 행 = "x 가 [하한, 상한] 구간 (끝점 포함 여부는 loIn·hiIn) 이면 값 = 기본액 + (x - 기준액) × 분자 / 분모".
'초과' 하한은 loIn = false, '이상' 은 true, '이하' 상한은 hiIn = true, '미만' 은 false.
나눗셈을 피하려고 값에 분모를 곱한 `Row.scaled` 로 비교한다.
생성기는 표마다 `Table.ok t = true` 를 `decide` 로 닫고, 어긋난 이웃 쌍은 반례 정리로 낸다.
금액 단위는 원.
-/
namespace KLawC.Bracket

structure Row where
  /-- 하한 (첫 행은 0 또는 '이상' 금액) -/
  lo : Nat
  /-- 상한 (none 이면 위로 열림) -/
  hi : Option Nat
  /-- 기본액 -/
  base : Nat
  /-- 초과분을 재는 기준액 -/
  thr : Nat
  num : Nat
  den : Nat
  /-- 하한 금액이 이 행에 드는가 (이상: true, 초과: false) -/
  loIn : Bool
  /-- 상한 금액이 이 행에 드는가 (이하: true, 미만: false) -/
  hiIn : Bool
  deriving DecidableEq, Repr, Inhabited

/-- 값 × 분모. -/
def Row.scaled (r : Row) (x : Nat) : Nat := r.base * r.den + (x - r.thr) * r.num

/-- 행의 모양: 분모 > 0, 기준액 ≤ 하한 < 상한. -/
def Row.wf (r : Row) : Bool :=
  decide (0 < r.den) && decide (r.thr ≤ r.lo) && (match r.hi with | some h => decide (r.lo < h) | none => true)

/-- 앞 행의 상한이 뒷 행의 하한과 같고 경계 금액이 정확히 한 행에 든다 (구간이 끊기거나 겹치지 않는다). -/
def adjacent (a c : Row) : Bool := a.hi == some c.lo && a.hiIn != c.loIn

/-- 두 행의 식이 x 에서 같은 값을 준다: a.scaled x / a.den = c.scaled x / c.den. -/
def agreeAt (a c : Row) (x : Nat) : Bool := a.scaled x * c.den == c.scaled x * a.den

def joins (a c : Row) : Bool := adjacent a c && agreeAt a c c.lo

/-- 이웃한 행 쌍. -/
def pairs : List Row → List (Row × Row)
  | a :: c :: rest => (a, c) :: pairs (c :: rest)
  | _ => []

/-- 완전한 누진 구간표: 비어 있지 않고, 0 이상에서 시작해 상한 없이(`hi = none`) 끝까지 덮으며 모든 이웃 행이 이어진다 (#607). -/
def Table.ok (t : List Row) : Bool :=
  match t, t.getLast? with
  | first :: _, some last =>
    first.lo == 0 && first.loIn && last.hi.isNone &&
      t.all Row.wf && (pairs t).all (fun p => joins p.1 p.2)
  | _, _ => false

/-- 표가 ok 이면 모든 이웃 쌍이 이어지고 경계에서 값이 같다. -/
theorem Table.ok_sound (t : List Row) (h : Table.ok t = true) :
    ∀ p ∈ pairs t, (p.1.hi = some p.2.lo ∧ p.1.hiIn ≠ p.2.loIn) ∧
      p.1.scaled p.2.lo * p.2.den = p.2.scaled p.2.lo * p.1.den := by
  intro p hp
  unfold Table.ok at h
  split at h
  · simp only [Bool.and_eq_true] at h
    have := List.all_eq_true.mp h.2 p hp
    simp only [joins, adjacent, agreeAt, Bool.and_eq_true, beq_iff_eq, bne_iff_ne, ne_eq] at this
    exact this
  · simp at h

/-- 반례: 이어진 두 행이 경계에서 서로 다른 값을 준다. -/
theorem jump_sound (a c : Row) (h : agreeAt a c c.lo = false) :
    a.scaled c.lo * c.den ≠ c.scaled c.lo * a.den := by
  simpa [agreeAt] using h

/-- 반례: 앞 행의 상한이 뒷 행의 하한이 아니거나, 경계 금액이 두 행에 다 들거나 어디에도 들지 않는다. -/
theorem gap_sound (a c : Row) (h : adjacent a c = false) : a.hi ≠ some c.lo ∨ a.hiIn = c.loIn := by
  simp only [adjacent, Bool.and_eq_false_iff, beq_eq_false_iff_ne, bne_eq_false_iff_eq] at h
  exact h

-- 빈 표와 부분 구간 표(0 미포함 또는 위로 닫힌 표)는 Table.ok 를 통과하지 못한다 (#607).
example : Table.ok [] = false := by decide
example : Table.ok [⟨100, none, 0, 100, 1, 10, true, false⟩] = false := by decide
example : Table.ok [⟨0, some 100, 0, 0, 1, 10, true, true⟩] = false := by decide
example : Table.ok [⟨0, none, 0, 0, 1, 10, false, false⟩] = false := by decide
example : Table.ok [⟨0, none, 0, 0, 1, 10, true, false⟩] = true := by decide

end KLawC.Bracket
