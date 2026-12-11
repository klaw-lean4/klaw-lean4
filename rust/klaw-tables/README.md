# klaw-tables

빌드 `tables` 단계(`ksem/klawc.py` `stage_tables`, 출력 `[4c equiv]`·`[4c cap]`·`[4d mirror]`·`[4b tax]`) 가운데
`[4b tax]`·`[4c equiv]`·`[4d mirror]` 를 Rust 로 옮긴 것입니다. 출력은 파이썬과 바이트까지 같습니다.
`[4c cap]`(`ksem/kcap.py`)은 `rust/klaw-num` 몫이라 옮기지 않았고, 아래 glue 에서 파이썬이 그대로 돌립니다.

## 옮긴 것

| 파이썬 | Rust |
|---|---|
| `ktax.py`: `krw`, `_small`, `rate`, `parse_range`, `norm_formula`, `parse_formula`, `boxes`, `rows_of`, `_join`, `_closed`, `_opens`, `read_table`, `scaled`, `value`, `check`, `fmt`, `lead`, `scan`, `lean_row`, `emit`, `run` | `src/ktax.rs` |
| `kequiv.py`: `table_key`, `normalize_form`, `classify_relation`, `row_contains`, `table_value`, `_row_corresponds`, `_candidates`, `compare_tables`, `scan`, `emit`, `run` (`PAIR_SPECS` 는 `gen_specs.py` 가 `src/specs.rs` 로 옮김) | `src/kequiv.rs` |
| `kmirror.py`: `title_key`, `_citation`, `_role`, `extract_numbers`, `law_numbers`, `corr`, `raw_text`, `article_text`, `cited`, `_context_key`, `_matches_at_position`, `comparison_candidates`, `scan`, `fmt`, `lean_item`, `emit`, `run` (`number_roles.jsonl` 포함) | `src/kmirror.rs` |
| `klawc.py`: `units`, `HEADING`, `artlabel`, `lean_ident`, `lean_doc`, `write_if_changed`, `_prune_stale_lean` | `src/law.rs`, `src/lean.rs` |
| `stage_tables` 의 통계(출력 줄에 쓰는 수) | `src/main.rs` (표준 출력 JSON) |

## 쓰는 법

```bash
cargo build --release -j 2
target/release/klaw-tables run --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N]
```

- `LAWS.jsonl`: 한 줄에 법령 dict 하나(`b.laws` 순서 그대로). `klaw-xml parse` 의 `{"file","law","err"}` 줄도 받는다
  (`law` 가 null 이면 건너뜀). 읽는 칸은 `id`, `name`, `context`, `effective`, `articles[].{code,title,text,deleted,paras[].{no,text,deleted,items[].{no,text,subs[].{no,text}}}}` 뿐이다.
  `-` 이면 표준 입력.
- `OUT` 에 쓰는 것: `brackets.jsonl`, `equiv.jsonl`, `number_roles.jsonl`, `mirrors.jsonl`, 그리고 `--no-lean` 이 아니면
  `lean/KLawC/Brackets/L*.lean`, `lean/KLawC/Equivs/P*.lean`, `lean/KLawC/Mirrors.lean` (내용이 같으면 건드리지 않고,
  `Brackets/`·`Equivs/` 의 낡은 `.lean` 은 지운다. `Mirrors.lean` 은 항목이 없을 때 파이썬처럼 그대로 둔다).
- 표준 출력 한 줄 JSON: `tax`(tables, read, rows, row_failed, faults), `tax_grades`([["A/bracketGap", n], ...] 정렬),
  `equiv`(pairs, ok, counterexample, hold), `mirror`(kmirror 의 st 전부와 numberRoles), `tmods`, `emods`, `mmods`.
- 파이썬이라면 처리되지 않은 `ValueError` 로 빌드가 멈출 자리(예: 구간 칸의 `1.5원 이하`)에서는 `ValueError: …` 를 찍고 2 로 끝난다.

### 파이썬 쪽에서 부르는 법 (통합용)

