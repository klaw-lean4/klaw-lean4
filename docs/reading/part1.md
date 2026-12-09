# Dragon Book part1 (1~4600행)

## (a) 범위
1~4600행을 모두 읽었다. 서문, 전체 목차, 1장 Introduction(1.1~1.8), 2장 Simple Syntax-Directed Translator(2.1~2.8, 2.9 시작부).

## (b) 적용 기법
1. **Analysis/Synthesis, Phases**: 단계마다 표현을 바꾸고, 단계마다 불변식을 검사한다. 중간 표현은 명시적 데이터로 남긴다.
2. **Token <name, attribute>**: 인용을 <CITE, {법령, 조, 항, 호}>로 만든다. 파서는 name만 보고, 속성은 렉서가 정규식으로 채운다.
3. **Longest match + Reserved-word table**: "제1조부터 제3조까지 및"은 최장 일치로 자른다. 예약어(같은 법, 이 영, 부터/까지)는 표를 먼저 찾아 구분한다.
4. **Read-ahead(peek) 불변식**: "제3조"와 "제3조의2"는 한 글자 더 읽어야 구분된다. 경계 테스트를 만든다.
5. **공백 제거 + line 카운트**: 위치(조/항, 오프셋)를 보존해 진단과 "형식화 실패"에 붙인다.
6. **Static scope / most-closely-nested rule**: 법령 > 약칭 > 조 > 항 해석에 그대로 쓴다. 이름은 안쪽에서 바깥쪽으로 찾고, 안쪽에서 다시 선언하면 바깥 선언을 가린다.
7. **Chained symbol tables (Env: prev, put/get, push/pop)**: 링커의 뼈대다. 범위마다 표를 두고 prev로 잇는다. get이 null이면 dangling reference 진단이 된다.
8. **Declaration vs Definition**: 약칭 선언 "(이하 '법')"과 용어 정의 조항을 구분한다. 같은 이름의 선언은 각각 따로 보관해 정의 충돌 검사의 입력으로 쓴다.
9. **Static checking**: 문법으로 못 막는 일관성(없는 조 참조, 중복 선언, 번호 순서)은 AST를 만들 때나 IR 위에서 검사한다.
10. **Type checking / Coercion / Overloading**: 수치 상한과 level typing에 쓴다. 금액·비율·기간은 타입이 맞아야 하고, 단위 변환은 명시적 coercion 노드로 두며, 같은 낱말의 여러 뜻은 문맥 타입으로 고른다.
11. **CFG(parse tree, derivation, yield)**: 문장 파서의 형식 기초다. yield가 입력과 같을 때만 파스로 인정한다.
12. **Ambiguity 정의**: 한 문자열에 파스 트리가 둘 이상이면 모호하다. 책은 모호성을 없애지만 우리는 readings로 모두 남긴다. 정의만 가져온다.
13. **Precedence/Associativity를 계층 비단말(n단계 = n+1 비단말)로 인코딩**: "및/또는" 결합을 문법에서 고정하되, 고정할 수 없으면 reading 분기로 둔다.
14. **SDD, Synthesized attribute, Annotated parse tree**: 의미 단계의 기초다. 값이 자식에서 부모로만 흐르므로 bottom-up 순회 한 번으로 계산되고, 집합값(readings) 속성과 잘 맞는다.
15. **Translation scheme의 액션 순서**: 좌재귀를 없앨 때 액션 순서가 뒤바뀌면 결과가 바뀐다(9-(5+2)). 문법을 바꿀 때마다 의미 회귀 테스트를 건다.
16. **AST vs concrete tree**: 보조 비단말을 버린 AST를 Norm IR의 입력으로 삼는다. 비슷한 연산자를 묶는 abstract 그룹은 modality 그룹에 대응한다.
17. **노드 클래스 + gen()**: 조건과 예외를 노드 타입으로 두고, 백엔드가 노드마다 Lean 항을 내보낸다. 고유 label·temporary 규칙은 Lean 이름 충돌을 막는 데 쓴다.
18. **L-value/R-value**: 위임 대상 자리(slot)와 값 노드를 나눈다.
19. **Three-address code**: Norm IR은 항목마다 연산 하나인 평평한 레코드로 두고, 트리는 파싱과 의미 검사에만 쓴다.
20. **좌재귀 제거 A→βR**: Earley는 좌재귀를 처리하므로 필요 없다. 다만 목록 반복 규칙을 우재귀로 쓰면 SPPF 크기를 줄이는 데 참고가 된다.
21. **FIRST 집합**: 단어 태그의 FIRST로 Earley predictor를 가지치기한다.
22. **일반 CFG 파싱 O(n^3)**: Earley를 고른 근거다. 긴 문장은 시간 한도를 넘으면 형식화 실패로 처리한다.
23. **Aliasing**: 약칭과 정식 이름, "이 법"과 법령명은 같은 대상이다. 별칭을 푼 뒤에 정의 충돌과 준용 순환을 검사한다.
24. **정확성 우선, 보수적 변환**: 의미를 보존하지 못하면 추측하지 않고 형식화 실패로 둔다.
25. **Sound vs complete 구분**: 경고형 검사(오탐 허용)와 Lean 커널 증명형 결과를 나눠 보고한다.

## (c) 비적용
- interpreter/assembler/linker/loader, 언어 세대·객체지향 분류, 아키텍처·병렬·메모리 계층, 이진 변환
- dynamic scope/매크로, 매개변수 전달(value/reference/name)
- Java Env/Lexer 코드 자체, postfix 변환, 로마 숫자
- predictive recursive-descent(LL(1)은 모호성을 허용하지 않음)
- 레지스터 할당, GC, 코드 최적화, 데이터플로우(목차만 읽음. reaching definitions는 9.2.4로 이 범위 밖)
