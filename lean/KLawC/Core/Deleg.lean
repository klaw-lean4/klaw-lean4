/-!
# 위임 근거 대조 (#205)

시행령·시행규칙이 `법 제X조제Y항에서 "대통령령으로 정하는 W"란`처럼 상위 조항 위치와 함께 옮긴 위임 문구가
그 조항 원문에 있는지. 원문과 문구는 공백을 지운 뒤 유니코드 코드포인트 목록(`List Nat`)으로 둔다.

판정은 넷이다.
- `exact`: 문구가 인용 조항 원문 안에 그대로 있다.
- `misplaced`: 인용 조항에는 없고, 같은 상위 법령의 다른 위치(증인 원문)에 그대로 있다.
- `drift`: 문구는 어디에도 그대로 없지만, 인용 조항에 같은 위계의 위임 표지가 있다.
- `noDeleg`: 문구도, 같은 위계의 위임 표지도 인용 조항 원문에 없다.

`Item.verdict`가 낸 판정마다 무엇이 참인지를 아래 정리들이 모든 입력에 대해 보인다.
생성 코드는 발견마다 `verdict = …`를 커널로 확인하고 이 정리들을 적용만 한다.
-/
namespace KLawC.Deleg

/-- `p`가 `t` 안에 연속으로 들어 있는가. 구조적 재귀라 커널 `decide`로 닫힌다. -/
def isInfix (p : List Nat) : List Nat → Bool
  | [] => p.isEmpty
  | c :: t => p.isPrefixOf (c :: t) || isInfix p t

theorem isPrefixOf_iff (p t : List Nat) : p.isPrefixOf t = true ↔ ∃ u, t = p ++ u := by
  induction p generalizing t with
  | nil => simp [List.isPrefixOf]
  | cons a p ih =>
    cases t with
    | nil => simp [List.isPrefixOf]
    | cons b t =>
      simp only [List.isPrefixOf, Bool.and_eq_true, beq_iff_eq, ih, List.cons_append, List.cons.injEq]
      constructor
      · rintro ⟨rfl, u, rfl⟩; exact ⟨u, rfl, rfl⟩
      · rintro ⟨u, rfl, rfl⟩; exact ⟨rfl, u, rfl⟩

/-- 명세: `isInfix p t`는 `t = s ++ p ++ u`인 `s`, `u`가 있다는 것과 같다. -/
theorem isInfix_iff (p t : List Nat) : isInfix p t = true ↔ ∃ s u, t = s ++ p ++ u := by
  induction t with
  | nil =>
    cases p with
    | nil => simp [isInfix]
    | cons a p =>
      simp only [isInfix, List.isEmpty_cons, Bool.false_eq_true, false_iff, not_exists]
      intro s u h
      have := congrArg List.length h
      simp at this
  | cons c t ih =>
    simp only [isInfix, Bool.or_eq_true, isPrefixOf_iff, ih]
    constructor
    · rintro (⟨u, h⟩ | ⟨s, u, h⟩)
      · exact ⟨[], u, by simpa using h⟩
      · exact ⟨c :: s, u, by simp [h]⟩
    · rintro ⟨s, u, h⟩
      cases s with
      | nil => exact Or.inl ⟨u, by simpa using h⟩
      | cons d s =>
        simp only [List.cons_append, List.cons.injEq] at h
        exact Or.inr ⟨s, u, by simpa using h.2⟩

/-- 위임 위계 이름(공백 지운 코드포인트). 0 = 대통령령: `대통령령`. 1 = 총리령·부령: `부령`, `총리령`.
`…부령`의 부처 이름은 넣지 않는다(부처 개편으로 이름만 바뀐 경우를 같은 위계로 본다). -/
def heads : Nat → List (List Nat)
  | 0 => [[45824, 53685, 47161, 47161]]
  | 1 => [[48512, 47161], [52509, 47532, 47161]]
  | _ => []

/-- 위계 이름 뒤에 붙어 위임 표지가 되는 말: `으로`, `이`, `(`, `또는`, `및`, `ㆍ`, `·`, `,`. -/
def sufs : List (List Nat) :=
  [[51004, 47196], [51060], [40], [46608, 45716], [48143], [12685], [183], [44]]

/-- 위임 위계별 표지: 위계 이름 + 붙는 말. 예: `대통령령으로`, `부령또는`, `총리령(`. -/
def marks (r : Nat) : List (List Nat) := (heads r).flatMap (fun h => sufs.map (h ++ ·))

/-- 따옴표 위임 문구 하나. -/
structure Item where
  /-- 0 = 대통령령, 1 = 총리령·부령 -/
  rank : Nat
  /-- 하위 법령이 따옴표로 옮긴 문구 -/
  phrase : List Nat
  /-- 하위 법령이 인용한 상위 조항(조·항·호)의 원문 -/
  cited : List Nat
  /-- 문구가 그대로 있는 상위 법령의 다른 위치 원문. 없으면 `[]` -/
  wit : List Nat
  deriving DecidableEq, Repr

inductive Verdict where
  | exact | misplaced | drift | noDeleg
  deriving DecidableEq, Repr

/-- 인용 조항에 같은 위계의 위임 표지가 있는가. -/
def Item.marked (i : Item) : Bool := (marks i.rank).any (fun m => isInfix m i.cited)