`compare.py` 의 `stage_tables_rust(b, laws_jsonl, binary)` 가 `klawc.stage_tables(b)` 와 같은 표준 출력 줄과 같은 `b.mods`
순서(tmods, emods, cmods, mmods)를 낸다. kcap 만 파이썬으로 돌린다. 통합하는 쪽은 이 함수를 `stage_tables` 자리에 옮기고
`laws_jsonl` 을 마련하면 된다. 두 가지 길이 있다.

1. parse 단계가 Rust(`klaw-xml parse`)로 바뀌면 그 JSONL 을 그대로 넘긴다. 세법 표본(아래)에서 `klaw-xml parse` 출력을
   넣은 결과가 파이썬 `b.laws` 를 넣은 결과와 바이트까지 같았다 (`Caps.lean` 은 kcap 몫이라 제외).
2. 파이썬 `b.laws` 를 `json.dumps(l, ensure_ascii=False)` 로 한 줄씩 쓴다. 비용은 54 MB 에 0.39 초
   (법률+행정규칙 전체 약 0.7 GB 면 5 초 안팎)라 여기서 아끼는 시간보다 훨씬 작다.

## 대조

```bash
python3 compare.py WORK --raw tests/samples/sample_tax      # 디렉터리
python3 compare.py WORK --files LIST.txt [--no-lean]          # 파일 목록
python3 probe.py --n 30000 --seed 2 [--laws WORK/laws.jsonl]  # 함수 단위 (합성 문자열 + 말뭉치 조각)
python3 gen_specs.py | diff - src/specs.rs                    # PAIR_SPECS 가 그대로인지
```

`compare.py` 는 파이프라인 `prepare·parse·resolve` 로 `b.laws` 를 만들어 `WORK/laws.jsonl` 에 쓰고, 파이썬
`klawc.stage_tables` 와 `stage_tables_rust` 를 각각 다른 OUT 에 돌린 뒤 두 OUT 의 모든 파일(jsonl 은 줄마다 값과 바이트,
Lean 은 바이트), 표준 출력, `b.mods` 를 견준다. `probe.py` 는 `klaw-tables probe` 로 함수 하나씩(krw, parse_range,
parse_formula, norm_formula, read_table+check, boxes, lead, extract_numbers, title_key, _context_key, fmt 두 가지,
normalize_form) 견준다. 합성 문자열에는 전각·아랍 숫자, `²`·`①`, U+001C·U+3000·U+00A0·U+2028, `x`·`÷`·`/` 둘레의
단어 글자, 겹치는 금액·비율, 줄바꿈된 표 칸을 섞었다.

| 표본 | 법령 | 대조 건수 | 어긋남 |
|---|---|---|---|
| `tests/samples/` 의 sample, sample_tax, equiv, sample_ext, sample_admrul, sample_checks | 4·5·3·5·1·2 | 13·82·44·14·11·13 | 0 |
| 세법 표본: 법령명에 세법·세특례·지방세·국세·관세가 든 법률·시행령·시행규칙 113개 + 법률 40번째마다 (lean, --no-lean) | 258 | 10205·10181 | 0 |
| 법률 2번째마다 + 행정규칙 10번째마다 | 5254 | 35497 | 0 |
| 법률 5번째마다 | 1128 | 13085 | 0 |
| 행정규칙 100번째마다 | 244 | 806 | 0 |
| 자치법규 50번째마다 / 300번째마다 | 3247 / 542 | 8298 / 1268 | 0 |
| probe 합성 (seed 1·2·3) | | 42000·420000·420000 | 0 |
| probe 말뭉치 조각 (세법·법률5·자치법규) | | 25204·55642·10334 | 0 |

말뭉치는 2026-12-09 스냅샷에서 정렬한 파일 목록의 N번째마다 골랐다(저장소에 넣지 않음). 법률+행정규칙 전체
(30007 파일)는 Rust 만 돌려 멈추거나 오류가 없는지 봤다(파이썬 대조는 메모리 상한 3 GB 를 넘어 하지 않음).

