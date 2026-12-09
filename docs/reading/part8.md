# part8: 용 책 15500-20522행 (Ch.11 말미, Ch.12, 부록 A·B, 색인)

## (a) 범위와 절 제목
15500-20522행을 모두 읽었다. 11장 요약/참고문헌(prefetch 코드 포함), 12장 Interprocedural Analysis (Basic Concepts: Call Graphs, Context Sensitivity, Call Strings, Cloning-Based, Summary-Based / Why Interprocedural Analysis / Logical Representation of Data Flow: Datalog, Rules, EDB/IDB, 실행, Incremental 평가, Problematic Rules / Simple Pointer-Analysis / Context-Insensitive / Context-Sensitive / BDD / 요약 / 참고문헌), 부록 A(A Complete Front End: 문법, Lexer, Symbol Table, 중간코드, Jumping Code, Parser), 부록 B(Linearly Independent Solutions), 색인, 저자 소개.

## (b) 적용 기법
- **Call Graph (call site 노드 + 대상 노드)**: 6단계 준용 순환 검사의 자료 구조다. 준용하는 조문을 call site로, 준용 대상 조를 procedure로 보는 이분 그래프로 간선을 만든다. 불변식: 모든 준용 표현에는 대상 간선이 하나 이상 있거나 dangling 표시가 있다.
- **Strongly Connected Component 분해**: 준용 그래프의 SCC가 자명하지 않으면(조문 2개 이상이거나 자기 준용) 준용 순환으로 보고한다. SCC 내부 간선을 문맥에서 빼는 규칙을 그대로 쓰면, 순환하는 조문의 문맥 집합이 유한해진다.
- **Context Sensitivity / Call String / k-limiting / Cloning**: "제N조를 준용한다"는 호출 문맥(준용 경로)마다 대상 조문의 해석이 달라진다(예: "이 법"은 준용한 쪽 법). 순환 없는 call string을 문맥으로 두고 대상 조를 문맥마다 복제해 해석하면, 문맥을 구분하지 않아 생기는 오탐을 피한다. 순환 부분은 SCC를 하나로 접어 유한하게 만든다(k-limiting은 정밀도를 잃으므로 SCC 접기를 먼저 쓴다).
- **Summary-Based 분석 (bottom-up 요약 + top-down 전파)**: 준용 대상 조문의 규범 IR 요약(transfer function)을 한 번 계산해 다시 쓴다. 순환하는 SCC는 고정점까지 반복한다. 위임 사슬(법률→영→규칙)의 전파도 구조가 같다.
- **Datalog (atom, rule, EDB/IDB, head/body)**: 6단계 검사 전체를 규칙으로 쓸 후보다. EDB는 조·항 트리, 인용 토큰, 정의 사실, 위임 간선이고, IDB는 reach, 충돌, 미이행 위임이다. 규칙 하나가 검사 하나에 대응하므로, 검사마다 어떤 사실에 근거했는지 추적하기 쉽다.
- **Datalog 평가 (Naive / Incremental semi-naive)**: 준용 전이 폐쇄는 path(X,Y):-path(X,Z)&path(Z,Y) 꼴이다. 새 사실이 없을 때까지 반복하면 고정점이다. 조문 수가 많으므로 newPath 방식(직전 라운드에서 새로 나온 사실만 결합)으로 구현한다.
- **Rule Safety (안전 규칙)**: head의 변수는 body의 일반 EDB/IDB 원자에 나와야 한다. 검사 규칙을 쓸 때 부정 원자나 비교에만 나오는 변수를 린트로 막는다. 사실이 끝없이 생겨나는 것을 막는다.
- **Stratified Negation**: 재귀와 부정을 떼어 놓는다. "예외 조항이 없을 때만 의무"처럼 NOT을 쓰면 층(strata)을 나누고 낮은 층부터 평가한다. 단서·예외의 default logic을 Datalog로 옮길 때, 계층화되지 않은 규칙(p:-e&NOT p)은 뜻이 없으므로 검사로 막는다.
- **Reaching Definitions (Datalog 형태 rd/kill/gen)**: 정의 충돌 검사(같은 용어를 두 번 정의)에 쓴다. 정의는 gen이고, 개정·재정의나 범위를 벗어나는 것은 kill이다. 같은 범위(조 > 항)에서 한 용어에 정의가 둘 이상 도달하면 충돌이다. 모호한 정의는 (정의한 곳, 용어) 쌍으로 나타낸다.
- **Flow-insensitive points-to (pts/hpts)**: 이름 해석과 닮은 모델이다. "같은 법", "이 영", 약칭이 가리키는 법령 집합을 pts(약칭, 법령)로 계산한다. 약칭과 대리 참조는 copy 규칙(V=W)처럼 전파한다.
- **Type 제한 (vType/hType/assignable)**: 수준 타이핑(level typing)에 대응한다. 하위 규범이 의무를 부과하려면 assignable(상위, 하위), 즉 위임 간선이 있어야 한다. 타입이 맞는지 보는 원자를 body에 더해 규칙을 강화한다.
- **On-the-fly Call Graph Discovery**: 인용 해석과 준용 그래프는 서로 기댄다(약칭을 풀어야 대상 법령이 정해진다). 해석과 간선 발견을 한 고정점 루프에서 함께 돌리고, 새 간선이 없으면 끝낸다.
- **Dynamic loading/reflection의 "approximation=universe"**: 풀 수 없는 인용(대통령령으로 정하는 바)을 모든 후보로 가정하지 말고 "위임 미이행/형식화 실패"로 표시한다(보수적 근사).
- **Software 취약점 탐지(taint 추적)**: 위임 사슬 추적의 모델이다. 근거 조문에서 하위 규범까지 값이 흐르는지를 프로시저 간 흐름으로 검사한다.
- **Jumping Code (true/false exit, fall-through 라벨 0)**: 조건·예외 원자를 불리언 식으로 컴파일할 때 단락 평가 구조를 참고한다. And/Or/Not 노드는 출구만 맞바꾸므로, Lean `Bool` 조건식 생성기의 구조로 쓸 수 있다.
- **Syntax-tree 노드별 type check 생성자 패턴 (check가 null이면 error)**: IR 노드를 만들 때 바로 타입과 양상을 검사하고, 실패하면 형식화 실패로 기록한다(추측하지 않는다).
- **Symbol Table Env 체인 (put/get, prev 연결)**: 이름 해석 범위 사슬(법령 > 약칭 > 조 > 항)을 그대로 본뜬 모델이다. 가장 안쪽 범위부터 찾고, 못 찾으면 dangling이다.
- **Left-recursion 제거 후 재귀하강 + 토큰 Tag**: 인용 토큰 렉서의 Tag 상수 설계와 탐욕적 최장 일치(readch로 "<="를 조합하는 패턴)는 "제1조부터 제3조까지" 같은 복합 토큰을 처리할 때 참고한다.
- **BDD 노드 병합/short-circuit**: 조건 원자 집합이 아주 커질 때, 규범 조건식이 같은지 정규형으로 판정하는 후보다(선택 사항).

## (c) 적용 안 됨
loop transformations / blocking / prefetch / Fourier-Motzkin / Farkas / affine partitioning(11장), 부록 B(선형독립해), inlining 일반론, 버퍼 오버플로/SQL injection 방어 세부, object sensitivity, bddbddb 튜닝/변수 순서, 부록 A의 3-address 코드 방출과 레이블 번호, 색인/참고문헌/저자 소개.
