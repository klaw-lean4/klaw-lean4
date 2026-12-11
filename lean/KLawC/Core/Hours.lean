/-!
# 근로시간 상한과 연장 허용 (단위기간당 시간)

근로시간 규정은 "1일에 7시간, 1주에 35시간을 초과하지 못한다"(금지)와 "1주 간에 12시간을 한도로 제50조의
근로시간을 연장할 수 있다"(허용)로 나뉜다. 허용은 연장 대상 조항의 기본 시간에 연장 한도를 더해 만든다.
여기서는 다음을 정한다.

- `Scope`: 적용 대상. 나이 구간 [lo, hi), 반드시 갖출 대상 원자(산후 1년 미경과, 임신 중, 유해·위험 작업 …),
  제외(나이 구간·원자). 원자는 생성기가 붙인 번호다.
- `Allow`: 허용. 기본 시간 + 연장 한도들(`none`은 위로 열린 연장, 예: 인가 연장·특례).
- `Cap`: 금지. 한도를 넘는 시간을 금지한다.
- 양: `total`(그 기간의 근로시간 전체)과 `over`(법정 기준을 넘는 시간외 부분). 같은 양끼리만 견준다.

정리:
- `sub_sound`: 범위 포함(`Scope.sub`)이면 한쪽 대상은 모두 다른 쪽 대상이다.
- `disj_sound`: 서로소(`Scope.disj`)이면 두 범위에 함께 드는 사람이 없다. 그래서 허용과 금지가 함께 걸리는 일이 없다
  (`no_clash_of_disj`).
- `no_clash_of_le`: 허용 최대가 금지 한도 이하면 어떤 사람·시간에서도 충돌이 없다.
- `clash_on_meet`: 두 범위에 함께 드는 사람에게는 허용 최대가 금지 한도보다 크면 한도 바로 위에서 충돌한다.
  `psub`(금지 쪽 적극 요건이 더 좁음)는 특별 규정 우선 읽기의 전제다.
- `sub_clash_all`: 금지 쪽 대상이 허용 쪽 대상에 포함되고 허용 최대가 금지 한도보다 크면, 금지 쪽 대상의 **모든**
  사람에게 한도 바로 위 시간에서 충돌한다. 우선순위(특별 규정 우선) 없이는 피할 수 없는 충돌이라는 뜻이다.
- 생성 코드는 증인 사람 `w`와 시간 `h`에서 `clashAt a c w h = true`를 `decide`로 닫는다.

시간 단위는 분이다.
-/
namespace KLawC.Hours

/-- 나이 구간 [lo, hi). `hi = none`이면 위로 열림. -/
structure AgeIv where
  lo : Nat
  hi : Option Nat
  deriving DecidableEq, Repr, Inhabited

def AgeIv.mem (i : AgeIv) (a : Nat) : Bool :=
  decide (i.lo ≤ a) && (match i.hi with | some h => decide (a < h) | none => true)

/-- `i ⊆ j`. -/
def AgeIv.sub (i j : AgeIv) : Bool :=
  decide (j.lo ≤ i.lo) && (match j.hi with
    | none => true
    | some hj => match i.hi with | some hi => decide (hi ≤ hj) | none => false)

/-- 겹치지 않는다. -/
def AgeIv.disj (i j : AgeIv) : Bool :=
  (match i.hi with | some h => decide (h ≤ j.lo) | none => false) ||
  (match j.hi with | some h => decide (h ≤ i.lo) | none => false)

theorem AgeIv.sub_mem (i j : AgeIv) (h : i.sub j = true) (a : Nat) (ha : i.mem a = true) : j.mem a = true := by
  cases hi : i.hi <;> cases hj : j.hi <;>
    simp_all [AgeIv.sub, AgeIv.mem] <;> omega

theorem AgeIv.disj_mem (i j : AgeIv) (h : i.disj j = true) (a : Nat) : ¬ (i.mem a = true ∧ j.mem a = true) := by
  intro ⟨h1, h2⟩
  cases hi : i.hi <;> cases hj : j.hi <;> simp_all [AgeIv.disj, AgeIv.mem] <;> omega

structure Person where
  age : Nat
  atoms : List Nat
  deriving DecidableEq, Repr, Inhabited

structure Scope where
  age : AgeIv
  /-- 모두 갖춰야 하는 원자 -/
  atoms : List Nat
  /-- 이 나이면 제외 -/
  exAges : List AgeIv
  /-- 이 원자가 있으면 제외 -/
  exAtoms : List Nat
  deriving DecidableEq, Repr, Inhabited

