# Dragon Book part1 (1~4600행)

## (a) 범위
1~4600행 전부 읽음. 서문, 전체 목차, 1장 Introduction(1.1~1.8), 2장 Simple Syntax-Directed Translator(2.1~2.8, 2.9 시작부).

## (b) 적용 기법
1. **Analysis/Synthesis, Phases**: 단계마다 표현을 바꾸고 단계별 불변식을 검사한다. 중간 표현은 명시적 데이터로 남긴다.
2. **Token <name, attribute>**: 인용을 <CITE, {법령, 조, 항, 호}>로 만든다. 파서는 name만 보고 속성은 렉서가 정규식으로 채운다.
3. **Longest match + Reserved-word table**: "제1조부터 제3조까지 및"은 최장 일치. 예약어(같은 법, 이 영, 부터/까지)는 표를 먼저 조회해 구분한다.
4. **Read-ahead(peek) 불변식**: "제3조"와 "제3조의2"는 한 글자 더 읽어야 구분된다. 경계 테스트를 만든다.
5. **공백 제거 + line 카운트**: 위치(조/항, 오프셋)를 보존해 진단과 "형식화 실패"에 붙인다.
6. **Static scope / most-closely-nested rule**: 법령 > 약칭 > 조 > 항 해석에 그대로 쓴다. 이름은 안쪽에서 바깥으로 찾고, 안쪽 재선언은 바깥을 가린다.
7. **Chained symbol tables (Env: prev, put/get, push/pop)**: 링커의 뼈대다. 범위마다 표를 두고 prev로 연결한다. get이 null이면 dangling reference 진단이 된다.
8. **Declaration vs Definition**: 약칭 선언 "(이하 '법')"과 용어 정의 조항을 구분한다. 같은 이름의 각 선언을 별도 엔트리로 보관해 정의 충돌 검사의 입력으로 쓴다.
9. **Static checking**: 문법으로 못 막는 일관성(없는 조 참조, 중복 선언, 번호 순서)을 AST 구성 시 또는 IR 위에서 검사한다.
10. **Type checking / Coercion / Overloading**: 수치 상한과 level typing에 쓴다. 금액/비율/기간 타입 일치, 단위 변환은 명시적 coercion 노드, 같은 낱말의 다의성은 문맥 타입으로 고른다.
11. **CFG(parse tree, derivation, yield)**: 문장 파서의 형식 기초. yield가 입력과 같아야 파스로 인정한다.
12. **Ambiguity 정의**: 한 문자열에 파스트리가 둘 이상이면 모호. 책은 제거하지만 우리는 readings로 전부 보존한다(정의만 채택).
13. **Precedence/Associativity를 계층 비단말(n단계=n+1 비단말)로 인코딩**: "및/또는" 결합을 문법에서 고정하되, 못 하면 reading 분기로 둔다.
14. **SDD, Synthesized attribute, Annotated parse tree**: 의미 단계의 기초. 자식→부모로만 흐르므로 단일 bottom-up 순회로 계산되고, 집합값(readings) 속성에 자연스럽다.
15. **Translation scheme의 액션 순서**: 좌재귀 제거 때 액션이 뒤바뀌면 결과가 바뀐다(9-(5+2)). 문법 변환마다 의미 회귀 테스트를 건다.
16. **AST vs concrete tree**: helper 비단말을 버린 AST를 Norm IR의 입력으로 삼는다. 비슷한 연산자를 묶는 abstract 그룹은 modality 그룹에 대응한다.
17. **노드 클래스 + gen()**: 조건/예외를 노드 타입으로 두고 백엔드가 노드마다 Lean 항을 emit한다. 고유 label/temporary 규칙은 Lean 이름 충돌 방지에 쓴다.
18. **L-value/R-value**: 위임 대상 자리(slot)와 값 노드를 분리한다.
19. **Three-address code**: Norm IR은 항목당 연산 하나의 평평한 레코드로 두고, 트리는 파싱과 의미 검사에만 쓴다.
20. **좌재귀 제거 A→βR**: Earley는 좌재귀를 처리하므로 불필요. 목록 반복 규칙은 우재귀로 쓰면 SPPF 크기 절감에 참고된다.
21. **FIRST 집합**: 단어 태그 FIRST로 Earley predictor를 가지치기한다.
22. **일반 CFG 파싱 O(n^3)**: Earley 선택 근거. 긴 문장은 타임아웃 후 형식화 실패로 처리한다.
23. **Aliasing**: 약칭과 정식명, "이 법"과 법령명은 같은 대상이다. 별칭 해소 후에 정의 충돌과 준용 사이클을 검사한다.
24. **정확성 우선, 보수적 변환**: 의미를 보존하지 못하면 추측하지 않고 형식화 실패로 둔다.
25. **Sound vs complete 구분**: 경고형 검사(오탐 허용)와 Lean 커널 증명형을 분리 보고한다.

## (c) 비적용
- interpreter/assembler/linker/loader, 언어 세대·객체지향 분류, 아키텍처·병렬·메모리 계층, 이진 변환
- dynamic scope/매크로, 매개변수 전달(value/reference/name)
- Java Env/Lexer 코드 자체, postfix 변환, 로마 숫자
- predictive recursive-descent(LL(1) 전제는 모호성 불허)
- 레지스터 할당, GC, 코드 최적화, 데이터플로우(목차만 읽음; reaching definitions는 9.2.4, 범위 밖)
