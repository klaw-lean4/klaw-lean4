# part8: 용 책 15500-20522행 (Ch.11 말미, Ch.12, 부록 A·B, 색인)

## (a) 범위와 절 제목
15500-20522행 전부 읽음. 11장 요약/참고문헌(prefetch 코드 포함), 12장 Interprocedural Analysis (Basic Concepts: Call Graphs, Context Sensitivity, Call Strings, Cloning-Based, Summary-Based / Why Interprocedural Analysis / Logical Representation of Data Flow: Datalog, Rules, EDB/IDB, 실행, Incremental 평가, Problematic Rules / Simple Pointer-Analysis / Context-Insensitive / Context-Sensitive / BDD / 요약 / 참고문헌), 부록 A(A Complete Front End: 문법, Lexer, Symbol Table, 중간코드, Jumping Code, Parser), 부록 B(Linearly Independent Solutions), 색인, 저자 소개.

## (b) 적용 기법
- **Call Graph (call site 노드 + 대상 노드)**: 6단계 준용 순환 검사의 자료구조. 준용 조문=call site, 준용 대상 조=procedure로 이분 그래프를 만들어 edge를 구성. 불변식: 모든 준용 표현은 정확히 하나 이상의 대상 edge 또는 dangling 표시를 가진다.
- **Strongly Connected Component 분해**: 준용 그래프에서 SCC가 비자명(2개 이상 또는 자기준용)이면 준용 순환으로 보고. SCC 내부 edge는 context에서 제거하는 규칙을 그대로 써서 순환 조문의 유한한 context 집합을 얻는다.
- **Context Sensitivity / Call String / k-limiting / Cloning**: "제N조를 준용한다"는 호출 문맥(준용 경로)마다 대상 조문 해석이 달라진다(예: "이 법"=준용한 쪽 법). 비순환 call string을 문맥으로 두고 대상 조를 문맥별로 clone해 해석하면 문맥 구분 없는 오탐을 피한다. 순환부는 SCC 붕괴로 유한화(k-limiting은 정밀도 손실이라 SCC 붕괴 방식 우선).
- **Summary-Based 분석 (bottom-up 요약 + top-down 전파)**: 준용 대상 조문의 규범 IR 요약(transfer function)을 한 번 계산해 재사용. 순환 SCC는 고정점까지 반복. 위임 체인(법률→영→규칙)의 전파에도 같은 구조.
- **Datalog (atom, rule, EDB/IDB, head/body)**: 6단계 검사 전체를 규칙으로 쓸 후보. EDB=조/항 트리, 인용 토큰, 정의 사실, 위임 edge; IDB=reach, 충돌, 미이행 위임. 규칙 하나가 검사 하나에 대응해 검사별 사실 근거를 추적하기 쉽다.
- **Datalog 평가 (Naive / Incremental semi-naive)**: 준용 전이폐쇄 path(X,Y):-path(X,Z)&path(Z,Y) 형태. 불변식: 새 사실이 없을 때까지 반복=고정점. 조문 수가 많으므로 newPath 방식(직전 라운드 사실만 결합)으로 구현.
- **Rule Safety (안전 규칙)**: head 변수는 body의 일반 EDB/IDB 원자에 나타나야 함. 검사 규칙 작성 시 린트: 부정 원자나 비교에만 나오는 변수 금지. 무한 사실 생성을 막는다.
- **Stratified Negation**: 재귀와 부정을 분리. "예외 조항이 없을 때만 의무" 같은 NOT 사용 시 층(strata)을 나누고 낮은 층부터 평가. 단서/예외 default logic을 Datalog로 옮길 때 비층화 규칙(p:-e&NOT p)은 무의미하므로 금지 검사.
- **Reaching Definitions (Datalog 형태 rd/kill/gen)**: 정의 충돌 검사(같은 용어 이중 정의). 정의=gen, 개정/재정의 또는 범위 밖=kill. 동일 범위(조>항 scope)에서 같은 용어에 둘 이상의 정의가 도달하면 충돌. 모호한 정의는 (정의처, 용어) 쌍으로 표현.
- **Flow-insensitive points-to (pts/hpts)**: 이름 해소의 유사 모델. "같은 법/이 영/약칭"이 가리키는 법령 집합을 pts(약칭, 법령)로 계산. 약칭과 대리 참조는 copy 규칙(V=W)처럼 전파.
- **Type 제한 (vType/hType/assignable)**: 수준 타이핑(level typing)에 대응: 하위 규범이 의무를 부과하려면 assignable(상위,하위)=위임 edge 존재가 조건. 타입 호환 원자를 body에 추가하는 방식으로 규칙 강화.
- **On-the-fly Call Graph Discovery**: 인용 해소와 준용 그래프가 상호 의존(약칭 해소 후에야 대상 법령 확정). 해소와 edge 발견을 하나의 고정점 루프에서 함께 돌려 신규 edge가 없을 때 종료.
- **Dynamic loading/reflection의 "approximation=universe"**: 해소 불가 인용(대통령령으로 정하는 바)은 모든 후보로 가정하지 말고 "위임 미이행/형식화 실패"로 표시(보수적 근사).
- **Software 취약점 탐지(taint 추적)**: 위임 체인 추적의 모델: 근거 조문에서 하위 규범까지 값이 흐르는지를 interprocedural 흐름으로 검사.
- **Jumping Code (true/false exit, fall-through 라벨 0)**: 조건/예외 원자를 불리언 식으로 컴파일할 때 단락 평가 구조 참고. And/Or/Not 노드가 exit만 교환하므로 Lean `Bool` 조건식 생성기의 구조로 쓸 수 있음.
- **Syntax-tree 노드별 type check 생성자 패턴 (check가 null이면 error)**: IR 노드 생성 시 즉시 타입/모달리티 검사하고 실패는 형식화 실패로 기록(추측 금지).
- **Symbol Table Env 체인 (put/get, prev 연결)**: 이름 해소 scope 체인(법령>약칭>조>항)의 직접 모델. 가장 안쪽 scope부터 조회, 미발견은 dangling.
- **Left-recursion 제거 후 재귀하강 + 토큰 Tag**: 인용 토큰 lexer의 Tag 상수 설계와 greedy 최장일치(readch 조합 패턴 "<=")는 "제1조부터 제3조까지" 같은 복합 토큰 처리에 참고.
- **BDD 노드 병합/short-circuit**: 조건 원자 집합이 매우 커질 때 규범 조건식의 canonical 동치 판정 후보(선택 사항).

## (c) 적용 안 됨
loop transformations / blocking / prefetch / Fourier-Motzkin / Farkas / affine partitioning(11장), 부록 B(선형독립해), inlining 일반론, 버퍼 오버플로/SQL injection 방어 세부, object sensitivity, bddbddb 튜닝/변수 순서, 부록 A의 3-address 코드 방출 및 레이블 번호, 색인/참고문헌/저자 소개.