def Scope.mem (s : Scope) (p : Person) : Bool :=
  s.age.mem p.age && s.atoms.all (fun x => p.atoms.contains x) &&
    !(s.exAges.any (fun e => e.mem p.age)) && !(s.exAtoms.any (fun x => p.atoms.contains x))

/-- `s ⊆ g`: 나이 구간 포함, `g`가 요구하는 원자를 `s`도 요구, `g`의 제외는 `s`도 제외하거나 `s`의 나이 구간과 겹치지 않는다. -/
def Scope.sub (s g : Scope) : Bool :=
  s.age.sub g.age && g.atoms.all (fun x => s.atoms.contains x) &&
    g.exAges.all (fun e => s.exAges.contains e || s.age.disj e) &&
    g.exAtoms.all (fun x => s.exAtoms.contains x)

theorem sub_sound (s g : Scope) (h : s.sub g = true) : ∀ p, s.mem p = true → g.mem p = true := by
  intro p hp
  simp only [Scope.sub, Scope.mem, Bool.and_eq_true, Bool.not_eq_true', List.all_eq_true,
    List.any_eq_false, Bool.or_eq_true, List.contains_iff_mem] at h hp ⊢
  obtain ⟨⟨⟨ha, hat⟩, hea⟩, hex⟩ := h
  obtain ⟨⟨⟨pa, pat⟩, pea⟩, pex⟩ := hp
  refine ⟨⟨⟨AgeIv.sub_mem _ _ ha _ pa, fun x hx => pat x (hat x hx)⟩, ?_⟩, ?_⟩
  · intro e he
    rcases hea e he with hc | hd
    · exact pea e hc
    · intro hm
      exact AgeIv.disj_mem _ _ hd _ ⟨pa, hm⟩
  · intro x hx
    exact pex x (hex x hx)

/-- 적극 요건의 포함: 나이 구간 포함과 `g`가 요구하는 원자를 `s`도 요구 (`g`의 제외는 보지 않는다).
제외는 `g`의 대상을 줄일 뿐이므로, 두 범위에 함께 드는 사람에게는 `s`가 더 좁은 요건을 정한 규정이다. -/
def Scope.psub (s g : Scope) : Bool :=
  s.age.sub g.age && g.atoms.all (fun x => s.atoms.contains x)

/-- `sub`이면 `psub`. -/
theorem psub_of_sub (s g : Scope) (h : s.sub g = true) : s.psub g = true := by
  simp only [Scope.sub, Scope.psub, Bool.and_eq_true] at h ⊢
  exact h.1.1

/-- 서로소: 나이 구간이 겹치지 않거나, 한쪽 나이 구간 전체가 다른 쪽의 제외 나이에 들거나, 한쪽이 요구하는 원자를
다른 쪽이 제외한다. -/
def Scope.disj (a b : Scope) : Bool :=
  a.age.disj b.age ||
  b.exAges.any (fun e => a.age.sub e) || a.exAges.any (fun e => b.age.sub e) ||
  b.exAtoms.any (fun x => a.atoms.contains x) || a.exAtoms.any (fun x => b.atoms.contains x)

theorem disj_sound (a b : Scope) (h : a.disj b = true) : ∀ p, ¬ (a.mem p = true ∧ b.mem p = true) := by
  intro p ⟨ha, hb⟩
  simp only [Scope.mem, Bool.and_eq_true, Bool.not_eq_true', List.all_eq_true,
    List.any_eq_false, List.contains_iff_mem] at ha hb
  obtain ⟨⟨⟨aa, aat⟩, aea⟩, aex⟩ := ha
  obtain ⟨⟨⟨ba, bat⟩, bea⟩, bex⟩ := hb
  simp only [Scope.disj, Bool.or_eq_true, List.any_eq_true, List.contains_iff_mem] at h
  rcases h with (((h | ⟨e, he, hs⟩) | ⟨e, he, hs⟩) | ⟨x, hx, hm⟩) | ⟨x, hx, hm⟩
  · exact AgeIv.disj_mem _ _ h _ ⟨aa, ba⟩
  · have := bea e he; rw [AgeIv.sub_mem _ _ hs _ aa] at this; exact absurd this (by decide)
  · have := aea e he; rw [AgeIv.sub_mem _ _ hs _ ba] at this; exact absurd this (by decide)
  · exact bex x hx (aat x hm)
  · exact aex x hx (bat x hm)

inductive Period where
  | day | week | year
  deriving DecidableEq, Repr, Inhabited

inductive Qty where
  /-- 그 기간의 근로시간 전체 -/
  | total
  /-- 법정 기준을 넘는 시간외 부분 -/
  | over
  deriving DecidableEq, Repr, Inhabited

