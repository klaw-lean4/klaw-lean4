# klaw-num

ksem 의 수치·과태료 추출 세 모듈을 Rust 로 옮긴 것입니다 (#180).
같은 입력에서 파이썬과 같은 값(키, 키 순서, 형, 원소 순서, `json.dumps(…, ensure_ascii=False)` 바이트)을 냅니다.
결정적 코드만 씁니다. 파이프라인에 LLM 은 없습니다.

## 옮긴 것

| 파이썬 | Rust |
|---|---|
| `ksem/karith.py`: `number`, `tokens`, `parse_expr`, `sane`, `unwrap`, `is_arith`, `box_lines`, `formulas`, `has_table`, `variables`, `phrases`, `show`, `name_of` | `src/karith.rs` |
| `ksem/ksem.py`: `arith_of` (절마다 karith 를 부르는 곳) | `karith::arith_of` |
| `ksem/ktax.py`: `krw`, `_small`, `NUMK` (karith·kcap 이 쓰는 금액 읽기) | `karith::krw` |
| `ksem/kfine.py`: `won`, `amounts`, `law_caps`, `fine_caps`, `table_context`, `table_fine_hits`, `table_fines`, `row_span`, `row_text`, `label`, `_paras_at`, `parent_cites`, `sentence_fines`, `fine_clauses`, `local_fines`, `check_fines` (안의 `art_caps`, `unit_caps`, `fine_codes`, `local_basis`, `fine_articles`, `offense_refs`, `local_records`, `pick`) | `src/kfine.rs` |
| `ksem/kcap.py`: `value`, `caps_for`, `values`, `loc`, `locstr`, `definitions`, `scan`, `fmt`, `emit`(Lean 본문), `run` | `src/kcap.rs` |
| `ksem/klawc.py`: `units`, `lean_doc`, `artlabel`, `write_if_changed` / `ksem/ksemcheck.py`: `level_of` | `src/laws.rs`, `src/kcap.rs` |

`ksem/ktax.py` 의 나머지(누진 구간표)와 `kequiv`, `kmirror` 는 옮기지 않았습니다.
`kfine.LEAN_CONST` 등 상수는 ksemcheck 가 파이썬에서 그대로 씁니다.

## 빌드

```bash
source ~/.cargo/env
cd rust/klaw-num
cargo build --release -j 2      # 공용 서버에서는 메모리 상한(systemd-run ... MemoryMax) 아래에서
cargo test --release -j 2
```

## 쓰기

```bash
target/release/klaw-num fines --laws LAWS.jsonl [--jobs N]
target/release/klaw-num caps  --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N]
target/release/klaw-num call  [--jobs N]  < calls.jsonl
```

- `LAWS.jsonl`: 한 줄에 법령 dict 하나 (`json.dumps(law, ensure_ascii=False)`, `b.laws` 의 순서 그대로, 문맥 전용 법령 포함).
  `klaw-xml parse` 의 출력 꼴 `{"file", "law", "err"}` 도 받습니다(`law` 가 null 인 줄은 건너뜀). 읽는 키:
  법령 `id`(문자열), `name`, `kind`, `context`, `articles`, `annexes`; 조 `code`, `title`, `text`, `deleted`, `paras`, `fine_text`;
  항 `no`, `text`, `deleted`, `items`; 호 `no`, `text`, `subs[].text`; 별표 `kind`, `code`, `title`, `text`.
- `fines`: `kfine.check_fines(laws, ksemcheck.level_of, klawc.units)` 의 레코드를 한 줄씩 표준출력으로(`fines.jsonl` 과 같은 꼴).
  법령 단위로 rayon 병렬, 512개씩 창으로 묶어 입력 순서대로 냅니다.
- `caps`: `kcap.run(laws, OUT, write_if_changed)` 와 같습니다. `OUT/caps.jsonl` 을 쓰고, `--no-lean` 이 아니고 짝이 있으면
  `OUT/lean/KLawC/Caps.lean` 을 내용이 바뀔 때만 씁니다. 표준출력 한 줄:
  `{"pairs": 짝 수, "violations": 한도 위반 수, "why": 짝짓지 못한 사유 집계(Counter 삽입 순서), "mods": ["KLawC.Caps"] 또는 []}`.
- `call`: `{"fn": 이름, "args": [...]}` 한 줄마다 `{"ok": 값}` 또는 `{"err": 문구}`. 이름은 `src/calls.rs` 에 있습니다
  (`karith.parse_expr`, `ksem.arith_of`, `kfine.won`, `kcap.caps_for` …). 값의 꼴: 튜플 → 배열, `Fraction` → `[분자, 분모]`,
  `frozenset` → 정렬한 배열. 위치 인자·결과(`amounts`, `table_fine_hits`, `table_context`, `row_text`, `_paras_at`)는 파이썬처럼 글자 단위입니다.
  `err` 는 파이썬이 예외를 내는 경우이고, 문구는 파이썬과 같지 않을 수 있습니다.

### 파이썬 쪽에서 쓰려면

- `stage_norm_checks`: `fines = kfine.check_fines(b.laws, S.level_of, units)` 대신 `b.laws` 를 JSONL 로 쓰고
  `klaw-num fines --laws 그파일 --jobs N` 의 줄을 읽습니다(레코드 dict 의 키 순서까지 같습니다).
- `stage_tables`: `cps, cwhy, cmods = kcap.run(laws, b.out, wif)` 대신 `klaw-num caps --laws 그파일 --out b.out [--no-lean]`.
  `cps` 는 `b.out/caps.jsonl` 의 줄, `cwhy` 는 요약의 `why`, `cmods` 는 `mods` 입니다.
- `ksem.arith_of` 는 문장 파서 안에서 절마다 불리므로 CLI 보다 `ksem-fast-py` 같은 PyO3 묶음에 `karith::arith_of(raw, lexed, arith)`,
  `karith::is_arith(body)` 를 내보내는 편이 맞습니다(아직 묶지 않았습니다).

## 파이썬과 견주기

```bash
python3 rust/klaw-num/compare.py unit                                  # 손으로 고른 사례
python3 rust/klaw-num/compare.py samples                               # tests/samples/* 디렉터리마다
python3 rust/klaw-num/compare.py files --list L [--ctx C] [--tag T]    # XML 목록 (C 는 문맥 전용)
```

`files`·`samples` 는 `klawc.Build` 의 `prepare`·`parse` 단계로 법령을 읽은 뒤 두 가지를 봅니다.

1. 단위 호출: 숫자나 `과태료` 가 든 모든 본문 단위(`klawc.units`)와 별표 본문마다 `ksem.lex_refs` → `ksem.arith_of`,
   `karith.is_arith`·`tokens`·`phrases`·`formulas`, `kfine` 의 문장·표 함수(`table_context`·`row_text` 는 금액마다),
   `kcap.definitions`·`values`·`caps_for`(말뭉치의 따옴표 정의 W 마다)·`value`.
2. 전체 함수: `kfine.check_fines` 레코드마다, `kcap.run` 의 `caps.jsonl` 줄마다, `Caps.lean`, 사유 집계.

값(디코드한 JSON)과 `json.dumps(ensure_ascii=False)` 바이트를 모두 견주고, 첫 차이 자리(JSON 경로)를 보입니다.
양쪽 모두 예외면 일치로 셉니다. 마지막 줄 `cases=N mismatches=M`, 불일치가 있으면 종료 코드 1.

## 맞춘 파이썬 의미 (함정)

- **정규식**: 파이썬 패턴 원문을 그대로 옮겨(`pyre::tr`) fancy-regex 로 돌립니다(뒤보기·앞보기, 파이썬과 같은 왼쪽 우선 역추적).
  - `\s`·`\d` 는 파이썬 판정 표(`klaw-xml` 의 `pytables`)로: U+001C~U+001F 도 공백, `\d` 는 `isdecimal`.
  - MULTILINE 없는 `$` 는 "끝 또는 끝의 줄바꿈 바로 앞"이라 `(?=\n?\z)` 로 옮겼습니다
    (`THRESH_BEFORE` 를 `before[-20:]` 에 걸 때 `before` 가 줄바꿈으로 끝날 수 있습니다).
  - `re.match(s, pos)` 는 `&s[pos..]` 에 `^(?:…)` 를 겁니다(그 패턴들에는 뒤보기가 없습니다). `kcap.definitions` 의
    `LAWREF`·`OTHER` 는 파이썬처럼 잘라 낸 `before` 에 걸어서, 뒤보기가 잘린 앞을 보지 않습니다.
  - `re.split(r"(?=[│├])", box)` 처럼 폭 0 으로 자르는 곳은 손으로 자릅니다. 잡는 그룹이 있는 `re.split`(`karith.SPLIT`)은 구분자를 사이에 끼웁니다.
  - 역추적 상한을 없앴습니다(파이썬 `re` 에는 상한이 없습니다).
- **위치**: 파이썬 위치는 글자 단위입니다. 안에서는 바이트로 다루고, `s[max(0, i-20):i]`, `s[i:i+12]`, `s[:200]`, `len(before) - end > 60` 같은
  글자 수 계산은 글자로 셉니다. 밖으로 나가는 위치(`amounts`, `table_fine_hits`)만 글자 위치로 바꿉니다.
- **유리수**: `fractions.Fraction` 을 큰 정수 유리수(`frac.rs`)로 옮겼습니다. `Fraction(str)` 의 문법(부호, `1.`, `.5`, 밑줄, 지수, `a/b`,
  `"."`·`"1.2.3"` 은 ValueError), 유니코드 숫자(`'٣'` 은 3), 기약분수 정규화.
  - `kfine.won` 의 `int(round(Fraction))` 은 짝수 쪽 반올림(`won("0.5")` = 0, `won("1.5")` = 2, `won("2.5")` = 2).
  - `int(Fraction)` 은 0 쪽 버림. `ktax.krw` 는 정수가 아니면 ValueError(`karith.number` 는 None 으로 받음).
  - `ktax._small` 은 `str.isdigit()`(`'²'` 도 참)으로 모으고 `Fraction()` 이 거르므로, isdigit 이지만 10진이 아닌 글자는 ValueError 입니다.
- **float**: `kcap.fmt`·`karith.show` 의 `f"{float(q * 100):g}"`. `float(Fraction)` 은 정수 나눗셈의 정확한 반올림(짝수 쪽)이고,
  `:g` 는 유효 6자리를 float 의 정확한 2진 값에서 짝수 쪽으로 반올림합니다(`1234565.0` → `1.23457e+06` 이 아니라 `1.23456e+06`).
  지수는 두 자리 이상(`1e-05`). 둘 다 유리수로 직접 계산합니다.
- **정수**: 금액(`amount`, `cap`, 분자·분모)은 크기 제한 없는 정수입니다(`"9007199254740993"`). 조·항·호 번호는 i64 로 포화시킵니다:
  원문 번호는 입력 법령의 실제 번호(i64 안)와 같음·대소로만 견주므로 결과가 같습니다. 입력 법령의 번호가 i64 밖이면 멈춥니다.
- **`f"{n:,}"`**: 세 자리마다 쉼표(`label`, `kcap.fmt`).
- **순서**: `max(auths, key=…)` 는 같은 값이면 앞의 것(지방자치법이 이김). `sorted(set(…))` 는 정수·문자열(UTF-8 바이트 순 = 코드포인트 순).
  `Counter` 사유 집계는 처음 센 순서. `phrases` 는 나온 자리로 안정 정렬. `level_of` 의 긴 이름 우선은 `sorted(key=len, reverse=True)`
  가 안정 정렬이라 길이가 같으면 표 순서. `formulas` 의 `legend` 는 dict 삽입 순서(다시 넣어도 처음 자리).
- **사전과 집합**: `byname` 은 공백을 지운 이름의 마지막 법령, `kcap` 의 `by_name` 은 원래 이름의 마지막 법령. 집합(`fine_codes`,
  `offense_refs`, `refs`)은 길이·포함만 쓰여 순서가 결과에 나가지 않습니다. `frozenset` 항 집합은 정렬한 목록으로 둡니다.
  `tl not in basis` 는 dict 동등 비교지만 법령ID 가 겹치지 않아(1단계가 중복을 거름) 같은 법령인지와 같습니다.
- **기억(memo)**: `check_fines` 의 `arts`(조의 상한, 항에서 조로 돌아갔는가)는 순수 함수라 스레드마다 따로 둡니다. 법령ID 가 겹치지 않으므로
  파이썬의 전역 기억과 결과가 같습니다.
- **파이썬 예외**: `kcap.values` 의 `'기준의 0분의 1'`(값 None 을 첨자로 씀, TypeError)은 `Err` 로 올려 `caps` 가 실패합니다.
  `kcap.loc` 에 맞지 않는 글, 4300자리를 넘는 숫자의 `int()`, 300겹 넘는 괄호의 RecursionError 는 따라 하지 않았습니다(말뭉치에 없음).
- **`klaw-tables` 와의 겹침**: `ktax.krw`/`NUMK` 는 `rust/klaw-tables`(dev/rust-tables)에도 옮겨져 있습니다. 이 크레이트는 따로 옮긴
  `karith::krw` 를 쓰며, 단위 사례(`karith.krw`·`number`)와 말뭉치 대조에서 파이썬과 같습니다. 합칠 때 한쪽으로 모으면 됩니다.
- **JSON**: `json.dumps(ensure_ascii=False)` 처럼 `\b`·`\f` 는 짧은 이스케이프, 나머지 0x20 미만은 `\u00XX`, 구분자는 `", "`·`": "`.
  (`klaw-xml` 의 `json_str` 은 `\b`·`\f` 를 `\u0008`·`\u000c` 로 씁니다. 말뭉치에 그 글자가 없으면 차이가 드러나지 않습니다.)

## 견준 결과 (2026-12-09 스냅샷)

| 묶음 | 법령 | 사례 | 불일치 |
|---|---|---|---|
| `unit` (모듈의 `__main__` 시험, `tests/` 의 kfine 호출, 경계 사례) | - | 475 | 0 |
| `samples` (`tests/samples/*` 7개 디렉터리) | 21 | 686 | 0 |
| S1: `law/body` 20번째마다, `admrul/body` 20번째마다, `ordin/body` 100번째마다 (이름순) | 3,122 | 1,506,865 | 0 |
| S2: S1 법률의 가족(법률·시행령·시행규칙) 615개 + `ordin/body` 100번째마다, 나머지 법률 5,025개는 문맥 전용 | 2,239 + 문맥 5,025 | 2,009,845 | 0 |

S2 에서 `check_fines` 레코드 3,102개, `kcap` 짝 12개와 짝짓지 못한 사유 2,361건(`Caps.lean` 포함)이 모두 같습니다.

**견주지 못한 것**: 파이썬 `kfine.MONEY`(`AMT = SEG(\s*SEG)*` 의 겹친 반복)는 개정 날짜 목록
(`<개정 1994.12.23, 1994.12.31, …>`)에서 지수 역추적에 빠져 끝나지 않습니다. 대조기는 파이썬 호출을 5초에서 끊고 따로 셉니다:
S1 에서 `amounts` 11·`law_caps` 11, S2 에서 `amounts` 17·`law_caps` 18·`table_fine_hits` 1. 같은 본문에서 Rust 는 0.01초 안에 끝납니다
(아래 "지수 역추적"). 파이프라인의 `check_fines` 는 과태료 문장·별표에만 이 정규식을 걸어 지금 표본에서는 걸리지 않았지만,
과태료 조에 긴 개정 목록이 붙으면 파이썬 빌드가 멈출 수 있습니다.

## 잰 값 (S2 의 법령 JSONL 125 MB, 7,264개; 읽기 포함)

| | 파이썬 | Rust jobs 1 | Rust jobs 2 |
|---|---|---|---|
| `check_fines` (`fines`) | 8.2 s, 550 MB (읽기 5.0 s + 실행 2.1 s) | 2.7 s, 189 MB | 2.4 s, 192 MB |
| `kcap.run` (`caps`) | 6.7 s, 546 MB (읽기 4.6 s + 실행 1.1 s) | 2.0 s, 311 MB | 1.7 s, 317 MB |
| 단위 호출 (S2, 200만 건) | 315 s | | 37 s (`call`, JSON 왕복 포함) |

Rust 시간의 대부분(1.3~1.7 s)은 JSONL 읽기입니다.

## 지수 역추적

fancy-regex 는 둘러보기가 있는 패턴을 통째로 역추적하므로 파이썬과 같이 지수 시간이 듭니다. 그래서
`kfine.MONEY`, `_CELL_AMT_END`(`(?<![\d,.])(AMT)…`)는 `pyre::LbRe` 로 돌립니다: 자리마다 한 글자 뒤보기를 손으로 보고,
몸통을 그 자리에 고정해 regex 크레이트(선형, 왼쪽 우선이라 역추적과 같은 그룹)로 맞춥니다. `karith.NUM_TOK` 은 fullmatch 로만
쓰여 끝의 `(?![\d,.])` 가 늘 참이므로 떼어 regex 크레이트로 돌립니다.

`kcap.caps_for` 는 W 마다 패턴을 만듭니다(파이썬은 부를 때마다). Rust 는 W 마다 한 번 만들어 스레드가 함께 쓰고, 큰 유니코드 `\d`
클래스가 든 전체 패턴은 필요 조건(공백을 지운 본문에 W 가 있음, 그리고 `(PHRASE)[^.]{0,40}?DELEG\s*W` 가 맞음)을 통과할 때만 만듭니다.

## 옮기지 않은 것

- `ksem.lex_refs`(괄호·인용 토큰화)는 ksem 문장층에 남습니다. `arith_of` 는 그 결과(`lexed`, `arith`)를 받습니다.
- `ktax`(누진 구간표 `run`), `kequiv`, `kmirror`.
- PyO3 묶음: `arith_of` 를 ksem 안에서 바로 부르려면 필요합니다.
