# klaw-knp — 명사구 층 (`ksem/knp.py`) 의 Rust 판 (#180)

문장층이 마지막으로 파이썬에 기대던 곳, 명사구 층(`knp.analyze`, kiwipiepy 0.25.1)을 옮깁니다.
형태소 분석은 같은 Kiwi(C++) 를 C API(`include/kiwi/capi.h`)로 부르고, 그 위의 명사구 문법은 Rust 로 옮겼습니다.
모델은 한 번만 적재해 모든 스레드(rayon)가 나눠 씁니다. 파이썬은 작업자마다 모델(약 283 MB)을 따로 적재했습니다.

## 옮긴 것

| 파이썬 (`ksem/knp.py`, `ksem/ksemcheck.py`) | Rust |
|---|---|
| `kiwi()` (`Kiwi(num_workers=0)`), `tokenize` | `kiwi::Kiwi::load`, `Kiwi::tokenize` |
| `_template_of`, `REF_RX`, `_tag_of` | `np::template_of` |
| `_units_from_body` | `np::units_from_body` |
| `BIN`, `UNARY`, `_close`, `parse` (CYK, `MAX_READINGS`) | `np::parse` |
| `to_ir`, `flat`, `heads`, `np_key` | `np::to_ir`, `np::flat`, `np::heads`, `np::np_key` |
| `_analyze_body`, `_sub_refs`, `analyze` (`_TEMPLATE_CACHE` 는 메모로) | `np::analyze_body`, `np::finish`, `Analyzer::analyze` |
| `ksemcheck._knp_rows` 의 줄 (`--knp` 표) | `row_of`, `row_line` |

## libkiwi 와 모델

- **판**: kiwipiepy 0.25.1 은 Kiwi 하위 모듈을 커밋 `6ffacb7c59da6fabf3cc7a6e6ee3652126fc6004`(태그 `v0.25.0`)에 고정합니다.
  libkiwi 는 이 판(`kiwi_version()` 이 `0.25.0`)이어야 합니다. 다른 판이면 적재를 거부합니다.
- **얻는 법** (저장소에 넣지 않습니다):
  - Kiwi 릴리스 `v0.25.0` 의 `kiwi_lnx_x86_64_v0.25.0.tgz`(macOS 는 `kiwi_mac_*`)를 받아 풀면 `lib/libkiwi.so` 가 있습니다.
  - 또는 소스(`git clone https://github.com/bab2min/Kiwi && git checkout v0.25.0 && git submodule update --init --recursive`)를
    `cmake -DCMAKE_BUILD_TYPE=Release -DKIWI_BUILD_TEST=0 -DKIWI_BUILD_CLI=0 -DKIWI_BUILD_EVALUATOR=0 -DKIWI_BUILD_MODEL_BUILDER=0 -DKIWI_USE_MIMALLOC=0`
    로 빌드합니다(`cmake --build . --target kiwi`). `src/CoNgramModel.cpp` 하나를 컴파일하는 데 3 GB 넘게 듭니다.
- **경로**: `KLAW_KIWI_LIB`(없으면 시스템 탐색 `libkiwi.so`), 모델은 `KLAW_KIWI_MODEL`(파이프라인은 없으면
  `kiwipiepy_model.get_model_path()` — 모델 파일만 쓰고 kiwipiepy 는 적재하지 않음). 명령행으로는 `--kiwi-lib`, `--kiwi-model`.
- **링크**: 빌드할 때 링크하지 않고 실행 중에 `dlopen`(libloading) 합니다. 그래서 libkiwi 가 없는 곳에서도
  klaw-knp·klaw-rec·klaw-sem 이 빌드되고, 파이프라인은 libkiwi 가 없으면 kiwipiepy 로 돌아갑니다(아래).
- **라이선스**: Kiwi 0.25.0 과 모델은 Apache-2.0 입니다(예전 판의 LGPL 이 아님; 릴리스의 `LICENSE`·`NOTICE` 확인).
  배포물에 libkiwi 를 넣게 되면 Kiwi 의 NOTICE 와 그 제3자 구성요소(Eigen MPL2, cpp-btree, streamvbyte, cpuinfo,
  mimalloc, nlohmann/json) 고지를 `THIRD_PARTY_NOTICES.md` 에 더해야 합니다(사람 승인이 필요해 이 변경에는 넣지 않음).

