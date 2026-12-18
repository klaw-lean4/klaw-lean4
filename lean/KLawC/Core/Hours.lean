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

/-- 빈 나이 구간: `hi ≤ lo` 이면 드는 나이가 없다. -/
def AgeIv.isEmpty (i : AgeIv) : Bool :=
  match i.hi with | some h => decide (h ≤ i.lo) | none => false

/-- `i ⊆ j`. 빈 구간은 어떤 구간에도 포함된다 (#771). -/
def AgeIv.sub (i j : AgeIv) : Bool :=
  i.isEmpty || (decide (j.lo ≤ i.lo) && (match j.hi with
    | none => true
    | some hj => match i.hi with | some hi => decide (hi ≤ hj) | none => false))

/-- 겹치지 않는다. 빈 구간은 어떤 구간과도 겹치지 않는다 (#771). -/
def AgeIv.disj (i j : AgeIv) : Bool :=
  i.isEmpty || j.isEmpty ||
  (match i.hi with | some h => decide (h ≤ j.lo) | none => false) ||
  (match j.hi with | some h => decide (h ≤ i.lo) | none => false)

/-- 두 나이 구간의 교집합. -/
def AgeIv.inter (i j : AgeIv) : AgeIv :=
  ⟨max i.lo j.lo, match i.hi, j.hi with
    | some a, some b => some (min a b)
    | some a, none => some a
    | none, some b => some b
    | none, none => none⟩

/-- `cur`를 덮는 첫 구간. -/
def AgeIv.findCover : List AgeIv → Nat → Option AgeIv
  | [], _ => none
  | e :: es, cur => match e.mem cur with
    | true => some e
    | false => AgeIv.findCover es cur

theorem AgeIv.findCover_spec {es : List AgeIv} {cur : Nat} {e : AgeIv}
    (h : AgeIv.findCover es cur = some e) : e ∈ es ∧ e.mem cur = true := by
  induction es with
  | nil => simp [AgeIv.findCover] at h
  | cons f fs ih =>
    simp only [AgeIv.findCover] at h
    cases hf : f.mem cur with
    | true =>
      rw [hf] at h
      injection h with h
      subst h
      exact ⟨by simp, hf⟩
    | false =>
      rw [hf] at h
      obtain ⟨hm, hmem⟩ := ih h
      exact ⟨List.mem_cons_of_mem f hm, hmem⟩

/-- frontier sweep 본체: `cur`를 덮는 구간을 찾아 그 끝으로 점프한다.
점프마다 끝이 `cur`보다 큰 서로 다른 구간을 소모하므로 `fuel = es.length + 1`이면 충분하고,
호출 수는 제외 구간 수에 대해 지수가 아니라 최대 제곱이다. -/
def AgeIv.coversGo : Nat → List AgeIv → Nat → Option Nat → Bool
  | 0, _, cur, hi => match hi with | some h => decide (h ≤ cur) | none => false
  | fuel + 1, es, cur, hi =>
    if (match hi with | some h => decide (h ≤ cur) | none => false) then true
    else match AgeIv.findCover es cur with
      | none => false
      | some e => match e.hi with
        | none => true
        | some eh => AgeIv.coversGo fuel es eh hi

/-- 구간 목록의 합집합이 `i` 를 덮는가. 제외 구간이 여럿이어도 부분 제외를 합쳐 본다 (#771). -/
def AgeIv.covers (es : List AgeIv) (i : AgeIv) : Bool :=
  AgeIv.coversGo (es.length + 1) es i.lo i.hi

theorem AgeIv.sub_mem (i j : AgeIv) (h : i.sub j = true) (a : Nat) (ha : i.mem a = true) : j.mem a = true := by
  cases hi : i.hi <;> cases hj : j.hi <;>
    simp_all [AgeIv.sub, AgeIv.isEmpty, AgeIv.mem] <;> omega

theorem AgeIv.disj_mem (i j : AgeIv) (h : i.disj j = true) (a : Nat) : ¬ (i.mem a = true ∧ j.mem a = true) := by
  intro ⟨h1, h2⟩
  cases hi : i.hi <;> cases hj : j.hi <;> simp_all [AgeIv.disj, AgeIv.isEmpty, AgeIv.mem] <;> omega

theorem AgeIv.inter_mem (i j : AgeIv) (a : Nat) :
    (i.inter j).mem a = true ↔ i.mem a = true ∧ j.mem a = true := by
  cases hi : i.hi <;> cases hj : j.hi <;>
    simp [AgeIv.inter, AgeIv.mem, hi, hj] <;> omega

/-- sweep이 `[cur, hi)`를 덮으면 그 안의 나이는 구간 중 하나에 든다. -/
theorem AgeIv.coversGo_sound : ∀ (fuel : Nat) (es : List AgeIv) (cur : Nat) (hi : Option Nat) (a : Nat),
    AgeIv.coversGo fuel es cur hi = true → cur ≤ a →
    (match hi with | some h => a < h | none => True) →
    ∃ e ∈ es, e.mem a = true
  | 0, es, cur, hi, a, h, hcur, hhi => by
    cases hi with
    | none => simp [AgeIv.coversGo] at h
    | some hh =>
      simp only [AgeIv.coversGo, decide_eq_true_eq] at h
      omega
  | fuel + 1, es, cur, hi, a, h, hcur, hhi => by
    simp only [AgeIv.coversGo] at h
    cases hdone : (match hi with | some hh => decide (hh ≤ cur) | none => false) with
    | true =>
      cases hi with
      | none => simp at hdone
      | some hh =>
        simp only [decide_eq_true_eq] at hdone
        omega
    | false =>
      simp only [hdone, Bool.false_eq_true, ite_false] at h
      cases hfind : AgeIv.findCover es cur with
      | none => rw [hfind] at h; simp at h
      | some e =>
        rw [hfind] at h
        obtain ⟨he_mem, he_cur⟩ := AgeIv.findCover_spec hfind
        have he_lo : e.lo ≤ cur := by
          simp only [AgeIv.mem, Bool.and_eq_true, decide_eq_true_eq] at he_cur
          exact he_cur.1
        cases heh : e.hi with
        | none =>
          simp only [heh] at h
          refine ⟨e, he_mem, ?_⟩
          simp only [AgeIv.mem, heh, Bool.and_eq_true, decide_eq_true_eq]
          exact ⟨by omega, trivial⟩
        | some eh =>
          simp only [heh] at h
          by_cases ha_eh : a < eh
          · refine ⟨e, he_mem, ?_⟩
            simp only [AgeIv.mem, heh, Bool.and_eq_true, decide_eq_true_eq]
            exact ⟨by omega, ha_eh⟩
          · exact AgeIv.coversGo_sound fuel es eh hi a h (by omega) hhi

/-- 덮는 구간 목록에 들면 그중 하나에 든다. -/
theorem AgeIv.covers_sound (es : List AgeIv) (i : AgeIv) (a : Nat)
    (h : AgeIv.covers es i = true) (ha : i.mem a = true) : ∃ e ∈ es, e.mem a = true := by
  simp only [AgeIv.mem, Bool.and_eq_true, decide_eq_true_eq] at ha
  exact AgeIv.coversGo_sound (es.length + 1) es i.lo i.hi a h ha.1
    (by cases hhi : i.hi <;> simp_all)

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

/-- 대상이 비었는가: 나이 구간이 제외 구간들의 합집합에 덮이거나, 요구 원자를 스스로 제외한다. -/
def Scope.isEmpty (s : Scope) : Bool :=
  AgeIv.covers s.exAges s.age || s.atoms.any (fun x => s.exAtoms.contains x)

theorem Scope.not_mem_of_isEmpty (s : Scope) (h : s.isEmpty = true) :
    ∀ p, s.mem p = false := by
  intro p
  cases hm : s.mem p with
  | false => rfl
  | true =>
    exfalso
    simp only [Scope.mem, Bool.and_eq_true, Bool.not_eq_true', List.all_eq_true,
      List.any_eq_false, List.contains_iff_mem] at hm
    obtain ⟨⟨⟨pa, pat⟩, pea⟩, pex⟩ := hm
    simp only [Scope.isEmpty, Bool.or_eq_true, List.any_eq_true, List.contains_iff_mem] at h
    rcases h with hcov | ⟨x, hx, hxe⟩
    · obtain ⟨e, he, hem⟩ := AgeIv.covers_sound s.exAges s.age p.age hcov pa
      exact pea e he hem
    · exact pex x hxe (pat x hx)

/-- `s ⊆ g`: `s`가 비었거나, 나이 구간 포함, `g`가 요구하는 원자를 `s`도 요구,
`g`의 제외 나이와 `s` 나이의 교집합이 `s` 제외 구간들의 합집합에 덮임, `g`의 제외 원자를 `s`도 제외 (#771).
거짓은 포함이 아니라는 뜻이 아니라 이 판정으로 확정하지 못했다는 뜻일 수 있다. -/
def Scope.sub (s g : Scope) : Bool :=
  s.isEmpty || (s.age.sub g.age && g.atoms.all (fun x => s.atoms.contains x) &&
    g.exAges.all (fun e => AgeIv.covers s.exAges (s.age.inter e)) &&
    g.exAtoms.all (fun x => s.exAtoms.contains x))

theorem sub_sound (s g : Scope) (h : s.sub g = true) : ∀ p, s.mem p = true → g.mem p = true := by
  intro p hp
  simp only [Scope.sub, Bool.or_eq_true] at h
  rcases h with hempty | h
  · rw [Scope.not_mem_of_isEmpty s hempty p] at hp; exact absurd hp (by decide)
  · simp only [Scope.mem, Bool.and_eq_true, Bool.not_eq_true', List.all_eq_true,
      List.any_eq_false, List.contains_iff_mem] at h hp ⊢
    obtain ⟨⟨⟨ha, hat⟩, hea⟩, hex⟩ := h
    obtain ⟨⟨⟨pa, pat⟩, pea⟩, pex⟩ := hp
    refine ⟨⟨⟨AgeIv.sub_mem _ _ ha _ pa, fun x hx => pat x (hat x hx)⟩, ?_⟩, ?_⟩
    · intro e he hm
      have hinter : (s.age.inter e).mem p.age = true :=
        (AgeIv.inter_mem s.age e p.age).mpr ⟨pa, hm⟩
      obtain ⟨f, hf, hfm⟩ := AgeIv.covers_sound s.exAges _ p.age (hea e he) hinter
      exact pea f hf hfm
    · intro x hx
      exact pex x (hex x hx)

/-- 적극 요건의 포함: `s`가 비었거나, 나이 구간 포함과 `g`가 요구하는 원자를 `s`도 요구 (`g`의 제외는 보지 않는다).
제외는 `g`의 대상을 줄일 뿐이므로, 두 범위에 함께 드는 사람에게는 `s`가 더 좁은 요건을 정한 규정이다. -/
def Scope.psub (s g : Scope) : Bool :=
  s.isEmpty || (s.age.sub g.age && g.atoms.all (fun x => s.atoms.contains x))

/-- `sub`이면 `psub`. -/
theorem psub_of_sub (s g : Scope) (h : s.sub g = true) : s.psub g = true := by
  simp only [Scope.sub, Scope.psub, Bool.or_eq_true, Bool.and_eq_true] at h ⊢
  rcases h with hempty | h
  · exact Or.inl hempty
  · exact Or.inr h.1.1

/-- 서로소: 한쪽이 비었거나, 나이 교집합이 양쪽 제외 구간 합집합에 덮이거나,
요구 원자 합집합과 제외 원자 합집합이 겹친다 (#771).
거짓은 서로소가 아니라는 뜻이 아니라 이 판정으로 확정하지 못했다는 뜻일 수 있다. -/
def Scope.disj (a b : Scope) : Bool :=
  a.isEmpty || b.isEmpty ||
  AgeIv.covers (a.exAges ++ b.exAges) (a.age.inter b.age) ||
  (a.atoms ++ b.atoms).any (fun x => (a.exAtoms ++ b.exAtoms).contains x)

theorem disj_sound (a b : Scope) (h : a.disj b = true) : ∀ p, ¬ (a.mem p = true ∧ b.mem p = true) := by
  intro p ⟨ha, hb⟩
  simp only [Scope.disj, Bool.or_eq_true, List.any_eq_true, List.contains_iff_mem,
    List.mem_append] at h
  rcases h with ((hempty | hempty) | hcov) | ⟨x, hx, hxe⟩
  · rw [Scope.not_mem_of_isEmpty a hempty p] at ha; exact absurd ha (by decide)
  · rw [Scope.not_mem_of_isEmpty b hempty p] at hb; exact absurd hb (by decide)
  · simp only [Scope.mem, Bool.and_eq_true, Bool.not_eq_true', List.all_eq_true,
      List.any_eq_false] at ha hb
    obtain ⟨⟨⟨aa, _⟩, aea⟩, _⟩ := ha
    obtain ⟨⟨⟨ba, _⟩, bea⟩, _⟩ := hb
    have hinter : (a.age.inter b.age).mem p.age = true :=
      (AgeIv.inter_mem a.age b.age p.age).mpr ⟨aa, ba⟩
    obtain ⟨e, he, hem⟩ := AgeIv.covers_sound (a.exAges ++ b.exAges) _ p.age hcov hinter
    rw [List.mem_append] at he
    rcases he with he | he
    · exact aea e he hem
    · exact bea e he hem
  · simp only [Scope.mem, Bool.and_eq_true, Bool.not_eq_true', List.all_eq_true,
      List.any_eq_false, List.contains_iff_mem] at ha hb
    obtain ⟨⟨⟨_, aat⟩, _⟩, aex⟩ := ha
    obtain ⟨⟨⟨_, bat⟩, _⟩, bex⟩ := hb
    rcases hx with hx | hx <;> rcases hxe with hxe | hxe
    · exact aex x hxe (aat x hx)
    · exact bex x hxe (aat x hx)
    · exact aex x hxe (bat x hx)
    · exact bex x hxe (bat x hx)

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

/-- 인코딩이 바른가: `qty = over`이면 `base`는 0이어야 한다 (#771). -/
def Allow.wf (a : Allow) : Bool := !(a.qty == .over) || decide (a.base == 0)

def Allow.permits (a : Allow) (p : Person) (h : Nat) : Bool :=
  a.wf && a.scope.mem p && (match a.limit with | some l => decide (h ≤ l) | none => true)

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
    exact absurd ⟨hc.1.2.1.2, hc.2.1⟩ (disj_sound _ _ h p)

theorem no_clash_of_le (a : Allow) (c : Cap) (l : Nat) (hl : a.limit = some l) (hle : l ≤ c.limit) :
    ∀ p n, clashAt a c p n = false := by
  intro p n
  cases hc : clashAt a c p n
  · rfl
  · simp only [clashAt, Allow.permits, Cap.forbids, hl, Bool.and_eq_true, decide_eq_true_eq] at hc
    omega

/-- 금지 쪽 대상이 허용 쪽 대상에 포함되고, 기간·양이 같고, 허용 최대가 금지 한도보다 크면(또는 위로 열리면),
금지 쪽 대상의 모든 사람에게 한도 바로 위 양에서 충돌한다. -/
theorem sub_clash_all (a : Allow) (c : Cap) (hwf : a.wf = true) (hs : c.scope.sub a.scope = true)
    (hp : a.period = c.period) (hq : a.qty = c.qty)
    (hl : match a.limit with | some l => c.limit < l | none => True) :
    ∀ p, c.scope.mem p = true → clashAt a c p (c.limit + 1) = true := by
  intro p hm
  have ha := sub_sound _ _ hs p hm
  simp only [clashAt, Allow.permits, Cap.forbids, hp, hq, hwf, ha, hm, decide_true, Bool.true_and,
    Nat.lt_succ_self, Bool.and_true]
  cases h : a.limit with
  | none => rfl
  | some l => rw [h] at hl; simp only [decide_eq_true_eq]; omega

/-- 두 범위에 함께 드는 사람이면, 기간·양이 같고 허용 최대가 금지 한도보다 클 때 한도 바로 위 양에서 충돌한다.
`psub c.scope a.scope`(금지 쪽 요건이 더 좁음)와 함께 쓰면 특별 규정 우선 읽기의 전제가 된다. -/
theorem clash_on_meet (a : Allow) (c : Cap) (hwf : a.wf = true) (hp : a.period = c.period) (hq : a.qty = c.qty)
    (hl : match a.limit with | some l => c.limit < l | none => True) :
    ∀ p, a.scope.mem p = true → c.scope.mem p = true → clashAt a c p (c.limit + 1) = true := by
  intro p ha hm
  simp only [clashAt, Allow.permits, Cap.forbids, hp, hq, hwf, ha, hm, decide_true, Bool.true_and,
    Nat.lt_succ_self, Bool.and_true]
  cases h : a.limit with
  | none => rfl
  | some l => rw [h] at hl; simp only [decide_eq_true_eq]; omega

-- 빈 나이 구간·부분 제외 포함/서로소·`over` 인코딩 (#771).
example : AgeIv.sub ⟨10, some 10⟩ ⟨0, some 5⟩ = true := by decide
example :
    let s : Scope := ⟨⟨0, some 15⟩, [], [⟨10, some 15⟩], []⟩
    let g : Scope := ⟨⟨0, some 15⟩, [], [⟨10, some 20⟩], []⟩
    Scope.sub s g = true := by decide
example :
    let a : Scope := ⟨⟨0, some 20⟩, [], [⟨10, some 20⟩], []⟩
    let b : Scope := ⟨⟨10, some 30⟩, [], [], []⟩
    Scope.disj a b = true := by decide
example :
    let a : Allow := ⟨⟨⟨0, none⟩, [], [], []⟩, .week, .over, 100, [some 12]⟩
    a.wf = false ∧ a.permits ⟨20, []⟩ 112 = false := by decide
-- 제외 구간이 많아도 sweep으로 덮음·틈을 가린다 (역순 30개 구간이 [0, 30)을 덮음).
example :
    AgeIv.covers ((List.range 30).reverse.map (fun k => (⟨k, some (k + 1)⟩ : AgeIv)))
      ⟨0, some 30⟩ = true := by decide
example :
    AgeIv.covers ((List.range 30).reverse.map (fun k => (⟨k, some (k + 1)⟩ : AgeIv)))
      ⟨0, some 31⟩ = false := by decide

end KLawC.Hours
