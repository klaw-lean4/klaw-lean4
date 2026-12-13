import KLawC.Core.Level

/-!
# 조약의 위계 읽기 (`#190`)

헌법 제6조 제1항("헌법에 의하여 체결·공포된 조약과 일반적으로 승인된 국제법규는
국내법과 같은 효력을 가진다")에 따라 조약은 국내법과 같은 효력을 갖지만,
어느 국내법 위계와 같은지(항상 법률 / 국회 비준 동의 여부에 따라 법률 또는 대통령령 /
국내법과 별도 위계)는 해석이 갈린다.

AGENTS.md 3절에 따라 하나의 해석을 고르지 않고 `TreatyReading` 매개변수로 남긴다.
-/
namespace KLawC.TreatyLevel

/-- 조약의 국회 비준 동의 여부 (`국회비준동의여부` 원문 칸) -/
inductive Ratification
  | yes     -- Y (국회 비준 동의 있음)
  | no      -- N (국회 비준 동의 없음)
  | unknown -- 원문 칸이 비어 있거나 판독 불가
  deriving DecidableEq, Repr, Inhabited

/-- 조약 위계에 대한 해석 읽기 -/
inductive TreatyReading
  | distinct       -- 국내법과 별도 위계 (조약끼리·조약 안에서만 검사, 국내법과 상하 비교 안 함)
  | byRatification -- 국회 비준 동의 있으면 법률(1), 없으면 대통령령(2), 미상이면 비교 불가
  | alwaysStatute  -- 항상 법률(1)과 같은 위계
  deriving DecidableEq, Repr, Inhabited

def allReadings : List TreatyReading := [.distinct, .byRatification, .alwaysStatute]

/-- 읽기 `r` 아래에서 조약의 위계 서열 (`none`은 국내법과 상하 비교 불가) -/
def treatyRank (r : TreatyReading) (rat : Ratification) : Option Nat :=
  match r with
  | .distinct => none
  | .alwaysStatute => some Level.statute.rank
  | .byRatification =>
      match rat with
      | .yes => some Level.statute.rank
      | .no => some Level.presDecree.rank
      | .unknown => none

/-- 조약이 국내법 위계 `lv` 보다 엄격히 상위인가 -/
def treatyAbove (r : TreatyReading) (rat : Ratification) (lv : Level) : Bool :=
  match treatyRank r rat with
  | some k => decide (k < lv.rank)
  | none => false

/-- 국내법 위계 `lv` 가 조약보다 엄격히 상위인가 -/
def lawAboveTreaty (r : TreatyReading) (rat : Ratification) (lv : Level) : Bool :=
  match treatyRank r rat with
  | some k => decide (lv.rank < k)
  | none => false

/-- 어떤 읽기와 비준 상태에서 서열이 정해지든 조약은 헌법(0)보다 아래다 -/
theorem treaty_below_constitution (r : TreatyReading) (rat : Ratification) (k : Nat)
    (h : treatyRank r rat = some k) : Level.constitution.rank < k := by
  cases r <;> cases rat <;> simp [treatyRank, Level.rank] at h ⊢ <;> omega

/-- 별도 위계 읽기에서는 어떤 국내법 위계와도 상하가 정해지지 않는다 -/
theorem distinct_incomparable (rat : Ratification) (lv : Level) :
    treatyAbove .distinct rat lv = false ∧ lawAboveTreaty .distinct rat lv = false := by
  simp [treatyAbove, lawAboveTreaty, treatyRank]

/-- 국회 비준 동의 기준 읽기에서 Y는 법률, N은 대통령령과 같은 서열이다 -/
theorem ratified_matches_statute :
    treatyRank .byRatification .yes = some Level.statute.rank ∧
    treatyRank .byRatification .no = some Level.presDecree.rank := by
  decide

/-- 국회 비준 동의 여부가 비어 있으면 추정하지 않고 비교 불가로 남긴다 -/
theorem unknown_ratification_incomparable (lv : Level) :
    treatyAbove .byRatification .unknown lv = false ∧
    lawAboveTreaty .byRatification .unknown lv = false := by
  simp [treatyAbove, lawAboveTreaty, treatyRank]

/-- 헌법은 서열이 정해진 모든 읽기에서 조약보다 상위다 -/
theorem constitution_above_ranked_treaty (r : TreatyReading) (rat : Ratification) (k : Nat)
    (h : treatyRank r rat = some k) : lawAboveTreaty r rat .constitution = true := by
  have hk := treaty_below_constitution r rat k h
  simp [lawAboveTreaty, h, hk]

end KLawC.TreatyLevel
