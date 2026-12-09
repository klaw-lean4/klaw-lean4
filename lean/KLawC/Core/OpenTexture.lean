/-!
# 열린 개념 (open texture)

"정당한 사유", "상당한 기간", "공익상 필요" 같은 불확정 개념은 해석하지 않는다.
생성 코드에서는 이런 개념이 조건 원자(자연수 번호)로만 나타나고, 정리는 모든 배정 `∀ v : Val` 에 대해 진술한다.

법령 전체에 공통인 불확정 술어를 Lean 상수로 둘 필요가 생기면 **이 파일에서만** `opaque` 로 선언한다.
`scripts/check.sh` 가 다른 파일의 `opaque` 를 막는다. `opaque` 는 커널이 펼치지 않으므로
이것에 기대는 정리는 그 술어가 무엇이든 성립하는 것만 증명할 수 있다 (바라는 성질).
-/
namespace KLawC.OpenTexture

/-- 불확정 개념의 이름표 (사람이 읽는 용도). 생성기가 원자 번호와 함께 기록한다. -/
structure Term where
  atom : Nat
  phrase : String
  deriving Repr

end KLawC.OpenTexture
