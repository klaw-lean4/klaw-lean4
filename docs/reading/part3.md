# Part 3: Dragon Book 줄 9200-13700

## (a) 범위와 절 제목
9200-13700을 모두 읽었다. Ch.4 말미 연습문제(CNF, CYK, 오류복구 LL) / Bottom-Up Parsing(Reductions, Handle Pruning, Shift-Reduce, Conflicts) / Introduction to LR Parsing: SLR(Items, LR(0) automaton, LR algorithm, SLR table, Viable Prefixes) / More Powerful LR(Canonical LR(1), LALR, lookahead propagation, table compaction) / Using Ambiguous Grammars(precedence, dangling else, LR error recovery) / Parser Generators(Yacc, %prec, error productions) / Summary·References Ch.4 / Ch.5 Syntax-Directed Translation: SDD(inherited/synthesized), Evaluation Orders(dependency graph, S-/L-attributed, side effects), Applications(syntax tree, type structure), SDT(postfix, embedded actions, left recursion 제거, L-attributed to SDT), Implementing L-Attributed SDD(recursive descent, on-the-fly, LL stack, markers). 마지막 줄 13700은 5.6 Summary가 시작하는 곳이다.

## (b) 적용되는 기법
- **S-attributed SDD**: 5단계 의미론의 핵심이다. 속성을 모두 synthesized(집합값)로 두면 파스 트리를 후위 순회(postorder) 한 번 하는 것으로 평가 순서가 정해진다. 불변식은 순환 의존이 없다는 것이다. 각 생성규칙의 규칙이 자식 readings의 속성만 읽는지 정적으로 검사한다.
- **Dependency graph + topological sort**: SDD 평가 순서를 검증한다. IR 필드(modality, condition, exception) 사이의 의존 그래프를 만들고, 순환이 있으면 구현 오류로 보고한다. 순환 판정은 일반적으로 지수 복잡도라서, S/L 클래스로 제한하는 것이 정당하다.
- **L-attributed SDD**: 조 단위 문맥(약칭 범위, 현재 조·항, 상위 level)을 위에서 아래로 내려보내는 inherited 속성에 쓴다. 허용 규칙(부모와 왼쪽 형제만 참조)을 린터로 검사하면, 이름 해석을 왼쪽에서 오른쪽으로 한 번 훑어 구현할 수 있다.
- **Annotated parse tree (SPPF 위 평가)**: 파싱과 의미 계산을 떼어 놓고, 완성된 트리에서 평가하는 일반 방식이다. Earley SPPF의 reading마다 따로 평가하면 모호성이 보존된다.
- **Syntax tree construction (Node/Leaf)**: 괄호나 "이 경우" 같은 형식 요소를 버리고 추상 구문 IR 노드(Norm, Cond, Exception)만 만든다. 파스 트리와 IR의 구조가 다르면 inherited 속성(accumulator)으로 맞춘다.
- **Inherited-attribute accumulator (T' / E'.inh)**: "제1호부터 제3호까지 및" 같은 나열이나 좌재귀 목록을 오른쪽으로 쌓아 가는 패턴이다. 인용 목록 토큰을 접는(fold) 데 쓴다.
- **Eliminating left recursion in SDT (R.i / R.s)**: 좌재귀 CFG를 바꿔도 의미 속성이 보존됨을 보이는 변환이다. Earley용으로 문법을 정리할 때 의미가 같다는 근거가 된다. 액션을 터미널처럼 다루라는 원칙도 들어 있다.
- **Side effects in SDD / dummy attributes**: 정의 테이블 갱신(addType과 비슷함)을 순서와 상관없게 만들거나, 순서를 명시적 간선으로 고정한다. 정의 충돌 검사(reaching definitions)에서 같은 용어를 두 번 정의한 것을 오류가 아니라 사실로 기록하는 근거다.
- **Inherited attributes for declaration type (D -> T L)**: "(이하 '법'이라 한다)" 약칭 정의를 하위 범위에 inherited로 내려보내는 범위 모델이다. 심볼 테이블에 항목을 추가하는 일은 순서와 무관해야 한다.
- **Marker nonterminal / embedded action**: 임베디드 액션 위치를 ε 마커로 나타낸다. 액션이 파싱 결정에 영향을 주면(미리 출력하는 prefix 예) 파싱 중에 실행할 수 없음을 보여 준다. 의미 계산을 파싱 뒤로 미루는 우리 설계의 근거다.
- **LR conflict classification (shift/reduce, reduce/reduce)**: 모호한 문법은 LR이 될 수 없다. 우리가 LR 대신 Earley를 쓰는 이유다. 충돌 목록이 곧 모호성 후보이므로, 어느 규칙이 동시에 적용되는지 찾는 문법 디버깅에 쓸 수 있다.
- **Items / CLOSURE / GOTO (dotted item)**: Earley의 predict/scan/complete 항목과 구조가 같다. Earley를 구현할 때 closure가 끝나는 조건(고정점 반복)과 kernel 항목 개념으로 상태 집합의 중복 제거를 검증한다.
- **Panic-mode / error production recovery**: "형식화 실패" 문장을 떼어 놓는 데 참고한다. Yacc의 `error ;`처럼 항 단위(문장 끝)에서 동기화하고 다음 항으로 넘어간다. 다만 추측해서 복구하지 않고 실패로 표시한다.
- **Precedence/associativity to resolve conflicts**: 우리는 모호성을 해소하지 않는다. 다만 %prec식 선언은 "lex specialis/posterior" 같은 선택적 우선순위 메타데이터의 선례다. 구문 단계가 아니라 5~6단계 충돌 해석에서만 쓴다.
- **Dangling-else**: "다만/단서"와 "그 밖의" 조건절이 어디에 붙는지의 전형적인 모호성이다. 두 reading을 모두 보존하는 테스트 사례로 쓴다.
- **CYK / CNF (연습문제)**: 이진화(binarization)와 O(n^3) 상한 표는 SPPF 이진화의 이론 배경이다. 파스를 O(n)에 복원하는 힌트는 SPPF 역추적 설계에 해당한다.
- **Code generation on the fly / main attribute 연결**: 긴 문자열 속성을 이어 붙이지 않고 순서대로 내보낸다. Lean 코드 출력도 문자열 속성 연결이 아니라 IR을 순회하면서 조금씩 내보내라는 지침이다.
- **Label inheritance (S.next, C.true/false)**: 조건·예외가 결과 act로 이어지는 흐름을 inherited 속성으로 내려보내는 모델링 예다. 단서 조항이 본문 조건을 참조할 때 쓴다.

## (c) 해당 없음
LR(0)/SLR/canonical LR(1)/LALR 표 구성 알고리즘; lookahead 전파; 표 압축; Yacc/Lex 사용법; LL 스택 구현(synthesize-record); LR 위의 L-attributed 마커 구현; 조판(Eqn) 예제; 데스크 계산기 예제; 연산자 우선순위 문법; handle pruning 상세.
