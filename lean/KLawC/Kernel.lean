/-!
# 구조 커널 (손으로 씀). 조문 번호는 자연수: 제3조의2 = 3002.
조문은 번호로 정렬된 균형 이진 탐색 트리에 담는다. 인용 확인은 O(log A).
명세(Ref.spec)는 전체 목록 검사이고, 빠른 검사(Ref.ok)가 명세를 함의한다는 것을 Ref.ok_sound 로 증명한다.
-/
namespace KLawC
structure Art where
  code : Nat
  live : Bool
  paras : List Nat
  items : List (Nat × Nat)
  deriving Repr, DecidableEq

/-- 조문 번호로 정렬된 이진 탐색 트리. 찾기는 O(log A). -/
inductive ATree where
  | leaf
  | node (l : ATree) (a : Art) (r : ATree)
  deriving Repr

def ATree.find? : ATree → Nat → Option Art
  | .leaf, _ => none
  | .node l a r, c => if c < a.code then l.find? c else if a.code < c then r.find? c else some a

def ATree.toList : ATree → List Art
  | .leaf => []
  | .node l a r => l.toList ++ a :: r.toList

structure Law where
  id : Nat
  tree : ATree
  /-- 트리에 못 넣은 같은 번호의 나머지 사본 -/
  dups : List Art := []

def Law.arts (l : Law) : List Art := l.tree.toList ++ l.dups
def Law.has (l : Law) (a : Nat) : Bool := l.arts.any (·.code == a)
def Law.live (l : Law) (a : Nat) : Bool := l.arts.any (fun x => x.code == a && x.live)
def Law.hasPara (l : Law) (a p : Nat) : Bool := l.arts.any (fun x => x.code == a && x.paras.contains p)
def Law.hasItem (l : Law) (a p i : Nat) : Bool := l.arts.any (fun x => x.code == a && x.items.contains (p, i))
def Law.count (l : Law) (a : Nat) : Nat := (l.arts.filter (·.code == a)).length

structure Ref where
  src : Law
  srcArt : Nat
  dst : Law
  art : Nat
  para : Nat := 0
  item : Nat := 0

/-- 명세: 목록 전체를 본다 (느림). -/
def Ref.spec (r : Ref) : Bool :=
  r.src.has r.srcArt && r.dst.live r.art &&
  (r.para == 0 || r.dst.hasPara r.art r.para) &&
  (r.item == 0 || r.para == 0 || r.dst.hasItem r.art r.para r.item)

def artOk (x : Art) (r : Ref) : Bool :=
  x.live && (r.para == 0 || x.paras.contains r.para) && (r.item == 0 || r.para == 0 || x.items.contains (r.para, r.item))

/-- 빠른 길: 트리에서 찾은 사본 하나로 확인. 실패하면 명세로 (커널은 앞이 true 면 뒤를 계산하지 않는다). -/
def Ref.ok (r : Ref) : Bool :=
  (match r.src.tree.find? r.srcArt, r.dst.tree.find? r.art with
   | some s, some x => s.code == r.srcArt && x.code == r.art && artOk x r
   | _, _ => false) || r.spec

theorem ATree.find_mem : ∀ (t : ATree) (c : Nat) (x : Art), t.find? c = some x → x ∈ t.toList := by
  intro t; induction t with
  | leaf => intro c x h; simp [ATree.find?] at h
  | node l a r ihl ihr =>
    intro c x h
    simp only [ATree.find?] at h
    split at h
    · simp [ATree.toList, ihl c x h]
    · split at h
      · simp [ATree.toList, ihr c x h]
      · simp at h; subst h; simp [ATree.toList]

theorem ATree.find_code : ∀ (t : ATree) (c : Nat) (x : Art), t.find? c = some x → x.code = c := by
  intro t; induction t with
  | leaf => intro c x h; simp [ATree.find?] at h
  | node l a r ihl ihr =>
    intro c x h
    simp only [ATree.find?] at h
    split at h
    · exact ihl c x h
    · split at h
      · exact ihr c x h
      · simp at h; subst h; omega

/-- 빠른 길은 명세를 함의한다 (건전성): 트리 탐색으로 확인한 인용은 전체 목록 명세로도 참이다. -/
theorem Ref.ok_sound (r : Ref) (h : r.ok = true) : r.spec = true := by
  unfold Ref.ok at h
  rcases Bool.or_eq_true_iff.mp h with h | h
  · split at h
    · rename_i s x hs hx
      have ms := ATree.find_mem _ _ _ hs
      have mx := ATree.find_mem _ _ _ hx
      have cs := ATree.find_code _ _ _ hs
      have cx := ATree.find_code _ _ _ hx
      simp only [artOk, Bool.and_eq_true] at h
      obtain ⟨⟨_, _⟩, ⟨hl, hp⟩, hi⟩ := h
      have hasS : r.src.has r.srcArt = true := by
        simp only [Law.has, Law.arts, List.any_eq_true, List.mem_append]
        exact ⟨s, Or.inl ms, by simp [cs]⟩
      have liveX : r.dst.live r.art = true := by
        simp only [Law.live, Law.arts, List.any_eq_true, List.mem_append]
        exact ⟨x, Or.inl mx, by simp [cx, hl]⟩
      have paraX : (r.para == 0 || r.dst.hasPara r.art r.para) = true := by
        cases e : (r.para == 0)
        · rw [e] at hp
          simp only [Bool.false_or] at hp ⊢
          simp only [Law.hasPara, Law.arts, List.any_eq_true, List.mem_append]
          exact ⟨x, Or.inl mx, by simp only [cx, beq_self_eq_true, Bool.true_and]; exact hp⟩
        · rfl
      have itemX : (r.item == 0 || r.para == 0 || r.dst.hasItem r.art r.para r.item) = true := by
        cases e : (r.item == 0 || r.para == 0)
        · rw [e] at hi
          simp only [Bool.false_or] at hi ⊢
          simp only [Law.hasItem, Law.arts, List.any_eq_true, List.mem_append]
          exact ⟨x, Or.inl mx, by simp only [cx, beq_self_eq_true, Bool.true_and]; exact hi⟩
        · simp
      simp [Ref.spec, hasS, liveX, paraX, itemX]
    · simp at h
  · exact h

def mkRefs (src dst : Law) (xs : List (Nat × Nat × Nat × Nat)) : List Ref :=
  xs.map fun (s, a, p, i) => Ref.mk src s dst a p i

end KLawC
