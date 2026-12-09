# part7: Dragon Book 줄 10300-15500

## (a) 범위
- 줄 10300-15500 전부 읽음. 절 제목: Software Pipelining 끝부분(modular variable expansion, conditional statements/hierarchical reduction, hardware support), Summary/References of ILP; Optimizing for Parallelism and Locality (Basic Concepts, Matrix Multiply, Iteration Spaces, Affine Array Indexes, Data Reuse, Array Data-Dependence Analysis, Synchronization-Free Parallelism, Synchronization Between Parallel Loops, Pipelining, Locality Optimizations, Other Uses of Affine Transforms 앞부분(prefetching에서 끊김)).
- 범위 전체가 CPU 스케줄링/배열 루프 최적화다. 파이프라인에 직접 쓸 것은 적고, 수치 제약 판정 도구와 그래프 도구만 이식 가치가 있다.

## (b) 적용 가능
- Fourier-Motzkin elimination: 선형 부등식 계에서 변수를 하나씩 지워 투영(projection)하는 알고리즘. 6단계 수치 검사(과태료 ≤ 상한, 구간 포함)에서 조건식이 여러 변수의 선형 부등식일 때 변수 소거로 충족 불가능(empty)을 판정한다. 상수만 남은 식이 거짓이면 모순이고, 이를 반례가 필요 없는 "불가능 증명"으로 쓴다. 최악 지수 시간이므로 변수 수를 작게 유지한다.
- Loop-residue test (Shostak): 제약이 v_i ≤ v_j + c 꼴일 때 그래프를 만들고 음의 가중치 사이클이 있으면 해가 없다. 기간 제약("공포 후 30일 이내", "신청일부터 2주 이후")의 시간 순서 모순, 그리고 level typing의 순서 제약(상위법 > 하위법)을 차분 제약으로 놓고 Bellman-Ford로 음 사이클을 찾는 데 쓴다. 상수 경계는 더미 변수 v0를 둔다.
- Independent-variables test / Acyclic test: 변수가 하나뿐인 부등식은 상·하한만 비교하면 되고, 상수 경계만 있는 변수는 그 값으로 치환해도 해 존재 여부가 보존된다. 수치 검사의 값싼 전처리(Lean의 interval 타입 비교 전에 걸러내기)로 쓴다. 정수 해 존재만 보장하는 안전한(보수적) 규칙이다.
- GCD test / Diophantine 방정식: a1x1+...+anxn=c가 정수해를 가질 조건은 gcd(a)가 c를 나누는 것이다. "매 N년마다/격월" 같은 주기 조건이나 단위 배수 한도(만원 단위)가 서로 공존 가능한지 검사하는 데 쓴다. 정수성이 결정적인 수치 모순을 잡는다.
- Integer linear programming + branch-and-bound: 정수 해 존재 판정은 NP-완전이며, 먼저 유리수 해를 찾고 없으면 "no", 있으면 정수 해 시도 후 실패 시 분할한다. 위 간단 검사로 못 푸는 드문 경우의 폴백이다. 구현 대신 Lean `omega`/`decide`로 위임하고, 시간 한도를 두어 초과 시 "판정 불가"로 표시한다.
- Farkas' Lemma: 부등식계가 해가 없음을 쌍대계의 해 y로 증명한다. 이 y가 곧 검증 가능한 증명서(certificate)다. 우리 백엔드에서 "충돌 없음/불가능"의 증거를 Lean이 재검사할 수 있는 형태(선형 결합 계수)로 내보내는 설계 근거로 쓴다.
- Memoization: 비슷한 의존성 질의를 표에 저장해 재사용한다. `clash a b v` 같은 쌍별 검사나 동일 상한 비교가 반복되므로 (정규화된 질의 → 결과)를 캐시한다. 결정론이 유지되도록 키를 정규화해야 한다.
- Program-dependence graph + SCC + 위상 정렬: 의존 간선 그래프에서 강연결요소(SCC)를 묶고 위상 순서로 처리한다. 준용 호출 그래프에서 SCC가 크기 2 이상이거나 자기 루프면 준용 순환이다. 비순환 요소는 위상 순서로 한 번씩만 평가(위임 충족, 정의 전파)한다. Tarjan 알고리즘으로 구현한다.
- Hierarchical time (사전식 순서): 두 실행 인스턴스의 선후를 바깥 루프 인덱스부터 차례로 비교하고 같으면 어휘적 위치로 정한다. 조/항/호/목 위치를 튜플 [조,가지,항,호,목]로 두고 사전식 비교하는 것에 대응한다. "제1조부터 제3조까지" 범위 전개와 동일 법령 내 선후(lex posterior 보조 키)에 쓴다. 가지번호(제3조의2)는 3 < 3의2 < 4가 되도록 키를 만든다.
- 데이터 의존 3분류(true/anti/output dependence)와 "둘 중 하나가 쓰기일 때만 의존": 규범 쌍 충돌 검사에서 둘 다 읽기 성격(둘 다 PERM이 같은 대상)이면 검사 대상이 아니라는 필터의 유비로 쓸 수 있다. 정의 충돌(같은 용어 2회 정의)은 output dependence에 해당한다. 직접 알고리즘은 아니다.
- Space-partition 제약(의존 쌍은 같은 구획): 서로 참조/준용으로 연결된 규범끼리 묶어 독립 구획(연결요소)으로 나누는 근거다. 구획별 독립 검사와 Lean 증명 분리에 쓴다(union-find). 선택 사항이다.
- 보수적 근사 원칙: 비아핀 접근 X[A[i]]는 배열 전체로 근사한다(Example 11.57). 해석 불가 참조를 "전체 범위와 충돌 가능"으로 취급해 안전 쪽으로 틀리게 하는 원칙이다. 우리에선 형식화 실패 조항을 조용히 무시하지 않고 "미확인" 표시로 남기는 원칙에 대응한다.

## (c) 적용 불가 (한 줄씩)
- Software pipelining, modular variable expansion, hierarchical reduction, rotating register: 명령어 스케줄링.
- Iteration space 다면체, 행렬 부등식 표현 Bi+b≥0: 루프 경계 전용 표기.
- Loop-bounds generation, 축 변경, 코드 생성 Algorithm 11.45/11.13: 루프 코드 생성.
- Affine array index, rank/nullity/null space, self/group reuse: 캐시 재사용 분석.
- Affine partitioning, Fusion/Fission/Skewing 등 7개 primitive transform: 루프 변환.
- Fully permutable loops, pipelining, wavefronting, blocking, SOR/Cholesky: 수치 커널 병렬화.
- Array contraction, partition interleaving, stripmining: 지역성 최적화.
- 분산 메모리 통신, SIMD/벡터, prefetching: 하드웨어 대상 최적화.
