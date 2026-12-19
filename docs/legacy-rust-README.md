# rust/ — 파이프라인 단계의 Rust 판 (#180)

> [!NOTE]
> **역사 문서 (보존용)**: 이 문서는 저장소 분리와 Python 파이프라인 퇴역 이전(`2026-12-09` 스냅샷 기준)의 Python→Rust 이관 기록입니다.
> 현재 `ksem/*.py`, `scripts/compare_build.py`, `tests/test_rust_pipeline.py`, `rust/` 경로는 더 이상 존재하지 않으며,
> 허브 크레이트는 `crates/{klaw-build,klaw-emit,klaw-tools}`에 있고 개별 단계 크레이트는 분할 저장소(`klaw-ingest`, `klaw-parser`, `klaw-verify`, `klaw-store`)로 이관되었습니다.
> 현행 빌드·검증 절차는 루트 [`README.md`](../README.md)와 [`docs/DEVELOPER.md`](DEVELOPER.md)를 참고하세요.

크레이트마다 파이썬 단계 하나를 바이트까지 같은 출력으로 옮깁니다. 크레이트별 쓰임과 견준 결과는 각 `README.md` 에 있습니다.

| 단계 (`ksem/klawc.py`) | 크레이트 | 파이썬 |
|---|---|---|
| `parse` | `klaw-xml` | `parse_law_xml` |
| `resolve` | `klaw-resolve` | `resolve`, `annex_refs` |
| `check` | `klaw-check` | `check`, `detc_check` |
| `emit` | `klaw-emit` | `emit` |
| `tables` | `klaw-tables` + `klaw-num caps` | `ktax.run`, `kequiv.run`, `kmirror.run`, `kcap.run` (`kamend_impact.run` 은 파이썬) |
| `fines` | `klaw-num fines` | `norm_checks` 안의 `kfine.check_fines` |
| `sem_rec` | `klaw-rec` | `run_sem` 의 `law_records`, `_stats`, 샤드 쓰기 |
| `sem_front` | `ksem-front` | `sem_law` 의 문장 분석(`ksem.clean`, `analyze_text`, `analyze_item`) |
| `sem` (`all` 에 들지 않음) | `klaw-sem` (+ `klaw-rec`) | `stage_sem` 전체(sem_law·sem 캐시·레코드·coverage·위임 사슬·준용 옮기기·penalty_targets). 켜면 `sem_front`·`sem_rec` 대신 |
| (명사구 층, `sem_rec`·`sem` 안에서) | `klaw-knp` (libkiwi) | `knp.analyze` (kiwipiepy). libkiwi 가 없으면 파이썬으로 돌아감 |
| `audit` | `klaw-audit` | `kbuild.py full` 의 `source_audit.py` |
| `norm_checks` | `klaw-norm` + `klaw-emit checks` | `ksemcheck.run_checks`, `group_conflicts`, `emit_checks` |
| `shards` | `klaw-emit shards` | `stage_shards` |
| (구동기) | `klaw-build` | `klawc.py all` 의 `run_build`·`Build`·단계 사이 이음. `kbuild.py full`·`slice` 가 `KLAW_RUST=all` 이면 씀(`KLAW_DRIVER=rust`·`python`) |

## 빌드에서 쓰기 (기본값: Rust)

```bash
cargo build --manifest-path rust/Cargo.toml --release -j 2           # 워크스페이스 전체 빌드 (rust/target/release/)
python3 ksem/klawc.py all --raw … --out OUT                          # 기본으로 모든 Rust 단계 사용
python3 ksem/kbuild.py full --snap … --out OUT                       # 기본으로 klaw-build Rust 구동기 사용
KLAW_RUST=0 KLAW_DRIVER=python python3 ksem/kbuild.py full …         # 순수 파이썬으로 강제 실행
KLAW_RUST=resolve,norm_checks python3 ksem/klawc.py all …            # 고른 단계만 Rust
```

- `rust/target/release/`에 실행 파일이 빌드되어 있으면 `KLAW_RUST`·`KLAW_DRIVER`를 따로 주지 않아도 **기본으로 Rust**를 씁니다.
  `KLAW_RUST=0`(또는 `none`·빈 값 `""`)과 `KLAW_DRIVER=python`으로 순수 파이썬 실행으로 전환할 수 있습니다.
  `all` 에는 `sem` 이 들지 않습니다(`klaw-build` 구동기는 `klaw-sem`을 직접 씀). `klawc.py`에서 `klaw-sem`까지 켜려면 `KLAW_RUST=all,sem`.
