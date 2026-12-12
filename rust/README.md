# rust/ — 파이프라인 단계의 Rust 판 (#180)

크레이트마다 파이썬 단계 하나를 바이트까지 같은 출력으로 옮깁니다. 크레이트별 쓰임과 견준 결과는 각 `README.md` 에 있습니다.

| 단계 (`ksem/klawc.py`) | 크레이트 | 파이썬 |
|---|---|---|
| `parse` | `klaw-xml` | `parse_law_xml` |
| `resolve` | `klaw-resolve` | `resolve`, `annex_refs` |
| `check` | `klaw-check` | `check`, `detc_check` |
| `emit` | `klaw-emit` | `emit` |
| `tables` | `klaw-tables` | `ktax.run`, `kequiv.run`, `kmirror.run` (`kcap.run` 은 파이썬) |
| `sem_rec` | `klaw-rec` | `run_sem` 의 `law_records`, `_stats`, 샤드 쓰기 |
| `sem_front` (`all` 에 들지 않음) | `ksem-front` | `sem_law` 의 문장 분석(`ksem.clean`, `analyze_text`, `analyze_item`) |
| `sem` (`all` 에 들지 않음) | `klaw-sem` (+ `klaw-rec`) | `stage_sem` 전체(sem_law·sem 캐시·레코드·coverage·위임 사슬·준용 옮기기·penalty_targets). 켜면 `sem_front`·`sem_rec` 대신 |
| `audit` | `klaw-audit` | `kbuild.py full` 의 `source_audit.py` |
| `norm_checks` | `klaw-norm` + `klaw-emit checks` | `ksemcheck.run_checks`, `group_conflicts`, `emit_checks` |
| `shards` | `klaw-emit shards` | `stage_shards` |

## 빌드에서 켜기

```bash
for c in klaw-xml klaw-resolve klaw-check klaw-emit klaw-tables klaw-rec klaw-norm ksem-front klaw-sem klaw-audit; do (cd rust/$c && cargo build --release -j 2); done
KLAW_RUST=all python3 ksem/klawc.py all --raw … --out OUT          # 모든 Rust 단계
KLAW_RUST=resolve,norm_checks python3 ksem/klawc.py all …          # 고른 단계만
```

- `KLAW_RUST` 는 쉼표로 가른 단계 이름 또는 `all` 입니다. 비어 있으면 모두 파이썬입니다(기본).
  `all` 에는 `sem_front`·`sem` 이 들지 않습니다(새로 분석하는 속도가 아직 파이썬+C 확장과 비슷하거나 느림).
  함께 쓰려면 `all,sem` 또는 `all,sem_front`.
- `KLAW_RUST_XML=1` 은 `parse` 의 옛 이름입니다. `1` 이 아닌 값은 `klaw-xml` 실행 파일 경로입니다.
- 실행 파일은 `rust/<크레이트>/target/release/<이름>` 에서 찾습니다. 켠 단계의 실행 파일이 없거나 이름을 모르면
  파이썬으로 돌아가지 않고 멈춥니다.
- 단계 사이에 주고받는 파일은 `OUT/.rust-*/` 에 두고 빌드가 끝나면 지웁니다.
- 새 단계를 옮기면 `klawc.RUST_STAGES` 에 (크레이트, 실행 파일)을 더하고 그 단계 함수에서 `b.rust` 를 봅니다.

`norm_checks` 는 충돌·해소 쌍을 파이썬 메모리에 올리지 않습니다. 로그와 `coverage.json` 의 건수는 `klaw-norm` 의
`check_stats.json`, 큰 그룹 셋은 `conflict_groups.jsonl` 에서 읽고, `emit_checks` 가 넣는 `lean`·`cover` 키는
`klaw-emit checks --mutations` 를 받아 파일 줄에 넣습니다. `typing`(문장층)과 `fines`(`kfine.check_fines`)는 파이썬이 만듭니다.

