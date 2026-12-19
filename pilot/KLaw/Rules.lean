import KLaw.Kernel.Vote
import KLaw.Text.Constitution

/-!
# 의결 조항의 형식화

각 규칙과 원문(`Text`)의 짝은 `Fidelity.lean` 의 `#guard` 역번역 검사로 확인한다.
원문이 두 가지 이상으로 읽히는 곳은 해석 매개변수로 남긴다.
-/

namespace KLaw
open Text

def maj (b : Basis) : Req := ⟨Frac.majority, b⟩
def twoThirdsOf (b : Basis) : Req := ⟨Frac.twoThirds, b⟩

/-- 헌법 제49조 / 국회법 제109조: 일반의결정족수. -/
def general : VoteRule := ⟨some (maj .enrolled), maj .present⟩

/-- 헌법 제53조 제4항: 법률안 재의결. -/
def reVote : VoteRule := ⟨some (maj .enrolled), twoThirdsOf .present⟩

/-! ## 특별 규정과 제49조의 관계

제49조는 "헌법 또는 법률에 특별한 규정이 없는 한" 적용된다. 제65조 제2항처럼 찬성 요건만 정한 특별 규정이
있을 때 제49조의 출석 요건(재적 과반수 출석)까지 밀어내는가? 문언으로는 정해지지 않는다. -/
inductive SpecialReading where
  /-- 특별 규정이 제49조 전체를 대신한다: 출석 요건 없음 -/
  | replacesAll
  /-- 특별 규정은 찬성 요건만 대신한다: 제49조의 출석 요건은 남는다 -/
  | approveOnly
  deriving DecidableEq, Repr

/-- 찬성 요건만 정한 특별 규정을 규칙으로. -/
def special (sr : SpecialReading) (approve : Req) : VoteRule :=
  match sr with
  | .replacesAll => ⟨none, approve⟩
  | .approveOnly => ⟨some (maj .enrolled), approve⟩

/-- 헌법 제63조 제2항: 해임건의. -/
def dismissal (sr : SpecialReading) : VoteRule := special sr (maj .enrolled)
/-- 헌법 제64조 제3항: 의원 제명. -/
def expel (sr : SpecialReading) : VoteRule := special sr (twoThirdsOf .enrolled)
/-- 헌법 제77조 제5항: 계엄 해제 요구. -/
def martialLawLift (sr : SpecialReading) : VoteRule := special sr (maj .enrolled)
/-- 헌법 제130조 제1항: 헌법개정안 의결. -/
def amendVote (sr : SpecialReading) : VoteRule := special sr (twoThirdsOf .enrolled)

/-- 헌법 제130조 제2항: 국민투표. 선거권자 과반수의 투표와 투표자 과반수의 찬성. -/
def referendum : VoteRule := ⟨some (maj .electorate), maj .voters⟩

/-! ## 탄핵소추 (헌법 제65조 제2항)

"다만, 대통령에 대한 탄핵소추는 ... 3분의 2 이상". 대통령 권한대행(제71조)은 "대통령"인가? -/

/-- 탄핵소추 대상. -/
inductive Target where
  | president
  /-- 국무총리가 제71조에 따라 대통령 권한을 대행하는 중 -/
  | actingPrimeMinister
  /-- 법률이 정한 국무위원이 제71조에 따라 대통령 권한을 대행하는 중 -/
  | actingMinister
  | other
  deriving DecidableEq, Repr

inductive ActingReading where
  /-- 권한대행자는 본래 신분(국무총리 등)으로 본다: 과반수 (헌법재판소 2024헌나9, 재판관 5인) -/
  | byOffice
  /-- 권한대행자는 대통령에 준한다: 3분의 2 (같은 사건, 재판관 2인의 각하 의견) -/
  | asPresident
  deriving DecidableEq, Repr

def impeachApprove (ar : ActingReading) : Target → Req
  | .president => twoThirdsOf .enrolled
  | .actingPrimeMinister => match ar with
    | .byOffice => maj .enrolled
    | .asPresident => twoThirdsOf .enrolled
  | .actingMinister => match ar with
    | .byOffice => maj .enrolled
    | .asPresident => twoThirdsOf .enrolled
  | .other => maj .enrolled

def impeach (sr : SpecialReading) (ar : ActingReading) (tg : Target) : VoteRule :=
  special sr (impeachApprove ar tg)

/-! ## 한 묶음의 해석

이 시범판이 남겨 둔 모든 해석 선택지. -/
structure Reading where
  special : SpecialReading
  acting : ActingReading
  fail : FailReading
  deriving DecidableEq, Repr

def allReadings : List Reading := Id.run do
  let mut out := []
  for s in [SpecialReading.replacesAll, .approveOnly] do
    for a in [ActingReading.byOffice, .asPresident] do
      for f in [FailReading.allRejected, .attendVoid, .needVoid] do
        out := out ++ [⟨s, a, f⟩]
  return out

/-- `allReadings` 가 모든 `Reading` 조합을 빠짐없이 포함한다. 해석 선택지가 늘어나면 빌드가 실패한다. -/
theorem allReadings_complete (rd : Reading) : rd ∈ allReadings := by
  cases rd with
  | mk s a f =>
    cases s <;> cases a <;> cases f <;> decide

end KLaw
