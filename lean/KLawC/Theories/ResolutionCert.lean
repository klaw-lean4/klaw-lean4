import KLawC.Core.Deontic

/-!
# 선형 Resolution 무모순 인증서 (`#456` Track `GPU-D`)

두 규범(및 추가 도메인 CNF 절)의 동시 적용 조건이 불만족(UNSAT)임을 `2^|A|` 부분집합 열거
(`Deontic.consistent_of_check`, 기존 `ATOM_CAP = 12`) 대신 길이 `k` 의 선형 Resolution 반박 사슬로
`O(k)` 시간에 확인한다. 모든 검사 함수는 순수 구조적 재귀로만 정의하여 `by decide +kernel` 과
`leanchecker --fresh` 에서 그대로 닫힌다.
-/
namespace KLawC.ResolutionCert

open KLawC.Deontic

abbrev Lit := Nat × Bool
abbrev Clause := List Lit
abbrev Step := Nat × Nat × Nat

/-- 절 하나가 상황 `v` 에서 참인가 (리터럴 중 하나라도 참). 빈 절 `[]` 은 항상 `false`. -/
def evalClause (v : Val) (c : Clause) : Bool :=
  c.any (lit v)

/-- CNF 절 목록이 상황 `v` 에서 모두 참인가. -/
def evalCnf (v : Val) (cs : List Clause) : Bool :=
  cs.all (evalClause v)

/-- 절에서 특정 리터럴을 모두 지운다 (구조적 재귀). -/
def eraseLit (target : Lit) : Clause → Clause
  | [] => []
  | l :: ls =>
    if l == target then eraseLit target ls
    else l :: eraseLit target ls

/-- 절 안의 중복 리터럴을 제거한다 (구조적 재귀). -/
def dedupClause : Clause → Clause
  | [] => []
  | l :: ls =>
    let rest := dedupClause ls
    if rest.contains l then rest else l :: rest

/-- 피벗 원자 `p` 에 대한 단일 Resolution: `c1` 에서 `(p, false)` 를, `c2` 에서 `(p, true)` 를 지우고 합친다. -/
def resolveClause (c1 c2 : Clause) (p : Nat) : Clause :=
  dedupClause (eraseLit (p, false) c1 ++ eraseLit (p, true) c2)

/-- 절 테이블의 `n` 번째 절 조회 (구조적 재귀). -/
def getClause? : List Clause → Nat → Option Clause
  | [], _ => none
  | c :: _, 0 => some c
  | _ :: cs, n + 1 => getClause? cs n

/-- 선형 Resolution 단계들을 차례로 실행해 유도된 절들을 테이블 끝에 덧붙인다 (구조적 재귀). -/
def runSteps (table : List Clause) : List Step → Option (List Clause)
  | [] => some table
  | (l, r, p) :: rest =>
    match getClause? table l, getClause? table r with
    | some c1, some c2 => runSteps (table ++ [resolveClause c1 c2 p]) rest
    | _, _ => none

/-- 초기 CNF `clauses` 로부터 `steps` 를 실행해 빈 절 `[]` 이 유도되는지 검사한다. -/
def checkRes (clauses : List Clause) (steps : List Step) : Bool :=
  match runSteps clauses steps with
  | some table => table.any List.isEmpty
  | none => false

theorem mem_eraseLit_of_ne (target l : Lit) (hne : l ≠ target) :
    ∀ (c : Clause), l ∈ c → l ∈ eraseLit target c
  | [], h => nomatch h
  | x :: xs, h => by
    simp only [eraseLit]
    rcases List.mem_cons.mp h with rfl | hxs
    · have hb : (l == target) = false := beq_false_of_ne hne
      simp [hb]
    · split
      · exact mem_eraseLit_of_ne target l hne xs hxs
      · exact List.mem_cons_of_mem _ (mem_eraseLit_of_ne target l hne xs hxs)

