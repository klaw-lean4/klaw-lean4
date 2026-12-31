# klaw-emit

> [!NOTE]
> 이 저장소에서 Python 파이프라인(`ksem/klawc.py`, `ksem/ksemcheck.py`, `rust/klaw-emit/compare*.py`)은 퇴역했습니다.
> 현재 이 크레이트는 `crates/klaw-emit`에 있으며, `cargo build --release -p klaw-emit`으로 빌드합니다.
> 아래의 Python 비교 절과 경로는 이관 당시(`#180`)의 바이트 동등성 검증 기록을 보존한 역사 설명입니다.

구조 Lean 모듈 생성(4단계 emit), 검사용 Lean(7단계 `checks`), 샤드 묶기(`shards`)를 수행하는 순수 Rust 크레이트입니다 (#180).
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
| `emit` 끝의 달력에 없는 날짜 `KLawC/Dates.lean` (#142: 결함 가운데 `invalidDate` 의 `date` 모음을 정렬, 없으면 파일을 지움) | `emit` 끝 |
| `emit_penalty_targets(rows, out, wif)` (#141, `stage_norm_checks` 가 `emit_checks` 앞에서 부름) | `emit_penalty_targets(rows, out)`, CLI `klaw-emit penalty` |
| `stage_emit` 의 출력 `b.mods` | CLI 가 stdout(또는 `--mods FILE`)에 JSON 배열로 |

`src/pyval.rs` 는 파이썬 값의 의미(아래 "맞춘 파이썬 의미")를 JSON 에서 옮긴 작은 값 형과 JSON 읽기입니다.
`klaw-xml` 은 `py::isdigit`, `py::decimal_value`(유니코드 숫자 판정)만 읽기 전용으로 씁니다.

## 쓰기

```bash
cargo build --release -p klaw-emit
target/release/klaw-emit --laws laws.jsonl --refs refs.jsonl --faults faults.jsonl --out OUT \
    [--kernel lean/KLawC] [--jobs N] [--mods FILE]
```

- 입력은 파이썬 `b.laws`, `b.refs`, `b.faults`(check 단계 뒤)를 한 줄에 하나씩 `json.dumps(…, ensure_ascii=False)` 한 JSONL.
- `OUT/lean` 아래에 `lakefile.toml`, `lean-toolchain`, `lake-manifest.json`, 커널 사본(`KLawC/Core*`, `Theories*`, `AuditCmd.lean`),
  `KLawC/Laws/B*.lean`(법령 키 MD5 상위 64비트 해시 128버킷 `B000..B127`, 2 MiB 초과 시 `B{b:03}_{part:02}` 보조 분할),
  `KLawC/Refs/R*.lean`(128버킷 `R000..R127`, 2 MiB 초과 시 `R{b:03}_{part:02}` 보조 분할, 참조하는 `Laws` 하위 모듈만 정밀 `import`)을 쓰고, 남은 낡은 `.lean` 은 지웁니다.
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

### 시행 전 조와 `live` (#840, klaw-verify#20)

구조 산출물의 `Art.live` 는 시행 중인 조만 참이다: 삭제(`deleted`)된 조와 시행 전(`future: true`) 조는 모두 거짓으로 나간다. 같은 번호 사본이 여럿이면 시행 중 사본이 대표(트리)가 되고 삭제·시행 전 사본은 `dups` 로 간다. `future` 는 참일 때만 실리는 칸이라 누락은 거짓이며, 문자열 `"true"` 같은 깨진 꼴은 오류다(생성하지 않는 문맥 법령도 검사한다). 시행 전 조 안의 중복 항·호 구조 충돌은 시행일이 오면 그대로 현행이 되므로 삭제 조와 달리 거부한다.

인용 정리는 "시행 중인 조문"을 주장하므로, 시행 전 조를 원본·대상으로 하는 `status: ok` 인용과 시행 전 조를 대상으로 하는 결함 정리는 거짓 명제를 만들지 않게 커널 증명 범위에서 제외하고 건수를 경고(`klaw-emit: 경고:`)로 드러낸다. 인용·결함 자체는 입력과 findings 에 그대로 남으며, 시행일이 지나 `future` 표시가 사라지면 증명에 포함된다.

같은 조 코드에 현행 사본과 시행 전 사본이 함께 있는 **혼합 사본**은 코드가 아니라 사본 단위로 가른다(#840 nb-1). `status: ok` 인용은 현행 사본이 인용의 항·호·목을 만족하면 혼합 사본이어도 그대로 증명하고, 현행 사본은 만족하지 못하고 시행 전 사본을 현행으로 볼 때 만족할 때만 제외한다. 결함 정리는 방출될 `Laws` 값(=현행 사본)에서 명제가 거짓이 되거나(예: 시행 전 사본에만 있는 항을 가리키는 `deletedPara` 의 `hasPara`), 대상 항·호·목이 현행 사본에 없고 그 코드에 시행 전 사본이 있을 때 제외한다. 같은 id·법종의 중복 레코드 경고 요약에는 시행 전 조 수와 코드(`시행전=N(코드,…)`)가 들어가 `future` 만 다른 레코드도 어느 쪽을 남겼는지 드러난다.

**삭제된 사본은 `future: true` 여부와 무관하게 시행 전 사본이 아니다**(#840 후속). 시행일이 와도 `live=false` 인 삭제 사본 그대로라 "시행일이 오면 포함된다" 에 해당하지 않는다. 시행 전 사본 판정은 `art_temporal`·`art_shapes`·중복 요약 `law_sig` 모두 `!deleted && future` 하나를 쓴다. 삭제 사본만 있는 조를 가리키는 `status: ok` 인용은 시행 전 제외 대상이 아니라 어긋난 인용이므로 경고 없이 증명 그룹에 남아 커널 검증(`decide +kernel`)에서 실패한다. 중복 요약의 `시행전=N(코드,…)` 에는 삭제되지 않은 시행 전 조만 세고, 삭제된 시행 전 사본은 `삭제예정=M(코드,…)` 로 따로 적는다. 결함 정리 제외는 그 조 코드에 시행 전 사본이 있을 때만 하고(`has_future`; 거짓 명제 사유 분기의 시행 전 사본 존재 확인은 `fault_explained_by_future` 의 사본별 존재 양화(`future.iter().any(...)`, 빈 슬라이스면 `false`)가 같은 `art_temporal_bits` 원천에서 단일 진리로 맡으며 단계별 시행 전 사본이 여럿일 때도 개별 사본 단위로 판정한다), 사유별로 경고를 나눈다: 대상 항·호·목이 현행 사본에 없고 시행 전 사본에만 있으면 `시행 전 조를 대상으로 하는 결함 정리 N건…`, 시행 전 사본이 있는 코드에서 방출될 명제가 현행 사본에서는 거짓이지만 시행 전 사본을 현행으로 볼 때 **명제 전체(양성 전제인 `hasPara`·`livePara`·`hasItem`·`hasMok` 포함)가 참이면** `현행 사본에서 명제가 거짓이 되는 결함 정리 N건…` 으로 센다. 이 '성립' 판정은 보수적이다(#1229 NB-1): 시행 전 사본이 대상 항을 목록에서 생략하거나(예: `deletedPara` 의 `hasPara` 전제가 거짓) 상위 호·항을 `deleted:true` 로 삭제해(예: `deletedMok` 의 `hasItem`·`livePara` 전제가 거짓) 시행 전 사본에서도 명제가 거짓이면 설명되지 않는 것으로 보고 제외하지 않는다(제외를 넓히면 시행 전 사본에서조차 성립하지 않는 거짓 결함이 조용히 빠질 수 있다). 시행 전 사본이 없는 순수 현행 법령의 거짓 A등급 결함 정리는 물론, 혼합 사본 코드라도 시행 전 사본으로 설명되지 않는 거짓 A등급 결함 정리는 제외하지 않고 그대로 `theorem … := by decide +kernel` 으로 방출해 커널 검증에서 실패하게 둔다(INV-03 공허 통과 금지). 이 경계는 `tests/repro_840.rs` 의 `future_omitted_para_or_deleted_parent_is_not_explained_boundary_pinned` 시험이 양성·음성 대조로 고정한다.

### `klaw-emit penalty` (#141)

```bash
target/release/klaw-emit penalty --rows penalty_targets.jsonl --out OUT   # stdout: mods JSON 배열 ([] 또는 ["KLawC.PenaltyTargets"])
```

- 입력은 `klawc.penalty_targets(sem_dir, laws)` 의 첫 반환값(후보 행)을 한 줄에 하나씩 쓴 JSONL 입니다. `stage_norm_checks` 가
  `dump("penalty_targets.jsonl", pens)` 로 쓰는 파일과 같은 꼴이라 그 파일을 그대로 줄 수 있습니다(지금은 `emit_penalty_targets`
  를 그 dump 보다 먼저 부르므로, 통합할 때 dump 를 앞으로 옮기거나 따로 씁니다). `penalty_targets` 자체는 아직 파이썬입니다.
- `OUT/lean/KLawC/PenaltyTargets.lean` 을 `write_if_changed` 로 쓰고, 행이 없으면 그 파일을 지우고 `[]` 를 냅니다.
  행은 한 줄씩 읽어 Lean 줄로 바꾸고 버립니다. 쓰는 키: `target_mods`(`_LEAN_MOD.get(m, "none")`), `law_name`·`msg`(`lean_doc`), `art`(`artlabel`).
- 파이썬 쪽: `b.mods += json.loads(subprocess.run([BIN, "penalty", "--rows", P, "--out", b.out], capture_output=True, text=True, check=True).stdout)`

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

4. 결함에 `invalidDate` 가 있으면, 그것을 뺀 결함으로 두 트리에 다시 돌려 `KLawC/Dates.lean` 을 함께 지우는지.

`python3 rust/klaw-emit/compare_penalty.py [--synthetic | 원문디렉터리[@N]...]` 는 파이프라인을 sem 까지 돌려
`penalty_targets` 행을 얻고 `PenaltyTargets.lean` 바이트·mods, 무변경 재실행(교차), 손질(내용 바꿈, CRLF) 뒤 다시 쓴 파일,
빈 행으로 지우기를 견줍니다. `--synthetic` 은 모르는 양상·빈 양상 목록·40개 양상, 주석 토큰, 이름 None, 10^25 조 번호·가지 조를 넣습니다.

`lake build` 는 돌리지 않습니다. 바이트 일치가 검사입니다.

develop 병합 뒤(문언 신호 #142, 벌칙 대상 #141, 2026-12-12) 다시 견준 값: `compare.py --synthetic`(invalidDate 7개, 겹침·뒤섞임) 107 cases,
견본 6개 폴더 합쳐서(invalidDate 1개) 152 cases, `law@6`+`admrul@24` 130 cases, `compare_checks.py --synthetic` 111 cases,
견본 합쳐서 138 cases, `law@40`+`admrul@40` 102 cases, `compare_penalty.py --synthetic`(30행) 12 cases, 견본 합쳐서(후보 1행) 12 cases,
`law@40`(141 법령) 과 `law@10`(564 법령, 파이프라인 97 s, 최대 RSS 1.1 GB) 각 5 cases. 모두 mismatches=0.
말뭉치 표본에서는 `penalty_targets` 후보가 0행이라(벌칙이 인용한 같은 법 조·항 90개 가운데 67개는 의무·금지 양상이 있고,
범위 밖 14, 보류 6, 대상 없음 3) 그 경로의 쓰기는 견본과 합성 행으로, 말뭉치는 빈 행(파일 지우기)으로만 견줬습니다.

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

- **`write_if_changed` 의 비교 (`#1018`)**: 모든 방출 경로(`stage_output`, `write_if_changed`, `Ctx::write`/`commit_all`, `checks`, `shards`, `penalty`)에서 기존 일반 파일의 원시 바이트가 쓸 바이트(`text.as_bytes()`)와 **완전히 일치할 때만** 덮어쓰기를 생략해 `mtime`·`inode` 를 보존합니다.
  기존 출력 파일이 CRLF(`\r\n`) 줄바꿈이거나 손상된 비-UTF-8 바이트인 경우에는 바이트 불일치로 판정해 유일한 형제 임시 파일(`create_new` + `sync_all`)에 정규 UTF-8(`\n`) 바이트를 기록한 뒤 원자적으로 교체(`rename`)해 치유합니다(기존 파이썬 호환 모드의 CRLF 무재기록·비-UTF-8 `UnicodeDecodeError` 동작에서 `#1018` 바이트 완전 일치·치유 규약으로 전환). 커널 원본 읽기는 텍스트 정규화를 유지합니다.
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

## 검사 Lean 과 샤드 (`klaw-emit checks`, `klaw-emit shards`)

### 옮긴 것

| 파이썬 | Rust (`src/checks.rs`) |
|---|---|
| `ksemcheck.emit_checks(conflicts, certs, qconf, typing, out, write_if_changed, res_pairs, fines, farkas)` | `emit_checks(input, out, mutations)` |
| 그 안의 `atom`, `actn`, `norm_lit`, `flush`, `r_conflict`, `cover_verdict`, `contra`, `r_cert`, `scale`, `r_qty`, `r_typing`, `r_fit`, `r_restrict`, `fine_auths`, `r_over`, 상한 이내(`W`) 덩어리, `r_farkas`(+ `analysis.lean_farkas`), `r_window`, `r_specialis`, `r_marker` | 같은 이름 |
| `ksemcheck.ksem_label`, `fit_atom`(`FIT_RX`), `deleg_atom`, `M`, `ATOM_CAP`, `*_WHY` 상수, `kfine.LOCAL_*`·`LEAN_CONST` | 같은 이름·상수 |
| `check_symbols.json` (원자·행위 번호표) | 같은 바이트 |
| `klawc.stage_shards` (`SHARD_MODS` = 400) | `shards(mods, out)` |

### 쓰기

```bash
klaw-emit checks --in DIR --out OUT [--mutations FILE] [--jobs N]
klaw-emit shards --mods MODS.json --out OUT
```

- `checks` 입력: `DIR/{conflicts,certs,qconf,typing,res_pairs,fines,farkas}.jsonl`. `stage_norm_checks` 가 `emit_checks` 에 넘기는
  목록 일곱 개(`farkas` = `fconf`)를 한 줄에 하나씩 `json.dumps(…, ensure_ascii=False)` 한 것(`a_full` 등을 **지우지 않은** 원래 dict).
  `certs` 의 한 줄은 `[a, b]`.
- `checks` 출력: `OUT/lean/KLawC/Checks/{W,Z,P,C,F,R,I,S,V,K,Q,T}NNNN.lean`(바뀐 것만 씀), 남은 낡은 `Checks/*.lean` 지우기,
  `OUT/check_symbols.json`(파이썬처럼 늘 다시 씀). stdout: `{"mods": [...], "certs_ok": N, "certs_skipped": M, "certs_over_cap": A, "certs_convert_failed": B, "certs_sat": S, "res_skipped": R}` (R = 인증서·효력 기한 경과라 렌더링하지 않은 해소 쌍 수; M = A + B, S 는 성공 반환에서 늘 0)
  (파이썬 반환값 `(mods, len(certs_ok), len(certs) - len(certs_ok))`). 풀이기가 `NormSatCert::Sat`(배타가 아닌 쌍)를 내면 그 `certs.jsonl` 줄 번호와 함께 오류로 끝나고 `checks` 는 실패합니다(#954). `certs_over_cap` 은 원자 상한(`ATOM_CAP`) 초과, `certs_convert_failed` 는 `from_norm_pair` 변환 실패로 건너뛴 쌍 수입니다.
- `--mutations FILE`: 파이썬 `emit_checks` 가 받은 dict 를 고치는 일(`c["lean"] = …`, 충돌의 `c["cover"] = …`)을
  `[목록 이름, 줄 번호(0부터), {키: 값}]` JSONL 로, 파이썬이 고치는 순서대로 씁니다. 목록 이름은
  `conflicts`, `qconf`, `typing`, `res_pairs`, `fines`, `farkas`. 해소 쌍이 어느 갈래(F·R·I·S·V)에도 안 들거나
  여러 갈래에 들면 조용히 버리거나 덮지 않고 오류로 끝납니다(인증서·효력 기한 경과 쌍만 건너뜀으로 셉니다).
  변이와 검사 모듈·심볼은 임시 자리에 모아 전체 성공 후에만 한 번에 확정하므로, 실패한 실행은 앞 실행의 기록을 지우지 않습니다. 확정 중간에 실패하면 옛 파일 조합으로 되돌리고, 강제 종료로 남은 스테이징 고아는 다음 실행 시작 때 치웁니다.
- `shards` 입력: `b.mods` 를 JSON 배열로 쓴 파일. 출력: `OUT/lean/KLawC/Shards/SNNN.lean`, `OUT/lean/KLawC.lean`, 낡은 샤드 지우기.
  stdout: 샤드 모듈 이름 배열.

파이썬 쪽 통합(다른 작업)은 `stage_norm_checks` 의 `S.emit_checks(...)` 줄을 다음으로 바꾸면 됩니다:

```python
names = ("conflicts", "certs", "qconf", "typing", "res_pairs", "fines", "farkas")
lists = dict(zip(names, (conflicts, certs, qconf, typing, res_pairs, fines, fconf)))
d = b.path("emit_checks_in"); os.makedirs(d, exist_ok=True)
for n, rows in lists.items():
    with open(os.path.join(d, n + ".jsonl"), "w", encoding="utf-8") as fo:
        for r in rows:
            fo.write(json.dumps(r, ensure_ascii=False) + "\n")
mut = os.path.join(d, "mutations.jsonl")
r = subprocess.run([BIN, "checks", "--in", d, "--out", b.out, "--mutations", mut, "--jobs", str(b.jobs or 0)],
                   capture_output=True, text=True, check=True)
res = json.loads(r.stdout)
with open(mut, encoding="utf-8") as f:
    for line in f:
        n, i, kv = json.loads(line)
        lists[n][i].update(kv)
ms, nc, nskip = res["mods"], res["certs_ok"], res["certs_skipped"]
```

`stage_shards` 는 `json.dump(b.mods, …)` 한 파일로 `BIN shards --mods F --out b.out` 을 부르고 요약 한 줄을 찍으면 됩니다.

### 견주기

```bash
python3 rust/klaw-emit/compare_checks.py tests/samples/sample_checks          # 견본 (문장층 포함 파이프라인)
python3 rust/klaw-emit/compare_checks.py --synthetic                          # 손으로 만든 극단 입력
python3 rust/klaw-emit/compare_checks.py SNAP/law/body@40 SNAP/admrul/body@40 # 말뭉치 표본 (DIR@N: N개마다 하나)
python3 rust/klaw-emit/compare_checks.py --files LIST                         # 경로 목록 (같은 법령 가족을 모을 때)
python3 rust/klaw-emit/compare_checks.py --bench-py DUMPDIR OUT               # 파이썬 emit_checks 만 (시간·RSS)
```

`compare_checks.py` 는 파이프라인을 shards 앞까지(sem, norm_checks 포함) 돌리고, `emit_checks` 를 감싸 받은 인자를 깊은 사본으로
붙잡습니다. 파이썬은 그 사본(메모리 안의 원래 형: 튜플 등)으로, Rust 는 그것을 쓴 JSONL 로 돌립니다. 견주는 것:

1. 새 디렉터리: `Checks/*.lean`·`check_symbols.json` 바이트, 반환값, 고친 목록 여섯 개(파이썬이 고친 dict 의 `json.dumps` 와
   Rust 변경을 JSON 에 적용한 것: 키 순서까지).
2. 무변경 재실행(교차): `.lean` 은 하나도 다시 쓰지 않고 `check_symbols.json` 만 다시 쓴다(둘 다).
3. 같은 손질(남는 `Z9999.lean`, `.lean` 이 아닌 파일, 한 파일 내용 바꿈, 한 파일 CRLF) 뒤 같은 파일만 다시 쓰고 지운다.
4. 목록마다 850개 넘게 되풀이한 입력(덩어리 여러 개, 원자·행위 번호가 이어짐), 그 뒤 원래 입력으로 다시(남는 덩어리 지우기).
5. `stage_shards`: 파이프라인의 `b.mods`, 빈 목록, 합성 목록(1000개 사이에 `KLawC.Core`·`KLawC.Theories`)에서 새 트리·무변경·손질.

`--synthetic` 은 contra·cond_exc·exc_cond·자기 모순(조건, 예외) 인증서, 원자 13개(건너뜀)와 12개, 부정 표지가 0/1 정수인 조건,
`True` 와 `1` 이 같은 원자가 되는 경우, 음수·10^20 이 넘는 조 번호와 항·호, 주석 토큰·제어 문자·200자 넘는 본문과 이모지(코드포인트 자르기),
한 해소 쌍이 F·S·V 갈래에 함께 드는 경우, 위임 원자와 원자 None, 지방자치법 상한 상수 세 개, `unit` 있음·None,
음수 분모·`hi` 가 None·`[]` 인 구간, 구간 증인 None, 상한과 같은 금액, 이미 `lean` 키가 있는 dict 를 넣었습니다.

### 견준 결과

항목 수는 파이프라인이 넘긴 원래 입력(base) 기준입니다. 경우마다 4)의 850개 넘게 늘린 입력과 5)의 샤드 세 가지도 함께 견줍니다.

| 입력 | 법령 | conflicts | certs | qconf | typing | res_pairs | fines | farkas | cases | mismatches |
|---|---|---|---|---|---|---|---|---|---|---|
| `tests/samples/sample` | 4 | 2 | 1 | 1 | 0 | 1 | 0 | 0 | 83 | 0 |
| `tests/samples/sample_admrul` | 1 | 0 | 0 | 0 | 4 | 0 | 0 | 0 | 65 | 0 |
| `tests/samples/sample_checks` | 2 | 0 | 0 | 0 | 1 | 6 | 1 | 0 | 99 | 0 |
| `tests/samples/sample_ext` | 5 | 5 | 0 | 0 | 0 | 0 | 5 | 1 | 86 | 0 |
| `tests/samples/{sample_tax, equiv, sample_detc}` | 5, 3, 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 56씩 | 0 |
| `--synthetic` | | 4 | 9 | 2 | 2 | 8 | 5 | 1 | 111 | 0 |
| 2026-12-09 스냅샷 `law@40` + `admrul@40` | 750 | 3 | 0 | 0 | 1831 | 44 | 0 | 0 | 102 | 0 |
| 같은 스냅샷 `law@12` + `admrul@60` + `ordin@400` | 1283 | 3 | 0 | 0 | 2266 | 115 | 127 | 0 | 121 | 0 |
| 법령명에 건축·도로·식품·의료·소방이 든 법령 전부 (`--files`) | 269 | 6 | 0 | 0 | 314 | 49 | 1131 | 0 | 101 | 0 |
| 법령명에 공무원·주택·조세·관세·지방세·국세·소득세·교육이 든 법령 전부 | 447 | 3 | 0 | 0 | 638 | 112 | 804 | 0 | 115 | 0 |

말뭉치 표본에서는 무모순 인증서·수치 불일치·Farkas 가 나오지 않았습니다. 그 갈래는 견본과 `--synthetic` 으로만 견줬습니다.
파이프라인 한 번의 최대 RSS 는 0.87~1.26 GB 입니다(문장층 포함, jobs 2).

### 잰 값

말뭉치의 검사 결과가 작아서, 표본(`law@40`+`admrul@40`)과 `--synthetic` 입력을 목록마다 2만 개 넘게 되풀이한 덤프
(JSONL 137 MB, 14만 줄, 결과 Lean 모듈 349개)로 쟀습니다. 두 도구가 쓴 트리는 바이트까지 같습니다.

| | 시간 | 최대 RSS |
|---|---|---|
| 파이썬 `emit_checks` 만 (목록이 이미 메모리에 있을 때) | 1.3~1.5 s | (파이프라인 프로세스 안) |
| 파이썬 JSONL 읽기 + `emit_checks` (`--bench-py`) | 5.2~5.4 s (읽기 3.4 s) | 630 MB |
| Rust `checks`, jobs 1 (JSONL 읽기 포함, 처음 쓰기·무변경) | 2.3 s | 22 MB |
| Rust `checks`, jobs 2 | 2.0 s | 24 MB |
| Rust `checks`, jobs 4 | 1.7 s | |

Rust 는 목록을 1024줄 창으로만 들고 있어 메모리는 작지만, 시간은 파이썬 `emit_checks` 본체와 비슷하거나 느립니다:
원자 번호 때문에 콜백이 차례로 돌아야 하고 JSON 해석(해소 쌍은 갈래 고르기 1번 + 갈래마다 고른 줄만 다시)이 시간의 대부분입니다.
`KLAW_EMIT_TIMING=1` 이면 갈래마다 걸린 시간을 stderr 에 찍습니다. 지금 파이프라인에서는 파이썬이 같은 목록을 계속 들고 있으므로
(`conflicts.jsonl` 등을 쓰는 데도 씀) `checks` 로 바꿔도 메모리·시간 이득은 없습니다. 앞 단계(`run_checks`)를 옮겨 그 출력을
JSONL 로 곧바로 이어 받을 때 쓸모가 생깁니다. `shards` 는 모듈 이름만 다루므로 잴 만한 시간이 없습니다.

### 맞춘 파이썬 의미 (함정)

- **원자·행위 번호**: `setdefault` 순서가 곧 번호입니다. 파이썬이 부르는 순서를 그대로 따릅니다: 인증서 고르기(조건 a·b, 예외 a·b),
  `W`, `Z`, `P`, `C`(증인 원자 → `norm_lit` a·b: 조건 → 예외 → 행위), `F`(적합·위임 원자 먼저), `R`(`"Q:"+x`), `I`, `S`, `V`, `K`, `Q`, `T`.
  키는 파이썬 hash/eq(`True == 1`, 첫 값을 남김). 그래서 목록은 줄 단위로 읽되 콜백은 입력 순서대로 하나씩 돌고, JSON 해석만 1024줄씩 병렬로 합니다.
- **`contra`·`cover_verdict` 의 집합**: `tuple(c)` 는 원소의 hash/eq 로, `(x, not s)` 의 `not s` 는 bool 이라 정수 0/1 표지와도 같습니다.
- **`ksem_label`**: `100_000_000` 이상 섹션 코드(`1..=20`, `주문`..`전문` — `이유`·`전문` 포함)는 섹션 라벨(`{sec}[ {n}][ 문단 {para}][ 제N호[의M]]`)로 표기하고, 일반 조 코드는 `art // 1000`, `art % 1000` 가지번호, 음수 조·호 번호 오류, 호 가지번호 표기를 유지합니다.
- **`text[:200]`, `[:120]`**: 코드포인트 단위. `lean_doc` 은 None·빈 값이면 빈 문자열.
- **`FIT_RX`**: 파이썬 `\s` 는 `str.isspace()`(유니코드 White_Space + U+001C..U+001F)라 `[\s\x1C-\x1F]` 로 씁니다. 참거짓만 씁니다.
- **`scale`**: `int(Fraction(*lo) * lcm(*dens))` 는 0 쪽 버림, `math.lcm` 은 절댓값. `Fraction(*[])` = 0, 분모 0 은 오류.
  i128 을 넘으면 오류로 멈춥니다(파이썬은 크기 제한 없음: 실데이터에서 나오지 않음).
- **`hi is None` 과 참거짓**: 분모 목록은 `if x`(참거짓), 구간 끝은 `is None` 으로 가립니다(`[]` 이면 0).
- **`fine_auths`**: `auths` 가 없으면 `[cap]`, 있으면 비어 있지 않은 정수 목록이고 `cap` 이 그 최댓값과 같아야 합니다. 상한 값 → `Local.*` 상수 치환은 출처·값·단위가 유일하게 맞을 때만 합니다(#889): `auth_srcs` 에 그 출처가 있고 그 값이 `auths` 에 있으며, `cited`·`basis-law`(값이 정해지지 않은 출처)가 함께 있지 않고, `unit` 이 `배`면 배수 상수(`Local.evasionTimes`)만, `원`(키 없음 포함)이면 원 상수만 바꿉니다. `unit` 이 미상(null·모르는 표기)이면 치환하지 않고 숫자를 그대로 씁니다. `auth_srcs` 는 생산자가 내는 출처(지역 상수 셋·`cited`·`basis-law`)만 받고 모르는 이름은 오류입니다.
  `unit` 은 키가 없을 때만 `원`(None 이면 `None`).
- **`check_symbols.json`**: `json.dump` 기본 구분자, 정수 키는 `"0"`, 내용과 무관하게 늘 다시 씀(같은 inode 에 덮어씀).
- **덩어리 이름**: `{prefix}{start // 400:04d}`, 비면 파일을 쓰지 않고, 남은 `.lean` 은 지웁니다(디렉터리면 무시).
- **`stage_shards`**: `max(len(rest), 1)` 이라 모듈이 없어도 `S000` 하나. 코어 두 모듈은 순서·중복 그대로 모든 샤드 앞에.
- 메모리 안 파이썬 값과 JSON 의 차이: 튜플은 JSON 에서 목록이 됩니다. 생성 코드에 튜플의 `repr` 이 들어가는 자리는 없습니다
  (`auths`·원자 목록은 `sorted` 의 목록). 견주기가 메모리 안의 원래 값으로 파이썬을 돌리므로 이 가정도 함께 확인됩니다.

## 옮기지 않은 것 (뒤에 할 일)

- `ktax.run`, `kequiv.run`, `kcap.run`, `kmirror.run` (`stage_tables`): 분석과 Lean 쓰기(`write_if_changed` 를 받아 씀)가 섞여 있습니다.
- 파이썬 `stage_emit`·`stage_norm_checks`·`stage_shards` 에서 이 바이너리를 부르는 통합.
- `run_checks`(규범 충돌 찾기)와 `kfine.check_fines`: `emit_checks` 의 입력을 만드는 쪽. 이것이 Rust 로 오기 전에는
  파이썬이 목록을 들고 있어야 하므로(`conflicts.jsonl` 등을 쓰는 데도 씀) `checks` 의 메모리 이득은 없고, JSONL 을 쓰는 비용만 늡니다.
