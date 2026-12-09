# part4: Dragon Book 줄 13700-18061 (파일 끝)

## (a) 범위와 절 제목
5.6 Summary, 5.7 References(5장 끝) / 6장 Intermediate-Code Generation: 6.1 Variants of Syntax Trees(DAG, value-number), 6.2 Three-Address Code(quadruple/triple/SSA), 6.3 Types and Declarations, 6.4 Translation of Expressions, 6.5 Type Checking(변환, 오버로딩, 추론, unification), 6.6 Control Flow, 6.7 Backpatching, 6.8 Switch-Statements, 6.9 Procedures, 6.10-6.11 / 7장 Run-Time Environments: 7.1 Storage Organization, 7.2 Stack Allocation(activation tree), 7.3 Nonlocal Data(access link, display), 7.4 Heap Management, 7.5 Garbage Collection 입문, 7.6 Trace-Based Collection(7.6.3 Algorithm 7.14 도입부에서 끝남). 전 줄 읽음.

## (b) 적용 기법
- **S-attributed SDD / postfix SDT**: 5단계 의미 속성은 전부 synthesized(집합값)로 두고 reduce 시점에 계산. 불변식: 속성 의존이 비순환이라 평가 순서가 항상 존재. 문맥(현재 법령, 약칭표)만 inherited로 내려보내는 L-attributed 확장은 허용.
- **Marker nonterminal (ε 생산)**: 파싱 중 "현재 조/항 위치" 같은 문맥 스냅샷을 속성으로 캡처할 때 쓴다. 문법 액션을 끝으로 몰아 Earley/SPPF 위에서도 후처리 가능.
- **Value-number / hash-consing DAG**: 동일 (op, 자식) 서명 노드를 하나로 공유. 조건 atom, 조문 참조, SPPF 노드, Norm 중복 제거에 적용; 동일성은 정수 비교, clash 검사 전 정규화 단계.
- **Type expressions + structural vs name equivalence**: level typing과 숫자 구간 타입의 판정 규칙. 용어 정의는 name equivalence(이름 같으면 같음)로, 값 타입은 structural로 구분해 구현.
- **Symbol table chain (Env.push / new Env(top))와 record field 규칙**: 법령>약칭>조>항 스코프를 부모 링크 가진 Env로 구현. 같은 스코프 내 이름 중복 = "정의 충돌" 검사(필드명 유일 조건과 동일), 스코프 밖 동명은 허용.
- **Nesting depth + access link / display**: 헌법>법률>시행령>시행규칙>조례의 level을 nesting depth로 보고, "이 영/같은 법" 같은 비지역 참조를 depth 차만큼 위로 따라 해석. display d[level] 배열로 level별 현재 법령을 O(1) 조회.
- **Procedure parameter가 access link를 함께 전달(closure)**: 준용(대상 규정을 다른 문맥에 적용)은 규정과 정의 문맥을 쌍으로 넘겨야 용어 해석이 정의 측 스코프로 고정된다.
- **Activation tree / 열린 활성 = 조상 경로**: 준용 호출 그래프 DFS에서 현재 경로(스택)에 이미 있는 노드를 다시 만나면 순환. 진입/탈출 pre/post 순서 불변식.
- **Reachability: root set + Unscanned worklist (mark phase; Free/Unreached/Unscanned/Scanned 4상태)**: 위임/준용의 전이적 도달 집합 계산과 "어느 근거에서도 도달 안 되는 조문" 탐지. 종료 시 Unscanned가 비어 있음이 완결 조건. reference counting은 순환 참조(준용 순환)를 못 잡으므로 쓰지 말 것.
- **Backpatching (makelist/merge/backpatch, truelist/falselist/nextlist)**: 앞쪽 미해결 참조("제N조", "대통령령으로 정한다")를 미해결 리스트에 두고 대상이 적재되면 일괄 채움. 최종에 남은 리스트 = dangling/위임 미이행 보고. 한 패스로 가능.
- **goto/break의 라벨별 미해결 리스트**: 라벨(약칭, 조 번호)당 리스트를 유지, 정의 시점에 패치. 라벨 중복/부재 검사 포함.
- **Short-circuit/jumping code (B.true/B.false 교환, ! = 출구 교환)**: 요건 조건/단서 예외의 and/or/not 구조를 출구 두 개짜리 식으로 정규화; 부정은 true/false 교환으로(De Morgan) 처리해 condition atom 트리를 일관되게 만든다.
- **Type synthesis 규칙 + coercion(max/lub, widen)**: 수치 상한 비교에서 단위(원/천원, 일/월) 환산을 명시적 widen 노드로 삽입하고, 환산 불가는 오류로. 서명 기반 overloading 해소: 같은 용어도 (용어, 맥락 타입) 서명으로 정의 선택.
- **Unification + union-find (find/union, 변수는 대표가 될 수 없음)**: 주체/행위/약칭을 동치류로 묶어 clash 대상 일치 판정, 약칭 변수 결합. 우선 순서에서 변수 아닌 노드를 대표로 삼아 모순 결합 방지. 순환 타입에도 종료.
- **Ex.6.5.2 집합값 타입 bottom-up + unique top-down**: reading 집합을 bottom-up으로 합성하되 top-down 선택은 가지치기만 하고 동점 reading은 모두 보존(우리 정책: 모호성 해소 금지).
- **Incremental translation (gen이 직접 emit) + 새 라벨/임시 이름**: Lean 출력은 문자열 합성 대신 gen으로 순서대로 방출, fresh 이름으로 충돌 방지.
- **Case 명령으로 분기 표 분리(switch)**: 렉서에서 (토큰종류 -> 처리) 표/해시 디스패치, 조/항 번호 조회는 해시.
- **Three-address/quadruple의 명시 이름 결과**: 중간 IR 각 노드에 안정적 id를 주면 이동/재배열에 안전(triple의 위치참조 취약점 회피). SSA의 단일 대입은 "정의는 한 번만" 불변식 점검에 대응.

## (c) 적용 불가
array 주소 계산(row/column major), 정렬/padding, width 계산, activation record 배치와 calling sequence, 가변 길이 스택 데이터, 메모리 계층/locality/cache, heap 단편화(best/first/next fit, bin, boundary tag, coalescing), 수동 해제와 dangling pointer, reference counting 자체, Purify, 객체 소유/region 할당, type safety 요건, fall-through label 최적화, while 분기 재배치, ML 다형성 ∀ 추론, 포인터 대입 명령, 재진입 호출 파라미터 큐, switch 점프 테이블 생성.
