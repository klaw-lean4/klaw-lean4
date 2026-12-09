# part6: Dragon Book 줄 5100-10300

## (a) 범위
줄 5100-10300을 모두 읽었다. 9.3 Foundations of Data-Flow Analysis(후반) / 9.4 Constant Propagation / 9.5 Partial-Redundancy Elimination / 9.6 Loops in Flow Graphs / 9.7 Region-Based Analysis / 9.8 Symbolic Analysis / 9.9-9.10 요약·참고 / 10.1 Processor Architectures / 10.2 Code-Scheduling Constraints / 10.3 Basic-Block Scheduling / 10.4 Global Code Scheduling / 10.5 Software Pipelining(10.5.9와 10.5.10 시작부까지).

## (b) 적용 기법
- **Semilattice (meet, partial order, top/bottom, height)**: 규범 속성(modality 집합, 조건 원자 집합, 수치 구간)을 격자로 정의한다. meet가 결합·교환·멱등이고 높이가 유한해야 5단계 의미 속성 전파와 검사가 끝난다.
- **Product lattice**: 용어별·조문별 격자를 곱해 조문 전체의 상태로 만든다. 성분마다 따로 계산하고 따로 meet한다.
- **Monotone / Distributive framework, 종료 정리**: 전달 함수가 단조이고 격자 높이가 유한하면 반복이 수렴한다(상한은 높이 × 노드 수). Lean에서 이를 일반 정리로 증명하면 검사기가 끝난다는 보증이 된다.
- **Iterative algorithm (MFP) + 경계값/초기화**: 6단계 검사(준용 전파, 위임 충족, 정의 충돌)의 공통 엔진이다. 방향, meet, 전달 함수, 경계값만 매개변수로 받게 하여 한 번만 구현한다.
- **IDEAL / MOP / MFP와 safe 방향**: 결과는 늘 보수적이어야 한다(위양성은 허용, 위음성은 불허). 충돌 후보는 넉넉하게 잡고 Lean 증거로 확정한다. 분배적이지 않은 틀에서 meet를 일찍 하면 정밀도가 떨어진다.
- **Constant Propagation 격자 (undef/상수/nac)**: 수치 상한 검사의 모델이다. undef는 정보 없음, nac는 상수 아님(형식화 실패와는 다름)이고, 서로 다른 상수의 meet는 nac다. 이 격자가 분배적이지 않다는 점은, 읽기(reading)를 meet로 합치지 말고 집합으로 두어야 하는 근거다.
- **Gen-kill 전달 함수와 composition/meet/closure 공식**: reaching definitions로 "같은 용어의 중복 정의"를 구현한다. gen은 정의, kill은 개정·삭제·단서에 의한 재정의다. 조에서 항으로 합성하고, 대안 경로는 meet(gen은 합집합, kill은 교집합)로 합친다.
- **Union(존재) vs Intersection(전체) meet, forward vs backward 4분류**: 어떤 reading에서라도 충돌하는지(may)는 합집합으로, 모든 reading에서 성립하는지(must)는 교집합으로 나눈다. 위임 "미이행"은 live variables나 used expressions처럼 역방향 분석이다(위임 조항은 이행될 때까지 live).
- **Dominators (교집합 반복 알고리즘)와 immediate dominator, dominator tree**: 법 > 시행령 > 시행규칙 위임 사슬에서 "상위 근거 없이 의무를 부과하는 하위 규범"(level typing)을 검사한다. 모든 경로가 거치는 위임 조항이 있는지 확인한다. postdominator와 control equivalence는 단서·예외가 어디까지 적용되는지 판정하는 데 응용한다.
- **Depth-first spanning tree, 간선 분류, depth-first ordering(역 postorder)**: 준용 호출 그래프에서 retreating edge가 순환이다. 역 postorder로 돌면 순방향 전파가 (깊이 + 2)번 안에 수렴한다.
- **Back edge / Reducible flow graph**: 모든 순환이 진입점(header) 하나만 가지면 reducible이다. back edge를 지운 뒤 비순환이면 reducible이므로, 이것으로 진입점이 여럿인 준용 순환을 따로 경고한다.
- **Natural loop 구성 (역방향 DFS 알고리즘)**: 준용 순환에 속한 조문 집합을 출력한다. header가 같은 순환은 합친다.
- **Strongly connected component와 위상 순서 (소프트웨어 파이프라이닝의 SCC 처리)**: 준용 그래프를 SCC로 압축해 DAG로 만들고, 위상 순서로 속성을 전파한다. SCC 안에서는 고정점까지 반복한다.
- **Region-based analysis (region hierarchy, bottom-up 요약 + top-down 적용)**: 조·항·호·목 트리가 그대로 region 계층이 된다. 하위 요약 전달 함수를 합성해 올리고, 위에서 내려오면서 약칭·정의의 범위를 적용한다(IN 값). 반복 알고리즘과 결과가 같아야 한다는 점을 교차 검증에 쓴다.
- **Node splitting**: 비reducible 구조에서만 필요하다. 조문을 복제하지 않고, 분석 뒤 split 결과를 meet로 합치는 방식을 참고한다.
- **Symbolic map / Affine expression / naa**: 과태료 가산(가중, 감경, 몇 분의 일)을 기준값의 아핀식으로 나타낸다. 아핀이 아니면 naa다. 상한 비교와 구간 타입 생성에 쓴다. 함수의 meet는 값이 같으면 그대로, 다르면 naa다.
- **Data dependence (true/anti/output)와 보수적 alias 가정**: 두 규범은 같은 대상이나 행위를 "쓰는" 경우에만 충돌 후보다. 독립임이 증명되지 않으면 의존한다고 보는 사전 필터 원칙(과대 근사)이다.
- **Control dependence**: 단서와 조건 원자는 본문에 제어 의존한다. 조건 원자를 따로 보존하는 근거다.

## (c) 비적용
- Pipeline/branch delay, VLIW, superscalar, register renaming, speculation 지원(poison bit, prefetch, predicated execution), machine model, resource-reservation table: 하드웨어 전용
- List scheduling, prioritized topological order, critical path: 명령 스케줄링
- Global code motion(upward/downward, compensation code), region-based scheduling, neighborhood compaction, loop unrolling: 코드 이동
- Software pipelining(Alg. 10.19/10.21, modular reservation, do-across, initiation interval): 루프 스케줄링
- Partial-redundancy elimination / lazy code motion, anticipated/postponable expressions, loop-invariant code motion, strength reduction, induction variable: 코드 최적화(구조는 4분류 개념으로만 참고)
- Deep CSE, T1-T2 reduction: reducible 판정은 위의 DFS 방식으로 충분
