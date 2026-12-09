/-!
# 위계 (Level)

법령의 위계를 열거형으로 둔다. `rank`가 작을수록 상위다.
같은 rank 안에서는 상하가 없다(예: 총리령과 부령).
-/
namespace KLawC

inductive Level
  | constitution  -- 헌법
  | statute       -- 법률
  | presDecree    -- 대통령령 (시행령)
  | ministerial   -- 총리령·부령 (시행규칙)
  | admRule       -- 행정규칙 (훈령·예규·고시)
  | ordinance     -- 조례
  | localRule     -- 지방자치단체의 규칙
  deriving DecidableEq, Repr, Inhabited

def Level.rank : Level → Nat
  | .constitution => 0 | .statute => 1 | .presDecree => 2 | .ministerial => 3
  | .admRule => 4 | .ordinance => 5 | .localRule => 6

/-- a 가 b 보다 엄격히 상위인가 -/
def Level.above (a b : Level) : Bool := decide (a.rank < b.rank)

theorem Level.above_irrefl (a : Level) : a.above a = false := by
  cases a <;> decide

theorem Level.above_trans (a b c : Level) (h1 : a.above b = true) (h2 : b.above c = true) :
    a.above c = true := by
  simp only [Level.above, decide_eq_true_eq] at *
  omega

end KLawC