/-- 연장 한도 합: 하나라도 `none`(위로 열림)이면 `none`. -/
def extSum : List (Option Nat) → Option Nat
  | [] => some 0
  | none :: _ => none
  | some x :: rest => (extSum rest).map (x + ·)

/-- 허용: `scope`에게 `period` 동안 `base + exts`까지. `qty = over`이면 `base`는 0이고 연장 부분만 센다. -/
structure Allow where
  scope : Scope
  period : Period
  qty : Qty
  base : Nat
  exts : List (Option Nat)
  deriving DecidableEq, Repr, Inhabited

def Allow.limit (a : Allow) : Option Nat := (extSum a.exts).map (a.base + ·)

def Allow.permits (a : Allow) (p : Person) (h : Nat) : Bool :=
  a.scope.mem p && (match a.limit with | some l => decide (h ≤ l) | none => true)

/-- 금지: `scope`에게 `period` 동안 `limit`를 넘는 양을 금지. -/
structure Cap where
  scope : Scope
  period : Period
  qty : Qty
  limit : Nat
  deriving DecidableEq, Repr, Inhabited

def Cap.forbids (c : Cap) (p : Person) (h : Nat) : Bool := c.scope.mem p && decide (c.limit < h)

/-- 같은 기간·같은 양에서 사람 `p`, 양 `h`를 `a`는 허용하고 `c`는 금지한다. -/
def clashAt (a : Allow) (c : Cap) (p : Person) (h : Nat) : Bool :=
  decide (a.period = c.period) && decide (a.qty = c.qty) && a.permits p h && c.forbids p h

theorem no_clash_of_disj (a : Allow) (c : Cap) (h : a.scope.disj c.scope = true) :
    ∀ p n, clashAt a c p n = false := by
  intro p n
  cases hc : clashAt a c p n
  · rfl
  · simp only [clashAt, Allow.permits, Cap.forbids, Bool.and_eq_true] at hc
    exact absurd ⟨hc.1.2.1, hc.2.1⟩ (disj_sound _ _ h p)

theorem no_clash_of_le (a : Allow) (c : Cap) (l : Nat) (hl : a.limit = some l) (hle : l ≤ c.limit) :
    ∀ p n, clashAt a c p n = false := by
  intro p n
  cases hc : clashAt a c p n
  · rfl
  · simp only [clashAt, Allow.permits, Cap.forbids, hl, Bool.and_eq_true, decide_eq_true_eq] at hc
    omega

/-- 금지 쪽 대상이 허용 쪽 대상에 포함되고, 기간·양이 같고, 허용 최대가 금지 한도보다 크면(또는 위로 열리면),
금지 쪽 대상의 모든 사람에게 한도 바로 위 양에서 충돌한다. -/
theorem sub_clash_all (a : Allow) (c : Cap) (hs : c.scope.sub a.scope = true)
    (hp : a.period = c.period) (hq : a.qty = c.qty)
    (hl : match a.limit with | some l => c.limit < l | none => True) :
    ∀ p, c.scope.mem p = true → clashAt a c p (c.limit + 1) = true := by
  intro p hm
  have ha := sub_sound _ _ hs p hm
  simp only [clashAt, Allow.permits, Cap.forbids, hp, hq, ha, hm, decide_true, Bool.true_and,
    Nat.lt_succ_self, Bool.and_true]
  cases h : a.limit with
  | none => rfl
  | some l => rw [h] at hl; simp only [decide_eq_true_eq]; omega

/-- 두 범위에 함께 드는 사람이면, 기간·양이 같고 허용 최대가 금지 한도보다 클 때 한도 바로 위 양에서 충돌한다.
`psub c.scope a.scope`(금지 쪽 요건이 더 좁음)와 함께 쓰면 특별 규정 우선 읽기의 전제가 된다. -/
theorem clash_on_meet (a : Allow) (c : Cap) (hp : a.period = c.period) (hq : a.qty = c.qty)
    (hl : match a.limit with | some l => c.limit < l | none => True) :
    ∀ p, a.scope.mem p = true → c.scope.mem p = true → clashAt a c p (c.limit + 1) = true := by
  intro p ha hm
  simp only [clashAt, Allow.permits, Cap.forbids, hp, hq, ha, hm, decide_true, Bool.true_and,
    Nat.lt_succ_self, Bool.and_true]
  cases h : a.limit with
  | none => rfl
  | some l => rw [h] at hl; simp only [decide_eq_true_eq]; omega

end KLawC.Hours
