# klaw-check

`ksem/klawc.py` 의 3단계 구조 검사를 Rust 로 옮긴 것입니다 (#180). 같은 입력에서 파이썬과 같은 결함 목록
(키, 키 순서, 값, 형, 차례)과, `check` 가 인용 dict 에 남기는 변경을 냅니다. 결정적 코드만 씁니다. 파이프라인에 LLM 은 없습니다.

## 옮긴 것

`ksem/klawc.py`:

| 파이썬 | Rust (`src/lib.rs`) |
|---|---|
| `art_matches`, `ref_resolves`, `index` | `art_matches`, `Checker::ref_resolves`, `Law.arts`(조 번호 → 사본들, 처음 나온 차례) |
| `check(laws, refs, deleg, junyong, annex, date)` | `Checker::{annex_fault, duplicate_faults, check_ref, deleg_fault, addendum_faults, junyong_faults}` |
| `check` 안의 `_after`, `_art_after`, `plabel` | `after`(법령을 읽을 때 미리 계산), `Checker::art_after`, `junyong_faults` 안 |
| `tarjan` (= `analysis.sccs`) | `sccs` |
| `ymd`, `last_amend_date`, `detc_check(dirs, laws, snapshot)` | `ymd`, `last_amend_date`(법령을 읽을 때 조마다 계산), `detc_file` + `glob_xml` |

`check` 가 인용 dict 를 고치는 것도 그대로 합니다: `status`(`external`/`ok`/`fault`)를 끝에 붙이고,
`alts` 로 다른 법령에서 찾으면 `dst`·`dst_name` 을 제자리에서 바꾸고 `status_note: "ok_ambig"` 를 붙입니다.
파이썬에서 준용 목록(`junyong`)의 항목은 `refs` 의 dict 와 **같은 객체**라서 이 변경이 준용 그래프에도 들어갑니다.
그래서 준용은 refs 안의 위치(`--junyong-idx`)로 받습니다.

## 빌드

```bash
source ~/.cargo/env
cd rust/klaw-check
cargo build --release -j 2      # 공용 서버에서는 systemd-run ... MemoryMax=3G 아래에서
cargo test --release -j 2
```

## 쓰기

```bash
target/release/klaw-check check --laws LAWS.jsonl --refs REFS.jsonl --deleg DELEG.jsonl \
    --junyong-idx JIDX.txt --annex ANNEX.jsonl [--date YYYYMMDD] \
    [--detc DIR,DIR --snapshot YYYYMMDD] \
    --faults-out FAULTS.jsonl [--refs-out REFS2.jsonl] [--ok-out OK.jsonl] [--stats-out STATS.json] [--jobs N]
```

입력(모두 한 줄에 dict 하나, 파이썬 `json.dumps(..., ensure_ascii=False)` 로 쓴 것):

- `--laws`: 1단계가 만든 법령 dict(`b.laws`, 문맥 전용 뼈대 포함, 차례 그대로). `klaw-xml parse` 출력
  (`{"file","law","err"}`, `law` 가 null 인 줄은 건너뜀)도 받습니다(첫 줄로 알아보고, `--laws-wrapped`/`--laws-plain` 으로 고정).
- `--refs`, `--deleg`: `resolve(laws)` 가 돌려준 `refs`, `deleg` 차례 그대로.
- `--junyong-idx`: 준용 목록의 각 항목이 `refs` 의 몇 번째 dict 인지 한 줄에 정수 하나(`{id(r): i}` 로 만든다).
  같은 객체가 아닌 준용 dict 를 따로 줄 때는 `--junyong JUNYONG.jsonl`(이때는 `alts` 로 바뀐 `dst` 가 그래프에 들어가지 않는다).
- `--annex`: `annex_refs(laws)`.
- `--date`: `check(..., date=)`. `--detc`·`--snapshot`: `detc_check(dirs, laws, b.eff_date)`.

출력:

- `--faults-out`: `stage_check` 가 쓰는 `faults.jsonl` 과 같은 줄들(검사 결함 뒤에 헌재결정례 결함).
- `--refs-out`: `check` 가 고친 뒤의 `refs`(뒤 단계 `emit` 등이 `status` 를 본다).
- `--ok-out`: `ok` 목록(= `status == "ok"` 인 refs, 차례 그대로).
- `--stats-out`: `{"laws","refs","refs_external","refs_ok","junyong","check_faults","detc_seen","detc_faults"}`.
  `detc_seen` 이 `detc_check` 의 두 번째 반환값입니다.

메모리: 법령은 한 줄씩 읽어 검사에 쓰는 뼈대(조·항·호·목 번호, 삭제 표시, 시행일, 별표 번호, 부칙에서 뽑은 조 번호)만
남기고 본문은 버립니다. 인용·위임·별표 인용은 8192줄씩 읽어 rayon 으로 처리하고 바로 씁니다. 끝까지 들고 있는 것은
`received`(인용의 (출처, 대상, 조) 모음, 법령 ID 는 정수로 바꿔 둠)와 준용 간선뿐입니다. 결정례는 256개씩 병렬로 읽습니다.

## 파이썬과 견주기

```bash
# 실제 파이프라인(klawc.Build + prepare·parse·resolve)으로 입력을 만들고 견준다
python3 rust/klaw-check/compare.py --raw DIR[,DIR] [--every N] [--part K/N] [--date YYYYMMDD] \
    [--detc DIR --snapshot YYYYMMDD] [--jobs 2] [--work DIR] [--reuse]
# 합성 입력 (seed 0..N-1): ID 중복, 문맥 전용, alts, 삭제 항, 큰 조 번호(10^22), 아랍 숫자 시행일, 9999 자리 표시자,
# 부칙의 '…'/"…" 가 든 시행일(repr 따옴표), U+3000 공백(repr 의 　), 준용 순환 등을 고루 넣는다
python3 rust/klaw-check/compare.py --synthetic 300 [--date 20261209]
```

파이썬 쪽은 같은 JSONL 을 읽는 별도 프로세스로 돌려(`/usr/bin/time`) 시간·최대 RSS 를 잽니다. 결함·refs·ok 를
디코드한 값(첫 차이의 JSON 경로)과 `json.dumps` 바이트로 견주고 `cases=… mismatches=M` 을 찍습니다. 불일치면 종료 코드 1.

## 맞춘 파이썬 의미 (함정)

- **준용 순환의 차례**: 파이썬 `check` 는 준용 간선을 `defaultdict(set)` 에 담고 `analysis.sccs` 가 그 `set` 을 돕니다.
  꼭짓점이 `(str, int, int)` 튜플이라 `set` 차례가 문자열 해시(PYTHONHASHSEED, 파이프라인은 고정하지 않음)에 따라
  실행마다 바뀝니다. 그래서 파이썬 자신도 `junyongCycle` 결함의 **차례, `msg` 안 꼭짓점 차례, `law`·`art`(scc[0])** 가
  실행마다 다릅니다. 어떤 꼭짓점 모임이 순환인지는 같습니다. Rust 는 `set` 을 넣은 차례로 돕니다(결정적).
  `compare.py` 는 이 묶음만 순환마다 꼭짓점 목록을 정렬한 모음으로 견주고, `law`·`art`·`law_name` 이 그 순환의
  꼭짓점인지 따로 확인합니다. 나머지는 모두 바이트까지 같습니다.
- **같은 객체**: `junyong` ⊂ `refs`(같은 dict). `alts` 로 바뀐 `dst` 가 준용 그래프에 들어갑니다.
- **dict 차례**: 같은 ID 의 법령이 둘이면 `byid`·`idx`·`have` 는 나중 것, `byname`·`byname_chk` 는 이름이 같은 나중 것.
  중복 조문·부칙 검사는 `idx[l["id"]]`(나중 법령의 조 표)를 봅니다. `idx` 의 조 차례는 처음 나온 차례.
- **기준일 단계**: 파이썬은 앞의 결함(별표, 중복 조문, 인용)을 모은 뒤 한 번에 A→M 으로 내립니다. 결함마다 따로
  정해지므로 만들 때 바로 적용합니다. 부칙·위임·준용 결함은 그 뒤에 만들어지므로 내리지 않습니다(파이썬과 같다).
  붙는 키 차례는 `src_effective, src_art_effective, dst_effective, dst_art_effective`, `grade`·`msg` 는 제자리.
- **`_after`**: `re.sub(r"\D", "", v)` 는 유니코드 10진 글자(예: 아랍 숫자)를 남깁니다. `len(d) == 8` 은 글자 수,
  `d > date` 는 코드포인트 비교(UTF-8 바이트 비교와 같다). 9999 로 시작하면 '모름'.
- **번호**: 조·항·호·목 번호는 파이썬 int 라 크기 제한이 없습니다. i64 를 넘으면 10진 문자열로 들고(`Code`),
  `divmod(code, 1000)` 도 문자열로 합니다. JSON 숫자는 받은 글자 그대로 씁니다(serde_json `arbitrary_precision`).
- **참거짓**: `p.get("deleted")`, `l.get("context")`, `r.get("alts")`, `if para:` 등은 파이썬 참거짓 그대로.
  `r.get("dst_mok", 0)`, `l.get('addendum_date', '')`(None 이면 f-string 이 `None`).
- **`GANADA[mok - 1]`**: 음수 첨자도 파이썬처럼.
- **부칙 문장 나누기**: `re.split(r"(?<=다)\.\s*|시행하고,|시행하며,")` 는 뒤보기라 손으로 나눕니다. 빈 조각도 남깁니다.
- **`sorted(ds)` 의 repr**: `addendumDateClash` 의 `msg` 에 파이썬 `repr(list)` 가 들어갑니다. 시행일 문구
  (`공포 후 …날`)에 `'`·`"`·U+3000 같은 글자가 올 수 있어 `repr(str)` 를 그대로 흉내 냅니다(따옴표 고르기, `\\`·`\n`,
  `str.isprintable()` 이 거짓인 글자는 `\xNN`/`\uNNNN`/`\UNNNNNNNN`). 인쇄 가능 표는 `gen_tables.py` 가 파이썬에서 만듭니다.
- **정규식**: `\s` 는 `str.isspace()`(U+001C~U+001F 포함), `\d` 는 isdecimal — klaw-xml 의 파이썬 표로 클래스를 만듭니다.
  `CITE` 는 뒤보기 `(?<![가-힣])` 가 있어 fancy-regex(되짚기, 파이썬과 같은 왼쪽 우선)로, 나머지는 regex 크레이트로 돌립니다.
  `ymd` 의 `(?<!\d)(\d{8})(?!\d)` 는 "10진 글자 연속이 정확히 8자인 첫 자리"로 손으로 찾습니다.
- **json.dumps**: 구분자 `", "`·`": "`, `\b`·`\f` 는 짧은 꼴, 나머지 제어 문자는 `\u00XX`, 비ASCII 는 그대로.
- **detc_check**: lxml `root.iter()` 의 요소마다 `.text`(첫 자식 노드 앞의 글, 주석이 첫 자식이면 없음)를
  `strip()` 해서 태그별로 `"\n"` 과 함께 잇습니다. 이름공간이 있는 태그는 `{ns}이름` 이라 어떤 필드와도 같지 않습니다.
  파일 목록은 `sorted(glob(d/**/*.xml, recursive=True))`: 점으로 시작하는 파일·폴더는 건너뛰고 경로 문자열로 정렬.
  읽지 못한 파일(XML 오류)은 세지 않습니다.

## 견준 결과 (2026-12-09 스냅샷)

모두 `mismatches=0` 입니다. cases = 결함 줄 + 고친 refs 줄 + ok 줄. 시간·RSS 는 같은 JSONL 을 읽어
`check`(+`detc_check`)만 돌린 프로세스의 `/usr/bin/time` 값입니다(파이썬은 JSONL 읽기 포함, Rust 도 같다).

| 입력 | 기준일 | cases | 파이썬 | Rust jobs 1 | Rust jobs 2 |
|---|---|---|---|---|---|
| `tests/samples/*` 6개 폴더 각각, 그리고 합쳐서 + `sample_detc` | 없음 / 20261209 / 20200101 | 10+23+16 (합친 것) | 0.1 s, 27 MB | 0.00 s, 6 MB | 0.01 s, 6 MB |
| 합성 300개 (결정례 XML 포함) | 없음 / 20261209 | 23374 | | | |
| law 이름순 2번째마다 2820개, `--part 0/4`(나머지 2084개는 문맥 뼈대) + detc 38760개 전부 | 없음 | 799+88247+78499 | 923 s, 472 MB | 24.7 s, 99 MB | 4.9 s, 106 MB |
| 같은 입력, detc 없이 | 20261209 | 799+88247+78499 | 5.8 s, 470 MB | 2.7 s, 91 MB | 1.9 s, 92 MB |
| law 5640 + admrul 24367 전부, `--part 0/8` (법령 29512, 인용 157332, 준용 4957) | 20261209 | 2293+157332+154332 | 21.2 s, 1485 MB | 6.1 s, 373 MB | 2.9 s, 374 MB |
| 같은 입력 | 없음 | 2293+157332+154332 | 14.4 s, 1485 MB | 3.8 s, 373 MB | 2.7 s, 374 MB |

- 코퍼스 표본의 결함 종류: danglingArticle/Para/Item/Mok, deletedArticle/Para, danglingAnnex, duplicateArticle,
  addendumDangling, delegationUnreceived, junyongCycle(1건, 모음으로 견줌), 기준일로 내린 M.
- 실제 결정례 38760개는 이 표본에서 결함을 하나도 내지 않습니다(양쪽 같음): 주문 대부분이 「법령명」 없이 조를 부르므로
  `CITE` 의 `law` 무리가 비어 대상 법령을 정하지 못합니다. 그래서 결정례 경로는 합성 입력(주문·결정요지·전문의 "주 문",
  종국일자/선고일자 꼴, 시한, 개정 표지, 이름공간, 첫 자식이 주석, 깨진 XML, 숨은 파일, 하위 폴더, 아랍 숫자 조 번호)으로 봤습니다.
- 파이썬 결정례 대조가 느린 것(923 s)은 거의 모두 `detc_check` 입니다. Rust 는 파일을 256개씩 병렬로 읽습니다.
- `copySplit` 은 합성 입력에서도 나오지 않았습니다(사본 하나가 맞지 않는데 합친 조건은 맞는 경우가 거의 생기지 않는다). 코드는 옮겼습니다.

## 아직 옮기지 않은 것, 다른 점

- `stage_check` 의 `summary.json` 쓰기와 로그 줄은 파이썬 쪽(통합 담당)이 `--stats-out`·결함 줄로 만듭니다.
- 결정례 XML 은 roxmltree 로 읽습니다(lxml 보다 엄격할 수 있음). UTF-8 이 아닌 결정례 파일은 읽지 못한 것으로 셉니다
  (파이썬은 XML 선언의 인코딩을 따른다. 2026-12-09 말뭉치는 모두 UTF-8). lxml 의 큰 글 노드 한도(10MB) 같은 한도는 흉내 내지 않습니다.
- 입력이 파이썬에서 예외(KeyError, TypeError)를 낼 자료면 Rust 는 오류로 멈춥니다(종료 코드 2). 문구는 같지 않습니다.
