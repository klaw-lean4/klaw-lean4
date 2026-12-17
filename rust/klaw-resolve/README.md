# klaw-resolve

`ksem/klawc.py` 의 2단계 인용 링커 `resolve(laws, jobs)` 와 별표·별지 인용 `annex_refs(laws)` 를 Rust 로 옮긴 것입니다.
같은 `laws` 에서 파이썬과 같은 `refs`, `deleg`, `junyong` (와 `annex`) 목록을 냅니다. 원소 순서, dict 키 순서, 값, 형(정수·참거짓·
문자열·null)이 모두 같습니다 (#180).

결정적 코드만 씁니다. 파이프라인에 LLM 은 없습니다.

## 빌드

```bash
source ~/.cargo/env
cd rust/klaw-resolve
cargo build --release -j 2      # 공용 서버에서는 메모리 상한(systemd-run ... MemoryMax) 아래에서
cargo test --release -j 2
```

`klaw-xml` 을 경로 의존성으로 씁니다(파이썬 유니코드 표 `\s`·`\d`, `norm`, `strip`, 큰 정수).

## 쓰기

```bash
target/release/klaw-resolve [--jobs N] [--annex] --out DIR INPUT.jsonl...
```

- 입력은 한 줄에 법령 하나인 JSONL 입니다. 두 꼴을 받고, 첫 줄로 가립니다.
  - 법령 dict 그대로(빌드의 `b.laws` 를 `json.dumps` 한 것).
  - `klaw-xml parse` 의 `{"file", "law", "err"}` 줄. 문맥 전용 법령은 `klaw-xml parse --ctx` 의 출력을 뒤에 이어 줍니다
    (빌드의 `all_files = files + ctx_files` 순서). `--part` 도 `klaw-xml parse --part` 로 줍니다.
- 어느 꼴이든 `stage_parse` 처럼 거릅니다. 오류 줄과 id 가 빈 법령은 빼고, 같은 id 는 먼저 읽은 것만 씁니다.
  `context` 가 참인 법령은 문맥(이름·조 번호)에만 들어가고 풀지 않습니다.
- 출력은 `DIR/refs.jsonl`, `DIR/deleg.jsonl`, `DIR/junyong.jsonl` (`--annex` 면 `DIR/annex.jsonl`)입니다.
  파일마다 줄 순서가 파이썬이 돌려주는 목록의 순서와 같습니다. 파이썬은 법령마다 낸 결과를 법령 순서대로 이어 붙이고
  (`refs += r_l; deleg += d_l; junyong += j_l`), 세 목록을 따로 돌려줍니다. 그래서 꼬리표 붙은 한 줄기 대신 파일 셋으로 냅니다.
  `junyong` 의 원소는 파이썬에서 `refs` 의 원소와 같은 dict 객체이고, 여기서도 같은 내용을 한 번 더 씁니다.
  준용 서술로 닫히는 인용 사슬은 모든 원소가 간선이 됩니다(`제3조제1항 및 제2항`, `제4조제1항제1호가목 및 나목`,
  `각 목`, `이 영`·`같은 규칙` 표기 포함, #639). 사슬의 뒤 원소는 첫 인용과 같은 `subs` 를 갖습니다.
  호 없이 이어지는 목은 준용 사슬로 닫힐 때만 인용으로 세웁니다.
- 줄은 `json.dumps(…, ensure_ascii=False)` 와 바이트까지 같습니다(`\b`, `\f` 이스케이프 포함).

### 메모리

입력 파일을 두 번 읽습니다. 1차에서는 법령마다 id, 이름, `context`, 조의 `code`·`deleted` 만 읽어 문맥
(`byname_id`, `live_labels`, `dup_names`)을 만들고, 다 읽은 뒤 `fold_index(byname_id)` 를 만듭니다. 2차에서는 256줄씩 창으로 읽어 rayon 으로 법령마다 병렬로 풀고
바로 씁니다. 문맥은 모든 스레드가 참조로 함께 읽습니다. 파이썬은 `Pool` 일꾼마다 문맥을 pickle 로 복사하고,
법령 전체를 메모리에 들고 있는 상태에서 돕니다. 그래서 입력은 파일이어야 합니다(표준 입력은 두 번 읽을 수 없습니다).

## 파이썬과 견주기

```bash
python3 rust/klaw-resolve/compare.py --raw DIR[:N] [--raw DIR[:N] ...] [--context DIR[:N] ...] [--part K/N] \
        [--jobs 2] [--wrapped] [--work DIR]
python3 rust/klaw-resolve/compare.py --fuzz 100000 [--seed S]
python3 rust/klaw-resolve/compare.py --bench-py LAWS.jsonl --jobs N
```

- 첫 꼴은 파이썬 `Build` 로 `stage_prepare`·`stage_parse` 를 돌려 실제 빌드와 같은 `b.laws`(문맥 전용 skeleton 과
  `--part` 밖의 skeleton 이 섞인 목록)를 만들고, 그것을 JSONL 로 내보내 Rust 에 넣습니다. 같은 `b.laws` 로 파이썬
  `resolve(b.laws, jobs)` 와 `annex_refs(b.laws)` 를 돌려 목록마다 길이, 원소마다 디코드한 값의 첫 차이 자리와
  `json.dumps` 바이트를 견줍니다. `--wrapped` 면 `klaw-xml parse` 출력을 그대로 넣는 길도 견줍니다.
  `:N` 은 이름순 앞 N개입니다. 불일치가 있으면 종료 코드 1.
- `--fuzz` 는 손으로 옮긴 정규식(CITE·ANNEX 의 뒤보기, REL_PI, mask_quotes)만 무작위 문자열로 파이썬 `re` 와 견줍니다
  (`klaw-resolve probe` 를 씁니다).
- `--bench-py` 는 JSONL 을 읽어 파이썬 `resolve` 만 잽니다.

## 맞춘 파이썬 의미 (함정)

- **위치는 글자 단위**: `m.start()`, `text[max(0, m0 - 30): m1 + 30]`, `text[m_end: m_end + 300]`, 창
  `text[max(0, m_start - 50): m_start]` 는 모두 코드포인트 단위입니다. Rust regex 는 바이트 위치를 주므로 글자 → 바이트
  자리표로 바꿉니다. `mask_quotes` 와 인용 자리 가리기는 글자 수를 지켜 공백으로 바꾸므로 바이트 길이는 바뀝니다.
  그래서 가린 본문(`text`, `masked`)에서 얻은 위치로 원문(`text0`)을 자를 때도(`parse_subs`, DELEG 의 quote) 글자 위치를 씁니다.
- **`\s`, `\d`**: 파이썬 표로 바꿔 넣습니다(U+001C~U+001F 는 공백, `\d` 는 유니코드 Nd). `int('٣')` 은 3 입니다.
- **뒤보기 `(?<![가-힣])`** (CITE 의 `이 법…`·`법|영|규칙|조례` 갈래, ANNEX_A·B): Rust regex 에 없습니다. 뒤보기를 뺀
  패턴으로 찾고, 그 갈래로 맞았는데 앞 글자가 한글이면 한 글자 뒤에서 다시 찾습니다. 그 자리에서 파이썬이 고를 수 있는
  다른 갈래가 없으므로(다른 갈래는 첫 글자가 `「`·`같`·`제` 여야 함) 결과가 같습니다.
- **`REL_PI`**: 뒤보기 `(?<![\d항])` 와 끝의 부정 앞보기 `(?!\s*(?:의\s*\d+\s*)?(?:서식|증|표))` 가 있어 손으로 짰습니다
  (`src/relpi.rs`). 앞보기가 실패하면 파이썬은 되돌아가 짧은 후보를 고릅니다. `제1항제2호서식` 은 `제1항` 으로,
  `제3호의12표` 는 `의\d+` 가 한 자리 줄어 `제3호의1` 로 맞고, `제3호의2서식` 은 맞지 않습니다. 시작 자리마다 파이썬
  역추적과 같은 순서(호의 가지번호 긴 것부터, 목 있음 → 없음, 호 묶음 있음 → 없음, 갈래 1 → 2)로 후보를 만들고 앞보기를 넘는 첫 후보를 고릅니다.
  `같은항제2호` 처럼 `same` 이 `항` 으로 끝나 바로 `제` 가 오면 갈래 2 의 뒤보기에 걸려 맞지 않습니다.
- **`_EXT_LAW_RX` 의 `(?!이법$)`**: 그 자리의 나머지가 `이법`(2자)이면 본 패턴이 3자 이상을 요구하므로 어차피 맞지 않습니다. 뺐습니다.
- **`$` 와 `search(text, pos, endpos)`**: MULTILINE 없는 `$` 는 끝이나 끝 줄바꿈 앞에서 맞고, endpos 를 주면 그 자리가 끝입니다.
  쓰인 패턴은 모두 `$` 앞이 `\s*` 라 창을 잘라 `\z` 로 바꿔도 같습니다.
- **반복 상한이 있는 부정 클래스**: `AMEND_NOTE`(`[^\]]{0,80}` 두 번)와 `QUOTED`(`{1,200}?`)는 Rust regex DFA 를 크게 만들어
  느립니다. 둘 다 내용에 닫는 글자가 올 수 없으므로 여는 글자 다음 첫 닫는 글자에서 맞춤이 끝납니다. 그 길이와 낱말 자리만
  보도록 손으로 옮겼습니다(`mask_same_as_regex` 시험이 regex 판과 견줍니다).
- **참거짓**: 파이썬의 `elif bare:`, `elif rel_paren:`, `if target and …` 는 빈 문자열을 거짓으로 봅니다. 이름이 빈 법령
  (`own == ""`), 공백뿐인 「 」, 별칭값이 빈 경우가 있어 `None` 과 `""` 를 나눠 둡니다.
- **`same.replace(" ", "")`**: ASCII 공백만 지웁니다. `같은 조\n제1항` 의 `same` 은 `같은조\n` 이라 `endswith("항")` 이 거짓입니다.
- **가운뎃점 접기 (#179, PR #194)**: `name_key(s) = norm(s).translate(_DOTS_FOLD)` 로 · (U+00B7), ・ (U+30FB), ‧ (U+2027) 을
  ㆍ (U+318D) 로 바꿉니다(`str.maketrans` 의 한 글자 → 한 글자 표라 글자별 치환과 같습니다). `fold_index` 는 키마다 id 목록을 모아
  서로 다른 id 가 둘 이상이면 그 키를 버리므로, 남는 키의 값은 하나뿐이고 `byname_id` 를 도는 순서와 상관없습니다.
  `lookup_law` 는 빈 이름이면 None, 정확한 이름이 먼저, 없으면 접은 키입니다. `mkref` 의 `dst`, 「X」( 괄호 경로, `par.get(r)`
  (법·영·조례) 확인 세 곳만 바뀌었고 `bare_law_before`, `dup_names`, `dst_name` 은 그대로 정확한 이름을 씁니다.
  `compare.py --fold-stats` 는 `lookup_law` 를 옛 동작(`byname_id.get`)으로 바꿔 파이썬을 한 번 더 돌리고 달라진 줄 수를 적습니다.
- **dict 순서**: 같은 이름이면 `byname_id` 는 나중 법령, `alias` 는 나중 정의를 씁니다. 키 순서는 기본 12칸 뒤에
  `alts`(+`amb`) 또는 `relative`, `range` 다음 `subs` 입니다.
- **`analysis.art_range`**: 조 라벨 `제n조의b` 의 순서 `(n, b)` 는 `code = n*1000+b` 의 순서와 같아 코드로 비교합니다.
  `lo > hi` 면 ValueError → 빈 목록입니다.
- **큰 정수**: 법령 dict 의 번호(`code`, 항·호 `no`)는 i64 를 넘으면 자릿수 그대로 들고 출력합니다. 판정에는 포화한 값을
  씁니다. 본문 인용의 숫자도 포화합니다. 그런 값은 `mkref` 의 범위 검사(조 2000, 항 100, 호 300)에서 모두 걸러지므로
  결과가 같습니다. `annex` 의 번호는 범위 검사가 없어 klaw-xml 의 큰 정수로 정확히 계산합니다.
- **남은 차이**: 본문에 4300자리가 넘는 숫자가 인용 번호로 나오면 파이썬은 `int()` 한도로 ValueError 를 내고 빌드가 멈춥니다.
  이쪽은 포화해서 계속합니다(`annex` 는 파이썬처럼 오류로 멈춥니다). 말뭉치에서는 나오지 않았습니다.

## 견준 결과 (2026-12-09 스냅샷)

| 표본 | 법령 (풀 대상) | refs | deleg | junyong | annex | 불일치 |
|---|---:|---:|---:|---:|---:|---:|
| `tests/samples/*` 각각, 그리고 모두 한 말뭉치로 | 20 (20) | 23 | 4 | 6 | 4 | 0 |
| law 앞 3000 + admrul 앞 1000 (한 말뭉치) | 4000 (4000) | 206305 | 36242 | 6000 | 11838 | 0 |
| 같은 4000, `--part 1/3` (나머지는 skeleton) | 4000 (1339) | 64213 | 11214 | 1659 | 3797 | 0 |
| ordin 앞 2000 + law 전체 5640 을 `--context` 로 | 7640 (2000) | 10260 | 1101 | 242 | 2929 | 0 |
| `--fuzz` 100000 × 시드 5개 (CITE·REL_PI·ANNEX·mask_quotes) | | | | | | 0 |

모든 표본에서 `b.laws` JSONL 입력과 klaw-xml parse 출력(`--wrapped`) 입력 모두 불일치 0 입니다.

#179 가운뎃점 접기(PR #194)를 옮긴 뒤 위 표본을 모두 다시 돌려 불일치 0 이었습니다(2026-12-12, `--wrapped`, `--fuzz` 시드 1~3).
`--fold-stats` 로 센, 접기 때문에 달라진 줄은 다음과 같습니다(모두 `dst` 가 None 에서 id 로 바뀐 것).

| 표본 | refs 바뀜 | junyong 늚 |
|---|---:|---:|
| law 앞 3000 + admrul 앞 1000 | 6 | 0 |
| 같은 4000, `--part 1/3` | 0 | 0 |
| ordin 앞 2000 + law 전체 문맥 | 73 | 1 |
| 손으로 쓴 가운뎃점 견본 9개(겹치는 이름, 「X」( 괄호, 시행령·시행규칙의 법·영, 같은 이름 두 법령) | 13 → 18 줄 (9 줄 바뀌고 5 줄 새로) | 6 |


## 잰 값

law 앞 3000 + admrul 앞 1000 (`b.laws` JSONL 98 MB), 12코어 공용 서버(재는 동안 부하 평균 13~15), `--annex` 포함.

| | 시간 | 최대 RSS |
|---|---|---|
| 파이썬 `resolve` jobs 1 | 9.8 s | 415 MB (법령 목록을 들고 있는 프로세스 전체) |
| 파이썬 `resolve` jobs 2 | 5.9 s | 부모 513 MB + 일꾼마다 271 MB |
| Rust `--jobs 1` | 2.4~2.9 s (문맥 0.2 s + 풀기 2.0 s) | 55 MB |
| Rust `--jobs 2` | 1.6~1.8 s (문맥 0.2 s + 풀기 1.25 s) | 64 MB |

파이썬 시간은 이미 메모리에 올라온 `laws` 에서 `resolve` 만 잰 값이고, Rust 시간은 JSONL 을 두 번 읽고 해석하는 시간과
출력 쓰기를 포함한 프로세스 전체입니다. 풀기 2.0 s 가운데 JSON 해석은 약 0.13 s 입니다.
처음 판에서 `mask_quotes` 를 regex 로 둘 때 법령 4000개에 0.43 s 가 들었습니다(본문 대부분에 `<개정 …>` 이 있어 앞거르기가 듣지 않음).
손으로 옮긴 뒤로는 거의 들지 않습니다.
