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

end KLawC.EarleyCert