- `KLAW_RUST_XML=1` 은 `parse` 의 옛 이름입니다. `1` 이 아닌 값은 `klaw-xml` 실행 파일 경로입니다.
- 실행 파일은 워크스페이스 `rust/target/release/<이름>` 을 먼저 찾고, 없으면 `rust/<크레이트>/target/release/<이름>` 에서 찾습니다. 켠 단계의 실행 파일이 없거나 이름을 모르면
  파이썬으로 돌아가지 않고 멈춥니다.
- 단계 사이에 주고받는 파일은 `OUT/.rust-*/` 에 두고 빌드가 끝나면 지웁니다.
- 새 단계를 옮기면 `klawc.RUST_STAGES` 에 (크레이트, 실행 파일)을 더하고 그 단계 함수에서 `b.rust` 를 봅니다.

`norm_checks` 는 충돌·해소 쌍을 파이썬 메모리에 올리지 않습니다. 로그와 `coverage.json` 의 건수는 `klaw-norm` 의
`check_stats.json`, 큰 그룹 셋은 `conflict_groups.jsonl` 에서 읽고, `emit_checks` 가 넣는 `lean`·`cover` 키는
`klaw-emit checks --mutations` 를 받아 파일 줄에 넣습니다. `typing` 은 문장층(파이썬 또는 `sem`), `fines` 는 `kfine.check_fines` 또는 `klaw-num fines`(단계 `fines`)가 만듭니다.

