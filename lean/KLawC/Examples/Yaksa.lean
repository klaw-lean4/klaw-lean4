import KLawC.Core.Readings
import KLawC.Theories.Fit
/-!
# 실제 예: 약사법 제21조의2 제2항 (약국 양도 신고)

  A (같은 항 전단): 시장·군수·구청장은 제1항에 따른 신고를 받은 경우에는 그 내용을 검토하여
     이 법에 적합하면 신고를 수리하여야 한다.
  B (같은 항 후단): 이 경우 시장·군수·구청장은 양수인이 약사 또는 한약사가 아니거나 제5조 각 호의
     어느 하나에 해당하는 경우에는 신고를 수리하여서는 아니 된다.

파이프라인은 이 쌍을 C 등급(증인 상황에서 의무·금지 충돌)으로 올렸다. 아래는
  1. 원자를 독립으로 보면 정말 증인이 있다 (후보가 거짓 계산이 아님),
  2. '이 법에 적합'의 의미(같은 법의 금지 조건과 양립 불가)를 제약으로 넣으면
     아래에 열거한 비공집합 읽기 목록 `readings = [R1, R2]`의 **모든 읽기**에서, **모든 상황**에 대해 충돌이 없다 (#889),
를 커널로 증명한다. 2 는 2^n 열거가 아니라 일반 정리 `fit_resolves_all` 로 닫힌다.

원자: 0 신고를 받음 · 1 이 법에 적합 · 2 양수인이 약사 · 3 양수인이 한약사 · 4 제5조 각 호 해당
행위 0 = 신고 수리. '이 경우'는 전단의 조건(0)을 가리키는 조응어로 푼다.
-/
namespace KLawC.Examples.Yaksa
open KLawC.Deontic

def A : Norm := { mod := .obl, act := 0, conds := [(0, false), (1, false)], excs := [] }

/-- 읽기 1: "(약사 또는 한약사)가 아니거나 제5조 해당" → 금지 규범 둘 (선언을 나눔). -/
def B11 : Norm := { mod := .proh, act := 0, conds := [(0, false), (2, true), (3, true)], excs := [] }
def B12 : Norm := { mod := .proh, act := 0, conds := [(0, false), (4, false)], excs := [] }
def R1 : List Norm := [B11, B12]

/-- 읽기 2: "약사 또는 (한약사가 아니거나) 또는 제5조 해당" (문법상 가능한 다른 묶음). -/
def B21 : Norm := { mod := .proh, act := 0, conds := [(0, false), (2, false)], excs := [] }
def B22 : Norm := { mod := .proh, act := 0, conds := [(0, false), (3, true)], excs := [] }
def R2 : List Norm := [B21, B22, B12]

def readings : List (List Norm) := [R1, R2]

/-- 1. 원자를 독립으로 보면: 두 읽기 모두에 충돌 증인이 있다 (신고 받음, 적합, 비약사·비한약사). -/
theorem witness_R1 : ∃ b ∈ R1, clash A b (ofList [0, 1]) = true := ⟨B11, by simp [R1], by decide +kernel⟩
theorem witness_R2 : ∃ b ∈ R2, clash A b (ofList [0, 1]) = true := ⟨B22, by simp [R2], by decide +kernel⟩

/-- 2. 적합 제약 아래에서는 비공집합 열거 읽기 목록 `readings`의 모든 읽기, 모든 상황, 모든 금지 규범에 대해 충돌이 없다. -/
theorem readings_nonempty : readings ≠ [] :=
  (KLawC.forall_of_allReadingsNonempty readings (fun _ => true) (by decide +kernel)).1

theorem no_conflict_all_readings :
    ∀ bs ∈ readings, ∀ v : Val, sat (bs.map (fitClause 1)) v = true → ∀ b ∈ bs, clash A b v = false :=
  fun bs _ v hs => fit_resolves_all A bs 1 (by decide) v hs

end KLawC.Examples.Yaksa
