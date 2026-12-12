# ksem-front

`ksem/ksem.py` 의 문장층 앞단 전체(원문 → 절 → 읽기·IR)를 Rust 로 옮긴 것입니다 (#180).
`ksemcheck.sem_law` 가 단위마다 부르는 `ksem.clean`, `ksem.analyze_text`, `ksem.analyze_item` 과 같은 입력에서
같은 결과(dict 의 키, 키 순서, 값, 형, 원소 순서)를 냅니다. 결정적 코드만 쓰고 파이프라인에 LLM 은 없습니다.

## 옮긴 것

| 파이썬 | Rust |
|---|---|
| `ksem.py`: `clean`, `sentences`, `PROVISO`, `clauses`(`CLAUSE_SPLIT`, `CLAUSE_END_FIX`) | `src/lexer.rs` |
| `ksem.py`: `lex_refs`(`CITE_RX`, `ALIAS_RX`, 괄호 3겹, 산술 괄호 ⟦Ek⟧), `lex_pred`(`PRED_RULES` 31개, 조사 되돌리기) | `src/lexer.rs` |
| `ksem.py`: `_compute_tags`(격자 태거), `GRAMMAR`, 기호 번호(`_SYM_ID`), `NULLABLE`, 요구 마스크(`_RULE_REQ_MASK`), `RULE_COST`, `_sem_op_and_tag` | `src/grammar.rs` |
| `ksem.py`: `_parse_words` 의 C 확장 경로(`_ksem_fast.parse_eval`: K-최선 의미 평가, `np_str`, `arg_text`, `josa`) | `src/eval.rs` (+ `ksem-earley` 의 인식기와 포리스트) |
| `ksem.py`: `arith_of`, `ir_from_elems`, `analyze_clause`, `rank`, `analyze_item`, `analyze_text` | `src/analyze.rs` |
| `karith.py`: `number`, `tokens`, `parse_expr`, `sane`, `unwrap`, `is_arith`, `box_lines`, `formulas`, `has_table`, `variables`, `phrases` | `src/karith.rs` |
| `ktax.py`: `krw`, `_small`, `NUMK` | `src/karith.rs` |

`ksem/knp.py`(kiwipiepy 명사구 층)는 `ksem.py` 가 부르지 않으므로 이 범위 밖입니다. Earley 인식과 공유 포리스트(DAG)는
`rust/ksem-earley` 를 경로 의존으로 씁니다.

## 빌드와 쓰기

```bash
source ~/.cargo/env
cd rust/ksem-front
cargo build --release -j 2        # 공용 서버에서는 systemd-run --user --scope -p MemoryMax=3G … 아래에서
cargo test --release -j 2
target/release/ksem-front run [--jobs N] < 요청.jsonl > 결과.jsonl
```

요청은 한 줄에 하나(JSONL)입니다. 결과는 입력과 같은 순서로 한 줄씩 나옵니다(2048줄 창 단위로 rayon 병렬 처리,
전체를 들고 있지 않음). 결과 줄은 파이썬 `json.dumps(…, ensure_ascii=False)` 와 바이트까지 같은 꼴입니다.

| 요청 | 파이썬 | 결과 |
|---|---|---|
| `{"op": "text", "text": 본문, "article": bool}` | `ksem.analyze_text(본문, article=…)` | `{"out": [절 결과, …]}` |
| `{"op": "item", "text": 본문}` | `ok, r = ksem.analyze_item(본문)` | `{"ok": ok, "res": r}` |
| `{"op": "clean", "text": 본문, "article": bool}` | `ksem.clean(본문, article)` | `{"out": 글}` |
| `{"op": "karith", "text": 글}` | `karith.is_arith/parse_expr/phrases/formulas/has_table` (시험용) | `{"is_arith", "parse_expr", "phrases", "formulas", "has_table"}` |

라이브러리로는 `ksem_front::{analyze_text, analyze_item, analyze_clause, clean}` 가 `py::V`(삽입 순서 dict 를 가진 JSON 값)를
돌려주고, `ksem_front::handle(줄)` 이 위 JSONL 한 줄을 처리합니다.

파이썬 쪽(`ksemcheck.sem_law`)이 이 판을 쓰려면: 법령 하나의 단위들을 위 요청으로 바꿔 한 번에 보내고, 결과를 같은 순서로
받아 `put(r, …)` 에 넘기면 됩니다. `item` 은 `r["ok"] = ok; r["text"] = clean(본문)` 을 지금처럼 파이썬 쪽에서 붙입니다
(`clean` 결과가 필요하면 `clean` 요청을 함께 보냄).

## 파이썬과 견주기

```bash
python3 rust/ksem-front/compare.py [--sentences] [--every N] [--limit N] [--jobs N] [--keep DIR] 경로...
```

`--sentences` 는 `tests/sentences.txt` 의 줄마다(text·item·clean)와 karith 시험 글(karith.py 자체 시험의 식, 상자 계산식,
HTML 태그 섞인 글 등)을 넣습니다. 경로는 XML 파일이나 디렉터리이고, 디렉터리면 그 아래 `*.xml` 을 이름순으로 모아
N개마다 하나를 고릅니다. XML 은 `klawc.parse_law_xml` 로 읽고 `ksemcheck.sem_law` 와 같은 순서·조건으로 조·항·호·목 본문을
꺼내며, 조·항 본문마다 `karith` 요청도 하나씩 넣습니다. 요청마다 디코드한 값과 `json.dumps(ensure_ascii=False)` 바이트를
모두 견주고, 첫 불일치 몇 개를 JSON 경로와 함께 보입니다. 불일치가 있으면 종료 코드 1.

## 견준 결과 (2026-12-09 스냅샷)

| 표본 | 파일 | 요청(clean/item/text/karith) | 불일치 |
|---|---|---|---|
| `--sentences` + `tests/samples` | 21 | 453 | 0 |
| law/body 50개마다 | 113 | 31,180 (karith 제외) | 0 |
| law/body 7개마다 | 806 | 324,242 (100,381 / 79,735 / 72,063 / 72,063) | 0 |
| admrul/body 200개마다 | 122 | 10,571 (karith 제외) | 0 |
| ordin/body 1000개마다 | 163 | 12,336 (karith 제외) | 0 |
| law/body 에서 `┌` 가 있는 파일 4개마다 60개 | 60 | 5,488 (karith 제외) | 0 |

## 맞춘 파이썬 의미 (함정)

- **공백·숫자**: 정규식 `\s`·`\S`·`\d`, `str.strip()`, `str.split()` 은 파이썬 표(`src/pytables.rs`, `gen_tables.py` 가
  만듦)로 판정합니다. `\s` 는 U+001C~U+001F 를 포함하고 `\d` 는 Nd 전체(값까지)입니다. 정규식은 `py::translate` 가
  `\s`/`\S`/`\d` 를 그 표의 문자 클래스로 바꾸고, 클래스 안의 `[` 는 글자로 이스케이프합니다(Rust 는 중첩 클래스로 읽음).
- **정규식 엔진**: 앞보기·뒤보기·역참조가 있어 `fancy-regex`(역추적)를 씁니다. 왼쪽 우선·탐욕/게으른 반복은 파이썬과 같습니다.
  `re.fullmatch` 는 `\A(?:…)\z`, `rx.match(s, pos)` 는 손으로(`_PRED_JOSA_RESTORE_RX`). `STYLE_TAG` 의 역참조 `\1`(re.I 라
  대소문자 무시)는 `style|script` 두 갈래로 풀었습니다. 이 단계의 `sub`/`split`/`finditer` 정규식은 빈 일치를 내지 않아
  빈 일치 규칙 차이가 생기지 않습니다.
- **`$`**: 파이썬 `$` 는 끝의 줄바꿈 앞에서도 맞지만, clean 뒤의 글에는 줄바꿈이 없고 clean 의 `HEAD` 는 앞의 `\s*` 가
  줄바꿈을 먹으므로 Rust `$`(끝)와 같습니다.
- **`re.split(r"(?=[│├])", box)`**: 폭 0 분할이라 0 자리에서 맞으면 첫 조각이 `""` 입니다(손으로 자름).
- **상자 줄 표지**: 파이썬 `box_lines` 는 가로 구분선을 글 `"├"`, 분수 가로줄을 글 `"─"` 로 넣으므로 내용이 꼭 그 글인 줄도
  표지로 읽힙니다. 그대로 따랐습니다.
- **수**: `Fraction` 과 `krw` 는 큰 정수 유리수(`num-rational`)로 계산합니다. `Fraction("1.")`, `Fraction(".5")` 가 받는 꼴과
  `"0분의 1"`(분모 0 → None), `krw` 의 `ValueError` → `None` 을 따릅니다. 정수는 크기 제한 없이 JSON 에 씁니다.
- **같은 비용 안의 순서**: 파이썬(C 확장)은 의미값의 `repr` UTF-8 바이트 순으로 정렬합니다. 이 판은 repr 문자열을 만들지 않고
  구조로 비교합니다. 파이썬 repr 은 접두어 없는 부호(str 은 닫는 따옴표, 튜플은 짝 맞는 닫는 괄호로 끝남)라서, 튜플끼리는
  처음 다른 원소의 repr 비교로 정해지고, 한쪽이 앞부분이면 `)`·`,)`·`, ` 의 바이트를 견주면 됩니다(시험
  `cmp_repr_matches_repr_strings`). str 의 repr 은 따옴표 고르기·`\x`/`\u`/`\U` 이스케이프·`isprintable` 표까지 파이썬과 같습니다.
- **`rank`**: 호 IR 에는 `n`·`subj` 가 없어 `(0, True, repr(dict))` 순입니다. dict repr 을 그대로 만들어 견줍니다.
- **K-최선**: `(비용, 규칙, 순번)`·`(비용, 순번)` 정렬, K번째 값의 비용을 넘으면 멈추기, 같은 값 합치기, `sort_ties` 는 뿌리
  기호 노드에서만, 방문 중 노드는 빈 목록 — 모두 C판(`ksem-fast-py` 와 같음)을 따릅니다. 항목 노드에서는 값 `pk + (cv,)` 가
  해시 콘싱이라 `(pk, cv)` 짝이 같을 때만 같으므로, 뽑힌 K개만 튜플로 만듭니다(결과는 같고 할당이 줄어듦).
- **파이썬 예외 흉내**: 의미 함수의 `KeyError/IndexError/TypeError` 는 그 후보를 건너뜁니다(`np_str` 의 'leaf' 가 str 이
  아닌 값을 돌려주는 자리, `arg_text` 의 문자열 덧셈 등). 잘 만든 입력에서는 일어나지 않지만 같은 규칙으로 옮겼습니다.
- **키 순서**: `{**base, …}`, `res.update(sent, clause, role, text, ok)`, `ir["cost"]` 를 마지막에 붙이는 순서,
  `arith_of` 가 없는 키를 만들지 않는 것, `formulas` 의 `legend` 삽입 순서를 그대로 둡니다.
- **글자 단위**: `len(w)`, `w[:-len(suf)]`, `box[:80]` 은 코드포인트 단위입니다. `phrases` 의 `at` 정렬은 바이트 자리로 해도
  순서가 같습니다.

## 잰 값

law/body 7개마다(806개 법령, 요청 324,242개) 같은 요청 파일로, 같은 때 번갈아 두 번 잼(공용 서버라 부하에 따라
흔들림). 파이썬은 요청 목록을 메모리에 다 올린 채 `compare.py` 의 `py_handle` 을 줄마다 부른 값이라 RSS 에 그 목록이
들어 있습니다. 결과 파일은 네 번 모두 파이썬 결과와 바이트까지 같았습니다.

| 실행 | 1회 시간 | 2회 시간 | 최대 RSS |
|---|---|---|---|
| 파이썬 (`ksem` + C 확장 `_ksem_fast`, 한 프로세스) | 173.7 s | 148.7 s | 922,188 KB |
| 고치기 전 `ksem-front run --jobs 1` | 201.0 s | 187.8 s | 48,132 KB |
| 지금 `ksem-front run --jobs 1` | 95.0 s | 101.7 s | 41,804 KB |
| 고치기 전 `ksem-front run --jobs 2` | 95.3 s | 107.1 s | 74,376 KB |
| 지금 `ksem-front run --jobs 2` | 43.9 s | 49.5 s | 68,028 KB |

- 세 번째로 `지금 jobs 1` → 파이썬 → `지금 jobs 1` 을 잇달아 재니 83.2 s, 148.5 s, 100.6 s 였습니다.
- 한 줄(스레드 하나)로 파이썬보다 1.46~1.83배(대개 1.5배 넘음), 고치기 전보다 1.9~2.1배 빠릅니다. 같은 1/16 표본을 부하가
  낮을 때 재면 파이썬 8.7~9.0 s, 고치기 전 9.4 s, 지금 4.7 s 였습니다. 메모리는 파이썬의 20분의 1 아래입니다.
- 정규식을 처음 쓸 때 컴파일하므로(`LazyLock`) 프로세스마다 첫 요청에 수십 ms 가 더 듭니다.

### 빠르게 한 것 (결과 바이트는 그대로)

`pprof`(SIGPROF 표본) 로 잰 뒤 큰 것부터 고쳤습니다. 모두 결과를 바꾸지 않는다는 근거가 있는 것만 넣었습니다.

- **같은 비용 묶음 정렬**(`eval.rs` `select_by`·`top_by`): 묶음 전체를 정렬하지 않고 앞 `rem` 개만 고릅니다
  (`select_nth_unstable` 뒤 그 부분만 정렬). (repr 비교, 자리) 는 전순서라 결과가 안정 정렬의 앞부분과 같습니다.
- **항목 노드의 후보 순서**: 한 항목 노드의 앞 값은 모두 (점 위치 − 1) 원소 튜플이라, `pk + (cv,)` 의 repr 비교는
  "앞 값끼리 비교, 같으면 자식 값끼리 비교" 와 같습니다. 그래서 앞 값을 많아야 `rem` 개까지만 repr 순으로 고르고, 앞 값
  묶음마다 필요한 만큼만 자식 값을 고릅니다(길이가 다르면 예전 구조 비교로 돌아감).
- **값 표 다시 쓰기**(`eval::Pooled`): 문장마다 새 `Store` 를 만들지 않고 스레드마다 하나를 비워 다시 씁니다(해시 표를 다시 키우는
  재해시가 사라짐). 글은 한 판(`String`)에 이어 두고 repr 도 그 뒤에 붙입니다. vid 번호는 같음 판정에만 쓰여 결과와 무관합니다.
  튜플 repr 비교 결과는 작은 직접 사상 캐시에 둡니다(값은 바뀌지 않으므로 비울 때까지 맞음).
- **할당 줄이기**: `apply`·`np_str`·`args_tail` 의 `to_vec`, 후보 목록의 `Vec` 복사를 없앴고, 같은 값 검사는 짧으면 훑고 길면
  해시 집합을 씁니다.
- **인식기**(`ksem-earley`): 칸 표를 스레드마다 하나 두고 세대 번호로 비웁니다(문장마다 표 전체를 채우지 않음). 칸은 `u32` 하나에
  (세대, 항목 번호)를 담고, (규칙, 점) 칸은 우변 길이만큼만 둡니다. 역포인터는 항목마다 `Vec` 대신 차트 한 판의 이은 목록입니다.
  포리스트 추출의 SipHash `HashMap` 두 개는 같은 세대 표로 바꿨습니다. 항목·노드 번호와 순서는 그대로입니다
  (`ksem-earley/compare.py`, `ksem-fast-py/compare_eval.py --ir` 로 확인).
- **정규식**: `karith.phrases` 는 식마다 꼭 들어가는 글자(수와 `곱한`·`나눈`·`중` 등)가 없으면 정규식을 돌리지 않습니다.
  `is_arith` 의 빼기 정규식(뒤보기)은 빼기 글자가 있을 때만 돌립니다. `karith.tokens` 의 `SPLIT`(뒤보기가 있어 역추적
  기계로 돎)은 손으로 옮겼습니다(`split_next`; 갈래마다 탐욕 `\s*` 뒤에 공백 아닌 글자를 요구해 되짚기가 결과를 바꾸지
  않음). 시험 `split_matches_regex` 가 무작위 글 20만 개로 정규식과 일치 자리를 견줍니다. `py::sub` 는 묶음이 필요 없으므로
  `captures_iter` 대신 `find_iter` 를 씁니다.

## 남은 것

- `ksemcheck.py` 가 이 판을 부르도록 잇는 일(다른 에이전트 몫). 위 "쓰기"의 요청·결과 꼴이 접점입니다.
- `_parse_words` 의 파이썬 Earley 경로(64어절 이상)는 옮기지 않았습니다. `analyze_clause`/`analyze_item` 이 60어절을 넘으면
  `tooLong` 으로 끝내므로 실제로는 늘 C 확장 경로이고, 이 판도 그 경로만 갖습니다.
- 정규식 `\b`(`<img\b`, `HTML_TAG`)는 Rust 의 유니코드 단어 경계입니다. 파이썬 `\w`(isalnum 또는 `_`)와는 결합 문자(Mn 등)
  바로 앞에서 다를 수 있으나 표본에서는 차이가 없었습니다. `re.I` 의 대소문자 접기도 Rust(유니코드 단순 접기)를 씁니다.
- 숫자 4300자리를 넘는 `int()`/`Fraction()` 의 파이썬 한도 오류와 아주 깊은 괄호의 `RecursionError` 는 흉내 내지 않습니다.
- 남은 시간의 대부분은 K-최선 평가의 값 인턴(해시 콘싱)과 같은 비용 묶음의 repr 순서 비교, 인식기 차트입니다.
