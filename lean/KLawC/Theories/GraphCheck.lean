/-!
# 그래프 닫힘 검사 (Datalog 결과 대조용)

인용·위임·준용 그래프의 도달 관계와 고립 노드를 커널이 계산하는 결정 함수로 둔다.
`ksem/analysis.py` 의 `datalog` 가 같은 규칙으로 낸 결과를 `scripts/check.sh` 7c 단계가 이 함수와 맞대어 확인한다
(두 구현이 같은 집합을 내야 통과). 반복은 연료(`Nat`) 위의 구조적 재귀로만 한다.
-/
namespace KLawC.GraphCheck

abbrev Edges := List (Nat × Nat)

/-- 한 걸음: `cur` 에서 간선 하나로 닿는 노드를 중복 없이 더한다. -/
def step (es : Edges) (cur : List Nat) : List Nat :=
  es.foldl (fun acc e => if cur.contains e.1 && !acc.contains e.2 then acc ++ [e.2] else acc) cur

/-- 연료가 다할 때까지 `step` 을 되풀이한다. -/
def reachFrom (es : Edges) : Nat → List Nat → List Nat
  | 0, cur => cur
  | n + 1, cur => reachFrom es n (step es cur)

def succs (es : Edges) (s : Nat) : List Nat := (es.filter (fun e => e.1 == s)).map (·.2)

/-- `s` 에서 한 간선 이상으로 닿는 노드. 연료는 간선 수 + 1 이면 충분하다. -/
def reachOf (es : Edges) (s : Nat) : List Nat := reachFrom es (es.length + 1) (succs es s)

def reachPairs (es : Edges) (nodes : List Nat) : List (Nat × Nat) :=
  nodes.flatMap (fun s => (reachOf es s).map (fun t => (s, t)))

/-- 어떤 간선에도 끼지 않은 노드. -/
def isolated (nodes : List Nat) (es : Edges) : List Nat :=
  nodes.filter (fun n => !(es.any (fun e => e.1 == n || e.2 == n)))

/-- 두 목록이 같은 원소 집합인가 (순서·중복 무시). -/
def sameSet (a b : List (Nat × Nat)) : Bool := a.all (fun x => b.contains x) && b.all (fun x => a.contains x)

theorem foldl_step_mem (es : Edges) (cur : List Nat) : ∀ (acc : List Nat) (x : Nat), x ∈ acc →
    x ∈ es.foldl (fun acc e => if cur.contains e.1 && !acc.contains e.2 then acc ++ [e.2] else acc) acc := by
  induction es with
  | nil => intro acc x h; simpa using h
  | cons e rest ih =>
    intro acc x h
    simp only [List.foldl_cons]
    apply ih
    split
    · simp [h]
    · exact h

theorem step_mem (es : Edges) (cur : List Nat) (x : Nat) (h : x ∈ cur) : x ∈ step es cur :=
  foldl_step_mem es cur cur x h

theorem reachFrom_mem (es : Edges) : ∀ (n : Nat) (cur : List Nat) (x : Nat), x ∈ cur → x ∈ reachFrom es n cur := by
  intro n
  induction n with
  | zero => intro cur x h; simpa [reachFrom] using h
  | succ n ih => intro cur x h; exact ih _ x (step_mem es cur x h)

/-- 건전성의 한 조각: 간선 `(a, b)` 가 있으면 `b` 는 `a` 의 도달 집합에 든다. -/
theorem edge_sub_reach (es : Edges) (a b : Nat) (h : (a, b) ∈ es) : b ∈ reachOf es a := by
  unfold reachOf
  apply reachFrom_mem
  exact List.mem_map.mpr ⟨(a, b), List.mem_filter.mpr ⟨h, by simp⟩, rfl⟩

end KLawC.GraphCheck
