/-!
# 읽기(reading)는 매개변수

문법이 낸 읽기 목록에 대해 "모든 읽기에서"·"어떤 읽기에서"를 진술한다.
Bool 판정 `List.all`·`List.any` 와 명제 `∀ r ∈ rs`·`∃ r ∈ rs` 사이의 다리를 한 번만 증명해 두고,
생성 코드는 `decide` 로 Bool 쪽을 닫은 뒤 이 정리로 명제를 얻는다.
-/
namespace KLawC

theorem forall_readings {α} (rs : List α) (p : α → Bool) (h : rs.all p = true) : ∀ r ∈ rs, p r = true :=
  fun r hr => List.all_eq_true.mp h r hr

theorem exists_reading {α} (rs : List α) (p : α → Bool) (h : rs.any p = true) : ∃ r ∈ rs, p r = true :=
  List.any_eq_true.mp h

/-- 빈 읽기 목록(`rs = []`)이 공허하게 통과하는 것을 막는 비공집합 전칭 판정 (#889). -/
def allReadingsNonempty {α} (rs : List α) (p : α → Bool) : Bool :=
  !rs.isEmpty && rs.all p

theorem forall_of_allReadingsNonempty {α} (rs : List α) (p : α → Bool)
    (h : allReadingsNonempty rs p = true) : rs ≠ [] ∧ ∀ r ∈ rs, p r = true := by
  unfold allReadingsNonempty at h
  rcases Bool.and_eq_true_iff.mp h with ⟨hne, hall⟩
  refine ⟨?_, forall_readings rs p hall⟩
  cases rs with
  | nil => simp at hne
  | cons _ _ => exact List.cons_ne_nil _ _

example : allReadingsNonempty ([] : List Nat) (fun _ => true) = false := by decide
example : allReadingsNonempty [1, 2] (fun x => decide (1 ≤ x)) = true := by decide

end KLawC
