/-!
# 공소시효 표 (#210)

형사소송법 제249조제1항처럼 "장기 N년 이상의 징역 또는 금고에 해당하는 범죄에는 M년" 꼴의 호를 늘어놓은 표.
생성기는 원문의 각 호를 `Row` 로 읽어 표를 만들고, 이 파일의 정리를 적용만 한다.

- 형 `Pen` 은 종류와 장기(개월)다. 기간 표의 호는 종류와 장기만 본다(벌금 다액은 보지 않는다).
- 호 하나는 묶음(`Group`) 여럿이다. 묶음은 "장기 N년 이상의(미만의)" 수식 하나와 형 종류 나열이다.
- 수식이 나열 전부에 걸리는지(`dist = true`), 장기가 있는 형에만 걸리는지(`dist = false`)는 원문이 정하지 않는다
  ("장기10년 이상의 자격정지 또는 벌금"). 고르지 않고 `dist` 를 매개변수로 남긴다.
- 호끼리 겹칠 수 있다(제4호 "장기 10년 미만", 제5호 "장기 5년 미만"). `periods` 는 문자 그대로 맞는 호의 기간 전부,
  `spec` 은 맞는 호 가운데 다른 맞는 호에 모두 포함되는 호(가장 좁은 호, 특별 우선)의 기간이다.

"모든 형에서"라는 주장은 장기를 표의 가장 큰 경계 `M` 에서 자른 형으로 줄인다(`fits_clip`).
잘린 형은 유한하므로 `allPens M` 을 `decide` 로 훑으면 모든 형에 대한 정리가 된다(`forall_of_all`).
-/
namespace KLawC.Limitation

/-- 형의 종류. 형법 제41조의 순서에 무기와 유기를 나눴다. -/
inductive Kind where
  | death | lifeImp | lifeConf | imp | conf | qualLoss | qualSusp | fine | detention | petty | confisc
  deriving DecidableEq, Repr

def Kind.all : List Kind :=
  [.death, .lifeImp, .lifeConf, .imp, .conf, .qualLoss, .qualSusp, .fine, .detention, .petty, .confisc]

theorem Kind.mem_all (k : Kind) : k ∈ Kind.all := by cases k <;> simp [Kind.all]

/-- 장기가 있는 형: 유기징역, 유기금고, 자격정지, 구류. -/
def Kind.hasTerm : Kind → Bool
  | .imp | .conf | .qualSusp | .detention => true
  | _ => false

/-- 형 하나. `hi` 는 장기(개월)이고 장기가 없는 형에서는 쓰지 않는다. 구류(30일 미만)는 0개월로 둔다. -/
structure Pen where
  kind : Kind
  hi : Nat
  deriving DecidableEq, Repr

/-- 장기에 거는 수식. -/
inductive Bound where
  | none
  | ge (n : Nat)
  | lt (n : Nat)
  deriving DecidableEq, Repr

def Bound.holds : Bound → Nat → Bool
  | .none, _ => true
  | .ge n, m => decide (n ≤ m)
  | .lt n, m => decide (m < n)

/-- 수식의 경계값(수식이 없으면 0). -/
def Bound.lim : Bound → Nat
  | .none => 0
  | .ge n => n
  | .lt n => n

def Bound.isNone : Bound → Bool
  | .none => true
  | _ => false

/-- 호 안의 묶음 하나: 수식 하나와 형 종류 나열. -/
structure Group where
  bound : Bound
  kinds : List Kind
  deriving DecidableEq, Repr

/-- 호 하나: 묶음 여럿과 기간(년). -/
structure Row where
  groups : List Group
  years : Nat
  deriving DecidableEq, Repr

abbrev Table := List Row

/-- 묶음이 형에 맞는가. 수식이 있을 때 장기가 없는 형은, `dist = true` 이면 맞지 않고 `dist = false` 이면 수식 없이 맞는다. -/
def Group.fits (dist : Bool) (g : Group) (p : Pen) : Bool :=
  g.kinds.contains p.kind &&
    (g.bound.isNone || (if p.kind.hasTerm then g.bound.holds p.hi else !dist))

