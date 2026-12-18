/-!
# Earley 차트 인증서 검사

문장 파서(`ksem/_ksem_fast.c`, Rust 판 `rust/ksem-earley`)가 낸 Earley 차트를 커널이 다시 확인한다.
파서는 항목마다 **근거**(예측·읽기·완성 가운데 무엇으로 생겼는지, 앞선 어느 항목에서 왔는지)를
붙여 내고, `valid` 가 그 근거를 하나씩 맞춘다. `valid_sound` 는 한 번 증명해 둔 일반 정리이고,
생성 코드는 이 정리를 적용만 한다.

* 항목 `(k, ri, dot, org)` 의 뜻: 규칙 `ri` 의 우변 앞 `dot` 개가 어절 `[org, k)` 를 덮는다.
* `valid` 이고 시작 기호의 완성 항목 `(n, ri, |rhs|, 0)` 이 인증서에 있으면, 시작 기호가 문장 전체를
  덮는다(`Gen`). 파이썬·Rust 판이 "파싱됐다"고 한 판단이 이 정리로 후보에서 사실이 된다.

빠짐없음(파서가 놓친 읽기가 없음)은 닫힘 검사와 완전성 정리로 따로 다룬다(후속 작업).
-/
namespace KLawC.EarleyCert

structure Rule where
  lhs : Nat
  rhs : List Nat
  deriving DecidableEq, Repr

structure Gram where
  rules : List Rule
  /-- 기호 번호마다 비단말인지. -/
  nonterm : List Bool
  deriving Repr

def Gram.isNT (g : Gram) (s : Nat) : Bool := g.nonterm.getD s false

/-- 어절 격자: `lat[m]` 은 어절 `m` 의 품사(기호 번호) 후보. -/
abbrev Lat := List (List Nat)

mutual
/-- 기호 `s` 가 어절 `[i, j)` 를 덮는다. -/
inductive Gen (g : Gram) (lat : Lat) : Nat → Nat → Nat → Prop
  | term {s i : Nat} : g.isNT s = false → s ∈ lat.getD i [] → Gen g lat s i (i + 1)
  | rule {r : Rule} {i j : Nat} : r ∈ g.rules → GenSeq g lat r.rhs i j → Gen g lat r.lhs i j

/-- 기호 열이 어절 `[i, j)` 를 차례로 덮는다(오른쪽으로 늘이는 꼴: Earley 의 점 이동과 같다). -/
inductive GenSeq (g : Gram) (lat : Lat) : List Nat → Nat → Nat → Prop
  | nil {i : Nat} : GenSeq g lat [] i i
  | snoc {xs : List Nat} {s i k j : Nat} : GenSeq g lat xs i k → Gen g lat s k j → GenSeq g lat (xs ++ [s]) i j
end

structure Item where
  k : Nat
  ri : Nat
  dot : Nat
  org : Nat
  deriving DecidableEq, Repr

/-- 항목이 생긴 근거. 번호는 인증서 안에서 **앞선** 항목의 자리. -/
inductive Just where
  | pred
  | scan (p : Nat)
  | comp (p c : Nat)
  deriving DecidableEq, Repr

structure Entry where
  it : Item
  j : Just
  deriving DecidableEq, Repr

/-- 항목의 뜻. -/
def Sem (g : Gram) (lat : Lat) (it : Item) : Prop :=
  ∃ r, g.rules[it.ri]? = some r ∧ GenSeq g lat (r.rhs.take it.dot) it.org it.k

/-- `idx` 자리 항목의 근거가 맞는가. 참조는 모두 `idx` 보다 앞이어야 한다. -/
def okAt (g : Gram) (lat : Lat) (es : List Entry) (idx : Nat) : Bool :=
  match es[idx]? with
  | none => false
  | some e =>
    let it := e.it
    match g.rules[it.ri]? with
    | none => false
    | some r =>
      match e.j with
      | .pred => it.dot == 0 && it.k == it.org
      | .scan p =>
        match es[p]? with
        | none => false
        | some ep =>
          p < idx && ep.it.ri == it.ri && ep.it.org == it.org && ep.it.dot + 1 == it.dot &&
          ep.it.k + 1 == it.k &&
          (match r.rhs[ep.it.dot]? with
           | none => false
           | some s => !g.isNT s && (lat.getD ep.it.k []).contains s)
      | .comp p c =>
        match es[p]?, es[c]? with
        | some ep, some ec =>
          p < idx && c < idx && ep.it.ri == it.ri && ep.it.org == it.org && ep.it.dot + 1 == it.dot &&
          ec.it.org == ep.it.k && ec.it.k == it.k &&
          (match g.rules[ec.it.ri]? with
           | none => false
           | some rc => ec.it.dot == rc.rhs.length && r.rhs[ep.it.dot]? == some rc.lhs)
        | _, _ => false

/-- 인증서 전체 검사. -/
def valid (g : Gram) (lat : Lat) (es : List Entry) : Bool :=
  (List.range es.length).all (okAt g lat es)

