# part5 (Dragon Book 줄 1-5100)

## (a) 범위
줄 1-5100 전부 읽음. 7.6.4 Mark-and-Compact ~ 7.10 (GC 후반: Copying, Incremental, Generational, Train, Weak refs), 8장 전체(Issues in Code Generator, Target Language, Addresses, Basic Blocks/Flow Graphs, Optimization of Basic Blocks, Simple Code Generator, Peephole, Register Allocation, Tree Rewriting, Ershov, Dynamic Programming), 9.1 Principal Sources of Optimization, 9.2 Data-Flow Analysis 입문(Reaching Definitions, Live Variables, Available Expressions), 9.3 도입부(Semilattice, Poset; 5100에서 중단).

## (b) 적용 기법
- **Reachability tracing (Unreached/Unscanned/Scanned 3-list)**: 참조 그래프에서 dangling/삭제 조 검사와 위임 체인 추적용 worklist. 불변식 "Scanned는 Unreached를 가리키지 않는다"를 종료 시 assert하면 폐포 완전성이 검사된다.
- **Remembered set / Partial collection**: 한 법령 개정 시 전체 재검사 대신 "외부에서 이 법령으로 들어오는 참조" 역색인을 두고 영향받는 부분만 재검사. 단 이 색인이 부정확하면 놓치므로 보수적(과대) 유지.
- **Train algorithm의 순환 교훈**: 법령 단위로 나눠 검사하면 법-령-규칙에 걸친 준용 순환을 놓친다. 순환 검사는 반드시 법령 간 합친 그래프 전체에서 수행.
- **Weak references**: 약칭/정의어 표가 범위 밖 항목을 붙잡지 않게, 스코프 종료 시 항목 제거 또는 약참조 처리.
- **Basic block leader 알고리즘 / Flow graph**: 조/항/호 트리에서 "진입점=참조 대상(leader)"을 식별해 분석 단위를 자른다. 참조는 텍스트 위치가 아니라 노드 ID를 가리키게 해(점프 대상을 block으로 치환하는 원리) 개정 후에도 안정적.
- **Loop 정의(단일 entry, 강연결)**: 준용 순환 = 강연결성분(SCC). entry가 둘이면 서로 다른 순환 구조이므로 SCC 단위로 보고.
- **Reaching Definitions (gen/kill, 합집합 meet, 반복 고정점, bit vector)**: 정의어 충돌 검사. 스코프 진입점의 정의가 어디까지 "도달"하는지 계산하고, 한 용어에 둘 이상 도달하면 충돌. 개정/재정의는 kill. 고정점이 최소해이고 단조라 종료가 보장됨.
- **dummy definition at entry (use-before-def 탐지)**: 정의되지 않은 용어 사용 탐지. 진입점에 가상 정의를 두고 이것이 사용점에 도달하면 "정의 없음" 보고.
- **Live-variable analysis (backward, use/def)**: 정의되었으나 쓰이지 않는 용어, 위임 수권에 대응 하위규범이 없는 경우(use는 있고 def가 없음)를 역방향으로 판정.
- **Conservatism (safe 방향)**: 분석 오차는 안전한 쪽으로. 충돌/위반은 "may" 보고, 증명용 Lean 정리는 "must"만. 형식화 실패를 추측으로 메우지 않는 방침과 일치.
- **Available Expressions (교집합 meet, 초기값 U)**: "모든 경로에서 성립"하는 단서/예외 적용 판정(must 분석). 초기값을 전체집합으로 시작해 줄여 가야 정밀해이며, 공집합 시작은 지나치게 약함.
- **Dataflow framework / Semilattice (idempotent, commutative, associative meet)**: 집합값 속성(readings 병합)이 순서 무관임을 보장하려면 병합이 반격자임을 확인. Lean에서 join의 3법칙을 정리로 증명하면 파서 순서 의존성이 배제됨.
- **DAG value numbering (CSE)**: 동일 조건 atom/동일 reading을 hash-consing으로 공유. 교환법칙 연산자는 피연산자를 정렬해 정규화(및/또는 목록).
- **Kill rule (배열 대입이 노드를 kill)**: 개정/단서가 기존 atom을 무효화하는 곳에서는 병합 금지 노드를 표시.
- **Algebraic identity 주의 (Fortran 괄호 규칙)**: 재결합은 괄호/및·또는 묶음 경계를 넘지 않는다. 또한 비교를 뺄셈으로 바꾸면 overflow 의미가 달라지므로 interval 연산에서 직접 비교 유지.
- **Constant folding**: 시행령의 금액 상수와 과태료 상한을 컴파일 타임에 접어 interval로 검사. Thompson 방식(식을 실제 실행해 결과 치환)은 Lean `decide`와 유사.
- **Peephole 반복 적용**: 준용 체인(A가 B를, B가 C를 준용) 압축, 삭제 조로의 도약 제거를 고정점까지 반복. 레이블이 있으면 다른 block이라 합치지 못한다는 조건 = 다른 조에 걸친 병합 금지.
- **Unreachable code elimination**: 삭제/실효 조항과 그에 걸린 참조를 "도달 불능"으로 분류.
- **Relocatable object module + Linking loader**: 법령별로 미해결 외부 참조를 가진 모듈로 컴파일하고 linker에서 해소. 주소를 기호로 두었다가 나중에 확정(static+12)하는 지연 해소는 "같은 법/이 영" 해소에 대응.
- **Tree-translation scheme (패턴 + semantic predicate)**: Norm IR을 Lean 항으로 바꾸는 규칙 집합. 범위 조건은 predicate로 명시하고, 규칙이 없으면 막힘 방지를 위해 모든 IR 연산자에 최소 1개 규칙을 보장.
- **Dynamic programming 비용 벡터 / maximal munch**: 동일 비용 다중 해석을 유지하는 우리 방침과 달리 munch는 하나를 고르므로 그대로 쓰지 않고, 비용 계산 방식(bottom-up 비용 저장)만 lattice 태거에 참고.

## (c) 적용 안 함
- Mark-and-Compact, Copying(Cheney), Baker 리스트 구현 세부: 메모리 재배치용
- Incremental write/read/transfer barrier, Parallel/Concurrent GC, Conservative GC: 런타임 동시성용
- Generational 승격 정책: 수명 분포 가정이 법령에 없음
- 타깃 머신 모델, 주소 모드, 정적/스택 활성 레코드 생성: 기계어 전용
- Register allocation(usage count, graph coloring), getReg, Register/Address descriptor: 레지스터 없음
- Ershov number, Algorithm 8.24/8.26: 레지스터 최소화 전용
- Instruction cost, LR 기반 instruction selection: 해석을 하나로 확정해 우리 방침과 충돌
- Induction variable, strength reduction, code motion: 반복문 최적화, 법령에 반복 없음