def Row.fits (dist : Bool) (r : Row) (p : Pen) : Bool := r.groups.any (fun g => g.fits dist p)

/-- 문자 그대로 맞는 호의 기간 전부(호 순서). -/
def periods (dist : Bool) (t : Table) (p : Pen) : List Nat :=
  (t.filter (fun r => r.fits dist p)).map (·.years)

/-- 장기를 `M` 에서 자른 형. -/
def clip (M : Nat) (p : Pen) : Pen := ⟨p.kind, min p.hi M⟩

/-- 장기를 `M` 이하로 자른 형 전부. -/
def allPens (M : Nat) : List Pen :=
  Kind.all.flatMap (fun k => (List.range (M + 1)).map (fun h => ⟨k, h⟩))

theorem clip_mem (M : Nat) (p : Pen) : clip M p ∈ allPens M := by
  simp only [allPens, clip, List.mem_flatMap, List.mem_map, List.mem_range]
  exact ⟨p.kind, Kind.mem_all _, min p.hi M, by omega, rfl⟩

/-- 표의 모든 경계가 `M` 이하다. -/
def Table.bounded (M : Nat) (t : Table) : Bool :=
  t.all (fun r => r.groups.all (fun g => decide (g.bound.lim ≤ M)))

theorem Bound.holds_clip (b : Bound) (M m : Nat) (h : b.lim ≤ M) : b.holds (min m M) = b.holds m := by
  cases b with
  | none => rfl
  | ge n => simp only [Bound.holds, Bound.lim] at h ⊢; by_cases hm : m ≤ M <;> simp [Nat.min_def, hm] <;> omega
  | lt n => simp only [Bound.holds, Bound.lim] at h ⊢; by_cases hm : m ≤ M <;> simp [Nat.min_def, hm] <;> omega

theorem Group.fits_clip (dist : Bool) (g : Group) (M : Nat) (p : Pen) (h : g.bound.lim ≤ M) :
    g.fits dist (clip M p) = g.fits dist p := by
  simp only [Group.fits, clip, Bound.holds_clip g.bound M p.hi h]

theorem any_congr' {α} (xs : List α) (f g : α → Bool) (h : ∀ x ∈ xs, f x = g x) : xs.any f = xs.any g := by
  induction xs with
  | nil => rfl
  | cons x xs ih =>
    simp only [List.any_cons]
    rw [h x (by simp), ih (fun y hy => h y (by simp [hy]))]

theorem Row.fits_clip (dist : Bool) (r : Row) (M : Nat) (p : Pen)
    (h : r.groups.all (fun g => decide (g.bound.lim ≤ M)) = true) :
    r.fits dist (clip M p) = r.fits dist p := by
  simp only [Row.fits]
  apply any_congr'
  intro g hg
  have := List.all_eq_true.mp h g hg
  exact Group.fits_clip dist g M p (by simpa using this)

/-- 경계가 `M` 이하인 표에서 형을 `M` 에서 잘라도 맞는 호는 같다. -/
theorem fits_clip (dist : Bool) (t : Table) (M : Nat) (hb : t.bounded M = true) (p : Pen) :
    ∀ r ∈ t, r.fits dist (clip M p) = r.fits dist p := by
  intro r hr
  exact Row.fits_clip dist r M p (List.all_eq_true.mp hb r hr)

theorem filter_congr' {α} (xs : List α) (f g : α → Bool) (h : ∀ x ∈ xs, f x = g x) :
    xs.filter f = xs.filter g := by
  induction xs with
  | nil => rfl
  | cons x xs ih =>
    simp only [List.filter_cons]
    rw [h x (by simp), ih (fun y hy => h y (by simp [hy]))]

