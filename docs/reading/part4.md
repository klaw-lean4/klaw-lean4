# part4: Dragon Book 줄 13700-18061 (파일 끝)

## (a) 범위와 절 제목
5.6 Summary, 5.7 References(5장 끝) / 6장 Intermediate-Code Generation: 6.1 Variants of Syntax Trees(DAG, value-number), 6.2 Three-Address Code(quadruple/triple/SSA), 6.3 Types and Declarations, 6.4 Translation of Expressions, 6.5 Type Checking(변환, 오버로딩, 추론, unification), 6.6 Control Flow, 6.7 Backpatching, 6.8 Switch-Statements, 6.9 Procedures, 6.10-6.11 / 7장 Run-Time Environments: 7.1 Storage Organization, 7.2 Stack Allocation(activation tree), 7.3 Nonlocal Data(access link, display), 7.4 Heap Management, 7.5 Garbage Collection 입문, 7.6 Trace-Based Collection(7.6.3 Algorithm 7.14 도입부에서 끝남). 모든 줄을 읽었다.

## (b) 적용 기법
- **S-attributed SDD / postfix SDT**: 5단계 의미 속성은 모두 synthesized(집합값)로 두고 reduce할 때 계산한다. 속성 의존에 순환이 없으므로 평가 순서가 늘 존재한다. 문맥(현재 법령, 약칭표)만 inherited로 내려보내는 L-attributed 확장은 허용한다.
- **Marker nonterminal (ε 생산)**: 파싱 중에 "현재 조·항 위치" 같은 문맥을 속성으로 붙잡아 둘 때 쓴다. 문법 액션을 끝으로 몰면 Earley/SPPF 위에서도 나중에 처리할 수 있다.
- **Value-number / hash-consing DAG**: (op, 자식) 서명이 같은 노드는 하나로 공유한다. 조건 atom, 조문 참조, SPPF 노드, Norm의 중복을 없애는 데 쓴다. 같은지는 정수 비교로 판정하며, clash 검사 전에 정규화하는 단계다.
- **Type expressions + structural vs name equivalence**: level typing과 수치 구간 타입의 판정 규칙이다. 용어 정의는 name equivalence(이름이 같으면 같음)로, 값 타입은 structural equivalence로 나눠 구현한다.
- **Symbol table chain (Env.push / new Env(top))와 record field 규칙**: 법령 > 약칭 > 조 > 항 범위를 부모 링크가 있는 Env로 구현한다. 같은 범위 안에서 이름이 겹치면 정의 충돌이다(필드명이 유일해야 한다는 조건과 같다). 범위 밖의 같은 이름은 허용한다.
- **Nesting depth + access link / display**: 헌법 > 법률 > 시행령 > 시행규칙 > 조례의 level을 nesting depth로 보고, "이 영", "같은 법" 같은 비지역 참조를 depth 차이만큼 위로 따라가 해석한다. display 배열 d[level]로 level별 현재 법령을 O(1)에 찾는다.
- **Procedure parameter가 access link를 함께 전달(closure)**: 준용은 대상 규정을 다른 문맥에 적용하는 것이다. 규정과 정의 문맥을 쌍으로 넘겨야 용어 해석이 정의한 쪽 범위로 고정된다.
- **Activation tree / 열린 활성 = 조상 경로**: 준용 호출 그래프를 DFS로 돌다가, 현재 경로(스택)에 이미 있는 노드를 다시 만나면 순환이다. 진입과 탈출의 pre/post 순서 불변식을 쓴다.
- **Reachability: root set + Unscanned worklist (mark phase; Free/Unreached/Unscanned/Scanned 4상태)**: 위임·준용의 전이적 도달 집합을 계산하고, 어떤 근거에서도 도달하지 않는 조문을 찾는다. 끝났을 때 Unscanned가 비어 있어야 완결이다. reference counting은 순환 참조(준용 순환)를 잡지 못하므로 쓰지 않는다.
- **Backpatching (makelist/merge/backpatch, truelist/falselist/nextlist)**: 아직 풀리지 않은 앞쪽 참조("제N조", "대통령령으로 정한다")를 미해결 목록에 넣어 두고, 대상이 적재되면 한꺼번에 채운다. 끝까지 남은 목록이 dangling·위임 미이행 보고가 된다. 한 패스로 끝난다.
- **goto/break의 라벨별 미해결 목록**: 라벨(약칭, 조 번호)마다 목록을 두고 정의되는 시점에 채운다. 라벨 중복과 부재도 함께 검사한다.
- **Short-circuit/jumping code (B.true/B.false 교환, ! = 출구 교환)**: 요건 조건과 단서 예외의 and/or/not 구조를 출구가 두 개인 식으로 정규화한다. 부정은 true/false를 맞바꾸는 방식(De Morgan)으로 처리해 condition atom 트리를 일관되게 만든다.
- **Type synthesis 규칙 + coercion(max/lub, widen)**: 수치 상한을 비교할 때 단위(원/천원, 일/월) 환산을 명시적인 widen 노드로 넣고, 환산할 수 없으면 오류로 본다. 서명 기반 overloading 해소처럼, 같은 용어도 (용어, 맥락 타입) 서명으로 정의를 고른다.
- **Unification + union-find (find/union, 변수는 대표가 될 수 없음)**: 주체·행위·약칭을 동치류로 묶어 clash 대상이 같은지 판정하고, 약칭 변수를 결합한다. 변수가 아닌 노드를 대표로 삼아 모순된 결합을 막는다. 순환 타입에서도 끝난다.
- **Ex.6.5.2 집합값 타입 bottom-up + unique top-down**: reading 집합은 bottom-up으로 합성하고, top-down 선택은 가지치기에만 쓴다. 비용이 같은 reading은 모두 남긴다(모호성을 해소하지 않는다는 우리 방침).
- **Incremental translation (gen이 직접 emit) + 새 라벨/임시 이름**: Lean 출력은 문자열을 합성하지 않고 gen으로 순서대로 내보내며, 새 이름을 만들어 충돌을 막는다.
- **Case 명령으로 분기 표 분리(switch)**: 렉서에서 (토큰 종류 → 처리) 표나 해시로 분기하고, 조·항 번호 조회는 해시로 한다.
- **Three-address/quadruple의 명시 이름 결과**: 중간 IR의 노드마다 안정된 id를 주면 이동하거나 재배열해도 안전하다(triple의 위치 참조가 약한 점을 피한다). SSA의 단일 대입은 "정의는 한 번만"이라는 불변식 점검에 대응한다.

## (c) 적용 불가
array 주소 계산(row/column major), 정렬/padding, width 계산, activation record 배치와 calling sequence, 가변 길이 스택 데이터, 메모리 계층/locality/cache, heap 단편화(best/first/next fit, bin, boundary tag, coalescing), 수동 해제와 dangling pointer, reference counting 자체, Purify, 객체 소유/region 할당, type safety 요건, fall-through label 최적화, while 분기 재배치, ML 다형성 ∀ 추론, 포인터 대입 명령, 재진입 호출 파라미터 큐, switch 점프 테이블 생성.