`check` 는 `klaw-check` 가 고친 인용을 다시 읽어 `b.refs` 로 삼고, 준용은 refs 안의 자리로 다시 잇습니다
(파이썬에서 준용 dict 는 refs 의 dict 와 같은 객체). `junyongCycle` 의 차례와 `law`·`art` 는 파이썬이 set 차례
(PYTHONHASHSEED)를 따르므로 실행마다 다를 수 있습니다(#206).

`sem_rec` 은 문장 분석(sem 캐시)만 파이썬 작업자(또는 `ksem-front`)가 하고, `klaw-rec` 이 레코드·통계·샤드를 냅니다.
명사구 층은 libkiwi 0.25.0 을 쓸 수 있으면(`KLAW_KIWI_LIB`, `klaw-knp/README.md`) klaw-rec 이 `klaw-knp` 로 그 자리에서
분석합니다(kiwipiepy 를 띄우지 않음). 못 쓰면 로그에 이유를 적고 예전처럼 `klaw-rec --knp-collect` 로 주어 글을 모아 파이썬이
kiwipiepy 로 분석한 `--knp` 표를 넘깁니다. 어느 쪽이든 `_knp_cache.pkl` 내용은 파이썬과 같습니다.
레코드 캐시는 파이썬 `run_sem`(#186)과 같은 법령별 파일 `sem/_rec/<법령>.pkl`(`(ver_key, sha, csig, st, recs)`)과 색인
`sem/_rec_index.pkl` 입니다. klaw-rec `--rec-dir` 이 파이썬 꼴(Counter, 규범 conds 의 튜플)로 한 법령씩 쓰므로 파이썬 빌드와
서로 이어 쓸 수 있고, 말뭉치 전체의 레코드를 쥐는 프로세스가 없습니다. 옛 단일 파일 `_rec_cache.pkl` 은 지웁니다.

`sem` 은 libkiwi 를 쓸 수 있으면 klaw-sem 을 한 번만 부르고(명사구 층을 klaw-knp 로 그 자리에서), 레코드 캐시는 klaw-sem
`--rec-ver` 가 쓰고(실행 머리에서 색인으로 다시 분석할 법령을 정함), `_knp_cache.pkl` 은 `--knp-templates` 로 받은 템플릿을
파이썬이 더합니다. 못 쓰면 klaw-sem 을 두 번 부릅니다. 첫 번째(`--knp-collect`)는 sem 캐시를 채우고 명사구 층이 부를 주어 글(run_sem 과
준용 치환 뒤)을 모읍니다. 파이썬이 `_knp_cache.pkl` 을 파이썬과 같은 내용으로 쓰고(첫 번째가 `--rec-todo-out` 으로 남긴 다시 분석할 법령 목록을 씀) 명사구 표를
만든 뒤, 두 번째(`--rec-todo`)가 표를 받아 최종 출력과 레코드 캐시를 씁니다(sem 캐시를 읽으므로 문장 분석은 다시 하지 않음). `penalty_targets` 행과
집계도 klaw-sem 이 내고, norm_checks 가 그것을 씁니다. `--json` 은 돌고 있는 파이썬에서 orjson 을 불러올 수 있는지를 따릅니다.

견주기: `python3 tests/test_rust_pipeline.py` (견본마다 파이썬 빌드와 `KLAW_RUST=all` 빌드를 `scripts/compare_build.py` 로 견줌).

## 견준 결과 (2026-12-09 스냅샷, `scripts/compare_build.py`, ksem-earley 속도 개선 병합 뒤)

모두 SAME 입니다. `--jobs 2`, `MemoryMax=3G`. 시간은 공용 서버 부하(load 5~15)가 있을 때 잰 값이라 ±10 s 흔들립니다.
최대 RSS 는 `/usr/bin/time` 의 값(가장 큰 한 프로세스)이고, 문장층 작업자(kiwipiepy 포함)가 정합니다.
아래 `all` 은 `sem_front` 를 `all` 에 넣기 전의 값(`all,sem_front` 열이 지금의 `all`)입니다.

| 입력 | 파이썬 | `all`(sem_front 없이) | `all,sem` | `all,sem_front` |
|---|---|---|---|---|
| `tests/samples` 8개 × (lean, `--no-lean`) | | SAME | SAME | SAME (`tests/test_rust_pipeline.py`) |
| law 30번째마다 188 + admrul 60번째마다 407, `--no-lean` | 50.2 s, 905 MB | 58.8 s, 919 MB | 52.5 s, 953 MB | 40.5 s, 924 MB |
| 같은 표본, Lean 생성(lake 없음) | 49.8 s, 906 MB | 61.2 s, 923 MB | 53.6 s, 958 MB | 44.3 s, 921 MB |
| ordin 300번째마다 542 + 문맥 law 전체 5640, `--no-lean` | 32.8 s, 1405 MB | 31.4 s, 1029 MB | 32.6 s, 1028 MB | 23.3 s, 1034 MB |

문장층 단계 초(law+admrul `--no-lean`, 세 번 번갈아): 파이썬 43 · 48 · 40, `sem` 48 · 42 · 37, `sem_front` 35 · 34 · 33.
`all`(sem_front 없이)의 sem 단계는 파이썬과 같은 코드인데 53 · 55 초로 잡혀, 부하에 따른 흔들림이 이 정도입니다.
`sem` 단계 45 초의 안(한 번 잰 값): klaw-sem 첫 실행 26.5 s, 명사구 표(klaw-rec 수집 + kiwipiepy + 레코드 캐시) 15.4 s, 두 번째 실행 3.0 s.
두 번째 실행은 sem 캐시를 읽어 레코드·준용 옮기기만 다시 하므로 3 s 입니다. 명사구 층이 부를 주어 글은 문장 분석과 준용 치환이
끝나야 알 수 있고(새로 분석하는 법령은 sem 캐시가 없으며, `klaw-rec --knp-collect` 는 준용 치환 뒤의 글을 모으지 못함),
kiwipiepy 는 파이썬에만 있어 표를 먼저 만들어 한 번에 돌릴 수 없습니다. 줄일 곳은 사이의 명사구 표(15 s, 첫 실행 뒤에 따로 돎)입니다.

### klaw-num(`fines`, `tables` 의 kcap) 병합 뒤 (`all` 에 sem_front 포함)

| 입력 | 파이썬 | `all` | `all,sem` |
|---|---|---|---|
| 법률·시행령·시행규칙이 모두 있는 960 가족 가운데 8번째마다 120 가족(360 파일), `--no-lean` | 60.6 s, 1123 MB | 51.8 s, 1138 MB | 55.2 s, 1075 MB |
| 같은 표본, Lean 생성 | 60.6 s, 1128 MB | 54.6 s, 1137 MB | 53.1 s, 1076 MB |
| law/30 + admrul/60, `--no-lean` | 46.9 s, 907 MB | 38.6 s, 922 MB | 40.9 s, 958 MB |
| 같은 표본, Lean 생성 | 47.4 s, 905 MB | 38.7 s, 915 MB | 42.0 s, 956 MB |
| ordin/300 + law 문맥, `--no-lean` | 32.4 s, 1398 MB | 25.6 s, 1028 MB | 28.2 s, 1025 MB |

모두 SAME. 가족 표본은 위임 한도 17쌍(짝짓지 못함 1456)과 과태료 금액 2484개가 나와 kcap·kfine 경로를 실제로 탑니다.
가족 표본(Lean) 단계 초: 파이썬 tables 2.2 · sem 48.9 · norm_checks 3.3, `all` 0.7 · 46.3 · 3.1, `all,sem` 0.6 · 47.3 · 0.8.
