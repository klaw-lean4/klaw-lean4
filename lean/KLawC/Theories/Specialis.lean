import KLawC.Core.Deontic
/-!
# 특별법 우선 (lex specialis)

같은 위계의 두 규범 `g`(일반)와 `s`(특별)가 같은 행위에 반대 양상을 정하고, `s`의 요건이 `g`의 요건을 모두
포함하면 `s`는 `g`의 특수한 경우다. 이때 두 가지를 증명한다.

- `special_case`: `s`의 요건이 성립하는 모든 상황에서 `g`의 요건도 성립한다. 그래서 우선순위 없이는
  `s`가 적용되는 상황마다 충돌이 생긴다(`clash_without_priority`, 예외가 없을 때). 우선순위가 꼭 필요하다는 뜻이다.
- `resolves`: `g`가 `s`에 양보한다(`s`가 적용되는 상황에서는 `g`가 적용되지 않는다)고 읽으면 어떤 상황에서도 충돌이 없다.

생성 코드는 포함 관계 `subsumes g s = true`를 `decide`로 커널에 확인받는다. 이것이 파이썬의
"요건이 더 구체적인 쪽" 판단을 대신한다. 양보한다는 읽기 자체는 법 해석의 원칙이므로 정리의 전제로 드러나 있다.
-/
namespace KLawC.Specialis
open KLawC.Deontic

/-- `g`의 요건 리터럴이 모두 `s`의 요건에 있는가. -/
def subsumes (g s : Norm) : Bool := g.conds.all (fun c => s.conds.contains c)

theorem special_case (g s : Norm) (h : subsumes g s = true) :
    ∀ v, s.conds.all (lit v) = true → g.conds.all (lit v) = true := by
  intro v hs
  simp only [subsumes, List.all_eq_true, List.contains_iff_mem] at h hs ⊢
  intro c hc
  exact hs c (by simpa using h c hc)

theorem clash_without_priority (g s : Norm) (h : subsumes g s = true) (hact : g.act = s.act)
    (hop : opposed g.mod s.mod = true) (eg : g.excs = []) :
    ∀ v, s.applies v = true → clash g s v = true := by
  intro v hs
  have hs' := hs
  simp only [Norm.applies, Bool.and_eq_true, Bool.not_eq_true'] at hs'
  have hg := special_case g s h v hs'.1
  have ga : g.applies v = true := by simp [Norm.applies, hg, eg]
  simp only [clash, hact, hop, ga, hs, beq_self_eq_true, Bool.and_self]

/-- `g`가 `s`에 양보한 뒤의 적용: `s`가 적용되면 `g`는 적용되지 않는다. -/
def yieldTo (g s : Norm) (v : Val) : Bool := g.applies v && !(s.applies v)

/-- 양보한 뒤의 충돌. -/
def effClash (g s : Norm) (v : Val) : Bool :=
  g.act == s.act && opposed g.mod s.mod && yieldTo g s v && s.applies v

theorem resolves (g s : Norm) : ∀ v, effClash g s v = false := by
  intro v
  simp only [effClash, yieldTo]
  cases s.applies v <;> simp

end KLawC.Specialis
