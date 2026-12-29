# klaw-build — 순수 Rust 파이프라인 구동기 (#180)

> [!NOTE]
> 이 저장소에서 Python 파이프라인(`ksem/*.py`, `klaw_build_py.py`, `scripts/compare_build.py`, `tests/test_rust_pipeline.py`)은 퇴역했습니다.
> 현재 이 크레이트는 `crates/klaw-build`에 있으며, `cargo build --release -p klaw-build`로 빌드합니다.
> 아래의 Python 비교 기록과 경로(`ksem/klawc.py`, `rust/klaw-build/`)는 이관 당시(`#180`)의 설계·동등성 근거를 보존한 역사 설명입니다.
> 현행 바이너리 CLI 도움말과 인자 파서는 호환성을 위해 `--python`, `--ksem`, `--doc`, `--trty`, `--parse-cache`, `--parse-cache-readonly`, `--files-sha` 플래그를 계속 수용합니다(`src/main.rs`).

`python3 ksem/klawc.py all …` 을 `KLAW_RUST=all` 로 돌린 것과 같은 출력을 내던 설계에서 출발한 순수 Rust 실행 파일입니다.
단계 함수는 분할 저장소(`klaw-ingest`, `klaw-parser`, `klaw-verify`)에서 빌드된 실행 파일들이 맡고 있으며, 이 크레이트가 그 사이의 DAG 실행과 캐시를 오케스트레이션합니다.
목표는 메모리: 파이썬 구동기는 모든 법령(`b.laws`), 파싱 캐시, 인용, 유형 검사 행 등을 주 프로세스에 올려
전체 빌드에서 주 프로세스가 8 GB(법률+행정규칙)·12 GB(자치법규)까지 컸습니다. 이 구동기는 법령을 한 번에 하나씩만 읽습니다.

결정적 코드만 씁니다. 파이프라인에 LLM 은 없습니다.

## 옮긴 것 (`ksem/klawc.py`)

| 파이썬 | 여기 |
|---|---|
| `make_parser`, `_ymd` | `parse_args`, `ymd` (`--x=v` 꼴도 받음) |
| `Build.__init__`, `_xml_files`, `path_date`, `args_sig` | `Build::new`, `xml_files`, `path_date` |
| `run_build`, `STAGES`, `build_stages.json`, `kmem.snapshot`·`Sampler`·`cgroup_limit` | `run_build`, `STAGES`, `src/kmem.rs` (같은 이름·차례, 단계마다 메모리·`running`, 임시 디렉터리 `OUT/.rust-*` 지움) |
| `stage_prepare`, `_outputs_ready` | 같음 (명사구 층 꺼짐 경고 포함) |
| `stage_fast_unchanged`, `_sha256_many` | 같음: 인자 서명이 같고 원문 sha256 이 모두 같으면 멈춤 |
| `stage_parse`, `_load_parse_cache`·`_save_parse_cache`, `skeleton`, `--part` 가족 해시, 기준일 뒤 조의 `future` | `stage_parse` (아래 "파싱 캐시") |
| `stage_resolve`, `_resolve_rust` (준용 → refs 줄 번호), `cur_state` | `stage_resolve` (refs 를 한 줄씩 읽어 건수·간선만) |
| `stage_incremental`, `analysis.remembered_set` | `stage_incremental` |
| `stage_check`, `_check_rust`, `summary.json` | `stage_check` (faults.jsonl 을 한 줄씩 세어 집계) |
| `stage_emit` | `stage_emit` (klaw-emit) |
| `stage_tables`, `_tables_rust` | `stage_tables` (klaw-tables run·amend, klaw-num caps) |
| `stage_sem`, `_sem_rust`, `_print_sem` | `stage_sem` (libkiwi 가 있으면 klaw-sem 한 번, 없으면 두 번이고 사이에 명사구 표는 파이썬 조각) |
| `stage_norm_checks`, `_norm_checks_rust`, `_fines`, `ksemcheck.pair_label` | `stage_norm_checks` (klaw-norm, klaw-num fines, klaw-emit penalty·checks) |
| `stage_shards`, `stage_state` | 같음 (state.json 은 흘려 씀) |

