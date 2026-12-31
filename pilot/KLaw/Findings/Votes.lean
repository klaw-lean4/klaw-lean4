import KLaw.Rules
import KLaw.Cases.Impeachments

/-!
# 발견: 의결 조항

각 정리는 "모든 해석에서 성립"(확실한 성질)이거나, 해석에 따라 결과가 갈리는 구체적 집계를 증인으로 제시한다.
-/

namespace KLaw

/-! ## 발견 1. 제49조 후단("가부동수인 때에는 부결된 것으로 본다")은 전단에서 이미 따라 나온다

찬성이 출석의 절반 이하이면 "출석의원 과반수의 찬성"을 못 채운다. 가부동수(찬성 = 반대)는 그 특수한 경우다.
후단은 논리적으로 군더더기다(해롭지는 않다: 확인적 규정). -/
theorem tie_already_fails (e p yes : Nat) (h : 2 * yes ≤ p) :
    general.approveOk ⟨e, p, yes, 0, none⟩ = false := by
  simp [general, VoteRule.approveOk, Req.count, Tally.base, Frac.meets, maj, Frac.majority]
  omega

/-! ## 발견 2. 특별 규정에 제49조 출석 요건이 남는지는 가결에 영향이 없다

제63조②, 제64조③, 제65조②, 제77조⑤, 제130조①은 찬성 요건만 "재적의원" 기준으로 정한다. 제49조의 출석 요건
(재적 과반수 출석)을 덧붙여 읽든 말든 가결 여부는 같다: 재적 과반수가 찬성했다면 이미 재적 과반수가 출석한 것이다.
이 모호성은 실재하지만 무해하다는 것이 증명된다. (재적이 0 인 국회는 제외: 그때는 "3분의 2 이상" 이 0표로 채워진다.) -/
theorem attend_harmless (approve : Req)
    (hA : approve = maj .enrolled ∨ approve = twoThirdsOf .enrolled)
    (e p y : Nat) (hy : y ≤ p) (hp : p ≤ e) (he : 0 < e) :
    (special .replacesAll approve).passes ⟨e, p, y, 0, none⟩ =
    (special .approveOnly approve).passes ⟨e, p, y, 0, none⟩ := by
  rcases hA with rfl | rfl
  · simp [special, VoteRule.passes, VoteRule.saneFor, Basis.isNational, VoteRule.attendOk,
      VoteRule.approveOk, Req.count, Tally.base, Tally.voters, Tally.attendCount, Frac.meets, maj, Frac.majority, hy, hp]
    omega
  · have key : 2 * e ≤ y * 3 → e < p * 2 := by intro; omega
    by_cases h : 2 * e ≤ y * 3
    · simp [special, VoteRule.passes, VoteRule.saneFor, Basis.isNational, VoteRule.attendOk,
        VoteRule.approveOk, Req.count, Tally.base, Tally.voters, Tally.attendCount, Frac.meets, maj, twoThirdsOf,
        Frac.majority, Frac.twoThirds, hy, hp, h, key h]
    · simp [special, VoteRule.passes, VoteRule.saneFor, Basis.isNational, VoteRule.attendOk,
        VoteRule.approveOk, Req.count, Tally.base, Tally.voters, Tally.attendCount, Frac.meets, maj, twoThirdsOf,
        Frac.majority, Frac.twoThirds, hy, hp, h]

/-! ## 발견 3. 권한대행 탄핵 정족수의 모호성은 실재하며, 갈리는 구간은 정확히 찬성 151~199표다

재적 300 일 때 두 해석이 다른 결론을 내는 찬성 수는 151 이상 199 이하, 그리고 그때뿐이다.
2024.12.27. 한덕수 표결(찬성 192)이 바로 이 구간에 있었다. -/
def actingDiffers (sr : SpecialReading) (y : Nat) : Bool :=
  (impeach sr .byOffice .actingPrimeMinister).passes ⟨300, 300, y, 0, none⟩ !=
  (impeach sr .asPresident .actingPrimeMinister).passes ⟨300, 300, y, 0, none⟩

theorem acting_zone :
    ∀ sr ∈ [SpecialReading.replacesAll, .approveOnly], ∀ y, y < 301 →
      (actingDiffers sr y = true ↔ 151 ≤ y ∧ y ≤ 199) := by
  decide +kernel

