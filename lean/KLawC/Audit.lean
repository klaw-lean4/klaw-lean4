import KLawC.AuditCmd
import KLawC.Core
import KLawC.Theories
import KLawC.Examples.Yaksa
import KLawC.Examples.LocalFine
/-!
# 공리 감사

`KLawC` 이름공간의 모든 선언이 표준 공리(`propext`, `Classical.choice`, `Quot.sound`)만 쓰는지
빌드 중에 확인한다. 하나라도 어기면 오류로 빌드가 깨진다. 성공하면 "axiom audit ok: N declarations" 를 출력한다.
미완성 증명이나 컴파일러 신뢰 결정 절차가 남기는 공리도 여기서 걸린다.
생성 프로젝트에서는 생성기가 모든 모듈을 import 하는 Audit.lean 을 따로 쓴다.
-/

#audit_axioms
