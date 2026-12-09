# klaw 법령 컴파일러 (프런트엔드 + 링커)

한국 법령 전체를 **하나의 큰 프로그램**으로 보고 컴파일한다. 사람이 판단하지 않고 모든 조문을 공통 IR로 옮긴 뒤, 그 위에서 SMT/Lean으로 모순을 검증하려는 것이다.
이 디렉터리는 그 가운데 **원문 → IR → 링크/정적 진단**까지 맡는다. Python 표준 라이브러리만 쓰고, LLM은 쓰지 않는다.

```
raw XML ─ingest→ 소스 단위(조·항·호·목) ─lex→ 토큰 ─parse→ 공통 IR ─resolve→ 링크된 IR + 진단 ─report→ 커버리지
                                                                     └→ (다음 단계) SMT-LIB / Lean 백엔드
```

실행: `python3 compiler/build.py` → `build/` 에 `units.jsonl`, `ir.jsonl`, `diagnostics.jsonl`, `coverage.md`, `laws.json`.
수집 중인 스냅샷에도 돌릴 수 있다. 법령 약 2,700건, 단위 54만 개에 1분쯤 걸린다.

## 단계

| 단계 | 파일 | 컴파일러 대응 | 하는 일 |
|---|---|---|---|
| 1 | `ingest.py` | 소스 로더 | XML의 조/항/호/목 트리를 단위로 펼치고, 머리 번호와 개정 표지를 지운다. id = `법령ID:조[-가지]:항:호:목` (조에 바로 달린 호는 항 자리에 `0`) |
| 2 | `lexer.py` | 렉서 (정규 언어) | 닫힌 토큰 집합: `LAW` 「법령명」, `REF` 조문참조, `SELF` 이 법, `SAME` 같은 조/동조, `Q` 인용어, `DANSEO` 다만, `LP/RP`, `FORM` 서식·별표, `STRUCT` 편·장·절, `LAWNO` 공포번호, `SUBITEM` 1) 가). 정규화: 수식 이미지·표 → `[수식]`, 한자 병기 제거 |
| 3 | `parser.py` | 파서 (CFG) | 괄호 중첩 → 그룹(별칭정의/제외/포함/주석). 문장 → 본문 + 단서. 절 → 접두부(요건 COND, 특별규정 OVERRIDE '…에도 불구하고', 범위 SCOPE) + 핵심부 + 양상 어미 |
| 3b | `lexicon.py` | 의미 규칙 | 서술형(-한다) 문장의 동사 부류 → 양상 (DIRECTIVE, COMPETENCE, CONSTITUTE, SANCTION …) |
| 4 | `resolve.py` | 이름 해석 + 링커 | 심볼 테이블(법령명/약칭, 조문 id). 별칭 `(이하 "법"이라 한다)`, `같은 법/조/항`, 나열 상속(`제1항제2호 및 제3호`), 괄호 안 참조, 부칙·별표 참조 분리, 법령 범위 모호성 해소(`OK_AMBIG`). 위임 링크(법률 ↔ 시행령/시행규칙), 특별규정 간선, 정의어 표 |
| 5 | `report.py` | 진단 출력 | 층별 커버리지 + 진단 요약 |

## 공통 IR (모든 법종 공통)

```
Unit      { id, law, level(조|항|호|목), status(ok|fail|skip), kind(CLAUSE|ITEM|DELETED|HEADER), sentences[] }
Sentence  { rel(MAIN|THIS_CASE|NEXT), main: Clause, provisos: Clause[] }      # provisos = 단서
Clause    { modality, verb, subject, prefixes[{kind: COND|OVERRIDE|SCOPE, text}],
            core(불투명 원자), refs[], groups[ALIAS|EXCLUDE|INCLUDE|GLOSS|NOTE],
            enum(다음 각 호 머리 여부), term(정의어), authority(위임 대상), embedded_delegations[] }
```

논리 형태: `(COND ∧ ¬단서조건) → modality(subject, core)`. 단서가 `NEG_PROVISO`(그러하지 아니하다)면 본문의 예외가 된다.
`core`는 아직 쪼개지 않은 불투명 원자라서, 같은 원자끼리만 비교할 수 있다. 문장 안쪽 구를 분해하는 일(GLR, 모호성 포리스트)은 다음 단계에서 한다.

양상 (닫힌 집합): OBLIGE, PROHIBIT, PERMIT, CANNOT, DELEGATE, DELEGATE_PERSON, DEFINE, DEFINE_LIST, ENUM_HEAD,
APPLY, APPLY_MUTATIS, DISAPPLY, FOLLOW, EFFECT, ESTABLISH, NEG_PROVISO, PURPOSE, SANCTION, CONSTITUTE, COMPETENCE,
DIRECTIVE, COMPUTE, IMMUNITY, RIGHT, DUTY_NOUN, EVENT, NEGATE, (미분류) DECL.

## 커버리지 정의

1. **골격 파싱**: 렉싱, 괄호 짝맞춤, 문장 분리, 양상 판정을 오류 없이 마치고 IR이 된 단위의 비율이다.
2. **의미**: 본문 문장 가운데 양상이 DECL(미분류)이 아닌 비율이다. *정밀도는 아직 재지 않았다.* 판례·해석례 회귀 테스트로 검증할 대상이다.
3. **링크**: 스냅샷 안의 법령을 가리키는 조문 참조 중 판정이 끝난 비율이다. 판정 결과는 OK / OK_AMBIG / DANGLING / DELETED 중 하나다. 아직 수집하지 않은 법령을 가리키는 참조는 PENDING으로 따로 센다.

## 진단 (컴파일 에러/경고 = 사람 검토 전의 '후보')

| 코드 | 뜻 |
|---|---|
| LINK_DANGLING | 대상 법령은 있는데 가리킨 조·항·호·목이 없다. 개정 후 참조를 고치지 않은 경우 등이다 |
| LINK_DELETED | 삭제된 조문을 가리킨다 |
| DELEG_UNIMPLEMENTED | 법률이 대통령령/부령에 위임했는데, 하위법령에 '법 제N조'를 가리키는 조항이 없다 |
| DEF_CONFLICT | 같은 법령 안에서 법령 전체 범위의 정의어를 서로 다르게 정의했다 |

찾은 오탐 원인은 링커 규칙으로 하나씩 없앴다. 오탐률은 표본 검사로 재야 한다.

## 아직 안 된 것 (다음 단계)

- 부칙·별표 수집과 파싱. 지금은 별표·부칙을 가리키는 참조를 ANNEX/ADDENDA로 분리만 한다
- 문장 안쪽 구 분해 (FST 형태소 → GLR, 모호성 포리스트) → 행위·대상 원자의 구조화
- IR → SMT-LIB / Lean 백엔드, 번역 검증
- 자치법규·행정규칙 (수집 중), 법 위계 타입 검사 (법률유보: 위임 없는 하위법 의무 부과)
- 진단 정밀도 측정 (표본), 판례·해석례 회귀 테스트