/-- 국무위원 권한대행도 총리 권한대행과 같이 본래 신분 해석(과반수)과 대통령 준용 해석(3분의 2)이 갈린다. -/
def actingMinisterDiffers (sr : SpecialReading) (y : Nat) : Bool :=
  (impeach sr .byOffice .actingMinister).passes ⟨300, 300, y, 0, none⟩ !=
  (impeach sr .asPresident .actingMinister).passes ⟨300, 300, y, 0, none⟩

theorem acting_minister_zone :
    ∀ sr ∈ [SpecialReading.replacesAll, .approveOnly], ∀ y, y < 301 →
      (actingMinisterDiffers sr y = true ↔ 151 ≤ y ∧ y ≤ 199) := by
  decide +kernel

theorem han2024_depends :
    (impeach .replacesAll .byOffice .actingPrimeMinister).passes han2024.tally = true ∧
    (impeach .replacesAll .asPresident .actingPrimeMinister).passes han2024.tally = false := by
  decide

/-- 국무위원 권한대행도 방향까지 고정한다: 재적 300·찬성 192에서 본래 신분 해석(과반수)은
가결, 대통령 준용 해석(3분의 2)은 부결이다. 구간 정리(`acting_minister_zone`)만으로는
두 해석의 정족수를 맞바꿔도 통과하므로 이 방향 가드가 필요하다. -/
theorem acting_minister_depends :
    (impeach .replacesAll .byOffice .actingMinister).passes ⟨300, 300, 192, 0, none⟩ = true ∧
    (impeach .replacesAll .asPresident .actingMinister).passes ⟨300, 300, 192, 0, none⟩ = false := by
  decide

/-! ## 발견 4. "불성립"과 "부결"의 구분은 가결에는 영향이 없지만, 국회법 제92조(일사부재의)를 통해 결과를 바꾼다

국회법 제92조는 "부결된 안건"만 같은 회기에 다시 낼 수 없게 한다. 불성립은 부결인가? -/

/-- 해석이 무엇이든 가결 여부는 같다. -/
theorem fail_readings_agree_on_pass (rd₁ rd₂ : FailReading) (r : VoteRule) (t : Tally) :
    (outcome rd₁ r t = .passed) ↔ (outcome rd₂ r t = .passed) := by
  by_cases hs : r.saneFor t
  · by_cases h : r.passes t
    · simp [outcome, hs, h]
    · cases rd₁ <;> cases rd₂ <;> by_cases ha : r.attendOk t <;> simp [outcome, hs, h, ha] <;> split <;> simp
  · simp [outcome, hs]

/-- 국회법 제92조: 같은 회기에 다시 낼 수 없는가. -/
def barredSameSession : Outcome → Bool
  | .rejected => true
  | _ => false

/-- 2024.12.7. 1차 표결: 문언만 보면(allRejected) 부결이라 같은 회기 재발의가 막히고,
국회의장의 처리(needVoid)대로면 불성립이라 막히지 않는다. 실제로 야당은 다음 회기(임시회)를 새로 열고 다시 냈다. -/
theorem yoon2024a_session_bar :
    barredSameSession (yoon2024a.predict ⟨.replacesAll, .byOffice, .allRejected⟩) = true ∧
    barredSameSession (yoon2024a.predict ⟨.replacesAll, .byOffice, .needVoid⟩) = false := by
  decide

/-- **소수파의 선택권.** `needVoid` 해석에서 재적 300 중 101명 이상인 소수파는 대통령 탄핵소추를 늘 막을 수 있는데,
그 방식에 따라 일사부재의 적용 여부를 고를 수 있다: 표결에 불참하면 불성립(같은 회기 재발의 가능),
참여해서 반대하면 부결(같은 회기 재발의 불가). 다수파가 아니라 소수파가 재발의 가능 여부를 정한다.
(나머지는 전원 찬성한다고 둔다: 다수파에 가장 유리한 경우.) -/
theorem minority_chooses :
    ∀ b, b < 301 → 101 ≤ b →
      outcome .needVoid (impeach .replacesAll .byOffice .president) ⟨300, 300 - b, 300 - b, 0, none⟩ = .void ∧
      outcome .needVoid (impeach .replacesAll .byOffice .president) ⟨300, 300, 300 - b, 0, none⟩ = .rejected := by
  decide +kernel

end KLaw
