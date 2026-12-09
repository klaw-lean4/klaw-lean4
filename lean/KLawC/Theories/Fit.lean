import KLawC.Core.Deontic
/-!
# 배경 제약과 '이 법에 적합' (손으로 씀)

조건 원자는 해석하지 않은 명제지만, 원자끼리 완전히 독립은 아니다.
"이 법에 적합하면"은 같은 법의 다른 규범을 가리키는 메타 술어다. 이 법의 금지 조건이 성립하는
상황에서 '이 법에 적합'이 참일 수는 없다. 이 제약을 CNF 절로 만들고, 그 아래에서 충돌이
없음을 모든 상황에 대해 증명한다.
-/
namespace KLawC.Deontic

/-- 절 = 리터럴의 논리합. 제약 = 절의 논리곱. -/
abbrev CNFClause := List (Nat × Bool)

def sat (cs : List CNFClause) (v : Val) : Bool := cs.all (fun cl => cl.any (lit v))

/-- 금지 규범 b 에 대한 적합 제약: ¬적합 ∨ ¬(b 의 조건이 모두 서고 예외가 모두 거짓). 즉 적합 → b 가 적용되지 않는다. -/
def fitClause (fit : Nat) (b : Norm) : CNFClause :=
  (fit, true) :: (b.conds.map (fun c => (c.1, !c.2)) ++ b.excs.map (fun e => (e, false)))

theorem lit_neg (v : Val) (c : Nat × Bool) : lit v (c.1, !c.2) = !(lit v c) := by
  rcases c with ⟨x, s⟩
  cases s <;> cases h : v x <;> simp [lit, h]

/-- 일반 정리 (열거 없음): A 가 '적합'을 조건으로 갖고, 상황이 B 에 대한 적합 제약을 만족하면,
    A 와 B 는 어떤 상황에서도 충돌하지 않는다. B 의 조건·예외 개수와 무관하다. -/
theorem fit_resolves (a b : Norm) (fit : Nat) (hfit : (fit, false) ∈ a.conds)
    (v : Val) (hs : sat [fitClause fit b] v = true) : clash a b v = false := by
  cases hc : clash a b v
  · rfl
  · exfalso
    simp only [clash, Bool.and_eq_true] at hc
    obtain ⟨⟨⟨_, _⟩, ha⟩, hb⟩ := hc
    simp only [Norm.applies, Bool.and_eq_true, List.all_eq_true, Bool.not_eq_true',
      List.any_eq_false] at ha hb
    have hv : v fit = true := by simpa [lit] using ha.1 _ hfit
    simp only [sat, fitClause, List.all_cons, List.all_nil, Bool.and_true, List.any_cons,
      Bool.or_eq_true, List.any_eq_true, List.mem_append, List.mem_map] at hs
    rcases hs with h | ⟨_, ⟨c, hc, rfl⟩ | ⟨e, he, rfl⟩, hl⟩
    · simp [lit, hv] at h
    · rw [lit_neg] at hl
      have := hb.1 c hc
      simp [this] at hl
    · have hbe := hb.2 e he
      simp [lit, hbe] at hl

/-- 여러 금지 규범(선언 조건을 나눈 것)에 대해서도 성립한다. -/
theorem fit_resolves_all (a : Norm) (bs : List Norm) (fit : Nat) (hfit : (fit, false) ∈ a.conds)
    (v : Val) (hs : sat (bs.map (fitClause fit)) v = true) : ∀ b ∈ bs, clash a b v = false := by
  intro b hb
  apply fit_resolves a b fit hfit v
  simp only [sat, List.all_eq_true, List.mem_map] at hs
  simp only [sat, List.all_cons, List.all_nil, Bool.and_true]
  exact hs _ ⟨b, hb, rfl⟩

end KLawC.Deontic
