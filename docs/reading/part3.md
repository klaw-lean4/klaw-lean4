# Part 3: Dragon Book 줄 9200-13700

## (a) 범위와 절 제목
9200-13700 전 구간 읽음. Ch.4 말미 연습문제(CNF, CYK, 오류복구 LL) / Bottom-Up Parsing(Reductions, Handle Pruning, Shift-Reduce, Conflicts) / Introduction to LR Parsing: SLR(Items, LR(0) automaton, LR algorithm, SLR table, Viable Prefixes) / More Powerful LR(Canonical LR(1), LALR, lookahead propagation, table compaction) / Using Ambiguous Grammars(precedence, dangling else, LR error recovery) / Parser Generators(Yacc, %prec, error productions) / Summary·References Ch.4 / Ch.5 Syntax-Directed Translation: SDD(inherited/synthesized), Evaluation Orders(dependency graph, S-/L-attributed, side effects), Applications(syntax tree, type structure), SDT(postfix, embedded actions, left recursion 제거, L-attributed to SDT), Implementing L-Attributed SDD(recursive descent, on-the-fly, LL stack, markers). 끝 줄 13700은 5.6 Summary 시작.

## (b) 적용되는 기법
- **S-attributed SDD**: 5단계 의미론의 핵심. 속성을 모두 synthesized(집합값)로 두면 파스트리 후위순회(postorder) 한 번으로 평가 순서가 보장된다. 불변식: 순환 의존 없음. 각 production의 규칙이 자식 readings의 속성만 읽는지 정적 검사한다.
- **Dependency graph + topological sort**: SDD 평가 순서 검증. IR 필드(modality, condition, exception) 간 의존 그래프를 만들어 순환 시 구현 오류로 보고한다. 순환 판정이 일반적으로 지수 복잡도이므로 S/L 클래스로 제한하는 것이 정당화된다.
- **L-attributed SDD**: 조 단위 문맥(약칭 범위, 현재 조/항, 상위 수준 level)을 위에서 아래로 전달하는 inherited 속성에 사용. 허용 규칙(부모/왼쪽 형제만 참조)을 린터로 검사하면 name resolution을 한 번의 좌-우 순회로 구현할 수 있다.
- **Annotated parse tree (SPPF 위 평가)**: 의미 계산을 파싱과 분리해 완성된 트리에서 평가하는 일반 방식. Earley SPPF 각 reading에 대해 독립 평가하면 모호성이 보존된다.
- **Syntax tree construction (Node/Leaf)**: 괄호·"이 경우" 같은 형식 요소를 버리고 추상 구문 IR 노드(Norm, Cond, Exception)만 생성. 파스트리와 IR의 구조 불일치는 inherited 속성(accumulator)으로 해결한다.
- **Inherited-attribute accumulator (T' / E'.inh)**: "제1호부터 제3호까지 및" 같은 나열이나 좌재귀 목록을 우측으로 누적해 만드는 패턴. 인용 목록 토큰의 폴드에 사용.
- **Eliminating left recursion in SDT (R.i / R.s)**: 좌재귀 CFG를 바꿔도 의미 속성이 보존됨을 보이는 변환. 문법을 Earley용으로 정리할 때 의미 동치성 증명 근거가 된다. 액션을 터미널처럼 취급하라는 원칙 포함.
- **Side effects in SDD / dummy attributes**: 정의 테이블 갱신(addType 유사)을 "순서 무관"하게 하거나 순서를 명시적 간선으로 고정. 정의 충돌 검사(reaching definitions)에서 같은 용어 두 번 정의를 오류가 아니라 사실로 기록하라는 근거.
- **Inherited attributes for declaration type (D -> T L)**: "(이하 '법'이라 한다)" 약칭 정의를 하위 범위에 inherited로 내려 보내는 scoping 모델. 심볼 테이블 항목 추가는 순서 독립이어야 한다.
- **Marker nonterminal / embedded action**: 임베디드 액션 위치를 epsilon 마커로 모델링. 액션이 결정에 영향을 주면(미리 출력하는 prefix 예) 파싱 중 실행 불가함을 보임: 의미 계산은 파싱 뒤로 미루는 우리 설계가 옳다는 근거.
- **LR conflict classification (shift/reduce, reduce/reduce)**: 모호 문법은 LR이 될 수 없음. 우리가 LR 대신 Earley를 쓰는 이유. 충돌 목록은 곧 모호성 후보이며 문법 디버깅(어느 규칙이 동시 적용되는지)에 사용 가능.
- **Items / CLOSURE / GOTO (dotted item)**: Earley의 predict/scan/complete 항목과 동일한 구조. Earley 구현 시 closure 완결 조건(고정점 반복)과 kernel 항목 개념으로 상태 집합 중복 제거를 검증.
- **Panic-mode / error production recovery**: "형식화 실패" 문장 격리에 참고. Yacc의 `error ;`처럼 항 단위(문장 끝)에서 동기화해 다음 항으로 진행. 단 추측 복구는 하지 않고 실패로 표기한다.
- **Precedence/associativity to resolve conflicts**: 우리는 모호성을 해소하지 않음. 단 %prec식 선언은 "lex specialis/posterior" 같은 선택적 우선순위 메타 데이터의 선례. 구문 단계가 아닌 5-6단계 충돌 해석에서만 사용.
- **Dangling-else**: "다만/단서"와 "그 밖의" 조건절이 어디에 붙는지의 전형 모호성. 두 reading을 모두 보존하는 테스트 케이스로 사용.
- **CYK / CNF (연습문제)**: 이진화(binarization)와 O(n^3) 상한 테이블이 SPPF 이진화의 이론 배경. 파스 복원 O(n) 힌트는 SPPF 역추적 설계에 해당.
- **Code generation on the fly / main attribute 연결**: 긴 문자열 속성 대신 순서대로 방출. Lean 코드 출력을 속성 문자열 연결이 아니라 IR 순회 시 incremental emit으로 구현하라는 지침.
- **Label inheritance (S.next, C.true/false)**: 조건/예외가 결과 act로 이어지는 흐름을 inherited 속성으로 내려 보내는 모델링 예. 단서 조항이 본문 조건을 참조할 때 사용.

## (c) 해당 없음
LR(0)/SLR/canonical LR(1)/LALR 표 구성 알고리즘; lookahead 전파; 표 압축; Yacc/Lex 사용법; LL 스택 구현(synthesize-record); LR 위의 L-attributed 마커 구현; 조판(Eqn) 예제; 데스크 계산기 예제; 연산자 우선순위 문법; handle pruning 상세.
