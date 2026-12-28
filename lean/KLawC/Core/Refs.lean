/-!
# 구조 커널 (손으로 씀). 조문 번호는 자연수: 제3조의2 = 3002.
조문은 번호로 정렬된 균형 이진 탐색 트리에 담는다. 인용 확인은 O(log A).
명세(Ref.spec)는 전체 목록 검사이고, 빠른 검사(Ref.ok)가 명세를 함의한다는 것을 Ref.ok_sound 로 증명한다.
-/
namespace KLawC
structure Art where
  code : Nat
  /-- 시행 중인 조인가. 삭제된 조와 시행 전(`future`) 조는 모두 거짓이다 (#840) -/
  live : Bool
  paras : List Nat
  /-- (항, 호). 항 없이 조에 바로 달린 호의 항 번호는 0 -/
  items : List (Nat × Nat)
  /-- 같은 번호의 사본이 모두 삭제된 항 -/
  delParas : List Nat := []
  /-- (항, 호, 목). 목 번호는 가나다 순서 1, 2, 3 … -/
  moks : List (Nat × Nat × Nat) := []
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

def ATree.any (p : Art → Bool) : ATree → Bool
  | .leaf => false
  | .node l a r => l.any p || p a || r.any p

def ATree.countCode (c : Nat) : ATree → Nat
  | .leaf => 0
  | .node l a r => l.countCode c + (if a.code == c then 1 else 0) + r.countCode c

/-- 다형 튜플·리스트 메타변수와 타입클래스 탐색을 건너뛰는 단형 생성 보조자. -/
abbrev mkP2 (a b : Nat) : Nat × Nat := (a, b)
abbrev mkP3 (a b c : Nat) : Nat × Nat × Nat := (a, b, c)
abbrev mkR5 (s a p i m : Nat) : Nat × Nat × Nat × Nat × Nat := (s, a, p, i, m)
abbrev nilN : List Nat := []
abbrev nilP2 : List (Nat × Nat) := []
abbrev nilP3 : List (Nat × Nat × Nat) := []
abbrev nilA : List Art := []
abbrev nilR5 : List (Nat × Nat × Nat × Nat × Nat) := []
abbrev cN (a : Nat) (t : List Nat) : List Nat := a :: t
abbrev cP2 (a b : Nat) (t : List (Nat × Nat)) : List (Nat × Nat) := (a, b) :: t
abbrev cP3 (a b c : Nat) (t : List (Nat × Nat × Nat)) : List (Nat × Nat × Nat) := (a, b, c) :: t
abbrev cA (a : Art) (t : List Art) : List Art := a :: t
abbrev cR5 (s a p i m : Nat) (t : List (Nat × Nat × Nat × Nat × Nat)) : List (Nat × Nat × Nat × Nat × Nat) := (s, a, p, i, m) :: t
abbrev appN (a b : List Nat) : List Nat := a ++ b
abbrev appP2 (a b : List (Nat × Nat)) : List (Nat × Nat) := a ++ b
abbrev appP3 (a b : List (Nat × Nat × Nat)) : List (Nat × Nat × Nat) := a ++ b
abbrev appA (a b : List Art) : List Art := a ++ b
abbrev appR5 (a b : List (Nat × Nat × Nat × Nat × Nat)) : List (Nat × Nat × Nat × Nat × Nat) := a ++ b

structure Law where
  id : Nat
  tree : ATree
  /-- 트리에 못 넣은 같은 번호의 나머지 사본 -/
  dups : List Art := []
  /-- (구분, 번호): 구분 1 = 별표, 2 = 별지·서식. 번호 = 번호 × 1000 + 가지번호 -/
  annexes : List (Nat × Nat) := []

def Law.arts (l : Law) : List Art := l.tree.toList ++ l.dups
def Law.anyArt (l : Law) (p : Art → Bool) : Bool := l.tree.any p || l.dups.any p
def Law.anyCode (l : Law) (a : Nat) (p : Art → Bool) : Bool :=
  (match l.tree.find? a with
   | some x => x.code == a && p x
   | none => false) || l.anyArt (fun x => x.code == a && p x)

def Law.has (l : Law) (a : Nat) : Bool := l.anyCode a (fun _ => true)
def Law.live (l : Law) (a : Nat) : Bool := l.anyCode a (·.live)
/-- 삭제 여부를 따지지 않고 살아 있는 조문 사본에 제p항 번호가 있는가 (없는 항과 삭제된 항을 가를 때 쓴다). -/
def Law.hasPara (l : Law) (a p : Nat) : Bool := l.anyCode a (fun x => x.live && x.paras.contains p)
def Law.livePara (l : Law) (a p : Nat) : Bool :=
  l.anyCode a (fun x => x.live && x.paras.contains p && !x.delParas.contains p)
def Law.hasItem (l : Law) (a p i : Nat) : Bool :=
  l.anyCode a (fun x => x.live && (p == 0 || x.paras.contains p) && !x.delParas.contains p && x.items.contains (p, i))
def Law.hasMok (l : Law) (a p i m : Nat) : Bool :=
  l.anyCode a (fun x =>
    x.live && (p == 0 || x.paras.contains p) && !x.delParas.contains p &&
      (i == 0 || x.items.contains (p, i)) && x.moks.contains (p, i, m))
/-- 살아 있는 사본에서, 항 번호를 따지지 않고 살아 있는 항에 호가 있는가 (항 없이 조에 달린 호를 인용할 때). -/
def Law.hasItemAny (l : Law) (a i : Nat) : Bool :=
  l.anyCode a (fun x => x.live && x.items.any (fun t => (t.1 == 0 || x.paras.contains t.1) && !x.delParas.contains t.1 && t.2 == i))
def Law.hasMokAny (l : Law) (a i m : Nat) : Bool :=
  l.anyCode a (fun x =>
    x.live && x.moks.any (fun t =>
      (t.1 == 0 || x.paras.contains t.1) && !x.delParas.contains t.1 &&
        (t.2.1 == 0 || x.items.contains (t.1, t.2.1)) && t.2.1 == i && t.2.2 == m))
def Law.hasAnnex (l : Law) (k c : Nat) : Bool := l.annexes.contains (k, c)
def Law.count (l : Law) (a : Nat) : Nat := l.tree.countCode a + (l.dups.filter (·.code == a)).length

structure Ref where
  src : Law
  srcArt : Nat
  dst : Law
  art : Nat
  para : Nat := 0
  item : Nat := 0
  mok : Nat := 0

/-- 조문 사본 하나가 인용을 만족하는가. 항이 없는 조(항 번호 0)의 호·목은 삭제되지 않은 어느 항에 있든 본다.
    목 인용(`r.mok != 0`)은 호 번호(`r.item != 0`)도 함께 맞아야 한다. -/
def Art.matches (x : Art) (r : Ref) : Bool :=
  x.code == r.art && x.live &&
  (r.para == 0 || (x.paras.contains r.para && !x.delParas.contains r.para)) &&
  (r.item == 0 ||
    (if r.para == 0 then x.items.any (fun t => (t.1 == 0 || x.paras.contains t.1) && !x.delParas.contains t.1 && t.2 == r.item)
     else x.paras.contains r.para && !x.delParas.contains r.para && x.items.contains (r.para, r.item))) &&
  (r.mok == 0 ||
    (r.item != 0 &&
     (if r.para == 0 then x.moks.any (fun t =>
        (t.1 == 0 || x.paras.contains t.1) && !x.delParas.contains t.1 &&
          x.items.contains (t.1, r.item) && t.2.1 == r.item && t.2.2 == r.mok)
      else x.paras.contains r.para && !x.delParas.contains r.para &&
        x.items.contains (r.para, r.item) && x.moks.contains (r.para, r.item, r.mok))))

/-- 명세: 발신 조문이 살아 있고 사본 목록 중 인용을 만족하는 사본이 있다 (느림). -/
def Ref.spec (r : Ref) : Bool :=
  r.src.live r.srcArt && r.dst.arts.any (fun x => x.matches r)

/-- 빠른 길: 트리에서 찾은 사본 하나로 확인. 실패하면 명세로 (커널은 앞이 true 면 뒤를 계산하지 않는다). -/
def Ref.ok (r : Ref) : Bool :=
  (match r.src.tree.find? r.srcArt, r.dst.tree.find? r.art with
   | some s, some x => s.code == r.srcArt && s.live && x.matches r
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
      have mx := ATree.find_mem _ _ _ hx
      have cs := ATree.find_code _ _ _ hs
      simp only [Bool.and_eq_true, beq_iff_eq] at h
      obtain ⟨⟨_, hsl⟩, hm⟩ := h
      have hasS : r.src.live r.srcArt = true := by
        simp only [Law.live, Law.anyCode, hs, cs, hsl, beq_self_eq_true, Bool.and_self, Bool.true_or]
      have anyX : r.dst.arts.any (fun x => x.matches r) = true := by
        simp only [Law.arts, List.any_eq_true, List.mem_append]
        exact ⟨x, Or.inl mx, hm⟩
      simp [Ref.spec, hasS, anyX]
    · simp at h
  · exact h

def mkRefs (src dst : Law) (xs : List (Nat × Nat × Nat × Nat × Nat)) : List Ref :=
  xs.map fun (s, a, p, i, m) => Ref.mk src s dst a p i m

/-!
## 정렬-병합 단일 패스 인용 검증 및 청크 묶음 정리 (`#456` Track `GPU-D`)

수신 조문 번호 오름차순으로 정렬된 인용 튜플 목록을 `ATree` 위에서 분할-병합 단일 패스로 검사하여
불필요한 서브트리를 `O(1)` 에 건너뛰고(`O(k log(1 + N/k))`), 연속된 발신 조문 생존 확인을 캐시하며,
청크 단위 묶음 정리(`checkRefChunk_sound`)로 `Refs/R00..R11.lean` 의 개별 선언 수를 감축한다.
-/

abbrev toRef (src dst : Law) (t : Nat × Nat × Nat × Nat × Nat) : Ref :=
  Ref.mk src t.1 dst t.2.1 t.2.2.1 t.2.2.2.1 t.2.2.2.2

def Law.liveFast (l : Law) (a : Nat) : Bool :=
  (match l.tree.find? a with
   | some s => s.code == a && s.live
   | none => false) || l.live a

theorem Law.liveFast_sound (l : Law) (a : Nat) (h : l.liveFast a = true) : l.live a = true := by
  unfold Law.liveFast at h
  rcases Bool.or_eq_true_iff.mp h with h | h
  · split at h
    · rename_i s hs
      have cs := ATree.find_code _ _ _ hs
      simp only [Bool.and_eq_true, beq_iff_eq] at h
      obtain ⟨_, hsl⟩ := h
      simp [Law.live, Law.anyCode, hs, cs, hsl]
    · simp at h
  · exact h

/-- 현재 트리 노드 `x` 이하의 조문 번호를 가진 정렬 인용 접두사를 단일 패스로 소비한다 (구조적 재귀). -/
def consumeAtArt (src dst : Law) (x : Art) :
    Nat → Bool → List (Nat × Nat × Nat × Nat × Nat) →
    Option (Nat × Bool × List (Nat × Nat × Nat × Nat × Nat))
  | ps, pok, [] => some (ps, pok, [])
  | ps, pok, (s, a, p, i, m) :: rest =>
    let rf := Ref.mk src s dst a p i m
    if a < x.code then
      if rf.ok then consumeAtArt src dst x ps pok rest else none
    else if a == x.code then
      let sOk := (pok && ps == s) || src.liveFast s
      if sOk && x.matches rf then
        consumeAtArt src dst x s true rest
      else if rf.ok then
        consumeAtArt src dst x ps pok rest
      else
        none
    else
      some (ps, pok, (s, a, p, i, m) :: rest)

theorem consumeAtArt_sound (src dst : Law) (x : Art) (hx : x ∈ dst.arts) :
    ∀ (rs : List (Nat × Nat × Nat × Nat × Nat)) (ps : Nat) (pok : Bool)
      (ps' : Nat) (pok' : Bool) (rem : List (Nat × Nat × Nat × Nat × Nat)),
      (pok = true → src.live ps = true) →
      consumeAtArt src dst x ps pok rs = some (ps', pok', rem) →
      (pok' = true → src.live ps' = true) ∧
      ((∀ t ∈ rem, (toRef src dst t).spec = true) →
       (∀ t ∈ rs, (toRef src dst t).spec = true))
  | [], ps, pok, ps', pok', rem, hpok, hrun => by
    simp [consumeAtArt] at hrun
    rcases hrun with ⟨rfl, rfl, rfl⟩
    exact ⟨hpok, id⟩
  | (s, a, p, i, m) :: rest, ps, pok, ps', pok', rem, hpok, hrun => by
    simp only [consumeAtArt] at hrun
    split at hrun
    · split at hrun
      · rename_i hok
        have ⟨hpok', hcont⟩ := consumeAtArt_sound src dst x hx rest ps pok ps' pok' rem hpok hrun
        refine ⟨hpok', fun hrem t ht => ?_⟩
        rcases List.mem_cons.mp ht with rfl | hrest
        · exact Ref.ok_sound _ hok
        · exact hcont hrem t hrest
      · simp at hrun
    · split at hrun
      · split at hrun
        · rename_i hsx
          simp only [Bool.and_eq_true] at hsx
          obtain ⟨hsOk, hmatch⟩ := hsx
          have hliveS : src.live s = true := by
            rcases Bool.or_eq_true_iff.mp hsOk with hcache | hfast
            · simp only [Bool.and_eq_true, beq_iff_eq] at hcache
              obtain ⟨hp, hps⟩ := hcache
              subst hps
              exact hpok hp
            · exact Law.liveFast_sound src s hfast
          have hspecHead : (Ref.mk src s dst a p i m).spec = true := by
            have anyX : dst.arts.any (fun y => y.matches (Ref.mk src s dst a p i m)) = true :=
              List.any_eq_true.mpr ⟨x, hx, hmatch⟩
            simp [Ref.spec, hliveS, anyX]
          have ⟨hpok', hcont⟩ :=
            consumeAtArt_sound src dst x hx rest s true ps' pok' rem (fun _ => hliveS) hrun
          refine ⟨hpok', fun hrem t ht => ?_⟩
          rcases List.mem_cons.mp ht with rfl | hrest
          · exact hspecHead
          · exact hcont hrem t hrest
        · split at hrun
          · rename_i hok
            have ⟨hpok', hcont⟩ := consumeAtArt_sound src dst x hx rest ps pok ps' pok' rem hpok hrun
            refine ⟨hpok', fun hrem t ht => ?_⟩
            rcases List.mem_cons.mp ht with rfl | hrest
            · exact Ref.ok_sound _ hok
            · exact hcont hrem t hrest
          · simp at hrun
      · simp at hrun
        rcases hrun with ⟨rfl, rfl, rfl⟩
        exact ⟨hpok, id⟩

/-- `ATree` 와 정렬된 인용 목록을 동시 순회하는 분할-병합 검사기 (구조적 재귀). -/
def mergeTree (src dst : Law) :
    ATree → Nat → Bool → List (Nat × Nat × Nat × Nat × Nat) →
    Option (Nat × Bool × List (Nat × Nat × Nat × Nat × Nat))
  | .leaf, ps, pok, rs => some (ps, pok, rs)
  | .node _ _ _, ps, pok, [] => some (ps, pok, [])
  | .node l x r, ps, pok, (s0, a0, p0, i0, m0) :: rest0 =>
    let rs0 := (s0, a0, p0, i0, m0) :: rest0
    let afterL := if a0 < x.code then mergeTree src dst l ps pok rs0 else some (ps, pok, rs0)
    match afterL with
    | none => none
    | some (ps1, pok1, rs1) =>
      match consumeAtArt src dst x ps1 pok1 rs1 with
      | none => none
      | some (ps2, pok2, []) => some (ps2, pok2, [])
      | some (ps2, pok2, t2 :: rest2) => mergeTree src dst r ps2 pok2 (t2 :: rest2)

theorem mergeTree_sound (src dst : Law) :
    ∀ (tr : ATree) (_hsub : ∀ y ∈ tr.toList, y ∈ dst.arts)
      (ps : Nat) (pok : Bool) (rs : List (Nat × Nat × Nat × Nat × Nat))
      (ps' : Nat) (pok' : Bool) (rem : List (Nat × Nat × Nat × Nat × Nat)),
      (pok = true → src.live ps = true) →
      mergeTree src dst tr ps pok rs = some (ps', pok', rem) →
      (pok' = true → src.live ps' = true) ∧
      ((∀ t ∈ rem, (toRef src dst t).spec = true) →
       (∀ t ∈ rs, (toRef src dst t).spec = true))
  | .leaf, _, ps, pok, rs, ps', pok', rem, hpok, hrun => by
    simp [mergeTree] at hrun
    rcases hrun with ⟨rfl, rfl, rfl⟩
    exact ⟨hpok, id⟩
  | .node _ _ _, _, ps, pok, [], ps', pok', rem, hpok, hrun => by
    simp [mergeTree] at hrun
    rcases hrun with ⟨rfl, rfl, rfl⟩
    exact ⟨hpok, id⟩
  | .node l x r, hsub, ps, pok, (s0, a0, p0, i0, m0) :: rest0, ps', pok', rem, hpok, hrun => by
    simp only [mergeTree] at hrun
    have hsubL : ∀ y ∈ l.toList, y ∈ dst.arts := fun y hy =>
      hsub y (by simp [ATree.toList, hy])
    have hx : x ∈ dst.arts := hsub x (by simp [ATree.toList])
    have hsubR : ∀ y ∈ r.toList, y ∈ dst.arts := fun y hy =>
      hsub y (by simp [ATree.toList, hy])
    generalize hAL :
      (if a0 < x.code then mergeTree src dst l ps pok ((s0, a0, p0, i0, m0) :: rest0)
       else some (ps, pok, (s0, a0, p0, i0, m0) :: rest0)) = afterL at hrun
    have hStepL :
        ∀ ps1 pok1 rs1, afterL = some (ps1, pok1, rs1) →
          (pok1 = true → src.live ps1 = true) ∧
          ((∀ t ∈ rs1, (toRef src dst t).spec = true) →
           (∀ t ∈ (s0, a0, p0, i0, m0) :: rest0, (toRef src dst t).spec = true)) := by
      intro ps1 pok1 rs1 hEq
      rw [← hAL] at hEq
      split at hEq
      · exact mergeTree_sound src dst l hsubL ps pok _ ps1 pok1 rs1 hpok hEq
      · simp at hEq
        rcases hEq with ⟨rfl, rfl, rfl⟩
        exact ⟨hpok, id⟩
    cases afterL with
    | none => simp at hrun
    | some trip1 =>
      rcases trip1 with ⟨ps1, pok1, rs1⟩
      have ⟨hpok1, hcont1⟩ := hStepL ps1 pok1 rs1 rfl
      simp only at hrun
      generalize hCA : consumeAtArt src dst x ps1 pok1 rs1 = ca at hrun
      cases ca with
      | none => simp at hrun
      | some trip2 =>
        rcases trip2 with ⟨ps2, pok2, rs2⟩
        have ⟨hpok2, hcont2⟩ := consumeAtArt_sound src dst x hx rs1 ps1 pok1 ps2 pok2 rs2 hpok1 hCA
        cases rs2 with
        | nil =>
          simp at hrun
          rcases hrun with ⟨rfl, rfl, rfl⟩
          exact ⟨hpok2, fun hrem => hcont1 (hcont2 hrem)⟩
        | cons t2 rest2 =>
          simp only at hrun
          have ⟨hpok3, hcont3⟩ :=
            mergeTree_sound src dst r hsubR ps2 pok2 (t2 :: rest2) ps' pok' rem hpok2 hrun
          exact ⟨hpok3, fun hrem => hcont1 (hcont2 (hcont3 hrem))⟩

/-- 단일 `(src, dst)` 법령 쌍의 정렬된 인용 튜플 목록을 정렬-병합 단일 패스로 검사한다. -/
def checkRefsSorted (src dst : Law) (rs : List (Nat × Nat × Nat × Nat × Nat)) : Bool :=
  match mergeTree src dst dst.tree 0 false rs with
  | some (_, _, rem) => rem.all (fun t => (toRef src dst t).ok)
  | none => false

theorem checkRefsSorted_sound (src dst : Law) (rs : List (Nat × Nat × Nat × Nat × Nat))
    (h : checkRefsSorted src dst rs = true) :
    ∀ r ∈ mkRefs src dst rs, r.spec = true := by
  simp only [checkRefsSorted] at h
  split at h
  · rename_i ps' pok' rem hmt
    have hsub : ∀ y ∈ dst.tree.toList, y ∈ dst.arts := fun y hy =>
      List.mem_append_left _ hy
    have ⟨_, hcont⟩ :=
      mergeTree_sound src dst dst.tree hsub 0 false rs ps' pok' rem (by intro h0; cases h0) hmt
    have hrem : ∀ t ∈ rem, (toRef src dst t).spec = true := fun t ht =>
      Ref.ok_sound _ ((List.all_eq_true.mp h) t ht)
    have hrs := hcont hrem
    intro r hr
    simp only [mkRefs, List.mem_map] at hr
    obtain ⟨t, ht, rfl⟩ := hr
    exact hrs t ht
  · simp at h

/-- 청크 묶음 검사용 `(발신 법령, 수신 법령, 정렬된 인용 목록)` 그룹. -/
structure RefGroup where
  src : Law
  dst : Law
  rs : List (Nat × Nat × Nat × Nat × Nat)

abbrev nilRG : List RefGroup := []
abbrev cRG (src dst : Law) (rs : List (Nat × Nat × Nat × Nat × Nat)) (t : List RefGroup) : List RefGroup :=
  RefGroup.mk src dst rs :: t
abbrev appRG (a b : List RefGroup) : List RefGroup := a ++ b

def RefGroup.ok (g : RefGroup) : Bool :=
  checkRefsSorted g.src g.dst g.rs

def checkRefChunk (gs : List RefGroup) : Bool :=
  gs.all RefGroup.ok

theorem RefGroup.ok_sound (g : RefGroup) (h : g.ok = true) :
    ∀ r ∈ mkRefs g.src g.dst g.rs, r.spec = true :=
  checkRefsSorted_sound g.src g.dst g.rs h

/-- 청크 내 모든 `(발신, 수신)` 법령 인용 그룹을 단일 `decide +kernel` 정리로 한꺼번에 검증하는 건전성 정리. -/
theorem checkRefChunk_sound (gs : List RefGroup) (h : checkRefChunk gs = true) :
    ∀ g ∈ gs, ∀ r ∈ mkRefs g.src g.dst g.rs, r.spec = true := by
  intro g hg r hr
  exact RefGroup.ok_sound g ((List.all_eq_true.mp h) g hg) r hr
-- 없는 항(p ∉ paras)에 달린 고아 호·목은 있는 것으로 판정하지 않는다 (#607).
example :
    let a : Art := ⟨1000, true, [1], [(2, 1000)], [], [(2, 1000, 1)]⟩
    let l : Law := ⟨1, .node .leaf a .leaf, [], []⟩
    l.hasItem 1000 2 1000 = false ∧ l.hasMok 1000 2 1000 1 = false ∧
      l.hasItemAny 1000 1000 = false ∧ l.hasMokAny 1000 1000 1 = false := by decide

end KLawC
