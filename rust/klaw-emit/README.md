# klaw-emit

`ksem/klawc.py` 의 4단계 emit(구조 Lean 모듈 생성)을 Rust 로 옮긴 것입니다 (#180).
같은 입력이면 파이썬과 **바이트까지 같은 파일**을 쓰고, 내용이 같은 파일은 **건드리지 않습니다**
(`write_if_changed`: mtime·inode 그대로. lake 증분 빌드가 기대는 성질). 결정적 코드만 씁니다.

## 옮긴 것 (`ksem/klawc.py`)

| 파이썬 | Rust (`src/lib.rs`) |
|---|---|
| `kernel_tree()` | `kernel_tree(src)` (텍스트 모드 읽기: `\r\n`, `\r` → `\n`) |
| `lean_ident`, `lean_doc`, `artlabel`, `fault_key` (`_FAULT_KEY_FIELDS`) | 같은 이름 |
| `write_if_changed`, `_prune_stale_lean` | `write_if_changed`, `prune_stale_lean` |
| `_emit_list_n/_p2/_p3/_r5` | `emit_list_n/p2/p3/r5` |
| `emit(laws, refs, faults, out)` 와 안의 `art_lit`, `_emit_list_art`, `tree_lit` | `emit(laws, refs, faults, out, kernel)` 와 `art_lit`, `emit_list_art`, `tree_lit`, `law_chunk`, `ref_chunk` |
| `stage_emit` 의 출력 `b.mods` | CLI 가 stdout(또는 `--mods FILE`)에 JSON 배열로 |

`src/pyval.rs` 는 파이썬 값의 의미(아래 "맞춘 파이썬 의미")를 JSON 에서 옮긴 작은 값 형과 JSON 읽기입니다.
`klaw-xml` 은 `py::isdigit`, `py::decimal_value`(유니코드 숫자 판정)만 읽기 전용으로 씁니다.

## 쓰기

```bash
source ~/.cargo/env
cd rust/klaw-emit && cargo build --release -j 2      # 공용 서버에서는 메모리 상한(systemd-run ... MemoryMax) 아래에서
target/release/klaw-emit --laws laws.jsonl --refs refs.jsonl --faults faults.jsonl --out OUT \
    [--kernel lean/KLawC] [--jobs N] [--mods FILE]
```

- 입력은 파이썬 `b.laws`, `b.refs`, `b.faults`(check 단계 뒤)를 한 줄에 하나씩 `json.dumps(…, ensure_ascii=False)` 한 JSONL.
- `OUT/lean` 아래에 `lakefile.toml`, `lean-toolchain`, 커널 사본(`KLawC/Core*`, `Theories*`, `AuditCmd.lean`),
  `KLawC/Laws/B??.lean`, `KLawC/Refs/R??.lean` 을 쓰고, 남은 `B??/R??` 가 아닌 낡은 `.lean` 은 지웁니다.
- stdout: 파이썬 `emit` 의 반환값(mods)과 같은 JSON 배열 한 줄. stderr: 요약(모듈 수, 쓴 파일, 그대로 둔 파일).
- `--kernel` 기본값은 빌드한 크레이트 기준 `../../lean/KLawC` 입니다. 파이썬은 `ksem/../lean/KLawC` 를 씁니다. 같은 트리를 주세요.
- 오류(파이썬이라면 KeyError·TypeError 가 날 입력)는 종료 코드 1. 파이썬처럼 그 전까지 쓴 파일은 남습니다(어느 파일까지 썼는지는 같지 않습니다).

파이썬 쪽에서 쓰려면 `stage_emit` 을 다음으로 바꾸면 됩니다(통합은 다른 작업):

```python
# b.laws, b.refs, b.faults 를 JSONL 로 쓴 뒤
r = subprocess.run([BIN, "--laws", L, "--refs", R, "--faults", F, "--out", b.out, "--kernel", LEAN_SRC, "--jobs", str(b.jobs or 0)],
                   capture_output=True, text=True, check=True)
b.mods = json.loads(r.stdout)
print(f"[4 emit] 구조 Lean 모듈 {len(b.mods)}개")
```

## 파이썬과 견주기

```bash
python3 rust/klaw-emit/compare.py tests/samples/sample                # 견본
python3 rust/klaw-emit/compare.py --synthetic                         # 손으로 만든 극단 입력
python3 rust/klaw-emit/compare.py SNAP/law/body@6 SNAP/admrul/body@24 # 말뭉치 표본 (DIR@N: N개마다 하나)
python3 rust/klaw-emit/compare.py --context SNAP/law/body@7 SNAP/law/body@11 SNAP/admrul/body@60  # 문맥 전용 법령 섞기
python3 rust/klaw-emit/compare.py --bench-py DUMPDIR OUT              # 파이썬 emit 만 (시간·RSS 재기)
python3 rust/klaw-emit/dump_inputs.py --out DUMPDIR 원문디렉터리[@N]... # 입력 JSONL 만 만들기
```

`compare.py` 는 원문을 파이썬 파이프라인(prepare, parse, resolve, check)에 돌려 입력을 얻고, 파이썬 `emit` 은 메모리의
`b.laws` 등으로, Rust 는 그것을 쓴 JSONL 로 돌립니다. 견주는 것:

1. 새 디렉터리: 파일 목록, 파일마다 바이트(sha256), mods.
2. 무변경 재실행(교차: 파이썬이 쓴 트리에 Rust, Rust 가 쓴 트리에 파이썬): 아무 파일도 다시 쓰지 않는다(mtime_ns·inode).
3. 같은 손질 뒤(남는 `B99.lean`·`R99.lean`, `.lean` 이 아닌 파일, 한 파일 내용 바꿈, `Core.lean` 을 CRLF 로 바꿈):
   두 도구가 같은 파일만 다시 쓰고 같은 파일만 지우며, 결과 트리가 바이트까지 같다.

`lake build` 는 돌리지 않습니다. 바이트 일치가 검사입니다.

## 견준 결과

| 입력 | 법령 | 인용 | 결함 | cases | mismatches |
|---|---|---|---|---|---|
| `tests/samples/{sample, sample_admrul, sample_checks, sample_ext, sample_tax, equiv, sample_detc}` | 1~5씩 | | | 58~72씩 | 0 |
| `--synthetic` | 5 (문맥 2) | 71 | 84 | 68 | 0 |
| 2026-12-09 스냅샷 `law@6` + `admrul@24` (1956 파일) | 1955 | 114589 | 1393 | 128 | 0 |
| 같은 스냅샷 `law@11` + `admrul@60`, 문맥 `law@7` | 1652 (문맥 806) | 49258 | 556 | 128 | 0 |

`--synthetic` 은 숫자가 아닌 id(md5 번호), 10^30 이 넘는 조 번호와 음수 조 번호, 같은 번호의 사본(삭제 여부·항 수로 고르기),
삭제된 항·호, 32개를 넘는 목록(appN 등으로 나뉨), `dst_mok` 없음과 None, 결함 종류마다(모르는 종류는 `/-` 주석만),
같은 내용 결함(`_2`, `_3`), 주석 토큰 `/-`·`-/`, 제어 문자 `\b`·`\f`·`\x01`, 문맥 전용 법령이 뒤에 같은 id 의 본 법령으로 필요해지는 경우를 넣었습니다.

## 잰 값 (말뭉치 표본 1955 법령, 입력 JSONL 116 MB, 출력 약 19 MB, 61 파일)

| | 시간 | 최대 RSS |
|---|---|---|
| 파이썬 `emit` 만 (법령이 이미 메모리에 있을 때) | 0.48~0.8 s | (파이프라인 프로세스 안, 따로 못 잼) |
| 파이썬 JSONL 읽기 + `emit` (`--bench-py`) | 3.6 s | 396 MB |
| 파이썬이 입력 JSONL 을 쓰는 데 (통합 시 추가 비용) | 1.2 s | |
| Rust, jobs 1 (JSONL 읽기 포함) | 0.9~1.2 s | 112 MB |
| Rust, jobs 2 | 0.7~0.8 s | 110 MB |
| Rust 무변경 재실행 | 같은 수준 (쓴 파일 0) | |

공용 서버가 바쁠 때 잰 값이라 시간은 흔들립니다. emit 자체는 원래 짧습니다. 이 크레이트의 이득은 시간보다 메모리입니다:
파이썬은 조문 본문까지 든 법령 dict 전체를 들고 emit 하지만, Rust 는 법령을 256개씩 창으로 읽고 emit 이 읽지 않는
큰 값(`text`, `title`, `fine_text`, `addendum`, 인용의 `quote`, `alts` 등)은 만들지 않고 건너뜁니다. 들고 있는 것은
출력 조각, 인용(미리 만든 `nat_lit` 글자), A 등급 결함, 아직 필요한지 모르는 문맥 법령의 뼈대뿐입니다.
파이썬에서 JSONL 을 따로 써서 부르면 그 비용(1.2 s)이 emit 시간보다 큽니다. 이득을 보려면 앞 단계(klaw-xml, klaw-resolve)의
JSONL 을 그대로 이어 받거나, 파이프라인이 이미 쓰는 파일을 입력으로 쓰는 쪽이 낫습니다.

## 맞춘 파이썬 의미 (함정)

- **`write_if_changed` 의 비교**: 기존 파일을 텍스트 모드(`newline=None`)로 읽으므로 `\r\n`·홀로 선 `\r` 은 `\n` 으로 보고 견줍니다.
  CRLF 로 바뀐 파일은 내용이 같다고 보고 **다시 쓰지 않습니다**(파이썬과 같음). UTF-8 이 아닌 기존 파일은 파이썬처럼 오류입니다.
  쓸 때는 `path + ".tmp"` 에 쓰고 `rename` 합니다. 커널 원본도 텍스트 모드로 읽습니다.
- **`_prune_stale_lean`**: `.lean` 으로 끝나고 이번에 쓴 버킷 이름이 아니면 지웁니다. 지우기 실패(디렉터리 등)는 무시합니다.
- **`numeric`**: `id.isdigit()` 는 유니코드 Digit 까지 True, `int()` 는 Decimal 만 받습니다(`'²'` 는 ValueError). 크기 제한이 없으므로
  번호는 10진 글자로 들고 `% 24`, `% 12` 를 자릿수로 계산합니다. 아니면 `int(md5(id).hexdigest()[:8], 16)`.
- **`str()` 꼴**: f-string 에 들어가는 값은 파이썬 `str()` 을 따릅니다: None → `None`, True → `True`, 실수는 JSON 원문(= `repr`),
  `Infinity` → `inf`. 목록·사전은 `repr` 근사(문자열의 인쇄 가능 판정은 ASCII 제어 문자만 봄). 생성 코드의 그 자리에는 정수만 옵니다.
- **참거짓**: `if p["no"]`, `p.get("deleted")`, `f.get("dst")` 는 파이썬 참거짓(0, "", None, [] 은 거짓).
- **`artlabel`**: `divmod(code, 1000)` 은 내림 나눗셈(음수면 몫이 더 작음). 큰 정수도 글자로 계산합니다.
- **정렬**: `sorted(by_code)`, `sorted(by_dst.items())`, `sorted({…})` 는 파이썬 `<`(정수는 수, 문자열은 코드포인트 = UTF-8 바이트,
  bool 은 0/1). 사본 고르기 `key=(deleted, -len(paras))` 는 안정 정렬. 비교할 수 없는 형이 섞이면 TypeError.
- **사전 키·집합**: `by_code`, `by_dst`, `needed`, `law_bucket_of` 의 키는 파이썬 hash/eq 를 따릅니다(`True == 1`, `1 == 1.0`, `"1" != 1`).
  집합을 도는 순서가 출력에 닿는 곳은 없습니다(`dep_buckets`, `dps` 는 정렬 뒤 씀).
- **`needed`**: 문맥 전용이 아닌 **모든** 법령 id 를 먼저 모읍니다. 법령을 차례로 읽으므로, 앞에서 문맥 전용이라 필요 없던 법령이
  뒤에 같은 id 의 본 법령 때문에 필요해질 수 있습니다. 그런 법령은 뼈대를 들고 있다가 끝에 조각을 만듭니다.
- **같은 id 의 법령 여럿**: 각각 버킷에 들어가고 같은 `rs`·`fs` 를 씁니다(파이썬과 같음). `fault_seen` 은 법령(줄)마다 새로 시작합니다.
- **`fault_key`**: `json.dumps([...], ensure_ascii=False)` 의 sha256 앞 8자리. 파이썬 json 은 `\b`, `\f` 를 짧은 꼴로 씁니다
  (`klaw-xml` 의 `json_str` 은 `\u0008`, `\u000c` 로 씁니다. 두 글자는 XML 1.0 의 Char 가 아니어서 원문에서 나오지 않으므로 그쪽 출력에는 영향이 없습니다).
  키가 없으면 null, 구분자는 `", "`.
- **문자열 자르기**: `sha256[:16]` 은 코드포인트 단위. `lean_ident` 는 코드포인트마다 `_` 하나.
- **`lean_doc`**: `(t or "")` 이므로 None·빈 값은 빈 문자열, 문자열이 아닌 참값은 AttributeError.
- **목록 리터럴**: 파이썬은 뒤에서부터 `acc` 를 감쌉니다. 뒤에서 i번째(1부터) 원소 뒤에 i 가 8(N)·4(P2, P3)·2(R5)의 배수면 줄바꿈.
  이것을 앞에서부터 한 번에 씁니다(32개 이하 잎). 32개를 넘으면 `len // 2` 에서 나눕니다.
- **JSON 읽기**: 같은 키가 두 번 오면 값은 뒤의 것, 자리는 처음 것(파이썬 dict). 짝 없는 서로게이트(`\ud800`)는 파이썬 str 은 받지만
  여기서는 오류입니다(그 경우 파이썬도 파일에 쓸 때 UnicodeEncodeError).

## 옮기지 않은 것 (뒤에 할 일)

- `ksem/ksemcheck.py` `emit_checks(conflicts, certs, qconf, typing, out, write, res_pairs, fines, farkas)` (약 250줄):
  `Checks/*.lean`(충돌 인증서, 수치·정의 충돌, 법률유보, 해소, 과태료 `FineA`, Farkas 등)과 `KLawC/Checks` 의 낡은 파일 지우기,
  각 결과 dict 에 `c["lean"] = "KLawC.Checks.…"` 를 붙이는 일. 입력이 문장층(sem)·검사 단계의 산출물이고 결과 dict 를 고치므로
  이 크레이트와 따로 옮기는 편이 낫습니다. 그 안의 `lean_doc`, `kernel_files` 는 여기 것과 같은 일을 합니다.
- `ktax.run`, `kequiv.run`, `kcap.run`, `kmirror.run` (`stage_tables`): 분석과 Lean 쓰기(`write_if_changed` 를 받아 씀)가 섞여 있습니다.
- `stage_shards`: `Shards/*.lean` 과 `KLawC.lean`(모든 mods 를 묶는 import 목록). 짧지만 checks·tables 의 mods 가 필요합니다.
- 파이썬 `stage_emit` 에서 이 바이너리를 부르는 통합.
