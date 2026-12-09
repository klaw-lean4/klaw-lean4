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

end KLawC
