# klaw-xml

`ksem/klawc.py` 의 1단계 `parse_law_xml(path, is_ctx=False, part=None)` 을 Rust 로 옮긴 것입니다.
법제처 XML(법령·행정규칙·자치법규)을 조·항·호·목 AST dict 로 바꿉니다. 같은 입력에서
파이썬 dict 와 키, 키 순서, 값, 형(정수·참거짓·문자열)까지 같은 JSON 을 냅니다 (#180).

부칙의 문언 신호(#142) `add_signals` 를 만드는 `text_signals`·`days_in` 도 옮겼습니다(`src/signals.rs`).

결정적 코드만 씁니다. 파이프라인에 LLM 은 없습니다.

## 빌드

```bash
source ~/.cargo/env
cd rust/klaw-xml
cargo build --release -j 2      # 공용 서버에서는 메모리 상한(systemd-run ... MemoryMax) 아래에서
cargo test --release -j 2
```

## 쓰기

```bash
target/release/klaw-xml parse [--ctx] [--strict] [--part K/N] [--jobs N] [--list FILE|-] FILE...
```

- 파일마다 한 줄(JSONL): `{"file": <받은 경로>, "law": <dict 또는 null>, "err": <문자열 또는 null>}`.
- `--ctx` = `is_ctx=True`, `--part K/N` = `part=(K, N)`.
- 출력 순서는 입력 순서와 같습니다. rayon 으로 파일 단위 병렬, 256개씩 창으로 나눠 읽고 바로 내보내므로
  말뭉치 전체를 들고 있지 않습니다.
- `err` 는 파이썬이 예외를 내는 경우입니다(XML 문법 오류, `int('①')` 의 ValueError 등). 문구는 파이썬과 같지 않습니다.
- `--strict` 는 XML 을 roxmltree 로 읽습니다(아래 "XML 읽기").

## 파이썬과 견주기

```bash
python3 rust/klaw-xml/compare.py [--ctx] [--strict] [--part K/N] [--jobs 2] [--limit N] [--from 목록] 경로...
```

`--from` 은 한 줄에 경로 하나인 목록 파일입니다(경로가 많아 명령행 길이를 넘을 때). 끝 줄에 견준 `add_signals` 의 종류별 수를 적습니다.

경로가 디렉터리면 그 아래 `*.xml` 을 이름순으로 모읍니다(`--limit N` 이면 앞의 N개).
디코드한 값의 첫 차이 자리(JSON 경로)와, `json.dumps(…, ensure_ascii=False)` 바이트 일치(키 순서)를 모두 봅니다.
양쪽이 모두 오류면 일치로 셉니다. 불일치가 있으면 종료 코드 1.

`gen_tables.py` 는 파이썬의 유니코드 판정 표(`src/pytables.rs`)를 만듭니다. 파이썬(유니코드) 판이 바뀌면 다시 돌립니다.

## 맞춘 파이썬 의미 (함정)

- **공백**: `str.strip()`, `str.split()`(`norm`), 정규식 `\s` 는 `str.isspace()` 기준입니다. Rust `char::is_whitespace`
  와 달리 U+001C~U+001F 도 공백입니다. 파이썬이 만든 표로 판정합니다.
- **숫자**: 정규식 `\d` 는 `isdecimal`(Nd, 아랍·데바나가리 숫자 포함), `str.isdigit()` 는 그보다 넓어서
  `'²'`, `'①'` 도 True 입니다. 그런데 `int('①')` 은 ValueError 이므로 `artnum('①')` 은 예외가 됩니다. 그대로 오류로 냅니다.
  `int('٣')` 은 3 입니다. 4300자리를 넘는 숫자 문자열은 파이썬 `int()` 한도 오류를 따릅니다.
- **큰 정수**: 조문 번호는 원문 자릿수만큼 커질 수 있어(파이썬 int 는 크기 제한이 없음) i64 를 넘으면 10진 문자열로 계산합니다.
- **`re.split` 과 앞보기**: `ART_SPLIT`, `ITEM_SPLIT`, `PARA_SPLIT` 은 폭 0 앞보기로 자릅니다(파이썬 3.7+).
  0 에서 맞으면 첫 조각은 `""` 이고, 같은 자리에서 두 번 자르지 않습니다. `(?m)^` 이므로 줄 첫머리(0 과 `\n` 뒤)만 후보입니다.
  `^\s*` 가 빈 줄을 건너가므로 `"\n\n제1조"` 는 세 자리 모두에서 잘립니다. Rust regex 에 앞보기가 없어 손으로 자릅니다.
- **`$`**: MULTILINE 없는 파이썬 `$` 는 끝 또는 끝의 줄바꿈 바로 앞에서 맞습니다(`DELETED`). `\n?\z` 로 옮겼습니다.
- **`"" in GANADA`**: 목번호가 비면 `mm = ""` 이고 `"" in GANADA` 는 True, `GANADA.index("")` 는 0 → 목 번호 1.
- **글자 단위 자르기**: `[:1]`, `[:10]` 은 코드포인트 단위입니다. `str.split(sep)[0]` 은 첫 `sep` 앞입니다.
- **`max(adds)`**: (날짜, 본문) 튜플의 사전식 비교. 날짜가 같으면 본문이 큰 쪽입니다. UTF-8 바이트 비교는 코드포인트 비교와 같습니다.
- **키 순서**: `law["roundtrip_checked"] = law["roundtrip_ok"] = 0` 은 왼쪽부터 대입합니다. 항 dict 는 `deleted` 를 나중에 넣어도
  `no, text, items, deleted` 입니다. `skeleton()` 은 `context` 를 맨 끝에 붙이고, 조에는 `fine_text` 를 `effective` 뒤에 붙입니다.
  `{**x, "text": ""}` 은 순서를 지킵니다. `fine_text.paras` 의 튜플은 JSON 배열입니다.
- **`os.path.splitext`**: 맨 앞의 점은 확장자 구분이 아닙니다(`".xml"` 의 줄기는 `".xml"`).
- **`part`**: `int(md5(fam).hexdigest()[:8], 16) % N` (파이썬 `%` 의 부호 규칙 포함), `fam` 은 공백을 지운 이름에서
  끝의 `시행규칙`/`시행령` 하나를 뗀 것.
- **ElementTree(lxml)**: `find(t)` 는 첫 직계 자식, `find(".//t")` 는 자기 자신을 뺀 첫 자손, `iter(t)` 는 자기 자신을 포함한 문서 순서.
  `.text` 는 첫 자식 노드 앞의 글이라 **주석·처리명령이 첫 자식이면 그 뒤 글은 `.text` 가 아닙니다**(`<a><!--c-->x</a>` 의 text 는 None).
  CDATA 는 글에 합쳐지고, 엔티티·문자 참조는 풀리며, 공백만 있는 글도 남습니다. 이름공간이 있는 요소(`xmlns="…"`, `p:이름`)는
  태그가 `{ns}이름` 이라 어떤 태그와도 같지 않습니다. `xmlns=""` 는 이름공간을 끕니다.
- **줄끝**: `\r\n`, 홀로 선 `\r` 은 `\n` 이 되고, 문자 참조 `&#13;` 은 `\r` 로 남습니다.
- **인코딩**: BOM 과 XML 선언의 `encoding` 을 따릅니다(말뭉치는 모두 UTF-8).
- **`add_signals` (#142)**: 문맥 전용(skeleton)이 아닐 때만 `addendum_date` 뒤에 키가 생기고, 본문이 빈 부칙은 건너뜁니다.
  원소는 튜플 `(부칙공포일자, 종류, info, 원문 조각)` 이라 JSON 배열이고, 파이프라인은 받은 뒤 튜플로 되돌립니다.
  날짜 식의 뒤보기 `(?<!\d)`, `(?<![\d.])` 와 앞보기 `(?!\d)` 는 맞은 자리에서 손으로 보고, 실패하면 한 글자 뒤에서 다시 찾습니다
  (그 시작 자리에서 맞을 수 있는 길이는 하나뿐이라 파이썬 역추적과 같습니다). 같은 어절 식
  `(?<![^\s(])(…)\s+\1(?=\s)` 은 역참조가 있어 글자 배열에서 손으로 찾습니다(갈래끼리 앞부분이 겹치지 않음).
  `_SIG_SEQ_SKIP_RX` 의 `$` 는 참거짓만 쓰고 앞이 `\s*` 라 `\z` 로 바꿔도 같습니다. 인용 가리기(`Q` × 글자 수)와 표 줄 가리기는
  글자 수를 지키므로 가린 문자열의 글자 위치로 원문을 자릅니다.

## XML 읽기

기본은 quick-xml 로 읽어 작은 DOM(문서 순서 배열, 첫 자식 자리의 글만 보관)을 만듭니다. DOCTYPE 이 있으면
(내부 엔티티 정의가 있을 수 있어) roxmltree 로 읽습니다. quick-xml 은 libxml2 보다 적격성 검사가 느슨해서
다음은 따로 검사합니다: 끝 태그 이름, 닫히지 않은 요소, 루트 밖의 내용, XML Char 가 아닌 글자(C0 제어 문자, U+FFFE/FFFF,
`&#1;` 같은 문자 참조), 내용 안의 `]]>`, 속성값 안의 `<`, 선언되지 않은 접두어, 속성 중복, 정의되지 않은 엔티티.
그 밖의 비적격 입력(예: 잘못된 이름 글자)은 파이썬이 오류를 내는데 이쪽은 결과를 낼 수 있습니다.
믿을 수 없는 입력에는 `--strict`(roxmltree, 더 엄격하고 약 2배 느림)를 씁니다.

## 견준 결과 (2026-12-09 스냅샷, 이름순 앞부분)

| 표본 | 파일 | 불일치 |
|---|---:|---:|
| law 앞 2000 | 2000 | 0 |
| admrul 앞 2000 | 2000 | 0 |
| ordin 앞 2000 | 2000 | 0 |
| `--ctx` law·admrul·ordin 앞 500씩 | 1500 | 0 |
| `--part 0/4` law·admrul·ordin 앞 500씩 | 1500 | 0 |
| `--strict` ordin 앞 2000 | 2000 | 0 |
| 세 종류 전체에서 50개마다 하나 (기본, `--part 2/4`) | 3848 × 2 | 0 |
| 가장 큰 행정규칙 (11 MB) | 1 | 0 |
| `tests/samples` + 손으로 쓴 함정 견본 (기본·`--strict`·`--ctx`·`--part 1/3`) | 55 × 4 | 0 (양쪽 오류 18) |

`add_signals`(#142)를 옮긴 뒤 다시 견준 결과(2026-12-12). 괄호는 견준 신호 수입니다.

| 표본 | 파일 | 불일치 |
|---|---:|---:|
| `tests/samples` | 22 | 0 |
| law·admrul·ordin 각각 앞 2000 + 50개마다 하나 (기본, `--ctx`, `--part 1/3`) | (2072 + 2447 + 5206) × 3 | 0 |
| law 전체 (citeOrder 52, invalidDate 4, repeatedWord 2) | 5640 | 0 |
| admrul 전체 | 24367 | 0 |
| ordin 5개마다 하나 | 32469 | 0 |
| 부칙에 무작위 조각(인용 번호 열, 날짜 두 꼴, 유니코드 숫자, 따옴표, 표 글자, 같은 어절)을 넣은 합성 XML, 시드 3개 (citeOrder 13538, invalidDate 20470, repeatedWord 66122) | 20000 | 0 |

`python3 tests/test_rust_xml.py` 도 ok 입니다(Rust 쪽 `add_signals` 를 튜플로 되돌려야 파싱 캐시가 같습니다).

## 잰 값

12코어 공용 서버, 페이지 캐시가 데워진 상태, 세 번 잰 값이 같았습니다. 파이썬은 한 프로세스에서 파일마다
`parse_law_xml` 만 부르고(결과를 내보내지 않음, import 0.07 s 포함), Rust 는 JSONL 직렬화까지 포함합니다.

| 표본 | 크기 | 파이썬 (lxml) | Rust `--jobs 1` | Rust `--jobs 2` |
|---|---:|---|---|---|
| ordin 앞 2000 | 21 MB | 1.36 s, 최대 RSS 26 MB | 0.28 s, 7.6 MB | 0.15 s, 8.6 MB |
| law 앞 2000 | 147 MB | 4.77 s, 31 MB | 0.86 s, 16 MB | 0.45 s, 17 MB |

law 표본에서 XML 읽기만 보면 roxmltree 1.55 s, quick-xml DOM 0.5 s 였습니다. 그래서 기본을 quick-xml 로 두었습니다.

## 파이프라인에서 쓰기

`KLAW_RUST_XML=1 python3 ksem/klawc.py all …` 이면 1단계(`stage_parse`)가 파싱 캐시에 없는 파일을 이 실행 파일로 읽습니다.
값이 경로면 그 실행 파일을 씁니다. 켰는데 실행 파일이 없으면 파이썬으로 돌아가지 않고 멈춥니다.
Rust 가 오류를 낸 파일은 파이썬으로 다시 읽어 오류 문구(`bad`)까지 같게 하고, `fine_text.paras` 와 `add_signals` 는 튜플로 되돌립니다.
`tests/test_rust_xml.py` 가 견본 두 묶음에서 두 파서의 빌드 출력이 같은지(`scripts/compare_build.py`) 봅니다.

2026-12-12 개발 서버, `klawc.py all --no-sem --no-lean --jobs 2`, 2026-12-09 스냅샷 표본, 빌드 출력 비교는 모두 SAME:

| 표본 | 파이썬 파서 | Rust 파서 | 최고 RSS |
|---|---:|---:|---:|
| 법령 282 + 행정규칙 500 | 9.6초 | 3.9초 | 둘 다 약 150MB |
| 자치법규 2000 + 법령 문맥 5640 | 42.5초 | 28.0초 | 둘 다 약 730MB |

최고 메모리가 같은 것은 최고치가 파싱이 아니라 주 프로세스가 쥔 법령 목록에서 나오기 때문입니다. 메모리를 줄이려면
다음 단계들도 법령별 파일로 흘려 쓰거나 Rust 로 옮겨야 합니다(#180).