## kiwipiepy 와 맞춘 설정 (함정)

- 빌드 선택 `KIWI_BUILD_DEFAULT`(이형태 통합·기본/오타/다어절 사전), 모델 종류 none, 방언 standard, 오타 교정기 없음.
- `tokenize` 의 match_options: `Match.ALL`(=63, C 의 `KIWI_MATCH_ALL` 과 다름) | `Z_CODA` | `OOV_CHR_MODEL`(oov_handling=None).
- 전역 설정: kiwipiepy 는 분석마다 파이썬 `KiwiConfig` 데이터클래스 값을 넘깁니다. `oov_global_weight` 가 **75**(C++ 기본 35)라
  `kiwi_set_global_config` 로 같은 값을 넣습니다. 데이터클래스에 없는 칸(`max_unk_form_size_followed_by_j_class`,
  `oov_cut_off_threshold`, `oov_total_smoothness`)은 C++ 기본값.
- 위치: Kiwi 는 UTF-16 위치를 줍니다. kiwipiepy 처럼 코드 포인트 위치로 바꿉니다(시작 내림, 끝 올림). 본문 밖에서 시작한 토큰은 버리고,
  본문 끝을 넘어 뒤에 붙인 문맥(`에 관한 규정`)까지 걸친 토큰은 본문 부분만 씁니다(예전에는 문맥 글자까지 단위가 됐습니다, #755).
  NUL(U+0000)이 들어 있는 본문, 음수·상한(1,048,576) 초과 토큰 수, 본문 범위 밖 위치, UTF-8 로 읽지 못하는 표기·태그, 빈 표기는 빈 결과가 아니라 오류입니다.
  본문의 공백 아닌 글자를 어떤 토큰도 덮지 않거나 토큰 시작 위치가 뒤로 가면 그 본문은 형태소 실패로 돌리고 까닭을 남깁니다(빠진 토큰이 조용히 사라지던 경로, #815).
- 태그: C API 는 `VV-R`/`VV-I` 꼴을 줍니다. knp.py 는 `tag.split("-")[0]` 만 씁니다.
- `str.strip`·`\s` 는 파이썬 `isspace`(U+001C..U+001F 포함), `\d` 는 유니코드 Nd(블록 표, `int()` 값까지).
- CYK 칸은 기호를 넣은 차례를 지킵니다(`_close` 가 차례대로 돌고 `MAX_READINGS` 에서 자르므로 결과가 차례에 달림).
  나무는 해시 콘싱해 `t not in lst` 가 번호 비교가 됩니다.
- `flat` 은 접속 dict 에 붙은 det/rel/gen 을 **보존합니다**(예전에는 버렸습니다). 버리면 `위원장의 (승인 및 지명)` 의 첫 읽기가
  수식어 없는 `승인 및 지명` 으로 변질돼, 다른 읽기와 구분되지 않습니다(#755).
- 자리표시자 표지는 본문에 없는 제어 문자(U+0001–U+0007 중 첫 번째)를 골라 `finish` 가 되돌립니다. 본문에 원래 있던
  `\x01<숫자>\x01` 같은 표기를 인용으로 바꾸지 않습니다(#755).
- IR dict 의 같음은 열쇠 차례와 무관하고, 중복 열쇠는 개수까지 맞아야 합니다(`x not in irs`).
- `np_key` 는 값 안의 구분자(`\ , = [ ] { }`)를 이스케이프합니다. 없으면 `{"a": "x,b=y"}` 와 `{"a":"x","b":"y"}`, 문자열 `"[a,b]"` 와 목록이 같은 열쇠가 됩니다(#815).
- 단위 수 상한은 512 이고, 넘으면 CYK 를 돌리지 않고 `truncated: true` 로 실패를 알립니다. CYK 칸이 상한(8)에 차 단항 읽기를 버려도, 나무가 없어도 `truncated` 가 켜집니다(#815).
- 어미(ETM·EC·ETN)는 단위 종류만 바꾸지 않고 표기에 남기고, 기호 토큰은 단위가 되지 않지만 명사 경계를 만듭니다(`승인/지명` 이 한 단위로 합쳐지지 않음).
  웹·이모지 토큰(`W_URL`·`W_EMAIL`·`W_HASHTAG`·`W_MENTION`·`W_EMOJI`)은 명사로 봅니다(#815).
- 표 줄은 `json.dumps(..., ensure_ascii=False)` 와 같은 바이트(`, `·`: ` 구분, 제어 문자 `\uXXXX`).

## 명령

```bash
klaw-knp table  --texts T.jsonl --out K.jsonl [--templates TPL.jsonl] [--jobs N] [--kiwi-lib F] [--kiwi-model D]
klaw-knp tokens --texts T.jsonl [--out F] [--jobs N]
```

- `T.jsonl`: 줄마다 JSON 문자열(주어 글). `K.jsonl`: `_knp_rows` 와 같은 줄을 같은 차례로(klaw-rec·klaw-sem `--knp` 가 받는 표).
- `--templates`: 줄마다 `{"text","key","res"}` — `knp._analyze_body` 의 열쇠(`[body, n_refs]` 또는 `[body, n_refs, pfx]`)와 결과.
- 실행 경계(#755, #815): `--out` 이 `--texts` 와 같거나, `--templates` 가 입력·출력과 같으면 종료 코드 2 로 거부합니다(입력을 연 뒤 출력을 만들면 입력이 0줄이 됩니다).
  `--templates` 는 `table` 에서만 받습니다(`tokens`·`bodies` 에서는 쓰지 않고 파일만 절삭하던 경로). 빈 줄은 건너뛰지 않고 줄 번호를 붙여 오류입니다(줄 차례 대응).
  같은 플래그의 반복, `bodies` 의 잘못된 원소(문자열이 아닌 pfx·빈 pfx·넷째 원소·음수/거대 `n_refs`), 상한을 넘는 `--jobs`·`--window` 도 오류이고 패닉이 아닙니다.
  빈 입력 파일은 `texts=0` 성공이 아니라 오류입니다(예전에는 기존 `--out`·`--templates` 를 빈 파일로 만들었습니다). 명시한 빈 `--kiwi-lib`·`--kiwi-model`(공백뿐 포함)과
  UTF-8 이 아닌 인자도 오류입니다(예전에는 환경변수·시스템 탐색으로 조용히 폴백하거나 `args()` 에서 패닉했습니다).
- 산출물: `--out`·`--templates` 파일은 같은 폴더의 임시 파일에 쓰고, 모든 줄이 성공했을 때만 이름을 바꿉니다. 중간에 실패하면 임시 파일을 지우고 기존 산출물은 그대로 둡니다.
  `-` 는 `--out`·`--templates` 모두 표준 출력이고, 둘 다 `-` 이면 한 줄기에 뒤섞이므로 거부합니다. 병렬 처리에서 한 줄이 실패하면 그 줄 번호를 붙여 멈추고, 그때까지의
  산출물은 확정하지 않습니다(예전에는 `process::exit` 로 버퍼와 캐시 `pending` 을 버렸습니다).

## 공유 캐시 (`knp.sqlite`)

`KLAW_KNP_CACHE`(없으면 `XDG_CACHE_HOME` 또는 `$HOME/.cache` 아래 `klaw/knp.sqlite`)의 두 층 캐시를 씁니다. 상대 `XDG_CACHE_HOME` 은
XDG 규격대로 무시합니다(#755).

- 값은 열쇠·이름공간과 함께 서명(SHA-256)해 저장하고, 서명이 없거나 맞지 않는 값(다른 판·다른 도구가 쓴 값, 손상, 열쇠를 바꿔 옮긴 값)은
  캐시 없음으로 보고 다시 계산합니다(#815). 서명이 맞아도 열쇠가 맞아도 값이 본문·단위와 대응하지 않으면 무효로 봅니다. 형태소 층은 자리표시자를 뺀
  글자열이 본문과 같은지, 자리표시자 번호가 인용 개수 안이고 본문과 개수가 같은지, 이 층이 만들 수 없는 단위(빈 표기·동사)가 없는지 봅니다.
  문법 층은 읽기의 모든 표기가 단위 표기이고 GEN 을 뺀 단위가 **그 개수만큼** 읽기에 나오는지 봅니다. `readings` 상한(8)과 중복도 거부합니다.
- 실패 결과(`ok: false`)는 캐시에 넣지 않고, 캐시에 있어도 쓰지 않습니다. 읽기가 없어 단위와 대조할 것이 없기 때문입니다.
- 조회·쓰기 실패(기존 `kv` 스키마가 다른 경우 등)는 경고로 드러내고 그 실행에서는 캐시를 끊습니다. 성공한 flush 는 `pending` 을 비웁니다(예전에는
  성공해도 남겨 상한(512)에 닿은 뒤 전건을 다시 넣었습니다). 실패한 값도 버려 pending 이 상한을 넘지 않습니다.
- 파일이 상한(400,000행)을 넘으면 열 때 옛 이름공간(다른 판·다른 모델)의 행부터, 그래도 넘으면 열쇠가 작은 행부터 지웁니다. 캐시는 언제든 버릴 수 있는 값입니다.
- 모델 지문은 깊이 제한 없이, 링크 디렉터리 대상 안까지, 빈 폴더와 읽지 못한 폴더까지 포함하고, 파일 내용은 SHA-256 전체로, 이름은 바이트 단위로 적습니다
  (손실 변환이 서로 다른 이름을 같은 글자열로 만들던 경로). 깊은 파일이나 링크 대상이 바뀌면 옛 캐시를 쓰지 않습니다.
- `KLAW_KNP_CACHE` 값은 앞뒤 공백을 자르지 않고, 끄는 값(`0`·`off`·`false`·`none` 등, 대소문자 무시)이면 캐시를 끄며, 상대 경로 `HOME` 은 받지 않습니다(작업 디렉터리에 따라 캐시 위치가 달라지지 않게).

klaw-rec·klaw-sem 은 이 크레이트를 라이브러리로 씁니다: `--kiwi-model DIR [--kiwi-lib F]` 를 주면 표 없이 그 자리에서 분석하고,
`--knp-templates FILE [--knp-keep IDS.json]` 은 분석한 글의 템플릿(keep 이 있으면 그 법령 id 에서 부른 글만)을 씁니다.

## 파이프라인 (`KLAW_RUST`)

- `ksemcheck.rust_knp()` 가 libkiwi(판 0.25.0)와 모델 폴더를 확인합니다. 쓸 수 있으면
  - `sem_rec`(`all`): klaw-rec 한 번이 레코드와 명사구 층을 함께 합니다(글 모으기 실행과 kiwipiepy 작업자가 없어짐).
  - `sem`(`all,sem`): klaw-sem 을 한 번만 돌립니다(예전에는 글 모으기 + 표 + 두 번째 실행).
  - 로그: `[5 sem] Rust 명사구 층(klaw-knp, libkiwi 0.25.0)으로 분석 (kiwipiepy 를 띄우지 않음)`
- 못 쓰면(라이브러리 없음, 판이 다름, 모델 없음, `KLAW_KIWI=0`) 예전처럼 kiwipiepy 로 표를 만들고 이유를 적습니다:
  `[5 sem] Rust 명사구 층을 쓸 수 없어 kiwipiepy 로 표를 만듭니다 (…)`. 조용히 바꾸지 않습니다.
- `_knp_cache.pkl`: 파이썬 작업자는 디스크 캐시에 없던 템플릿을 남깁니다. Rust 판은 같은 법령(다시 분석할 법령)에서 부른 글의
  템플릿을 `--knp-templates` 로 받아 디스크 캐시에 없는 것만 더하므로 내용이 같습니다(`scripts/compare_build.py` 는 dict 내용을 견줌).
- 명사구 층을 켜고 끄는 스위치는 그대로 `knp.available()`(kiwipiepy 모듈과 판 확인, 모델은 적재하지 않음)입니다.

## 견주기

```bash
python3 rust/klaw-knp/compare.py collect --work W [--every N] 경로...   # 파이썬 빌드로 주어 글 모으기
python3 rust/klaw-knp/compare.py compare --work W --jobs 2            # 형태소·표 줄(바이트)·템플릿을 견줌
```

## 견준 결과와 잰 값 (2026-12-09 스냅샷, libkiwi 0.25.0 공식 릴리스 `kiwi_lnx_x86_64_v0.25.0.tgz`)

모두 불일치 0 입니다. `--jobs 2`, `MemoryMax=3G`.

| 입력 | 형태소 (form, tag, start, len) | 표 줄 (바이트) | 템플릿 |
|---|---|---|---|
| `tests/samples` 8개의 주어 글 24 | 0 / 24 | 0 / 24 | 0 / 24 |
| law 20번째마다 282 + admrul 20번째마다 1219 + ordin 200번째마다 812 의 주어 글 20,588 | 0 / 20,588 | 0 / 20,588 | 0 / 20,588 |
| 전체 코퍼스 빌드가 남긴 `_knp_cache.pkl` 의 템플릿 열쇠 전부 52,100 (`compare.py cache`) | 0 / 52,100 | — | 0 / 52,100 |

처음 대조에서 형태소 1건이 태그 표시만 달랐습니다("이른 경우, 장관" 의 `이르`: kiwipiepy `VA-R`, C API `VA`).
kiwipiepy 의 `getTagStr` 규칙을 옮겨(`kiwi::py_tag`) 맞췄습니다. knp.py 는 `-` 앞만 쓰므로 표·템플릿에는 영향이 없었습니다.

명사구 표 만들기(주어 글 20,588, 디스크 캐시 없음):

| | 시간 | 최대 RSS |
|---|---|---|
| 파이썬 `knp_table` jobs 1 | 30.0 s | 779 MB |
| 파이썬 `knp_table` jobs 2 | 17.4 s | 633 MB (작업자마다 모델 따로, 프로세스 셋) |
| `klaw-knp table` jobs 1 | 17.1 s | 620 MB |
| `klaw-knp table` jobs 2 | 13.2 s | 620 MB (프로세스 하나, 모델 하나) |

파이프라인 (`scripts/compare_build.py` 로 파이썬 빌드와 견줌, 모두 SAME). "전"은 `KLAW_KIWI=0`(kiwipiepy 로 표),
"후"는 libkiwi. 최대 RSS 는 `/usr/bin/time` 의 가장 큰 한 프로세스, 문장층 초는 로그의 `[5 sem]` 값.

| 입력 | 파이썬 | `all` 전 → 후 | `all,sem` 전 → 후 |
|---|---|---|---|
| law/30 188 + admrul/60 407, `--no-lean` | 61.8 s, 903 MB, sem 53 s | 46.5 s, 919 MB, sem 40 s → 43.0 s, 938 MB, sem 37 s | 49.3 s, 959 MB, sem 45 s → 51.6 s, **668 MB**, sem 48 s |
| ordin/300 542 + 문맥 law 5640, `--no-lean` | 37.0 s, 1399 MB, sem 13 s | 31.3 s, 1026 MB, sem 13 s → 27.2 s, **721 MB**, sem 12 s | 31.1 s, 1032 MB, sem 17 s → 30.7 s, **720 MB**, sem 16 s |

- 시간은 공용 서버 부하로 ±5 s 흔들립니다. 문장층 시간은 거의 같고(명사구 층은 그 안의 작은 부분), 메모리가 줄었습니다:
  kiwipiepy 작업자(모델 약 283 MB씩)가 없어져 ordin 표본의 가장 큰 프로세스가 1026 → 721 MB, `all,sem` law+admrul 이 959 → 668 MB.
  law+admrul `all` 의 가장 큰 프로세스는 명사구 층과 무관한 파이썬 본 프로세스라 그대로입니다.
- `all,sem` 은 이제 klaw-sem 을 한 번만 돌리지만 피클 캐시 둘을 쓰려고 klaw-rec(레코드 캐시)를 다시 돌리므로 시간은 비슷합니다.
- `tests/test_rust_pipeline.py`(`KLAW_KIWI_LIB` 을 줘서): `ok`. libkiwi 가 없을 때(`KLAW_KIWI_LIB` 없음, `KLAW_KIWI=0`)도
  `all`, `all,sem` 이 sample_ext 에서 SAME 이고 로그에 이유가 나옵니다.

## 옮기지 않은 것

- `load_disk_cache`·`save_disk_cache`(피클)는 파이썬에 남았습니다(파이프라인이 템플릿 줄을 받아 씀). Rust 판은 피클을 읽지 않고
  실행 안에서만 메모합니다(결과는 캐시와 무관).
- `knp.available()` 판단과 kiwipiepy 가 없을 때 층을 끄는 동작은 파이썬 그대로입니다.
