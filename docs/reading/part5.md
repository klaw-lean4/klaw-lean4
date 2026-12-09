# part5 (Dragon Book 줄 1-5100)

## (a) 범위
줄 1-5100을 모두 읽었다. 7.6.4 Mark-and-Compact ~ 7.10 (GC 후반: Copying, Incremental, Generational, Train, Weak refs), 8장 전체(Issues in Code Generator, Target Language, Addresses, Basic Blocks/Flow Graphs, Optimization of Basic Blocks, Simple Code Generator, Peephole, Register Allocation, Tree Rewriting, Ershov, Dynamic Programming), 9.1 Principal Sources of Optimization, 9.2 Data-Flow Analysis 입문(Reaching Definitions, Live Variables, Available Expressions), 9.3 도입부(Semilattice, Poset; 5100에서 멈춤).

## (b) 적용 기법
- **Reachability tracing (Unreached/Unscanned/Scanned 3-list)**: 참조 그래프에서 dangling·삭제 조문을 검사하고 위임 사슬을 따라가는 worklist다. 끝날 때 "Scanned는 Unreached를 가리키지 않는다"를 assert하면 폐포가 완전한지 확인된다.
- **Remembered set / Partial collection**: 법령 하나가 개정되면 전체를 다시 검사하지 않고, "밖에서 이 법령으로 들어오는 참조" 역색인을 두어 영향받는 부분만 다시 검사한다. 색인이 부정확하면 놓치므로 넉넉하게(과대) 유지한다.
- **Train algorithm의 순환 교훈**: 법령 단위로 나눠 검사하면 법·령·규칙에 걸친 준용 순환을 놓친다. 순환 검사는 법령을 모두 합친 그래프에서 해야 한다.
- **Weak references**: 약칭·정의어 표가 범위 밖 항목을 붙잡지 않도록, 범위가 끝나면 항목을 지우거나 약참조로 둔다.
- **Basic block leader 알고리즘 / Flow graph**: 조·항·호 트리에서 참조 대상(leader)을 진입점으로 보고 분석 단위를 자른다. 점프 대상을 block으로 바꾸는 원리처럼, 참조가 텍스트 위치가 아니라 노드 ID를 가리키게 하면 개정 뒤에도 안정적이다.
- **Loop 정의(단일 entry, 강연결)**: 준용 순환은 강연결 요소(SCC)다. entry가 둘이면 서로 다른 순환 구조이므로 SCC 단위로 보고한다.
- **Reaching Definitions (gen/kill, 합집합 meet, 반복 고정점, bit vector)**: 정의어 충돌 검사에 쓴다. 범위 진입점의 정의가 어디까지 "도달"하는지 계산하고, 한 용어에 정의가 둘 이상 도달하면 충돌이다. 개정이나 재정의는 kill이다. 고정점이 최소해이고 단조이므로 반드시 끝난다.
- **dummy definition at entry (use-before-def 탐지)**: 정의되지 않은 용어의 사용을 찾는다. 진입점에 가짜 정의를 두고, 그것이 사용 지점에 도달하면 "정의 없음"으로 보고한다.
- **Live-variable analysis (backward, use/def)**: 정의했지만 쓰이지 않는 용어, 위임은 있는데 대응하는 하위 규범이 없는 경우(use는 있고 def가 없음)를 역방향 분석으로 찾는다.
- **Conservatism (safe 방향)**: 분석의 오차는 안전한 쪽으로 둔다. 충돌·위반은 "may"로 보고하고, 증명용 Lean 정리는 "must"만 다룬다. 형식화 실패를 추측으로 메우지 않는 방침과 같다.
- **Available Expressions (교집합 meet, 초기값 U)**: 단서·예외가 "모든 경로에서" 적용되는지 판정한다(must 분석). 전체집합에서 시작해 줄여 가야 정밀한 해가 나오고, 공집합에서 시작하면 너무 약하다.
- **Dataflow framework / Semilattice (idempotent, commutative, associative meet)**: 집합값 속성(readings 병합)이 순서와 상관없으려면 병합이 반격자여야 한다. Lean에서 join의 세 법칙을 정리로 증명하면 결과가 파서 순서에 기대지 않는다.
- **DAG value numbering (CSE)**: 같은 조건 atom과 같은 reading을 hash-consing으로 공유한다. 교환 법칙이 성립하는 연산자는 피연산자를 정렬해 정규화한다(및/또는 목록).
- **Kill rule (배열 대입이 노드를 kill)**: 개정이나 단서가 기존 atom을 무효로 만드는 곳에는 병합하면 안 되는 노드라고 표시한다.
- **Algebraic identity 주의 (Fortran 괄호 규칙)**: 재결합은 괄호나 및·또는 묶음 경계를 넘지 않는다. 또 비교를 뺄셈으로 바꾸면 overflow 의미가 달라지므로 구간 연산에서는 직접 비교한다.
- **Constant folding**: 시행령의 금액 상수와 과태료 상한을 컴파일 시점에 접어 구간으로 검사한다. 식을 실제로 실행해 결과로 바꾸는 Thompson 방식은 Lean `decide`와 비슷하다.
- **Peephole 반복 적용**: A가 B를, B가 C를 준용하는 사슬을 줄이고, 삭제된 조로 건너뛰는 것을 고정점까지 되풀이해 없앤다. 레이블이 있으면 다른 block이라 합칠 수 없다는 조건은, 다른 조에 걸친 병합을 금지하는 것에 대응한다.
- **Unreachable code elimination**: 삭제되거나 효력을 잃은 조항과 그것을 가리키는 참조를 "도달 불능"으로 분류한다.
- **Relocatable object module + Linking loader**: 법령마다 미해결 외부 참조를 가진 모듈로 컴파일하고, 링커에서 푼다. 주소를 기호로 두었다가 나중에 정하는(static+12) 지연 해소는 "같은 법", "이 영"의 해소에 대응한다.
- **Tree-translation scheme (패턴 + semantic predicate)**: Norm IR을 Lean 항으로 바꾸는 규칙 집합이다. 범위 조건은 predicate로 밝히고, 규칙이 없어 막히지 않도록 모든 IR 연산자에 규칙을 적어도 하나 둔다.
- **Dynamic programming 비용 벡터 / maximal munch**: munch는 해석을 하나로 고르므로, 비용이 같은 해석을 모두 남기는 우리 방침과 맞지 않아 그대로 쓰지 않는다. 비용을 bottom-up으로 저장하는 계산 방식만 lattice 태거에 참고한다.

## (c) 적용 안 함
- Mark-and-Compact, Copying(Cheney), Baker 리스트 구현 세부: 메모리 재배치용
- Incremental write/read/transfer barrier, Parallel/Concurrent GC, Conservative GC: 런타임 동시성용
- Generational 승격 정책: 법령에는 수명 분포 가정이 없음
- 타깃 머신 모델, 주소 모드, 정적/스택 활성 레코드 생성: 기계어 전용
- Register allocation(usage count, graph coloring), getReg, Register/Address descriptor: 레지스터가 없음
- Ershov number, Algorithm 8.24/8.26: 레지스터 최소화 전용
- Instruction cost, LR 기반 instruction selection: 해석을 하나로 확정하므로 우리 방침과 충돌
- Induction variable, strength reduction, code motion: 반복문 최적화. 법령에는 반복이 없음