## 맞춘 함정

- 정규식 `\s`·`\d`: 파이썬 표(`gen_tables.py` → `src/pytables.rs`, Python 3.12.3 / Unicode 15.0)로 만든 클래스로 바꿔 넣는다
  (`py::pyre`). U+001C~U+001F 는 공백, `\d` 는 isdecimal. `int()`·`Fraction()` 도 유니코드 10진 숫자 값을 쓴다.
- 뒤보기 `(?<![\d,.])`·`(?<![\d,.원])`, 앞보기 `(?=\d)`·`(?![가-힣])`: regex 크레이트에 없어 손으로 옮겼다(`src/re.rs`).
  regex 의 가장 왼쪽 일치 시작에서 조건을 보고, 어긋나면 다음 글자부터 다시 찾는다. 뒤보기가 모든 갈래 맨 앞에 같은 꼴로
  있고, 앞보기를 쓰는 두 패턴은 시작마다 일치 끝이 하나로 정해져서 파이썬 백트래킹과 같다. `sub` 도 원래 문자열로 판정한다.
- `\b(?:x|÷|/)\b`: 파이썬 단어 글자(isalnum 또는 `_`, `WORD` 표)로 직접 판정한다. `÷`·`/` 는 양쪽이 단어 글자일 때만 맞는다.
- `fullmatch` 는 `\A(?:…)\z`, `^` 는 문자열 처음만.
- 글자 위치: `_role` 의 ±14 글자 창과 단서어 거리, `t[:90]` 은 바이트가 아니라 글자로 센다.
- 파이썬 int 는 크기 제한이 없어 금액·비율·경계값은 `BigInt`, 분수는 `BigRational`(약분, 비교) 이다.
  `int()` 의 4300 자리 한도도 ValueError 로 맞췄다. `Fraction(str)` 은 `\d*(\.\d*)?`(앞에 `\d` 또는 `.\d`) 만 받는다.
- `float(Fraction)` 은 올바른 반올림(2^53 넘으면 큰 수 나눗셈으로 53비트 짝수 반올림), `f"{x:,.2f}"`·`f"{x:g}"` 는
  Rust 포맷(짝수 반올림, 파이썬과 같음을 확인)에 쉼표·지수 꼴을 파이썬처럼 붙였다.
- `str(Fraction)`, `f"{n:,}"`, `None` 을 문자열로 쓰는 메시지(`상한 None원`), `item // 1000`.
- `json.dumps(ensure_ascii=False)`: `", "`·`": "`, 넣은 순서의 키, 제어 문자 `\u00XX`(소문자), 비ASCII 그대로 (`src/json.rs`).
  키 순서는 파이썬 dict 를 만든 순서(`tab.update` 뒤 `faults`, 결함의 `grade` 는 끝, `result` 가 없는 share 항목 등)를 따른다.
- `str.strip()`·`split()`·`strip("│")`·`strip("<> ")`, `"\n"` 로만 나누는 `split("\n")`, 호 텍스트 뒤 빈칸(`units` 의 `it["text"] + " " + …`).
- `unicodedata.normalize("NFKC")` 는 `unicode-normalization` 크레이트. PAIR_SPECS 표 18개의 머리글·lead 에만 쓴다.
- `by = {lname: l}` 는 같은 이름이면 마지막 법령, `numbers` 는 `id` 열쇠라 서로 다른 이름이 같은 id 를 쓰면 다른 법령 숫자를
  쓸 수 있다. 그 경우는 결과를 흉내 내지 않고 오류로 멈춘다(실제 말뭉치에는 없음).
- 집합 순서가 출력에 닿는 곳은 없다(`_candidates` 는 정렬, `used` 는 포함 검사만).
- `write_if_changed` 는 파이썬처럼 보편 줄바꿈으로 읽은 내용과 견준다.

## 잰 값

`stage_tables` 가 최근 전체 빌드에서 94 초(법률+행정규칙), 131 초(자치법규) 걸렸다. 어디서 쓰는지 cProfile 과 모듈별 시간으로 봤다.

