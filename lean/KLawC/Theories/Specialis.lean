import KLawC.Core.Deontic
/-!
# 특별법 우선 (lex specialis)

같은 위계의 두 규범 `g`(일반)와 `s`(특별)가 같은 행위에 반대 양상을 정하고, `s`의 요건·예외가 `g`의 요건·예외를
모두 포함하면(`g.conds ⊆ s.conds` 및 `g.excs ⊆ s.excs`) `s`는 `g`의 특수한 경우다. 이때 세 가지를 증명한다.

- `special_case`: `s`의 요건이 성립하는 모든 상황에서 `g`의 요건도 성립한다.
- `special_case_applies`: `s`가 적용되는 모든 상황에서(`s`의 요건이 모두 서고 예외가 모두 거짓일 때) `g`도 적용된다.
  그래서 우선순위 없이는 `s`가 적용되는 상황마다(일반 규범 `g`에 예외가 있더라도) 충돌이 생긴다(`clash_without_priority`).
  우선순위가 꼭 필요하다는 뜻이다.
- `resolves`: `g`가 `s`에 양보한다(`s`가 적용되는 상황에서는 `g`가 적용되지 않는다)고 읽으면 어떤 상황에서도 충돌이 없다.

생성 코드는 조건·예외 포함 관계 `subsumes g s = true`를 `decide`로 커널에 확인받는다. 이것이 생성기의
"요건·예외가 더 구체적인 쪽" 판단을 대신한다. 양보한다는 읽기 자체는 법 해석의 원칙이므로 정리의 전제로 드러나 있다.
-/
namespace KLawC.Specialis
open KLawC.Deontic

/-- `g`의 요건 리터럴과 예외 원자가 모두 `s`의 요건과 예외에 있는가. -/
def subsumes (g s : Norm) : Bool :=
  g.conds.all (fun c => s.conds.contains c) && g.excs.all (fun e => s.excs.contains e)

private def exGen : Norm := { mod := .perm, act := 0, conds := [], excs := [] }
private def exSpecExc : Norm := { mod := .nopower, act := 0, conds := [], excs := [0] }
private def exBadGenExc : Norm := { mod := .perm, act := 0, conds := [], excs := [0] }

/-- 조건은 같고 특별 규범에만 예외(`excs`)가 더 있는 경우 `subsumes`가 참이 되고, 역방향(`g.excs`가 `s.excs`에 없음)은 거짓이 된다. -/
theorem subsumes_excs_only : subsumes exGen exSpecExc = true := by decide
theorem not_subsumes_missing_exc : subsumes exBadGenExc exGen = false := by decide

theorem special_case (g s : Norm) (h : subsumes g s = true) :
    ∀ v, s.conds.all (lit v) = true → g.conds.all (lit v) = true := by
  intro v hs
  simp only [subsumes, Bool.and_eq_true, List.all_eq_true, List.contains_iff_mem] at h hs ⊢
  intro c hc
  exact hs c (by simpa using h.1 c hc)

theorem special_case_applies (g s : Norm) (h : subsumes g s = true) :
    ∀ v, s.applies v = true → g.applies v = true := by
  intro v hs
  have hc_sub := special_case g s h v
  simp only [subsumes, Bool.and_eq_true, List.all_eq_true, List.contains_iff_mem] at h
  simp only [Norm.applies, Bool.and_eq_true, Bool.not_eq_true', List.any_eq_false] at hs ⊢
  refine ⟨hc_sub hs.1, ?_⟩
  intro e he
  exact hs.2 e (by simpa using h.2 e he)

theorem clash_without_priority (g s : Norm) (h : subsumes g s = true) (hact : g.act = s.act)
    (hop : opposed g.mod s.mod = true) :
    ∀ v, s.applies v = true → clash g s v = true := by
  intro v hs
  have ga := special_case_applies g s h v hs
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