theorem mem_dedupClause (l : Lit) : ∀ (c : Clause), l ∈ c → l ∈ dedupClause c
  | [], h => nomatch h
  | x :: xs, h => by
    simp only [dedupClause]
    rcases List.mem_cons.mp h with rfl | hxs
    · split
      · rename_i hc
        simpa using hc
      · simp
    · have ih := mem_dedupClause l xs hxs
      split
      · exact ih
      · exact List.mem_cons_of_mem _ ih

/-- Resolution 단일 단계의 건전성: `v` 가 `c1` 과 `c2` 를 모두 만족하면 피벗 `p` 의 진리값과 무관하게 결과 절도 만족한다. -/
theorem resolveClause_sound (v : Val) (c1 c2 : Clause) (p : Nat)
    (h1 : evalClause v c1 = true) (h2 : evalClause v c2 = true) :
    evalClause v (resolveClause c1 c2 p) = true := by
  simp only [evalClause, List.any_eq_true] at h1 h2 ⊢
  cases hvp : v p
  · obtain ⟨l, hl1, hlit⟩ := h1
    have hne : l ≠ (p, false) := by
      intro heq
      subst heq
      simp [lit, hvp] at hlit
    refine ⟨l, mem_dedupClause l _ ?_, hlit⟩
    exact List.mem_append_left _ (mem_eraseLit_of_ne (p, false) l hne c1 hl1)
  · obtain ⟨l, hl2, hlit⟩ := h2
    have hne : l ≠ (p, true) := by
      intro heq
      subst heq
      simp [lit, hvp] at hlit
    refine ⟨l, mem_dedupClause l _ ?_, hlit⟩
    exact List.mem_append_right _ (mem_eraseLit_of_ne (p, true) l hne c2 hl2)

theorem getClause?_mem : ∀ (cs : List Clause) (i : Nat) (c : Clause),
    getClause? cs i = some c → c ∈ cs
  | [], _, _, h => by simp [getClause?] at h
  | _ :: _, 0, _, h => by
    simp [getClause?] at h
    subst h
    simp
  | _ :: xs, n + 1, c, h => by
    simp only [getClause?] at h
    exact List.mem_cons_of_mem _ (getClause?_mem xs n c h)

theorem runSteps_sound (v : Val) :
    ∀ (steps : List Step) (table out : List Clause),
      runSteps table steps = some out →
      evalCnf v table = true →
      evalCnf v out = true
  | [], table, out, hrun, heval => by
    simp [runSteps] at hrun
    subst hrun
    exact heval
  | (l, r, p) :: rest, table, out, hrun, heval => by
    simp only [runSteps] at hrun
    split at hrun
    · rename_i c1 c2 hl hr
      have hm1 : c1 ∈ table := getClause?_mem table l c1 hl
      have hm2 : c2 ∈ table := getClause?_mem table r c2 hr
      have hall := List.all_eq_true.mp heval
      have hres : evalClause v (resolveClause c1 c2 p) = true :=
        resolveClause_sound v c1 c2 p (hall c1 hm1) (hall c2 hm2)
      have heval' : evalCnf v (table ++ [resolveClause c1 c2 p]) = true := by
        rw [evalCnf, List.all_append]
        simp only [evalCnf] at heval
        simp [heval, hres]
      exact runSteps_sound v rest _ out hrun heval'
    · simp at hrun

/-- `checkRes` 건전성 정리: 반박 검사기가 `true` 이면 모든 진리값 배정 `v` 에서 초기 CNF 는 거짓이다. -/
theorem checkRes_sound (clauses : List Clause) (steps : List Step)
    (h : checkRes clauses steps = true) :
    ∀ v : Val, evalCnf v clauses = false := by
  intro v
  cases hev : evalCnf v clauses
  · rfl
  · exfalso
    simp only [checkRes] at h
    split at h
    · rename_i out hrun
      have hout : evalCnf v out = true := runSteps_sound v steps clauses out hrun hev
      obtain ⟨c, hcmem, hcem⟩ := List.any_eq_true.mp h
      have hceval : evalClause v c = true := (List.all_eq_true.mp hout) c hcmem
      cases c with
      | nil => simp [evalClause] at hceval
      | cons _ _ => simp [List.isEmpty] at hcem
    · simp at h