`check` 는 `klaw-check` 가 고친 인용을 다시 읽어 `b.refs` 로 삼고, 준용은 refs 안의 자리로 다시 잇습니다
(파이썬에서 준용 dict 는 refs 의 dict 와 같은 객체). `junyongCycle` 의 차례와 `law`·`art` 는 파이썬이 set 차례
(PYTHONHASHSEED)를 따르므로 실행마다 다를 수 있습니다(#206).

`sem_rec` 은 문장 분석(sem 캐시)만 파이썬 작업자(또는 `ksem-front`)가 하고, `klaw-rec` 이 레코드·통계·샤드를 냅니다.
명사구 층은 `klaw-rec --knp-collect` 로 law_records 가 `knp.analyze` 를 부를 주어 글을 먼저 모은 뒤, 파이썬이 그 글만
kiwipiepy 로 분석해 `--knp` 표로 넘깁니다(파이썬과 같은 글을 분석하므로 `_knp_cache.pkl` 도 같음).
`_rec_cache.pkl` 은 파이썬 꼴(Counter, 규범 conds 의 튜플)로 되돌려 저장하므로 파이썬 빌드와 서로 이어 쓸 수 있습니다.

`sem` 은 klaw-sem 을 두 번 부릅니다. 첫 번째(`--knp-collect`)는 sem 캐시를 채우고 명사구 층이 부를 주어 글(run_sem 과
준용 치환 뒤)을 모읍니다. 파이썬이 `_rec_cache.pkl`·`_knp_cache.pkl` 을 klaw-rec 로 파이썬과 같은 내용으로 쓰고 명사구 표를
만든 뒤, 두 번째가 표를 받아 최종 출력을 씁니다(sem 캐시를 읽으므로 문장 분석은 다시 하지 않음). `penalty_targets` 행과
집계도 klaw-sem 이 내고, norm_checks 가 그것을 씁니다. `--json` 은 돌고 있는 파이썬에서 orjson 을 불러올 수 있는지를 따릅니다.

견주기: `python3 tests/test_rust_pipeline.py` (견본마다 파이썬 빌드와 `KLAW_RUST=all` 빌드를 `scripts/compare_build.py` 로 견줌).

## 견준 결과 (2026-12-09 스냅샷, `scripts/compare_build.py`, develop 병합 뒤)

모두 SAME 입니다. `--jobs 2`, `MemoryMax=3G`. 시간은 공용 서버 부하가 있을 때 잰 값이라 흔들립니다.
최대 RSS 는 `/usr/bin/time` 의 값(가장 큰 한 프로세스)이고, 문장층 작업자(kiwipiepy 포함)가 정합니다.

| 입력 | 파이썬 | `KLAW_RUST=all` | `KLAW_RUST=all,sem` |
|---|---|---|---|
| `tests/samples` 8개 × (lean, `--no-lean`), sem 은 8개 | | SAME | SAME (`tests/test_rust_pipeline.py`) |
| law 30번째마다 188 + admrul 60번째마다 407, `--no-lean` | 60.7 s, 908 MB | 53.4 s, 925 MB | 71.4 s, 958 MB |
| 같은 표본, Lean 생성(lake 없음) | 56.5 s, 899 MB | 55.6 s, 921 MB | 63.2 s, 958 MB |
| ordin 300번째마다 542 + 문맥 law 전체 5640, `--no-lean` | 41.0 s, 1394 MB | 28.3 s, 1030 MB | 37.7 s, 1028 MB |

단계별 초(law+admrul, Lean): 파이썬 parse 1.3 · resolve 1.2 · check 1.2 · tables 1.7 · sem 47.5 · norm_checks 2.2,
`all` 0.6 · 0.7 · 0.6 · 0.2 · 50.1 · 2.2, `all,sem` 0.5 · 0.7 · 0.5 · 0.2 · 59.5 · 0.5.
`sem` 이 느린 것은 klaw-sem 을 두 번 부르고 명사구 표를 따로 만들기 때문이고, 새로 분석하는 속도는 ksem-front 가 정합니다.