theorem periods_clip (dist : Bool) (t : Table) (M : Nat) (hb : t.bounded M = true) (p : Pen) :
    periods dist t (clip M p) = periods dist t p := by
  simp only [periods]
  rw [filter_congr' t _ _ (fits_clip dist t M hb p)]

/-- 종류 `k` 의 형 가운데 묶음 `g` 에 맞는 것은 모두 묶음 `h` 에도 맞는가: 장기를 `M` 이하로 자른 것 전부로 본다.
포함은 종류마다 본다. "장기10년 이상의 자격정지 또는 벌금"은 자격정지에서는 "장기 5년 이상의 자격정지"보다 좁지만
벌금은 그쪽에 없기 때문이다. -/
def incl (dist : Bool) (M : Nat) (k : Kind) (g h : Group) : Bool :=
  (List.range (M + 1)).all (fun hi => !g.fits dist ⟨k, hi⟩ || h.fits dist ⟨k, hi⟩)

/-- `incl` 이 참이면 경계가 `M` 이하인 두 묶음에서 종류 `k` 의 모든 형에 대해 포함이 성립한다. -/
theorem incl_sound (dist : Bool) (M : Nat) (k : Kind) (g h : Group) (hg : g.bound.lim ≤ M) (hh : h.bound.lim ≤ M)
    (hi : incl dist M k g h = true) : ∀ n, g.fits dist ⟨k, n⟩ = true → h.fits dist ⟨k, n⟩ = true := by
  intro n hp
  have := List.all_eq_true.mp hi (min n M) (by simp only [List.mem_range]; omega)
  have e1 := Group.fits_clip dist g M ⟨k, n⟩ hg
  have e2 := Group.fits_clip dist h M ⟨k, n⟩ hh
  simp only [clip] at e1 e2
  rw [e1, e2, hp] at this
  simpa using this

/-- 포함 관계 목록 `L`: `(k, g, h)` 는 "종류 `k` 의 형 가운데 묶음 `g` 에 맞는 것은 모두 묶음 `h` 에도 맞는다".
생성 코드가 표마다 미리 계산해 두고 `InclRel.sound` 로 커널에 확인받는다(형마다 `incl` 을 다시 계산하지 않기 위해서다). -/
abbrev InclRel := List (Kind × Group × Group)

def InclRel.le (L : InclRel) (k : Kind) (g h : Group) : Bool := g == h || L.contains (k, g, h)

/-- 목록의 모든 쌍이 경계 `M` 이하이고 `incl` 을 지키면 `le` 는 포함 관계다. -/
theorem InclRel.sound (dist : Bool) (M : Nat) (L : InclRel)
    (hL : L.all (fun q => decide (q.2.1.bound.lim ≤ M) && decide (q.2.2.bound.lim ≤ M) && incl dist M q.1 q.2.1 q.2.2) = true)
    (k : Kind) (g h : Group) (hgh : L.le k g h = true) :
    ∀ n, g.fits dist ⟨k, n⟩ = true → h.fits dist ⟨k, n⟩ = true := by
  intro n hp
  simp only [InclRel.le, Bool.or_eq_true, beq_iff_eq] at hgh
  rcases hgh with e | e
  · subst e; exact hp
  · have hq := List.all_eq_true.mp hL (k, g, h) (by simpa using e)
    simp only [Bool.and_eq_true, decide_eq_true_eq] at hq
    exact incl_sound dist M k g h hq.1.1 hq.1.2 hq.2 n hp

/-- 형에 맞는 호의 첫 묶음. -/
def Row.hit (dist : Bool) (r : Row) (p : Pen) : Option Group := r.groups.find? (fun g => g.fits dist p)

/-- 두 호의 경계 후보점(0 과 양쪽 묶음 경계값) 전체에서 포함을 확인해 호 합집합 포함(`a ⊆ b`)을 판정한다 (#607). -/
def Row.incl (dist : Bool) (k : Kind) (a b : Row) : Bool :=
  let pts := 0 :: (a.groups.map (·.bound.lim) ++ b.groups.map (·.bound.lim))
  pts.all (fun hi => !a.fits dist ⟨k, hi⟩ || b.fits dist ⟨k, hi⟩)

/-- 맞는 호 가운데, 호 전체(묶음 합집합)가 다른 맞는 호에 모두 포함되는 첫 호의 기간(가장 좁은 호, 특별 우선). -/
def spec (_L : InclRel) (dist : Bool) (t : Table) (p : Pen) : Option Nat :=
  let ms := t.filter (fun r => r.fits dist p)
  (ms.find? (fun a => ms.all (fun b => Row.incl dist p.kind a b))).map (·.years)

theorem find?_congr' {α} (xs : List α) (f g : α → Bool) (h : ∀ x ∈ xs, f x = g x) : xs.find? f = xs.find? g := by
  induction xs with
  | nil => rfl
  | cons x xs ih =>
    simp only [List.find?_cons]
    rw [h x (by simp), ih (fun y hy => h y (by simp [hy]))]

theorem Row.hit_clip (dist : Bool) (r : Row) (M : Nat) (p : Pen)
    (h : r.groups.all (fun g => decide (g.bound.lim ≤ M)) = true) :
    r.hit dist (clip M p) = r.hit dist p :=
  find?_congr' _ _ _ (fun g hg => Group.fits_clip dist g M p (by simpa using List.all_eq_true.mp h g hg))

theorem filterMap_congr' {α β} (xs : List α) (f g : α → Option β) (h : ∀ x ∈ xs, f x = g x) :
    xs.filterMap f = xs.filterMap g := by
  induction xs with
  | nil => rfl
  | cons x xs ih =>
    simp only [List.filterMap_cons]
    rw [h x (by simp), ih (fun y hy => h y (by simp [hy]))]

theorem spec_clip (L : InclRel) (dist : Bool) (t : Table) (M : Nat) (hb : t.bounded M = true) (p : Pen) :
    spec L dist t (clip M p) = spec L dist t p := by
  simp only [spec]
  rw [filter_congr' t _ _ (fits_clip dist t M hb p)]
  simp only [clip]

/-- 형에 대한 판정 `f` 가 자르기에 변하지 않으면, 잘린 형 전부에서 참인 것으로 모든 형에서 참이다. -/
theorem forall_of_all (M : Nat) (f : Pen → Bool) (hf : ∀ p, f (clip M p) = f p)
    (h : (allPens M).all f = true) : ∀ p, f p = true := by
  intro p
  rw [← hf p]
  exact List.all_eq_true.mp h _ (clip_mem M p)

/-- 맞는 호가 있으면 가장 좁은 호가 있다. -/
def specDefined (L : InclRel) (dist : Bool) (t : Table) (p : Pen) : Bool :=
  (periods dist t p).isEmpty || (spec L dist t p).isSome

/-- 맞는 호가 하나도 없다. -/
def uncovered (dist : Bool) (t : Table) (p : Pen) : Bool := (periods dist t p).isEmpty

/-- 두 표가 형마다 같은 기간 목록과 같은 가장 좁은 호의 기간을 준다. -/
def sameAs (L K : InclRel) (dist : Bool) (t u : Table) (p : Pen) : Bool :=
  periods dist t p == periods dist u p && spec L dist t p == spec K dist u p

/-- 경계가 `M` 이하인 표에서 맞는 호가 있으면 가장 좁은 호가 늘 있다. 생성 코드는 `h` 를 `decide` 로 닫는다. -/
theorem specDefined_all (L : InclRel) (dist : Bool) (M : Nat) (t : Table) (hb : t.bounded M = true)
    (h : (allPens M).all (specDefined L dist t) = true) : ∀ p, specDefined L dist t p = true :=
  forall_of_all M _ (fun p => by simp only [specDefined, periods_clip dist t M hb, spec_clip L dist t M hb]) h

/-- 두 표가 모든 형에서 같은 값을 준다. -/
theorem sameAs_all (L K : InclRel) (dist : Bool) (M : Nat) (t u : Table) (ht : t.bounded M = true)
    (hu : u.bounded M = true) (h : (allPens M).all (sameAs L K dist t u) = true) :
    ∀ p, sameAs L K dist t u p = true :=
  forall_of_all M _ (fun p => by
    simp only [sameAs, periods_clip dist t M ht, periods_clip dist u M hu, spec_clip L dist t M ht,
      spec_clip K dist u M hu]) h

/-- 표가 어떤 형도 덮지 못하는 종류: 그 종류의 모든 형에서 맞는 호가 없다. -/
theorem uncovered_kind (dist : Bool) (M : Nat) (t : Table) (hb : t.bounded M = true) (k : Kind)
    (h : (allPens M).all (fun p => p.kind != k || uncovered dist t p) = true) :
    ∀ hi, uncovered dist t ⟨k, hi⟩ = true := by
  intro hi
  have := forall_of_all M (fun p => p.kind != k || uncovered dist t p)
    (fun p => by
      show (p.kind != k || (periods dist t (clip M p)).isEmpty) = _
      rw [periods_clip dist t M hb]; rfl) h ⟨k, hi⟩
  simpa using this

/-- 형법 제41조·제50조의 경중: `a` 가 `b` 보다 무겁거나 같다. -- REVIEW: #210
종류는 제41조 순서(사형, 징역, 금고, 자격상실, 자격정지, 벌금, 구류, 과료, 몰수)이고 무기가 유기보다 앞선다.
제50조제1항 단서: 무기금고는 유기징역보다 무겁고, 유기금고의 장기가 유기징역의 장기보다 길면 유기금고가 무겁다.
제50조제2항: 같은 종류는 장기가 긴 것이 무겁다(다액은 이 표에서 보지 않는다). -/
def Kind.rank : Kind → Nat
  | .death => 0 | .lifeImp => 1 | .lifeConf => 2 | .imp => 3 | .conf => 3 | .qualLoss => 4
  | .qualSusp => 5 | .fine => 6 | .detention => 7 | .petty => 8 | .confisc => 9

def heavierEq (a b : Pen) : Bool :=
  if a.kind.rank != b.kind.rank then decide (a.kind.rank < b.kind.rank)
  else if a.kind.hasTerm then
    (decide (b.hi < a.hi) || (a.hi == b.hi && (a.kind == .imp || b.kind != .imp)))
  else true

/-- 두 개 이상의 형에서 가장 무거운 형(형사소송법 제250조). 같은 무게면 앞의 것. -/
def heaviest : List Pen → Option Pen
  | [] => none
  | p :: ps => some (ps.foldl (fun a b => if heavierEq a b then a else b) p)

/-- 법정형 나열의 공소시효: 가장 무거운 형의 가장 좁은 호. -/
def crime (L : InclRel) (dist : Bool) (t : Table) (ps : List Pen) : Option Nat :=
  (heaviest ps).bind (spec L dist t)

example : heaviest [⟨.imp, 36⟩, ⟨.fine, 0⟩] = some ⟨.imp, 36⟩ := by decide
example : heaviest [⟨.imp, 24⟩, ⟨.conf, 36⟩] = some ⟨.conf, 36⟩ := by decide
example : heaviest [⟨.imp, 36⟩, ⟨.conf, 36⟩] = some ⟨.imp, 36⟩ := by decide
example : heaviest [⟨.imp, 600⟩, ⟨.lifeConf, 0⟩] = some ⟨.lifeConf, 0⟩ := by decide

-- 묶음 순서가 달라도 호 합집합이 같으면 가장 좁은 호 판정(`spec`)이 달라지지 않는다 (#607).
example :
    let g180 : Group := ⟨.ge 180, [.imp]⟩
    let g120 : Group := ⟨.ge 120, [.imp]⟩
    let g240 : Group := ⟨.ge 240, [.imp]⟩
    let L : InclRel := [(.imp, g180, g120), (.imp, g240, g180), (.imp, g240, g120)]
    let t1 : Table := [⟨[g180], 25⟩, ⟨[g120, g240], 15⟩]
    let t2 : Table := [⟨[g180], 25⟩, ⟨[g240, g120], 15⟩]
    spec L false t1 ⟨.imp, 240⟩ = some 25 ∧ spec L false t2 ⟨.imp, 240⟩ = some 25 := by decide

end KLawC.Limitation
