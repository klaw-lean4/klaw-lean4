# rust/ — 파이프라인 단계의 Rust 판 (#180)

크레이트마다 파이썬 단계 하나를 바이트까지 같은 출력으로 옮깁니다. 크레이트별 쓰임과 견준 결과는 각 `README.md` 에 있습니다.

| 단계 (`ksem/klawc.py`) | 크레이트 | 파이썬 |
|---|---|---|
| `parse` | `klaw-xml` | `parse_law_xml` |
| `resolve` | `klaw-resolve` | `resolve` |
| `emit` | `klaw-emit` | `emit` |
| `norm_checks` | `klaw-norm` + `klaw-emit checks` | `ksemcheck.run_checks`, `group_conflicts`, `emit_checks` |
| `shards` | `klaw-emit shards` | `stage_shards` |

## 빌드에서 켜기

```bash
for c in klaw-xml klaw-resolve klaw-emit klaw-norm; do (cd rust/$c && cargo build --release -j 2); done
KLAW_RUST=all python3 ksem/klawc.py all --raw … --out OUT          # 모든 Rust 단계
KLAW_RUST=resolve,norm_checks python3 ksem/klawc.py all …          # 고른 단계만
```

- `KLAW_RUST` 는 쉼표로 가른 단계 이름 또는 `all` 입니다. 비어 있으면 모두 파이썬입니다(기본).
- `KLAW_RUST_XML=1` 은 `parse` 의 옛 이름입니다. `1` 이 아닌 값은 `klaw-xml` 실행 파일 경로입니다.
- 실행 파일은 `rust/<크레이트>/target/release/<이름>` 에서 찾습니다. 켠 단계의 실행 파일이 없거나 이름을 모르면
  파이썬으로 돌아가지 않고 멈춥니다.
- 단계 사이에 주고받는 파일은 `OUT/.rust-*/` 에 두고 빌드가 끝나면 지웁니다.
- 새 단계를 옮기면 `klawc.RUST_STAGES` 에 (크레이트, 실행 파일)을 더하고 그 단계 함수에서 `b.rust` 를 봅니다.

`norm_checks` 는 충돌·해소 쌍을 파이썬 메모리에 올리지 않습니다. 로그와 `coverage.json` 의 건수는 `klaw-norm` 의
`check_stats.json`, 큰 그룹 셋은 `conflict_groups.jsonl` 에서 읽고, `emit_checks` 가 넣는 `lean`·`cover` 키는
`klaw-emit checks --mutations` 를 받아 파일 줄에 넣습니다. `typing`(문장층)과 `fines`(`kfine.check_fines`)는 파이썬이 만듭니다.

견주기: `python3 tests/test_rust_pipeline.py` (견본마다 파이썬 빌드와 `KLAW_RUST=all` 빌드를 `scripts/compare_build.py` 로 견줌).