/-- 규범 `n` 의 적용 요건을 단위 절 목록으로 변환한다. -/
def normClauses (n : Norm) : List Clause :=
  n.conds.map (fun c => [c]) ++ n.excs.map (fun x => [(x, true)])

/-- 두 규범 `a`, `b` 의 동시 적용 요건을 초기 단위 절 목록으로 변환한다. -/
def normPairClauses (a b : Norm) : List Clause :=
  normClauses a ++ normClauses b

theorem applies_imp_evalCnf (n : Norm) (v : Val) (h : n.applies v = true) :
    evalCnf v (normClauses n) = true := by
  simp only [Norm.applies, Bool.and_eq_true, Bool.not_eq_true', List.any_eq_false] at h
  obtain ⟨hconds, hexcs⟩ := h
  rw [evalCnf, List.all_eq_true]
  intro c hc
  simp only [normClauses, List.mem_append, List.mem_map] at hc
  rcases hc with ⟨lit0, hmem, rfl⟩ | ⟨exc0, hmem, rfl⟩
  · have hl : lit v lit0 = true := (List.all_eq_true.mp hconds) lit0 hmem
    simp [evalClause, hl]
  · have hx : ¬ v exc0 = true := hexcs exc0 hmem
    cases hv : v exc0
    · simp [evalClause, lit, hv]
    · exfalso
      exact hx hv

/-- 원자 수 상한(`ATOM_CAP`)이 없는 선형 Resolution 규범 쌍 무모순 정리. -/
theorem consistent_of_res (a b : Norm) (steps : List Step)
    (h : checkRes (normPairClauses a b) steps = true) :
    ∀ v : Val, clash a b v = false := by
  intro v
  cases hc : clash a b v
  · rfl
  · exfalso
    simp only [clash, Bool.and_eq_true] at hc
    obtain ⟨⟨⟨_, _⟩, ha⟩, hb⟩ := hc
    have hea := applies_imp_evalCnf a v ha
    have heb := applies_imp_evalCnf b v hb
    have hab : evalCnf v (normPairClauses a b) = true := by
      simp only [evalCnf, normPairClauses, List.all_append, Bool.and_eq_true] at hea heb ⊢
      exact ⟨hea, heb⟩
    have hfalse := checkRes_sound (normPairClauses a b) steps h v
    rw [hfalse] at hab
    cases hab

/-- 추가 도메인·다중 절 CNF 제약 `extra` 가 성립하는 모든 상황에서 두 규범이 충돌하지 않음을 선형 Resolution 으로 증명한다. -/
theorem consistent_of_res_extra (a b : Norm) (extra : List Clause) (steps : List Step)
    (h : checkRes (normPairClauses a b ++ extra) steps = true) :
    ∀ v : Val, evalCnf v extra = true → clash a b v = false := by
  intro v hex
  cases hc : clash a b v
  · rfl
  · exfalso
    simp only [clash, Bool.and_eq_true] at hc
    obtain ⟨⟨⟨_, _⟩, ha⟩, hb⟩ := hc
    have hea := applies_imp_evalCnf a v ha
    have heb := applies_imp_evalCnf b v hb
    have hab : evalCnf v (normPairClauses a b ++ extra) = true := by
      simp only [evalCnf, normPairClauses, List.all_append, Bool.and_eq_true] at hea heb hex ⊢
      exact ⟨⟨hea, heb⟩, hex⟩
    have hfalse := checkRes_sound (normPairClauses a b ++ extra) steps h v
    rw [hfalse] at hab
    cases hab

end KLawC.ResolutionCert