def Item.verdict (i : Item) : Verdict :=
  if i.phrase.isEmpty || decide (2 ≤ i.rank) then .noDeleg
  else if isInfix i.phrase i.cited then .exact
  else if isInfix i.phrase i.wit then .misplaced
  else if i.marked then .drift
  else .noDeleg

/-- 문구가 비어 있지 않고 유효한 위계에서 인용 조항에 있다. -/
theorem exact_sound (i : Item) (h : i.verdict = .exact) :
    i.phrase ≠ [] ∧ i.rank < 2 ∧ ∃ s u, i.cited = s ++ i.phrase ++ u := by
  unfold Item.verdict at h
  split at h
  · cases h
  · rename_i hwf
    simp only [Bool.or_eq_true, List.isEmpty_iff, decide_eq_true_eq, not_or, Nat.not_le] at hwf
    split at h
    · rename_i h1
      exact ⟨hwf.1, hwf.2, (isInfix_iff _ _).mp h1⟩
    · split at h
      · cases h
      · split at h <;> cases h

/-- 판정이 `exact`가 아니면(문구가 비어 있지 않고 유효한 위계일 때) 문구는 인용 조항에 없다. -/
theorem absent_of_not_exact (i : Item) (h : i.verdict ≠ .exact)
    (hp : i.phrase ≠ []) (hr : i.rank < 2) : ¬ ∃ s u, i.cited = s ++ i.phrase ++ u := by
  intro hx
  apply h
  have hw : (i.phrase.isEmpty || decide (2 ≤ i.rank)) = false := by
    simp [hp, Nat.not_le_of_lt hr]
  simp [Item.verdict, hw, (isInfix_iff _ _).mpr hx]

/-- 문구는 인용 조항에 없고 증인 원문에 있다. -/
theorem misplaced_sound (i : Item) (h : i.verdict = .misplaced) :
    (¬ ∃ s u, i.cited = s ++ i.phrase ++ u) ∧ ∃ s u, i.wit = s ++ i.phrase ++ u := by
  have hne : i.verdict ≠ .exact := by simp [h]
  unfold Item.verdict at h
  split at h
  · cases h
  · rename_i hwf
    simp only [Bool.or_eq_true, List.isEmpty_iff, decide_eq_true_eq, not_or, Nat.not_le] at hwf
    split at h
    · cases h
    · split at h
      · rename_i h2
        exact ⟨absent_of_not_exact i hne hwf.1 hwf.2, (isInfix_iff _ _).mp h2⟩
      · split at h <;> cases h

/-- 문구는 인용 조항에 없고, 같은 위계의 위임 표지 가운데 하나는 있다. -/
theorem drift_sound (i : Item) (h : i.verdict = .drift) :
    (¬ ∃ s u, i.cited = s ++ i.phrase ++ u) ∧ ∃ m ∈ marks i.rank, ∃ s u, i.cited = s ++ m ++ u := by
  have hne : i.verdict ≠ .exact := by simp [h]
  unfold Item.verdict at h
  split at h
  · cases h
  · rename_i hwf
    simp only [Bool.or_eq_true, List.isEmpty_iff, decide_eq_true_eq, not_or, Nat.not_le] at hwf
    split at h
    · cases h
    · split at h
      · cases h
      · split at h
        · rename_i hm
          obtain ⟨m, hm1, hm2⟩ := List.any_eq_true.mp hm
          exact ⟨absent_of_not_exact i hne hwf.1 hwf.2, m, hm1, (isInfix_iff _ _).mp hm2⟩
        · cases h

/-- 문구가 비어 있거나 위계가 범위 밖이거나, 문구도 같은 위계의 위임 표지도 인용 조항 원문에 없다 (#607). -/
theorem noDeleg_sound (i : Item) (h : i.verdict = .noDeleg) :
    i.phrase = [] ∨ 2 ≤ i.rank ∨
      ((¬ ∃ s u, i.cited = s ++ i.phrase ++ u) ∧ ∀ m ∈ marks i.rank, ¬ ∃ s u, i.cited = s ++ m ++ u) := by
  have hne : i.verdict ≠ .exact := by simp [h]
  unfold Item.verdict at h
  split at h
  · rename_i hbad
    simp only [Bool.or_eq_true, List.isEmpty_iff, decide_eq_true_eq] at hbad
    rcases hbad with hp | hr
    · exact Or.inl hp
    · exact Or.inr (Or.inl hr)
  · rename_i hwf
    simp only [Bool.or_eq_true, List.isEmpty_iff, decide_eq_true_eq, not_or, Nat.not_le] at hwf
    refine Or.inr (Or.inr ⟨absent_of_not_exact i hne hwf.1 hwf.2, ?_⟩)
    intro m hm hx
    have hmk : i.marked = true := List.any_eq_true.mpr ⟨m, hm, (isInfix_iff _ _).mpr hx⟩
    split at h
    · cases h
    · split at h
      · cases h
      · cases h

-- 빈 문구는 exact 가 아니며 범위 밖 rank 는 총리령·부령으로 처리되지 않는다 (#607).
example : (Item.mk 0 [] [45824, 53685, 47161, 47161] []).verdict = .noDeleg := by decide
example : (Item.mk 2 [65] [48512, 47161, 51004, 47196] []).verdict = .noDeleg := by decide
example : marks 2 = [] := by decide

end KLawC.Deleg
