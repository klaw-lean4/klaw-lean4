/-!
# 규범 커널 (손으로 씀)
규범 = 양상 · 행위 · 조건 원자 · 예외 원자. 조건과 예외는 해석하지 않은 명제 원자(자연수 번호)다.
상황은 모든 원자의 진리값 배정이다. 두 규범이 같은 행위에 반대 양상을 주고 둘 다 적용되면 충돌이다.
-/
namespace KLawC.Deontic

inductive Mod | obl | perm | proh | nopower
  deriving DecidableEq, Repr

def opposed : Mod → Mod → Bool
  | .obl, .proh | .proh, .obl | .perm, .proh | .proh, .perm => true
  | .obl, .nopower | .nopower, .obl | .perm, .nopower | .nopower, .perm => true
  | _, _ => false

structure Norm where
  mod : Mod
  act : Nat
  /-- (원자, 부정 여부): 'X가 아닌 경우' 는 (X, true) -/
  conds : List (Nat × Bool)
  /-- 참이면 규범이 적용되지 않는 예외 원자 (단서 '그러하지 아니하다') -/
  excs : List Nat
  deriving Repr

/-- 상황 = 조건 원자들의 진리값. -/
abbrev Val := Nat → Bool

def lit (v : Val) (c : Nat × Bool) : Bool := if c.2 then !(v c.1) else v c.1

def Norm.applies (n : Norm) (v : Val) : Bool := n.conds.all (lit v) && !(n.excs.any v)

def clash (a b : Norm) (v : Val) : Bool := a.act == b.act && opposed a.mod b.mod && a.applies v && b.applies v

def Norm.atoms (n : Norm) : List Nat := n.conds.map (·.1) ++ n.excs

/-- 목록 T 의 원자만 참인 상황. -/
def ofList (T : List Nat) : Val := fun x => T.contains x

/-- 조건·예외가 없는 두 규범이 같은 행위에 반대 양상이면 모든 상황에서 충돌한다. -/
theorem clash_all (a b : Norm) (h1 : a.act = b.act) (h2 : opposed a.mod b.mod = true)
    (ha : a.conds = []) (hb : b.conds = []) (ea : a.excs = []) (eb : b.excs = []) :
    ∀ v, clash a b v = true := by
  intro v
  simp [clash, Norm.applies, h1, h2, ha, hb, ea, eb]

theorem all_congr_mem {α} (l : List α) (f g : α → Bool) (h : ∀ x ∈ l, f x = g x) : l.all f = l.all g := by
  induction l with
  | nil => rfl
  | cons y ys ih =>
    simp only [List.all_cons]
    rw [h y (by simp), ih (fun x hx => h x (by simp [hx]))]

theorem any_congr_mem {α} (l : List α) (f g : α → Bool) (h : ∀ x ∈ l, f x = g x) : l.any f = l.any g := by
  induction l with
  | nil => rfl
  | cons y ys ih =>
    simp only [List.any_cons]
    rw [h y (by simp), ih (fun x hx => h x (by simp [hx]))]

/-- 규범이 적용되는지는 자기 원자의 값에만 달려 있다. -/
theorem applies_congr (n : Norm) (v w : Val) (h : ∀ x ∈ n.atoms, v x = w x) :
    n.applies v = n.applies w := by
  have hc : n.conds.all (lit v) = n.conds.all (lit w) := by
    apply all_congr_mem
    intro c hc
    have : v c.1 = w c.1 := h _ (by simp only [Norm.atoms, List.mem_append, List.mem_map]; exact Or.inl ⟨c, hc, rfl⟩)
    simp [lit, this]
  have he : n.excs.any v = n.excs.any w := by
    apply any_congr_mem
    intro x hx
    exact h x (by simp [Norm.atoms, hx])
  simp only [Norm.applies, hc, he]

/-- A 의 모든 부분 목록 (= A 위의 모든 진리값 배정). -/
def subsets : List Nat → List (List Nat)
  | [] => [[]]
  | x :: xs => let r := subsets xs; r.map (x :: ·) ++ r

theorem filter_mem_subsets (v : Val) : ∀ A : List Nat, A.filter v ∈ subsets A
  | [] => by simp [subsets]
  | x :: xs => by
    have ih := filter_mem_subsets v xs
    cases hv : v x
    · simp [hv, subsets, ih]
    · simp [hv, subsets, ih]

/-- 무모순 인증서: A 위의 모든 진리값 배정에서 충돌이 없으면, 모든 상황에서 충돌이 없다.
    A 는 두 규범의 원자를 모두 포함해야 한다. 커널은 2^|A| 개 배정을 계산으로 확인한다. -/
theorem consistent_of_check (a b : Norm) (A : List Nat)
    (ha : (a.atoms.all fun x => A.contains x) = true) (hb : (b.atoms.all fun x => A.contains x) = true)
    (hc : (subsets A).all (fun T => !(clash a b (ofList T))) = true) :
    ∀ v, clash a b v = false := by
  intro v
  let T := A.filter v
  have hT : T ∈ subsets A := filter_mem_subsets v A
  have key : ∀ x ∈ A, v x = ofList T x := by
    intro x hx
    simp only [ofList, T]
    cases hv : v x <;> simp [List.mem_filter, hx, hv]
  have ha' : ∀ x ∈ a.atoms, x ∈ A := fun x hx => by
    have := List.all_eq_true.mp ha x hx; simpa using this
  have hb' : ∀ x ∈ b.atoms, x ∈ A := fun x hx => by
    have := List.all_eq_true.mp hb x hx; simpa using this
  have e1 : a.applies v = a.applies (ofList T) := applies_congr a _ _ (fun x hx => key x (ha' x hx))
  have e2 : b.applies v = b.applies (ofList T) := applies_congr b _ _ (fun x hx => key x (hb' x hx))
  have h := List.all_eq_true.mp hc T hT
  simp only [Bool.not_eq_true'] at h
  simp only [clash, e1, e2]
  exact h

end KLawC.Deontic
