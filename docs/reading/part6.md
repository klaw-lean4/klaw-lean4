# part6: Dragon Book 줄 5100-10300

## (a) 범위
줄 5100-10300 전부 읽음. 9.3 Foundations of Data-Flow Analysis(후반) / 9.4 Constant Propagation / 9.5 Partial-Redundancy Elimination / 9.6 Loops in Flow Graphs / 9.7 Region-Based Analysis / 9.8 Symbolic Analysis / 9.9-9.10 요약·참고 / 10.1 Processor Architectures / 10.2 Code-Scheduling Constraints / 10.3 Basic-Block Scheduling / 10.4 Global Code Scheduling / 10.5 Software Pipelining(10.5.9 및 10.5.10 시작부까지).

## (b) 적용 기법
- **Semilattice (meet, partial order, top/bottom, height)**: 규범 속성(modality 집합, 조건 원자 집합, 수치 구간)을 격자로 정의. meet은 결합·교환·멱등이어야 하며 높이가 유한해야 5단계 의미 속성 전파와 검사가 종료한다.
- **Product lattice**: 용어/조문별 격자를 곱해 조문 전체 상태로 만든다. 성분별 독립 계산, 성분별 meet.
- **Monotone / Distributive framework, 종료 정리**: 전달 함수가 단조이고 격자 높이가 유한하면 반복이 수렴(높이x노드 수 상한). Lean 쪽에서 이 정리를 일반 정리로 증명하면 검사기 종료 보증이 된다.
- **Iterative algorithm (MFP) + 경계값/초기화**: 6단계 검사(준용 전파, 위임 충족, 정의 충돌)의 공통 엔진. 방향, meet, 전달 함수, 경계값만 매개변수로 두고 한 번만 구현.
- **IDEAL / MOP / MFP와 safe 방향**: 결과는 항상 보수적(위양성 허용, 위음성 불허)이어야 한다. 충돌 후보는 과대 근사하고 Lean 증거로 확정하며, 비분배 틀에서 meet를 일찍 하면 정밀도가 떨어진다.
- **Constant Propagation 격자 (undef/상수/nac)**: 수치 상한 검사의 모델. undef=정보 없음, nac=상수 아님(형식화 실패와 구별), 서로 다른 상수의 meet=nac. 비분배라서 읽기(reading)를 meet로 합치지 말고 집합으로 유지해야 함의 근거.
- **Gen-kill 전달 함수와 composition/meet/closure 공식**: Reaching definitions로 "같은 용어 중복 정의"를 구현. gen=정의, kill=개정/삭제/단서의 재정의. 조->항 합성, 대안 경로 meet(gen 합집합, kill 교집합).
- **Union(존재) vs Intersection(전체) meet, forward vs backward 4분류**: 어떤 reading에서라도 충돌(may)은 union, 모든 reading에서 성립(must)은 intersection으로 구분. 위임 "미이행"은 Live variables/Used expressions처럼 backward 분석(위임 조항이 이행될 때까지 live).
- **Dominators (알고리즘: 교집합 반복)와 immediate dominator, dominator tree**: 법>시행령>시행규칙 위임 체인에서 "상위 근거 없이 의무를 부과하는 하위 규범"(level typing)을 검사. 모든 경로가 거치는 위임 조항이 있는지 확인한다. Postdominator, control equivalence는 단서/예외의 적용 범위 판정에 응용.
- **Depth-first spanning tree, 간선 분류, depth-first ordering(역 postorder)**: 준용 호출 그래프에서 retreating edge = 순환. 역 postorder로 순회하면 순방향 전파가 (깊이+2)번 안에 수렴.
- **Back edge / Reducible flow graph**: 모든 순환이 단일 진입점(header)을 가지면 reducible. back edge 제거 후 비순환이면 reducible 이므로 이것으로 다중 진입 준용 순환을 별도 경고.
- **Natural loop 구성 (Alg. 역방향 DFS)**: 준용 순환에 속한 조문 집합을 출력. 같은 header의 순환은 합친다.
- **Strongly connected component 와 위상 순서 (소프트웨어 파이프라이닝의 SCC 처리)**: 준용 그래프를 SCC로 압축해 DAG로 만든 뒤 위상 순서로 속성 전파. SCC 안은 고정점 반복.
- **Region-based analysis (region hierarchy, bottom-up 요약 + top-down 적용)**: 조/항/호/목 트리가 자연스러운 region 계층. 하위 요약 전달 함수를 합성해 올리고 위에서 내려 약칭/정의의 scope를 적용(IN 값). 이터레이션과 결과가 같아야 한다는 점을 교차 검증으로 활용.
- **Node splitting**: 비reducible 구조에서만 필요. 조문 복제 대신 분석 후 split 결과를 meet로 병합하는 방식 참고.
- **Symbolic map / Affine expression / naa**: 과태료 가산(가중, 감경, 몇 분의 일)을 기준값의 아핀식으로 표현. 비아핀은 naa. 상한 비교와 interval type 생성에 사용. 함수 meet은 값이 같으면 유지, 다르면 naa.
- **Data dependence (true/anti/output)와 보수적 alias 가정**: 두 규범은 같은 대상/행위를 "쓰는" 경우에만 충돌 후보. 독립이 증명되지 않으면 의존으로 간주하는 사전 필터 원칙(over-approximation).
- **Control dependence**: 단서/조건 원자는 본문에 제어 의존. 조건 원자를 별도 보존하는 근거.

## (c) 비적용
- Pipeline/branch delay, VLIW, superscalar, register renaming, speculation 지원(poison bit, prefetch, predicated execution), machine model, resource-reservation table: 하드웨어 전용.
- List scheduling, prioritized topological order, critical path: 명령 스케줄링.
- Global code motion(upward/downward, compensation code), region-based scheduling, neighborhood compaction, loop unrolling: 코드 이동.
- Software pipelining(Alg. 10.19/10.21, modular reservation, do-across, initiation interval): 루프 스케줄링.
- Partial-redundancy elimination / lazy code motion, anticipated/postponable expressions, loop-invariant code motion, strength reduction, induction variable: 코드 최적화(구조만 4분류 개념으로 참고).
- Deep CSE, T1-T2 reduction: reducible 판정은 위의 DFS 방식으로 충분.