theorem take_succ_of_getElem? {l : List Nat} {n s : Nat} (h : l[n]? = some s) :
    l.take (n + 1) = l.take n ++ [s] := by
  rw [List.take_add_one, h]; rfl

theorem rule_mem_of_getElem? {rs : List Rule} {i : Nat} {r : Rule} (h : rs[i]? = some r) : r ∈ rs := by
  rw [List.getElem?_eq_some_iff] at h
  obtain ⟨hi, rfl⟩ := h
  exact List.getElem_mem hi

/-- 건전성: 근거가 맞는 인증서의 항목은 모두 뜻대로 참이다. -/
theorem valid_sound (g : Gram) (lat : Lat) (es : List Entry) (hv : valid g lat es = true) :
    ∀ (idx : Nat) (e : Entry), es[idx]? = some e → Sem g lat e.it := by
  have hok : ∀ idx, idx < es.length → okAt g lat es idx = true := by
    intro idx hi
    have := List.all_eq_true.mp hv idx (List.mem_range.mpr hi)
    exact this
  intro idx
  induction idx using Nat.strongRecOn with
  | _ idx ih =>
    intro e he
    have hi : idx < es.length := (List.getElem?_eq_some_iff.mp he).1
    have h := hok idx hi
    unfold okAt at h
    rw [he] at h
    simp only at h
    split at h
    · exact absurd h (by simp)
    · rename_i r hr
      refine ⟨r, hr, ?_⟩
      split at h
      · -- 예측: 빈 접두
        simp only [Bool.and_eq_true, beq_iff_eq] at h
        obtain ⟨hd, hk⟩ := h
        rw [hd, hk]
        simpa using (GenSeq.nil : GenSeq g lat [] e.it.org e.it.org)
      · -- 읽기
        rename_i p _
        split at h
        · exact absurd h (by simp)
        · rename_i ep hep
          simp only [Bool.and_eq_true, beq_iff_eq, decide_eq_true_eq] at h
          obtain ⟨⟨⟨⟨⟨hp, hri⟩, horg⟩, hdot⟩, hk⟩, hs⟩ := h
          obtain ⟨rp, hrp, hseq⟩ := ih p hp ep hep
          rw [hri, hr] at hrp
          cases hrp
          split at hs
          · exact absurd hs (by simp)
          · rename_i s hsget
            simp only [Bool.and_eq_true, Bool.not_eq_true', List.contains_iff_mem] at hs
            obtain ⟨hnt, hmem⟩ := hs
            rw [← hdot, take_succ_of_getElem? hsget, ← hk]
            rw [horg] at hseq
            exact GenSeq.snoc hseq (Gen.term hnt hmem)
      · -- 완성
        rename_i p c _
        split at h
        · rename_i ep ec hep hec
          simp only [Bool.and_eq_true, beq_iff_eq, decide_eq_true_eq] at h
          obtain ⟨⟨⟨⟨⟨⟨⟨hp, hc⟩, hri⟩, horg⟩, hdot⟩, hcorg⟩, hck⟩, hrc⟩ := h
          obtain ⟨rp, hrp, hseq⟩ := ih p hp ep hep
          rw [hri, hr] at hrp
          cases hrp
          obtain ⟨rc', hrc', hcseq⟩ := ih c hc ec hec
          split at hrc
          · exact absurd hrc (by simp)
          · rename_i rc hrcget
            rw [hrcget] at hrc'
            have h2 : rc = rc' := Option.some.inj hrc'
            subst h2
            simp only [Bool.and_eq_true, beq_iff_eq] at hrc
            obtain ⟨hlen, hget⟩ := hrc
            rw [hlen, List.take_length, hcorg, hck] at hcseq
            have hgen : Gen g lat rc.lhs ep.it.k e.it.k := Gen.rule (rule_mem_of_getElem? hrcget) hcseq
            rw [← hdot, take_succ_of_getElem? hget]
            rw [horg] at hseq
            exact GenSeq.snoc hseq hgen
        · exact absurd h (by simp)

/-- 따름 정리: 근거가 맞고 시작 기호의 완성 항목이 있으면 시작 기호가 `[0, n)` 을 덮는다. -/
theorem parsed_of_valid (g : Gram) (lat : Lat) (es : List Entry) (hv : valid g lat es = true)
    (idx : Nat) (e : Entry) (he : es[idx]? = some e) (r : Rule) (hr : g.rules[e.it.ri]? = some r)
    (hdot : e.it.dot = r.rhs.length) (horg : e.it.org = 0) :
    Gen g lat r.lhs 0 e.it.k := by
  obtain ⟨r', hr', hseq⟩ := valid_sound g lat es hv idx e he
  rw [hr] at hr'
  cases hr'
  rw [hdot, List.take_length, horg] at hseq
  exact Gen.rule (rule_mem_of_getElem? hr) hseq

/-! ## 닫힘과 완전성

항목 목록 `S` 가 Earley 규칙(시작, 예측, 읽기, 완성)에 닫혀 있으면, 문법이 허락하는 모든 덮음이
`S` 에 완성 항목으로 나타난다(`complete_of_closed`). 파서가 "이 문장은 읽히지 않는다"거나
"읽기는 이것뿐이다"라고 할 때 그 근거가 된다. 여기서는 요구 마스크로 예측을 줄이지 않은 차트를 다룬다.
-/

/-- `S` 가 Earley 규칙에 닫혀 있는가(결정 함수). -/
def closed (g : Gram) (lat : Lat) (start : Nat) (S : List Item) : Bool :=
  g.rules.all (fun r => g.isNT r.lhs) &&
  (List.range g.rules.length).all (fun ri =>
    match g.rules[ri]? with
    | some r => r.lhs != start || S.contains ⟨0, ri, 0, 0⟩
    | none => true) &&
  S.all (fun it =>
    match g.rules[it.ri]? with
    | none => true
    | some r =>
      match r.rhs[it.dot]? with
      | some s =>
        if g.isNT s then
          (List.range g.rules.length).all (fun rj =>
            match g.rules[rj]? with
            | some r' => r'.lhs != s || S.contains ⟨it.k, rj, 0, it.k⟩
            | none => true)
        else
          !(lat.getD it.k []).contains s || S.contains ⟨it.k + 1, it.ri, it.dot + 1, it.org⟩
      | none =>
        S.all (fun p =>
          p.k != it.org ||
          (match g.rules[p.ri]? with
           | some rp => rp.rhs[p.dot]? != some r.lhs
           | none => true) ||
          S.contains ⟨it.k, p.ri, p.dot + 1, p.org⟩))

section Closed
variable {g : Gram} {lat : Lat} {start : Nat} {S : List Item}

theorem closed_lhs_nt (h : closed g lat start S = true) {r : Rule} (hr : r ∈ g.rules) :
    g.isNT r.lhs = true := by
  unfold closed at h
  simp only [Bool.and_eq_true, List.all_eq_true] at h
  exact h.1.1 r hr

theorem closed_init (h : closed g lat start S = true) {ri : Nat} {r : Rule}
    (hr : g.rules[ri]? = some r) (hs : r.lhs = start) : (⟨0, ri, 0, 0⟩ : Item) ∈ S := by
  unfold closed at h
  simp only [Bool.and_eq_true, List.all_eq_true, List.mem_range] at h
  have hi : ri < g.rules.length := (List.getElem?_eq_some_iff.mp hr).1
  have := h.1.2 ri hi
  rw [hr] at this
  simpa [hs] using this

theorem closed_item (h : closed g lat start S = true) {it : Item} (hit : it ∈ S) {r : Rule}
    (hr : g.rules[it.ri]? = some r) :
    (∀ s, r.rhs[it.dot]? = some s → g.isNT s = true →
        ∀ rj r', g.rules[rj]? = some r' → r'.lhs = s → (⟨it.k, rj, 0, it.k⟩ : Item) ∈ S) ∧
    (∀ s, r.rhs[it.dot]? = some s → g.isNT s = false → s ∈ lat.getD it.k [] →
        (⟨it.k + 1, it.ri, it.dot + 1, it.org⟩ : Item) ∈ S) ∧
    (r.rhs[it.dot]? = none → ∀ p ∈ S, p.k = it.org → ∀ rp, g.rules[p.ri]? = some rp →
        rp.rhs[p.dot]? = some r.lhs → (⟨it.k, p.ri, p.dot + 1, p.org⟩ : Item) ∈ S) := by
  unfold closed at h
  simp only [Bool.and_eq_true, List.all_eq_true] at h
  have h2 := h.2 it hit
  rw [hr] at h2
  simp only at h2
  refine ⟨?_, ?_, ?_⟩
  · intro s hs hnt rj r' hr' hl
    rw [hs] at h2
    simp only [hnt, ↓reduceIte, List.all_eq_true, List.mem_range] at h2
    have hj : rj < g.rules.length := (List.getElem?_eq_some_iff.mp hr').1
    have := h2 rj hj
    rw [hr'] at this
    simpa [hl] using this
  · intro s hs hnt hm
    rw [hs] at h2
    simp only [hnt] at h2
    simp at h2
    rcases h2 with h2 | h2
    · exact absurd (by simpa using hm) h2
    · exact h2
  · intro hn p hp hpk rp hrp hget
    rw [hn] at h2
    simp only [List.all_eq_true] at h2
    have := h2 p hp
    rw [hrp] at this
    simpa [hpk, hget] using this

/-- 닫힘의 뜻(명제). 결정 함수 `closed`, `closedT` 는 이것을 확인하는 방법이 다를 뿐이다.
`pr k rj` 는 위치 `k` 에서 규칙 `rj` 를 예측해야 하는지를 정한다. 파서가 요구 마스크로 예측을
줄이면(남은 입력에 없는 품사가 꼭 필요한 규칙은 예측하지 않음) 그 조건이 여기에 들어가고,
완전성 정리는 그 조건이 건전하다는 가정(`hpr`)을 받는다. 줄이지 않으면 `pr` 은 늘 참이다. -/
structure Closed (g : Gram) (lat : Lat) (start : Nat) (pr : Nat → Nat → Prop) (Mem : Item → Prop) : Prop where
  lhs_nt : ∀ r ∈ g.rules, g.isNT r.lhs = true
  init : ∀ ri r, g.rules[ri]? = some r → r.lhs = start → pr 0 ri → Mem ⟨0, ri, 0, 0⟩
  pred : ∀ it r s rj r', Mem it → g.rules[it.ri]? = some r → r.rhs[it.dot]? = some s → g.isNT s = true →
    g.rules[rj]? = some r' → r'.lhs = s → pr it.k rj → Mem ⟨it.k, rj, 0, it.k⟩
  scan : ∀ it r s, Mem it → g.rules[it.ri]? = some r → r.rhs[it.dot]? = some s → g.isNT s = false →
    s ∈ lat.getD it.k [] → Mem ⟨it.k + 1, it.ri, it.dot + 1, it.org⟩
  comp : ∀ c r p rp, Mem c → g.rules[c.ri]? = some r → r.rhs[c.dot]? = none → Mem p → p.k = c.org →
    g.rules[p.ri]? = some rp → rp.rhs[p.dot]? = some r.lhs → Mem ⟨c.k, p.ri, p.dot + 1, p.org⟩

theorem closed_spec (h : closed g lat start S = true) : Closed g lat start (fun _ _ => True) (· ∈ S) where
  lhs_nt _ hr := closed_lhs_nt h hr
  init _ _ hr hs _ := closed_init h hr hs
  pred _ _ s rj r' hit hr hs hnt hr' hl _ := (closed_item h hit hr).1 s hs hnt rj r' hr' hl
  scan _ _ s hit hr hs hnt hm := (closed_item h hit hr).2.1 s hs hnt hm
  comp _ _ p rp hc hr hn hp hpk hrp hget := (closed_item h hc hr).2.2 hn p hp hpk rp hrp hget

end Closed

section Generic
variable {g : Gram} {lat : Lat} {start : Nat} {pr : Nat → Nat → Prop} {Mem : Item → Prop}

/-- 예측 조건 `pr` 이 건전하다: 실제로 `[k, j)` 를 덮을 수 있는 규칙은 `k` 에서 예측된다. -/
def PrSound (g : Gram) (lat : Lat) (pr : Nat → Nat → Prop) : Prop :=
  ∀ rj r' k j, g.rules[rj]? = some r' → GenSeq g lat r'.rhs k j → pr k rj

mutual
/-- 항목이 기다리는 기호가 `[k, j)` 를 덮으면, 점을 넘긴 항목도 있다. -/
theorem advance (hc : Closed g lat start pr Mem) (hpr : PrSound g lat pr) {s k j : Nat} (hg : Gen g lat s k j) :
    ∀ (it : Item) (r : Rule), Mem it → g.rules[it.ri]? = some r → r.rhs[it.dot]? = some s → it.k = k →
      Mem ⟨j, it.ri, it.dot + 1, it.org⟩ := by
  intro it r hit hr hs hk
  match hg with
  | .term hnt hm =>
    have := hc.scan it r s hit hr hs hnt (by rw [hk]; exact hm)
    rw [hk] at this
    exact this
  | .rule (r := r') hmem hseq =>
    obtain ⟨rj, hrj⟩ := List.mem_iff_getElem?.mp hmem
    have hpred := hc.pred it r r'.lhs rj r' hit hr hs (hc.lhs_nt r' hmem) hrj rfl
      (by rw [hk]; exact hpr rj r' k j hrj hseq)
    rw [hk] at hpred
    have hfull := prefix_in hc hpr hseq rj r' hrj (List.prefix_refl _) hpred
    exact hc.comp _ r' it r hfull hrj (by simp) hit hk hr hs
/-- 규칙 `rj` 의 우변 접두 `xs` 가 `[k, m)` 를 덮으면 항목 `(m, rj, |xs|, k)` 가 있다. -/
theorem prefix_in (hc : Closed g lat start pr Mem) (hpr : PrSound g lat pr) {xs : List Nat} {k m : Nat} (hq : GenSeq g lat xs k m) :
    ∀ (rj : Nat) (r : Rule), g.rules[rj]? = some r → xs <+: r.rhs → Mem ⟨k, rj, 0, k⟩ →
      Mem ⟨m, rj, xs.length, k⟩ := by
  intro rj r hr hpre h0
  match hq with
  | .nil => simpa using h0
  | .snoc (xs := ys) (s := s) (k := m') hys hgs =>
    have hpre' : ys <+: r.rhs := (List.prefix_append ys [s]).trans hpre
    have ih := prefix_in hc hpr hys rj r hr hpre' h0
    have hs : r.rhs[ys.length]? = some s := by
      obtain ⟨t, ht⟩ := hpre
      rw [← ht]
      simp
    have := advance hc hpr hgs ⟨m', rj, ys.length, k⟩ r ih hr hs rfl
    simpa using this
end

/-- 완전성: 닫힌 항목 집합에는 시작 기호가 `[0, n)` 을 덮는 모든 방법의 완성 항목이 있다. -/
theorem complete_of_Closed (hc : Closed g lat start pr Mem) (hpr : PrSound g lat pr) {n : Nat} (hnt : g.isNT start = true)
    (hg : Gen g lat start 0 n) :
    ∃ ri r, g.rules[ri]? = some r ∧ r.lhs = start ∧ Mem ⟨n, ri, r.rhs.length, 0⟩ := by
  match hg with
  | .term hnt' _ => rw [hnt] at hnt'; cases hnt'
  | .rule (r := r) hmem hseq =>
    obtain ⟨ri, hri⟩ := List.mem_iff_getElem?.mp hmem
    exact ⟨ri, r, hri, rfl, prefix_in hc hpr hseq ri r hri (List.prefix_refl _) (hc.init ri r hri rfl (hpr ri r 0 n hri hseq))⟩

end Generic

section Closed
variable {g : Gram} {lat : Lat} {start : Nat} {S : List Item}

theorem complete_of_closed (hc : closed g lat start S = true) {n : Nat} (hnt : g.isNT start = true)
    (hg : Gen g lat start 0 n) :
    ∃ ri r, g.rules[ri]? = some r ∧ r.lhs = start ∧ (⟨n, ri, r.rhs.length, 0⟩ : Item) ∈ S :=
  complete_of_Closed (closed_spec hc) (fun _ _ _ _ _ _ => trivial) hnt hg

/-- 따름 정리(형식화 실패의 근거): 닫힌 `S` 에 시작 기호의 완성 항목이 없으면, 문법은 그 문장을 읽지 못한다. -/
theorem not_parsed_of_closed (hc : closed g lat start S = true) {n : Nat} (hnt : g.isNT start = true)
    (hnone : S.all (fun it => it.k != n || it.org != 0 || it.ri ≥ g.rules.length ||
        (match g.rules[it.ri]? with
         | some r => r.lhs != start || it.dot != r.rhs.length
         | none => true)) = true) :
    ¬ Gen g lat start 0 n := by
  intro hg
  obtain ⟨ri, r, hr, hl, hm⟩ := complete_of_closed hc hnt hg
  have := List.all_eq_true.mp hnone _ hm
  have hi : ri < g.rules.length := (List.getElem?_eq_some_iff.mp hr).1
  simp [hr, hl, Nat.not_le.mpr hi] at this

end Closed

/-! ## 빠른 닫힘 검사

`closed` 는 항목을 목록에서 찾느라 항목 수의 제곱만큼 걸린다. `closedT` 는 같은 명제(`Closed`)를
색인으로 확인한다. 색인은 인증서에 실려 오고, 검사가 색인이 빠짐없는지도 함께 본다.

* `T[k][ri]` : 위치 `k`, 규칙 `ri` 의 항목들의 `(dot, org)`
* `byLhs[s]` : 좌변이 `s` 인 규칙 번호(모든 규칙이 들어 있는지 검사)
* `W[k][s]`  : 위치 `k` 에서 기호 `s` 를 기다리는 항목들의 `(ri, dot, org)`(모든 대기 항목이 들어 있는지 검사)
-/

abbrev Table := List (List (List (Nat × Nat)))
abbrev Waits := List (List (List (Nat × Nat × Nat)))

def memT (T : Table) (it : Item) : Bool := ((T.getD it.k []).getD it.ri []).contains (it.dot, it.org)

def forallItems (T : Table) (P : Item → Bool) : Bool :=
  (List.range T.length).all fun k =>
    (List.range (T.getD k []).length).all fun ri =>
      ((T.getD k []).getD ri []).all fun x => P ⟨k, ri, x.1, x.2⟩

theorem forallItems_spec {T : Table} {P : Item → Bool} (h : forallItems T P = true) {it : Item}
    (hm : memT T it = true) : P it = true := by
  unfold memT at hm
  unfold forallItems at h
  simp only [List.all_eq_true, List.mem_range] at h
  have hk : it.k < T.length := by
    rcases Nat.lt_or_ge it.k T.length with hk | hk
    · exact hk
    · rw [List.getD_eq_getElem?_getD (l := T), List.getElem?_eq_none hk] at hm
      simp at hm
  have hri : it.ri < (T.getD it.k []).length := by
    rcases Nat.lt_or_ge it.ri (T.getD it.k []).length with hri | hri
    · exact hri
    · rw [List.getD_eq_getElem?_getD (l := T.getD it.k []), List.getElem?_eq_none hri] at hm
      simp at hm
  have := h it.k hk it.ri hri (it.dot, it.org) (by simpa using hm)
  simpa using this

/-- 남은 입력(위치 `k` 부터)에 품사 목록 `q` 가 모두 있는가. -/
def reqAvail (lat : Lat) (k : Nat) (q : List Nat) : Bool :=
  q.all fun t => (List.range lat.length).any fun m => decide (k ≤ m) && (lat.getD m []).contains t

/-- 요구 표가 건전한가. `symReq[s]` 는 `s` 를 어떻게 펼쳐도 나오는 품사, `ruleReq[ri]` 는 규칙 `ri` 를 펼치면
반드시 나오는 품사(파이썬 `_SYM_REQ`, `_RULE_REQ_MASK`). 규칙의 요구는 우변 기호 요구의 합 안에,
좌변 기호의 요구는 그 기호의 모든 규칙 요구 안에, 단말의 요구는 자기 자신 안에 있어야 한다. -/
def reqOk (g : Gram) (symReq ruleReq : List (List Nat)) : Bool :=
  (List.range g.rules.length).all (fun ri =>
    match g.rules[ri]? with
    | some r =>
      (ruleReq.getD ri []).all (fun t => r.rhs.any (fun x => (symReq.getD x []).contains t)) &&
      (symReq.getD r.lhs []).all (fun t => (ruleReq.getD ri []).contains t)
    | none => true) &&
  (List.range symReq.length).all (fun s => g.isNT s || (symReq.getD s []).all (· == s))

def itemOk (g : Gram) (lat : Lat) (T : Table) (byLhs : List (List Nat)) (W : Waits) (ruleReq : List (List Nat))
    (it : Item) : Bool :=
  match g.rules[it.ri]? with
  | none => true
  | some r =>
    match r.rhs[it.dot]? with
    | some s =>
      ((W.getD it.k []).getD s []).contains (it.ri, it.dot, it.org) &&
      (if g.isNT s then (byLhs.getD s []).all fun rj =>
          !reqAvail lat it.k (ruleReq.getD rj []) || memT T ⟨it.k, rj, 0, it.k⟩
       else !(lat.getD it.k []).contains s || memT T ⟨it.k + 1, it.ri, it.dot + 1, it.org⟩)
    | none =>
      ((W.getD it.org []).getD r.lhs []).all fun x => memT T ⟨it.k, x.1, x.2.1 + 1, x.2.2⟩

def closedT (g : Gram) (lat : Lat) (start : Nat) (T : Table) (byLhs : List (List Nat)) (W : Waits)
    (ruleReq : List (List Nat)) : Bool :=
  g.rules.all (fun r => g.isNT r.lhs) &&
  (List.range g.rules.length).all (fun rj =>
    match g.rules[rj]? with
    | some r' => (byLhs.getD r'.lhs []).contains rj
    | none => true) &&
  (byLhs.getD start []).all (fun ri => !reqAvail lat 0 (ruleReq.getD ri []) || memT T ⟨0, ri, 0, 0⟩) &&
  forallItems T (itemOk g lat T byLhs W ruleReq)

section Req
variable {g : Gram} {lat : Lat} {symReq ruleReq : List (List Nat)}

mutual
theorem gen_le {s i j : Nat} (h : Gen g lat s i j) : i ≤ j := by
  match h with
  | .term _ _ => exact Nat.le_succ _
  | .rule _ hs => exact seq_le hs
theorem seq_le {xs : List Nat} {i j : Nat} (h : GenSeq g lat xs i j) : i ≤ j := by
  match h with
  | .nil => exact Nat.le_refl _
  | .snoc hs hg => exact Nat.le_trans (seq_le hs) (gen_le hg)
end

theorem reqOk_rule (h : reqOk g symReq ruleReq = true) {ri : Nat} {r : Rule} (hr : g.rules[ri]? = some r) :
    (∀ t ∈ ruleReq.getD ri [], ∃ x ∈ r.rhs, t ∈ symReq.getD x []) ∧
    (∀ t ∈ symReq.getD r.lhs [], t ∈ ruleReq.getD ri []) := by
  unfold reqOk at h
  simp only [Bool.and_eq_true, List.all_eq_true, List.mem_range] at h
  have hi : ri < g.rules.length := (List.getElem?_eq_some_iff.mp hr).1
  have := h.1 ri hi
  rw [hr] at this
  simp only [Bool.and_eq_true, List.all_eq_true, List.any_eq_true, List.contains_iff_mem] at this
  exact ⟨fun t ht => this.1 t ht, fun t ht => this.2 t ht⟩

theorem reqOk_term (h : reqOk g symReq ruleReq = true) {s : Nat} (hnt : g.isNT s = false) :
    ∀ t ∈ symReq.getD s [], t = s := by
  intro t ht
  unfold reqOk at h
  simp only [Bool.and_eq_true, List.all_eq_true, List.mem_range] at h
  rcases Nat.lt_or_ge s symReq.length with hs | hs
  · have := h.2 s hs
    simp only [hnt, Bool.false_or, List.all_eq_true, beq_iff_eq] at this
    exact this t ht
  · rw [List.getD_eq_getElem?_getD, List.getElem?_eq_none hs] at ht
    simp at ht

mutual
/-- 기호가 `[i, j)` 를 덮으면 그 기호의 요구 품사는 `i` 뒤 어딘가에 있다. -/
theorem gen_req (h : reqOk g symReq ruleReq = true) {s i j : Nat} (hg : Gen g lat s i j) :
    ∀ t ∈ symReq.getD s [], ∃ m, i ≤ m ∧ t ∈ lat.getD m [] := by
  intro t ht
  match hg with
  | .term hnt hm =>
    rw [reqOk_term h hnt t ht]
    exact ⟨i, Nat.le_refl _, hm⟩
  | .rule (r := r) hmem hseq =>
    obtain ⟨ri, hri⟩ := List.mem_iff_getElem?.mp hmem
    obtain ⟨x, hx, hxt⟩ := (reqOk_rule h hri).1 t ((reqOk_rule h hri).2 t ht)
    exact seq_req h hseq x hx t hxt
termination_by structural hg
theorem seq_req (h : reqOk g symReq ruleReq = true) {xs : List Nat} {i j : Nat} (hq : GenSeq g lat xs i j) :
    ∀ x ∈ xs, ∀ t ∈ symReq.getD x [], ∃ m, i ≤ m ∧ t ∈ lat.getD m [] := by
  intro x hx t ht
  match hq with
  | .nil => cases hx
  | .snoc hys hgs =>
    rcases List.mem_append.mp hx with hx | hx
    · exact seq_req h hys x hx t ht
    · have hxs := List.mem_singleton.mp hx
      rw [hxs] at ht
      obtain ⟨m, hm, htm⟩ := gen_req h hgs t ht
      exact ⟨m, Nat.le_trans (seq_le hys) hm, htm⟩
termination_by structural hq
end

/-- 요구 표가 건전하면, 그 표로 예측을 줄여도(`reqAvail`) 완전성이 유지된다. -/
theorem prSound_of_reqOk (h : reqOk g symReq ruleReq = true) :
    PrSound g lat (fun k rj => reqAvail lat k (ruleReq.getD rj []) = true) := by
  intro rj r' k j hr hseq
  unfold reqAvail
  simp only [List.all_eq_true, List.any_eq_true, List.mem_range, Bool.and_eq_true, decide_eq_true_eq,
    List.contains_iff_mem]
  intro t ht
  obtain ⟨x, hx, hxt⟩ := (reqOk_rule h hr).1 t ht
  obtain ⟨m, hm, htm⟩ := seq_req h hseq x hx t hxt
  refine ⟨m, ?_, hm, htm⟩
  rcases Nat.lt_or_ge m lat.length with hl | hl
  · exact hl
  · rw [List.getD_eq_getElem?_getD, List.getElem?_eq_none hl] at htm
    simp at htm

end Req

section Fast
variable {g : Gram} {lat : Lat} {start : Nat} {T : Table} {byLhs : List (List Nat)} {W : Waits}
  {symReq ruleReq : List (List Nat)}

theorem closedT_byLhs (h : closedT g lat start T byLhs W ruleReq = true) {rj : Nat} {r' : Rule}
    (hr : g.rules[rj]? = some r') : rj ∈ byLhs.getD r'.lhs [] := by
  unfold closedT at h
  simp only [Bool.and_eq_true, List.all_eq_true, List.mem_range] at h
  have hj : rj < g.rules.length := (List.getElem?_eq_some_iff.mp hr).1
  have := h.1.1.2 rj hj
  rw [hr] at this
  simpa using this

theorem closedT_item (h : closedT g lat start T byLhs W ruleReq = true) {it : Item} (hm : memT T it = true) :
    itemOk g lat T byLhs W ruleReq it = true := by
  unfold closedT at h
  simp only [Bool.and_eq_true] at h
  exact forallItems_spec h.2 hm

theorem closedT_spec (h : closedT g lat start T byLhs W ruleReq = true) :
    Closed g lat start (fun k rj => reqAvail lat k (ruleReq.getD rj []) = true) (fun it => memT T it = true) where
  lhs_nt r hr := by
    unfold closedT at h
    simp only [Bool.and_eq_true, List.all_eq_true] at h
    exact h.1.1.1 r hr
  init ri r hr hs hq := by
    have hb := closedT_byLhs h hr
    rw [hs] at hb
    unfold closedT at h
    simp only [Bool.and_eq_true, List.all_eq_true] at h
    have := h.1.2 ri hb
    simp only [hq, Bool.not_true, Bool.false_or] at this
    exact this
  pred it r s rj r' hit hr hs hnt hr' hl hq := by
    have hi := closedT_item h hit
    unfold itemOk at hi
    rw [hr] at hi
    simp only [hs, hnt, ↓reduceIte, Bool.and_eq_true, List.all_eq_true] at hi
    have hb := closedT_byLhs h hr'
    rw [hl] at hb
    have := hi.2 rj hb
    simp only [hq, Bool.not_true, Bool.false_or] at this
    exact this
  scan it r s hit hr hs hnt hm := by
    have hi := closedT_item h hit
    unfold itemOk at hi
    rw [hr] at hi
    simp only [hs, hnt, Bool.and_eq_true] at hi
    have h2 := hi.2
    simp at h2
    rcases h2 with h2 | h2
    · exact absurd (by simpa using hm) h2
    · exact h2
  comp c r p rp hc hr hn hp hpk hrp hget := by
    have hpi := closedT_item h hp
    unfold itemOk at hpi
    rw [hrp] at hpi
    simp only [hget, Bool.and_eq_true] at hpi
    have hw := hpi.1
    rw [hpk] at hw
    have hci := closedT_item h hc
    unfold itemOk at hci
    rw [hr] at hci
    simp only [hn, List.all_eq_true] at hci
    exact hci _ (by simpa using hw)

/-- 형식화 실패의 근거(빠른 판): 닫힌 표에 시작 기호의 완성 항목이 없으면 문법은 그 문장을 읽지 못한다. -/
theorem not_parsed_of_closedT (hc : closedT g lat start T byLhs W ruleReq = true)
    (hreq : reqOk g symReq ruleReq = true) {n : Nat} (hnt : g.isNT start = true)
    (hnone : (byLhs.getD start []).all (fun ri =>
        match g.rules[ri]? with
        | some r => !memT T ⟨n, ri, r.rhs.length, 0⟩
        | none => true) = true) :
    ¬ Gen g lat start 0 n := by
  intro hg
  obtain ⟨ri, r, hr, hl, hm⟩ := complete_of_Closed (closedT_spec hc) (prSound_of_reqOk hreq) hnt hg
  have hb := closedT_byLhs hc hr
  rw [hl] at hb
  have := List.all_eq_true.mp hnone ri hb
  rw [hr] at this
  simp [hm] at this

/-- 빠짐없음(빠른 판): 시작 기호가 `[0, n)` 을 덮는 방법은 모두 표의 완성 항목으로 나타난다. -/
theorem complete_of_closedT (hc : closedT g lat start T byLhs W ruleReq = true)
    (hreq : reqOk g symReq ruleReq = true) {n : Nat} (hnt : g.isNT start = true)
    (hg : Gen g lat start 0 n) :
    ∃ ri r, g.rules[ri]? = some r ∧ r.lhs = start ∧ memT T ⟨n, ri, r.rhs.length, 0⟩ = true :=
  complete_of_Closed (closedT_spec hc) (prSound_of_reqOk hreq) hnt hg

end Fast

/-! ## 작은 예: `S → a S | a`, 입력 `a a` -/

def exG : Gram := { rules := [⟨0, [1, 0]⟩, ⟨0, [1]⟩], nonterm := [true, false] }
def exLat : Lat := [[1], [1]]
def exCert : List Entry :=
  [ ⟨⟨0, 0, 0, 0⟩, .pred⟩, ⟨⟨0, 1, 0, 0⟩, .pred⟩,
    ⟨⟨1, 0, 1, 0⟩, .scan 0⟩, ⟨⟨1, 1, 1, 0⟩, .scan 1⟩,
    ⟨⟨1, 0, 0, 1⟩, .pred⟩, ⟨⟨1, 1, 0, 1⟩, .pred⟩,
    ⟨⟨2, 0, 1, 1⟩, .scan 4⟩, ⟨⟨2, 1, 1, 1⟩, .scan 5⟩,
    ⟨⟨2, 0, 2, 0⟩, .comp 2 7⟩ ]

example : valid exG exLat exCert = true := by decide

example : Gen exG exLat 0 0 2 :=
  parsed_of_valid exG exLat exCert (by decide) 8 _ rfl ⟨0, [1, 0]⟩ rfl rfl rfl

/-- 읽지 못하는 입력 `a b`(b 는 문법에 없는 품사 2): 닫힌 차트에 완성 항목이 없다. -/
def exG2 : Gram := { rules := [⟨0, [1, 0]⟩, ⟨0, [1]⟩], nonterm := [true, false, false] }
def exLat2 : Lat := [[1], [2]]
def exChart2 : List Item :=
  [⟨0, 0, 0, 0⟩, ⟨0, 1, 0, 0⟩, ⟨1, 0, 1, 0⟩, ⟨1, 1, 1, 0⟩, ⟨1, 0, 0, 1⟩, ⟨1, 1, 0, 1⟩]

example : ¬ Gen exG2 exLat2 0 0 2 :=
  not_parsed_of_closed (S := exChart2) (by decide) rfl (by decide)

/-- 같은 입력을 빠른 표로. -/
def exT2 : Table := [[[(0, 0)], [(0, 0)]], [[(1, 0), (0, 1)], [(1, 0), (0, 1)]]]
def exByLhs : List (List Nat) := [[0, 1]]
def exW2 : Waits := [[[], [(0, 0, 0), (1, 0, 0)]], [[(0, 1, 0)], [(0, 0, 1), (1, 0, 1)]]]

example : ¬ Gen exG2 exLat2 0 0 2 :=
  not_parsed_of_closedT (T := exT2) (byLhs := exByLhs) (W := exW2) (symReq := []) (ruleReq := [])
    (by decide +kernel) (by decide +kernel) rfl (by decide +kernel)

end KLawC.EarleyCert