| 표본 (laws.jsonl 크기) | ktax | kequiv | kmirror | kcap | 파이썬 합 | Rust j1 | Rust j2 |
|---|---|---|---|---|---|---|---|
| 법률 1/2 + 행정규칙 1/10 (173 MB, 5254개) | 0.39 s | 0.00 | 12.55 s | 1.44 s | 14.4 s | 1.71 s, 38 MB | 1.17 s, 42 MB |
| 세법 표본 (23 MB, 258개) | 0.10 | 0.00 | 4.44 | 0.86 | 5.4 | 0.31 s, 41 MB | 0.23 s, 44 MB |
| 자치법규 1/50 (34 MB, 3247개) | 0.09 | 0.00 | 2.48 | 0.00 | 2.6 | 0.37 s, 12 MB | 0.26 s, 13 MB |
| 법률+행정규칙 전체 (685 MB, Rust 만) | | | | | (94 s) | 7.8 s, 43 MB | 5.6 s, 46 MB |

- 시간의 대부분(법률 87%, 자치법규 96%)은 kmirror 다. `kmirror.run` 이 `law_numbers` 를 **모든 법령에 두 번** 돈다
  (`scan` 안의 `numbers = {l["id"]: law_numbers(l) for l in by.values()}` 는 짝 검사에 법령 셋만 쓰는데 전부를 계산하고,
  `run` 이 `number_roles.jsonl` 을 위해 다시 계산한다). 법률 표본 cProfile: `extract_numbers` 739,580번 호출에 자체 10.7 s /
  누적 15.7 s(17 s 중), `Counter` 생성 1,479,161번 2.2 s, `finditer` 2,958,320번 1.0 s. 숫자가 없는 단위에서도
  Counter 둘과 정규식 넷을 만든다. Rust 는 법령마다 한 번만 뽑고, 짝 검사용 세 법령만 문맥 표지까지 다시 뽑는다.
- 그다음은 kcap(법률 표본 1.4 s, 세법 표본 0.9 s). cProfile 에서 `re._parser._parse`·`re._compiler._compile` 이 약 1 s 로,
  `caps_for` 가 부를 때마다 패턴 문자열을 새로 만들어 re 캐시에서 밀려나는 것으로 보인다 (klaw-num 쪽에서 볼 일).
- ktax·kequiv 는 1 초 아래다.
- 최대 RSS: Rust 는 법령 256개 창 단위로 흘려 읽어 40 MB 대다. 파이썬은 `b.laws` 를 이미 메모리에 들고 있으므로
  이 단계가 더하는 몫(법률 표본 약 35 MB)보다 `b.laws` 자체(같은 표본 435 MB)가 크다. 통합 뒤 이 단계가 `b.laws` 를
  쓰지 않게 되면(kcap 까지 옮기면) 그만큼 일찍 놓을 수 있다.
- 전체 빌드 추정: 법률+행정규칙 94 s → Rust 약 6~8 s + kcap(파이썬, 약 5~10 s) + JSONL 쓰기(약 5 s, parse 가 Rust 면 0).
  자치법규 131 s → 1/50 표본 비율로 약 15~20 s(Rust).

## 아직 안 한 것

- kcap(`[4c cap]`, `caps.jsonl`, `Caps.lean`): klaw-num 이 옮긴다. kcap 은 `ktax.krw`·`ktax.NUMK` 를 쓰므로 Rust 로 옮길 때
  `src/ktax.rs` 의 `krw`·`NUMK`(그리고 `src/re.rs`, `src/py.rs`)를 복사해 같은 의미를 쓰면 된다. 그 전까지 glue 가 파이썬
  `kcap.run(b.laws, b.out, wif)` 를 부른다.
- 조·항·호 번호(`code`, `no`)는 i64 로 읽는다(파이썬은 크기 제한 없음). 넘으면 입력 읽기에서 멈춘다.
- 실제 `klawc.py` 에 붙이는 일(이 크레이트는 Python 파일을 고치지 않는다).