`sem` 단계는 `KLAW_RUST=all` 의 파이썬(ksem-front + klaw-rec 를 부르는 `run_sem`)이 아니라 `KLAW_RUST=all,sem` 의 길(klaw-sem)을
탑니다. `run_sem`·`delegation_chains`·`propagate_junyong` 은 파이썬에서 법령 전체를 들고 돌기 때문입니다. 두 길의 출력은 같고
(`tests/test_rust_pipeline.py`), 로그는 `Rust` 가 든 줄만 다릅니다.

### 아직 파이썬인 조각 (`klaw_build_py.py`)

구동기가 작은 파이썬 프로세스로 부르고, 그 조각이 쓰는 입력만 파일로 넘깁니다. Rust 판이 생기면 구동기의 함수 하나만 바꿉니다.

| 조각 | 구동기 함수 | 입력 | 바꿀 Rust 판 |
|---|---|---|---|
| `probe` | `env_setup` | 없음 | 판 번호(`_PIPELINE_VER`, `_PARSE_CACHE_VER`, `ksemcheck.VERSION`, 레코드 캐시 `rec_ver_json`), kiwipiepy·orjson 여부, libkiwi 인자(`rust_knp`), `GROUP_SCHEMA`, `LEAN_SRC` |
| `parse-err` | `stage_parse` | klaw-xml 이 오류를 낸 파일 목록 | 오류 문구가 `summary.json` 에 그대로 남아 파이썬으로 다시 읽음(`_parse_xml_rust` 와 같음) |
| `knp` | `knp_table` | laws.jsonl 을 한 줄씩, klaw-sem 이 모은 주어 글, 다시 분석할 법령 목록 | libkiwi 를 못 쓸 때만: kiwipiepy 로 명사구 표 (`ksemcheck.sem_caches_rust` 를 법령 목록 없이 돌게 고친 것) |

