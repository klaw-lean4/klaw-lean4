/-!
# 행위 한정어와 이행 가능성

"P에 적재하여야 한다"(의무)와 "Q에 적재해서는 아니 된다"(금지)는 같은 동사를 말해도,
한정어(곳·때·방법) 때문에 함께 지킬 수 있을 때가 있다. 이행 한 번(performance)을 한정어 원자의
진리값 배정 `w`로 본다. 의무는 `Ra`의 원자를 모두 만족하는 이행으로 지키고, 금지는 `Rb`의 원자를
모두 만족하는 이행을 막는다.

- `coexist`: 금지 쪽에 의무 쪽에 없는 한정어가 하나라도 있으면, 의무를 지키면서 금지에 걸리지 않는 이행이 있다.
- `unavoidable`: 금지의 한정어가 모두 의무 쪽에도 있으면, 의무를 지키는 모든 이행이 금지에 걸린다.

원자는 해석하지 않으므로 두 정리는 원자 사이의 함의를 모르는 상태에서 성립한다. 실제 뜻으로 P가 Q를 함의하면
`coexist`의 증인은 그 해석에서 쓸 수 없다. 그래서 `coexist`는 "공존하는 해석이 있다"는 뜻이고 충돌이 없다는 증명은 아니다.
-/
namespace KLawC.Restrict

/-- 한정어 목록 `R`을 모두 만족하는 이행인가. -/
def meets (w : Nat → Bool) (R : List Nat) : Bool := R.all w

/-- `Rb`의 원자가 모두 `Ra`에 있는가. -/
def covers (Ra Rb : List Nat) : Bool := Rb.all (fun x => Ra.contains x)

theorem coexist (Ra Rb : List Nat) (h : covers Ra Rb = false) :
    ∃ w : Nat → Bool, meets w Ra = true ∧ meets w Rb = false := by
  refine ⟨fun y => Ra.contains y, ?_, ?_⟩
  · simp [meets, List.all_eq_true]
  · simpa [meets, covers] using h

theorem unavoidable (Ra Rb : List Nat) (h : covers Ra Rb = true) :
    ∀ w : Nat → Bool, meets w Ra = true → meets w Rb = true := by
  intro w ha
  simp only [meets, covers, List.all_eq_true, List.contains_iff_mem] at *
  intro x hx
  exact ha x (by simpa using h x hx)

/-! ## 수치 한정어: 구간

"30일 이내에 신고하여야 한다"와 "10일 이내에는 신고할 수 없다"처럼 한정어가 기간·금액 구간이면,
문자열이 아니라 구간으로 비교한다. 이행 한 번은 값 `t` 하나다. 의무 구간 `[la, ha]`가 금지 구간 `[lb, hb]`에
포함되지 않으면 의무 구간 안, 금지 구간 밖인 `t`가 있고, 그 `t`로 이행하면 둘 다 지킨다.
생성 코드는 그런 `t`를 파이썬이 골라 적고 커널이 `decide`로 확인한다. 포함되면 모든 이행이 금지에 걸린다(`window_unavoidable`). -/

/-- `t`가 구간 `[lo, hi]` 안인가 (`hi = none`이면 위로 열림). -/
def inW (lo : Nat) (hi : Option Nat) (t : Nat) : Bool :=
  decide (lo ≤ t) && (match hi with | none => true | some h => decide (t ≤ h))

/-- 구간 포함 `[la, ha] ⊆ [lb, hb]`. 빈 의무 구간(`ha = some a` 이고 `a < la`)은 공집합이므로 늘 포함된다 (#607). -/
def subW (la : Nat) : Option Nat → Nat → Option Nat → Bool
  | some a, lb, none => decide (a < la) || decide (lb ≤ la)
  | some a, lb, some b => decide (a < la) || (decide (lb ≤ la) && decide (a ≤ b))
  | none, lb, none => decide (lb ≤ la)
  | none, _, some _ => false

theorem window_unavoidable (la lb : Nat) (ha hb : Option Nat) (h : subW la ha lb hb = true) :
    ∀ t, inW la ha t = true → inW lb hb t = true := by
  intro t ht
  cases ha <;> cases hb <;> simp_all [inW, subW] <;> omega

example : subW 10 (some 5) 20 (some 30) = true := by decide
example : subW 10 (some 5) 20 (some 15) = true := by decide

end KLawC.Restrict
