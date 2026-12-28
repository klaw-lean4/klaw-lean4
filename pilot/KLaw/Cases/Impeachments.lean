import KLaw.Rules

/-!
# 번역 충실도 검사 2: 실제 표결 기록을 단위 테스트로

국회 본회의의 실제 탄핵소추 표결 다섯 건. 형식화가 각 표결을 기록된 결과와 같게 계산하는지 커널이 확인한다.
더 나아가, 남겨 둔 해석 12가지 가운데 **어느 해석이 기록과 맞는지**를 계산한다. 기록이 해석을 골라 준다.

수치 출처 (2차 보도. 국회 회의록과 대조 필요):
* 2004.3.12. 노무현: 투표 195, 찬성 193, 반대 2 (데일리팜 등). 재적 271 은 기억에 의존: 회의록 확인 필요.
* 2016.12.9. 박근혜: 재적 300, 투표 299, 찬성 234.
* 2024.12.7. 윤석열(1차): 투표 195, 정족수 200 미달로 "투표 불성립", 개표하지 않음 (뉴시스).
* 2024.12.14. 윤석열(2차): 재적 300, 투표 300, 찬성 204 (뉴시스).
* 2024.12.27. 한덕수(대통령 권한대행): 재석 192, 찬성 192, 의장이 과반수(151) 적용 (경향신문).
  헌법재판소 2025.3.24. 2024헌나9: 재판관 5인 과반수 정족수가 맞다, 2인 3분의 2 가 맞다(각하).
-/

namespace KLaw

structure Case where
  name : String
  target : Target
  tally : Tally
  recorded : Outcome

def roh2004 : Case := ⟨"2004 노무현", .president, ⟨271, 195, 193, 0, some 195⟩, .passed⟩
def park2016 : Case := ⟨"2016 박근혜", .president, ⟨300, 299, 234, 0, some 299⟩, .passed⟩
/-- 개표하지 않았으므로 찬성 수는 모른다. 0 으로 두고, 아래에서 195 이하 모든 값에 대해 따로 증명한다. -/
def yoon2024a : Case := ⟨"2024.12.7 윤석열(1차)", .president, ⟨300, 195, 0, 0, some 195⟩, .void⟩
def yoon2024b : Case := ⟨"2024.12.14 윤석열(2차)", .president, ⟨300, 300, 204, 0, some 300⟩, .passed⟩
/-- 재석 192 표결. 기권·무효가 별도로 보고되지 않아 `voters?` 는 `none`(`present` 사용)으로 둔다. -/
def han2024 : Case := ⟨"2024.12.27 한덕수(권한대행)", .actingPrimeMinister, ⟨300, 192, 192, 0, none⟩, .passed⟩

def cases : List Case := [roh2004, park2016, yoon2024a, yoon2024b, han2024]

def Case.predict (rd : Reading) (c : Case) : Outcome :=
  outcome rd.fail (impeach rd.special rd.acting c.target) c.tally

def Case.fits (rd : Reading) (c : Case) : Bool := c.predict rd == c.recorded

/-- 다섯 건 모두와 맞는 해석. -/
def consistent : List Reading := allReadings.filter (fun rd => cases.all (·.fits rd))

/-- **기록이 해석을 골라 준다.** 12가지 해석 가운데 다섯 표결 기록과 모두 맞는 것은 정확히 둘이다:
권한대행은 본래 신분으로(`byOffice`), 불성립은 "출석 요건을 못 채우거나 투표자 수가 필요한 찬성 수에 못 미칠 때"(`needVoid`).
제49조 출석 요건이 특별 규정에도 남는지(`special`)는 기록으로 가려지지 않는다. -/
theorem records_pick_readings :
    consistent = [⟨.replacesAll, .byOffice, .needVoid⟩, ⟨.approveOnly, .byOffice, .needVoid⟩] := by
  decide

/-- 1차 윤석열 표결은 재석 수를 모른다(투표 195만 기록). 재석이 195~300 어느 값이어도
`needVoid` 해석에서는 불성립이다. 재석을 투표자 수와 같다고 적은 인코딩이 결론을 만들지 않는다.
대조: `attendVoid` 해석은 출석 요건이 없거나(`replacesAll`) 재적 과반수 151(`approveOnly`)이라
재석 195~300 전 구간에서 재석 인코딩과 무관하게 부결이 되어 기록(불성립)과 맞지 않는다. -/
theorem yoon2024a_void_any_present :
    ∀ p, p < 301 → 195 ≤ p →
      outcome .needVoid (impeach .approveOnly .byOffice .president) ⟨300, p, 0, 0, some 195⟩ = .void := by
  decide +kernel

theorem yoon2024a_attendVoid_rejected_any_present :
    ∀ sr ∈ [SpecialReading.replacesAll, .approveOnly], ∀ ar ∈ [ActingReading.byOffice, .asPresident],
      ∀ p, p < 301 → 195 ≤ p →
        outcome .attendVoid (impeach sr ar .president) ⟨300, p, 0, 0, some 195⟩ = .rejected := by
  decide +kernel

/-- 1차 윤석열 표결은 찬성이 몇 표였든(0~195) `needVoid` 해석에서 불성립이다. 찬성 수를 0 으로 둔 것이 결과에
영향을 주지 않는다. -/
theorem yoon2024a_void_any_yes :
    ∀ sr ∈ [SpecialReading.replacesAll, .approveOnly], ∀ ar ∈ [ActingReading.byOffice, .asPresident],
      ∀ y, y < 196 → outcome .needVoid (impeach sr ar .president) ⟨300, 195, y, 0, some 195⟩ = .void := by
  decide +kernel

end KLaw