레코드 캐시(법령별 `sem/_rec/<법령>.pkl` 과 색인 `sem/_rec_index.pkl`, #186)는 파이썬 조각이 아니라 klaw-sem `--rec-ver` 가
한 법령씩 쓰고 읽습니다(색인만 쥠). 옛 `_rec_cache.pkl` 은 지웁니다.

명사구 캐시 `sem/_knp_cache.pkl` 에 새 템플릿을 더하는 일(`ksemcheck.knp_cache_add`)은 `src/knpcache.rs` 가 합니다. 옛 피클을 두 번
흘려 읽습니다. 처음에는 바깥 dict 의 열쇠 자리에 메모(`BINGET`)로 오는 번호만 고르고, 두 번째에는 연산을 새 파일로 그대로
옮기며(FRAME 연산만 뺌) 열쇠만 모읍니다. 그 뒤 옛 캐시와 앞 줄에 없는 템플릿을 같은 dict 에 `SETITEMS` 로 덧붙이고 닫습니다.
값은 만들지 않으므로 쥐는 것은 열쇠 집합뿐입니다. 판이 다르거나 피클이 아니거나 끝이 잘렸으면(파이썬 `pickle.load` 가 실패하는 경우)
새 템플릿만으로 새로 쓰고, 이 판독기가 모르는 연산은 오류로 멈춥니다(조용히 지우지 않음). 더할 것이 없으면 파일을 건드리지 않습니다.
`klaw-build knp-add CACHE TEMPLATES KIWI_VERSION KNP_HASH` 로 따로 돌릴 수 있습니다. 통째 읽기가 남은 곳은 libkiwi 를 못 쓸 때의
`knp` 조각(kiwipiepy 분석에 캐시가 필요함)뿐입니다.

## 쓰기

```bash
cargo build --release -p klaw-build
target/release/klaw-build all --raw RAW --out OUT [--doc KIND] [--no-lean] [--no-sem] [--jobs JOBS] \
    [--context CONTEXT] [--incremental] [--part PART] [--detc DETC] [--prec PREC] [--trty TRTY] [--date DATE] \
    [--python PY] [--ksem DIR] [--parse-cache FILE] [--parse-cache-readonly] [--files-sha FILE]
```

- 외부 단계 실행 파일(`klaw-xml`, `klaw-resolve`, `klaw-check`, `klaw-emit`, `klaw-tables`, `klaw-num`, `klaw-rec`, `klaw-norm`, `klaw-sem` 등)은 같은 바이너리 디렉터리 또는 `KLAW_RUST_ROOT`에서 찾습니다.
- `--doc KIND` 단일 실행도 `full`과 같은 문서군별 기본값을 적용합니다. 보조 문서군(영문법령·관계·용어·목록)과 `eflaw_history`는 `--no-sem`을 주지 않아도 의미 단계가 꺼집니다(klaw-verify#20).
- 빌드 출력 비교는 `klaw-tools compare-build OLD_OUT NEW_OUT`를 사용합니다.

## 시효 표시 계약 (`future`·`expired`, klaw-verify#20)

- 조 `future`는 실제 달력 날짜인 시행일이 기준일보다 뒤일 때만 붙는다. `9999` 자리표시·없는 날짜는
  시행 전으로 단정하지 않으며, 조 시행일이 없거나 무효·자리표시면 법령 시행일을 전파한다.
  유효한 조 시행일이 있으면 그 값이 우선한다. 기준일이 없으면 옛 `future` 표시는 지운다.
- `expired`는 `expiry`가 있고 기준일이 있을 때 검사 결과로 항상 남는다(지난 기한이 없으면
  `passed=false` 행 또는 빈 배열). 키 부재는 미검사다. `expiry.targets` 좌표
  (`art`·`para`·`item`)가 없거나 모양이 어긋나면 0으로 접지 않고 오류로 멈춘다.
  좌표는 소비자(`expired` 행 파서)와 같은 i64 범위 계약이며, 초과 좌표도 침묵 접힘이
  아니라 명시 오류다.

## 파싱 캐시 (`_parse_cache.pkl`)

`scripts/compare_build.py` 는 이 피클의 내용을 견주므로 파이썬과 같은 내용을 씁니다. 파이썬과 Rust 가 같은 OUT 을 이어 써도 됩니다.

- 읽기(`src/pickle.rs`): 두 번 훑습니다. 처음에는 형식만 보고 `BINGET` 으로 다시 불리는 메모 번호를 모으고, 두 번째에는 바깥 dict 를
  `SETITEMS` 묶음(1000개)마다 콜백으로 넘기고 버리며 그 메모만 들고 있습니다. 항목마다 지금 파일과 sha256 이 같으면 법령을 꺼내
  임시 파일에 쓰고(파일 번호 → 자리), 새 캐시 파일에 그 항목을 바로 씁니다.
- 판이 다르거나 읽지 못하면 빈 캐시(파이썬 `pickle.load` 실패와 같게). 문맥으로 원하는데 전체 AST 만 있으면 `skeleton` 으로 만듭니다.
- 쓰기: 프로토콜 4 연산(FRAME·메모 없음). 튜플 자리(`fine_text.paras` 짝, `add_signals` 짝, 항목 4-튜플)는 파이썬과 같게 튜플.
  새로 읽은 법령은 파일 차례(파이썬 두 번째 고리)대로 넣고, 같은 sha 가 여러 번 나오면 마지막까지 그 항목만 들고 있습니다.
  이전 항목은 지우지 않습니다(파이썬과 같음). 바뀐 것이 없으면 쓰지 않습니다.
- 큰 정수(`LONG1`·`LONG4`)는 10진 글 ↔ 2의 보수 바이트로 옮깁니다(조문 번호가 i64 를 넘을 수 있음).

## 영속 캐시 (`--cache-dir` / `KLAW_CACHE_DIR`)

출력 디렉터리가 매 실행 새로 만들어져도 캐시 성격인 것은 출력 밖에 남습니다(#387, #942).

- 파싱 캐시 `parse_v_<판>.pkl`, `sem/` 심볼릭 링크 `sem_v_<판>`, `lean/.lake` 심볼릭 링크 `lake_v_<툴체인 해시>` 를 캐시 디렉터리에 두고, 판별 항목은 최신 2개만 남깁니다.
- `state.json` 은 단계 끝에서 캐시에 복사 보존하고, 다음 실행 출력에 없을 때만 복원합니다. 산출물 자체는 복원하지 않으므로 `fast_unchanged` 는 산출물이 실재하고 `args_sig`·파일 해시가 맞을 때만 멈춥니다.
- 이미 실제 경로인 `sem/`·`lean/.lake` 는 덮어쓰지 않고 경고만 남깁니다. `--no-lean` 이면 `lean/` 을 만들지 않습니다.

### 단계별 체크포인트(`stage_ckpt`) 기록 실패 정책 및 스킵 시간 실측 (#1032, #1159)

- **최적화 계층 기록 실패 정책 통일 (`KLAW_STRICT_STAGE_CKPT`)**:
  - 기본 모드(`KLAW_STRICT_STAGE_CKPT=0` 또는 미설정): 단계 실행 성공 직후 체크포인트 블롭 기록(`record_stage_after_exec`)이나 매니페스트 기록(`flush_manifest_after_stage` 및 최종 `flush_manifest_with_policy`)에 쓰기·잠금 실패가 발생하더라도 이미 완료된 본 빌드를 실패시키지 않고 `[주의]` 경고를 남긴 뒤 계속 진행합니다. 기록에 실패한 단계는 매니페스트 병합 시 `prev.stages`에서 명시적으로 제거(매니페스트 쓰기 자체가 실패한 경우에도 잠금 없는 공유 파일 삭제 없이 다음 실행의 입력·서명·산출물 SHA-256 대조로 불일치 레코드를 거부)하여 다음 실행에서 낡은 레코드로 스킵되는 과소무효화를 차단합니다.
  - 엄격 모드(`KLAW_STRICT_STAGE_CKPT=1`/`true`/`yes`/`on`): 단계 체크포인트 기록 실패와 단계별·최종 매니페스트 flush 실패 모두 즉시 비영(non-zero) 오류로 빌드를 중단합니다. 해석할 수 없는 비어 있지 않은 값(예: `2`, `01`, `strict`)은 경고 후 엄격 모드로 간주합니다(fail-closed, `#1170`).
- **병렬 `--cache-sig` 프로브 및 0초 스킵 대표 코퍼스 실측 (`corpus-law` 표본: 법률 191건 + 행정규칙 411건 = 602 XML, 61.73 MiB, `--date 20261218 --incremental --no-lean --jobs 2`)**:
  - **표본 출처**: 아래 "견준 결과"의 `corpus-law` 정의(법률 30번째마다 · 행정규칙 60번째마다 stride 추출)와 같은 방식으로 2026-12-18 시점 코퍼스 스냅샷에서 뽑은 법률 191건 + 행정규칙 411건 = 602 XML(`61.73 MiB`)입니다. 2026-12-09 스냅샷의 같은 규칙 표본(`188 + 407 = 595`건)보다 7건 많은 것은 스냅샷 시점 차이입니다. 원문 XML 스냅샷은 저장소에 커밋하지 않으므로(공개 저장소 원문 덤프 금지) 수치를 재현하려면 같은 시점의 코퍼스 스냅샷이 필요합니다.
  - **단계 스킵 범위**: `warm_stage_by_stage_0s_skip`은 `fast_unchanged`를 우회한 경로로, 0초 스킵 대상은 `parse`~`shards` 9개 단계이며 `state` 단계는 스킵하지 않고 실행합니다. `required_active_stages()`는 `state`를 포함한 10개 단계 레코드를 요구하므로 `verify_fast_unchanged_guard`는 `state` 레코드까지 검증합니다.

| 실행 경로 | 총 소요 시간 | 콜드 대비 단축 | `bin_sigs_probe_ms` (11개 바이너리) | 동작 요약 |
|---|---:|---:|---:|---|
| `cold_build` | `44.18 s` (`44,181.9 ms`) | 기준 (1.0×) | `237.07 ms` (콜드 기동) | 12개 단계 전체 실행 (`out/` `53.20 MiB`, `cache/` `223.21 MiB`) |
| `warm_fast_unchanged` | `0.34 s` (`342.4 ms`) | **129.1×** | `17.56 ms` | 기본 `mtime+size` 입력 게이트 + 산출물·체크포인트 무결성 확인 후 `fast_unchanged` 조기 종료 |
| `warm_verify_input_sha` (`--verify-input-sha`) | `0.37 s` (`366.5 ms`) | **120.6×** | `16.86 ms` | 602개 원문 XML(`61.73 MiB`) 전 바이트 SHA-256 해싱 강제(`+24.1 ms`) 후 `fast_unchanged` 조기 종료 |
| `warm_stage_by_stage_0s_skip` | `0.50 s` (`501.3 ms`) | **88.1×** | `17.82 ms` | `fast_unchanged` 우회 후 9개 단계(`parse`~`shards`) 산출물·블롭 SHA-256 전수 검증 기반 0초 스킵 |

  - 11개 외부 단계 바이너리(`klaw-xml`~`klaw-store`) `--cache-sig` 병렬 프로브는 웜 페이지 캐시에서 `16.9~17.8 ms`(순차 실행 `12.3 ms`와 동급), 콜드 페이지 캐시 첫 기동에서도 `237.1 ms`(전체 콜드 빌드의 `0.54%`)로 상한이 묶입니다. 기동 시 입력·산출물 해시 검증과 프로브 합계(`0.34~0.50 s`)는 콜드 빌드(`44.18 s`) 대비 약 `0.8~1.1%`에 불과하여 코퍼스 규모에서도 약 `43.7 s`의 스킵 이득이 유지됩니다.

## 맞춘 파이썬 의미 (함정)

- JSON 꼴: `json.dumps(ensure_ascii=False)`(구분자 `, `·`: `), `indent=1`. serde_json 은 `preserve_order`(dict 차례)와
  `arbitrary_precision`(받은 수 글을 그대로 다시 씀). 새로 만드는 실수(`build_stages.json` 초)는 파이썬 `repr` 꼴(`1e-05`, `1e+16`).
- `r.update(kv)`: 있는 열쇠는 자리를 지키고 새 열쇠는 끝에. 고침이 없는 줄도 `dump_jsonl` 처럼 다시 씀(typing·fines·penalty).
- 결함 집계 `faults` 는 처음 나온 차례, 로그는 `(grade, kind)` 정렬. 그룹 큰 순 셋은 `(-members, 줄 번호)` 안정 정렬.
- `--date` 의 `\D` 지우기, 시행일의 숫자만 남기기는 유니코드 10진 숫자(`isdecimal`) 기준(`klaw_xml::py`).
- `glob("**/*.xml")`: 숨은 이름(`.`)을 건너뛰고 디렉터리 심볼릭 링크를 따라감. 디렉터리마다 정렬.
- `state.json`·`incremental.json` 은 `json.dump(ensure_ascii=False)` 꼴. `files_sha256` 은 해석 실패나 ID 중복이 있으면 `null`.
- `os.cpu_count()` 대신 `available_parallelism`(작업 수 기본값에만 쓰이고 출력에는 영향 없음).

## 견주기

```bash
python3 rust/klaw-build/compare.py samples incremental kbuild corpus-law corpus-ordin --jobs 2 [--keep DIR]
```

빌드마다 순수 파이썬(`klawc.py all`), 파이썬+`KLAW_RUST=all`(sem_rec 길), 파이썬+`KLAW_RUST=all,sem`(klaw-sem 길), `klaw-build` 를 돌려 `scripts/compare_build.py` 로 견주고
(앞의 셋 모두와 SAME 이어야 함), 로그에서 `Rust` 가 든 줄과 시간 `(n초)` 줄을 빼고 순수 파이썬과 같아야 합니다.
프로세스 나무를 0.1초마다 훑어 프로세스별 최대 RSS(VmHWM)를 모읍니다.

## 견준 결과 (2026-12-09 스냅샷, `--jobs 2`, `MemoryMax=3G`)

모두 SAME(순수 파이썬, `KLAW_RUST=all`, `KLAW_RUST=all,sem` 셋 모두와), 로그도 같음. 명사구 층은 libkiwi 0.25.0(`KLAW_KIWI_LIB`);
`KLAW_KIWI=0`(kiwipiepy 표로 돌아가는 길)은 `incremental` 묶음과 견본 하나로 따로 돌려 같음.

| 묶음 | 경우 | 어긋남 |
|---|---:|---:|
| `samples`: 견본 8개 × (Lean, `--no-lean`) + 해석 실패·ID 중복, `--part 0/2`, 캐시 있는 OUT 에 다시, 파이썬↔Rust 가 서로의 OUT(파싱·sem·레코드 캐시) 이어 쓰기(옛 `_rec_cache.pkl` 을 넣어 두고 지워지는지), 전체로 캐시된 파일을 문맥으로 | 75 | 0 |
| `incremental`: 처음 / 바뀐 것 없음(둘 다 `fast_unchanged` 에서 멈춤) / 법령 하나 고침(증분 길, 레코드 색인 재사용) | 9 | 0 |
| `incremental`, `KLAW_KIWI=0` | 9 | 0 |
| `kbuild`: 가짜 스냅샷에 `kbuild.py full`, `KLAW_DRIVER=python`·`rust`, 두 번째는 `fast_unchanged` | 6 | 0 |
| `corpus-law`: law 30번째마다 188 + admrul 60번째마다 407, Lean·`--no-lean` | 6 | 0 |
| `corpus-ordin`: ordin 300번째마다 542 + 문맥 law 전체 5640, `--no-lean` | 3 | 0 |

프로세스별 최대 RSS(VmHWM, 0.1초마다 훑음)와 시간. 공용 서버에서 잼(시간은 ±10 s).

| 입력 | 구동 | 시간 | 구동 프로세스 | 가장 큰 프로세스 | 합 |
|---|---|---:|---:|---:|---:|
| law+admrul, `--no-lean` | 파이썬 | 54.7 s | 769 MB | 872 MB | 4331 MB |
| | `KLAW_RUST=all` | 44.8 s | 818 MB | 818 MB | 2030 MB |
| | `KLAW_RUST=all,sem` | 43.0 s | 346 MB | 659 MB (klaw-sem) | 1350 MB |
| | klaw-build | 37.5 s | 15 MB | 646 MB (klaw-sem) | 1089 MB |
| law+admrul, Lean | 파이썬 | 57.9 s | 768 MB | 875 MB | 4339 MB |
| | `KLAW_RUST=all` | 46.0 s | 818 MB | 818 MB | 2053 MB |
| | `KLAW_RUST=all,sem` | 40.0 s | 346 MB | 658 MB (klaw-sem) | 1236 MB |
| | klaw-build | 41.6 s | 16 MB | 657 MB (klaw-sem) | 1175 MB |
| ordin + law 문맥, `--no-lean` | 파이썬 | 45.7 s | 833 MB | 1373 MB | 6217 MB |
| | `KLAW_RUST=all` | 37.3 s | 704 MB | 704 MB | 2856 MB |
| | `KLAW_RUST=all,sem` | 36.3 s | 704 MB | 704 MB | 1817 MB |
| | klaw-build | 33.1 s | 22 MB | 573 MB (klaw-sem) | 1262 MB |

klaw-build 의 sem 단계(law+admrul Lean, `build_stages.json` 의 `mem`): 37.6 s, 구동기와 자손 PSS 합 최고 665 MB, 그 가운데
klaw-sem 이 고유 654 MB 입니다(같은 입력 순수 파이썬 run_sem 은 PSS 합 1327 MB). klaw-sem 의 대부분은 libkiwi 모델이고
(모델 없이 돌던 klaw-sem 은 67~127 MB), 레코드 캐시는 색인(법령마다 해시·문맥 서명)만 쥡니다. 다른 프로세스: (이때는 파이썬 `knp-save`
205 MB, 지금은 구동기 안의 `knpcache.rs`), klaw-check 150 MB, klaw-num 140 MB, 나머지 50 MB 아래.
(`build_stages.json` 의 `maxrss` 는 리눅스가 exec 앞 프로세스의 최고치를 이어받으므로 부른 쪽 크기가 섞일 수 있습니다.)

### 전체 빌드로 옮겨 보기

구동 프로세스가 들고 있는 것은 법령마다 요약(ID·해시·조 수, 약 200 B), 원문 파일 해시(약 200 B), 인용 간선(약 100 B),
피클 한 묶음(1000 항목), 증분일 때 이전 state.json 입니다. 표본(6182 법령)에서 15~22 MB.
전체 빌드(`mem180b` 의 build_stages.json, 순수 파이썬 구동기)의 주 프로세스 RSS 는 법률+행정규칙 8.1 GB(29512 법령, sem 단계),
자치법규 12.5 GB(167988 법령·간선 360587)였습니다. 위 크기로 셈하면 구동 프로세스는 자치법규에서 약 100 MB(+증분 때 이전
state 약 100 MB, 피클 묶음 수십 MB), 법률+행정규칙에서 30 MB 안팎입니다.

레코드 캐시: 예전에는 파이썬 조각이 `_rec_cache.pkl` 을 통째로 읽고 써서(전체 빌드 피클 1.6 GB·4.4 GB) sem 단계에서 약 5 GB·12 GB
까지 갈 수 있었습니다. 지금은 klaw-sem 이 법령 하나씩 파일로 쓰고, 쥐는 것은 색인뿐입니다(표본 595 법령에서 피클 88 KB,
자치법규 전체로 셈하면 수십 MB). klaw-sem 은 libkiwi 모델(약 0.5 GB)에 창(jobs×4 법령)과 준용 원본 법령을 더한 만큼입니다.

명사구 캐시: 전체 빌드의 `_knp_cache.pkl` 은 237 MB(law)·259 MB(ordin, 템플릿 545504개, 메모 2030만 개)입니다. 파이썬은 이것을
통째로 읽는 데만 3.0 GB(17.6 s)가 듭니다. ordin 피클 사본에 템플릿 1500줄(있는 열쇠 500, 새 열쇠 500, 같은 새 열쇠 다시 500)을
`knp-add` 로 덧붙이면 9.3 s, 최대 RSS 115 MB 이고(메모를 모두 쥐던 첫 판은 2.2 GB, 열쇠 후보만 쥔 판은 0.8 GB), 파이썬이 통째로
읽어 `_knp_templates`·`update` 한 것과 내용(정렬한 repr 의 sha256)이 같습니다(`compare.py knp-full`). 쓴 파일은 FRAME 이 빠지고
새 항목이 끝에 붙어 바이트는 다르지만 파이썬이 그대로 읽습니다.
