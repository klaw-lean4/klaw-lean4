# klaw-penalty

`ksem/klawc.py` 의 `penalty_targets` 및 `emit_penalty_targets` (#141, #180, #187) 를 Rust 로 옮긴 것입니다.
벌칙·과태료 조문이 `⟦Rk⟧를 위반한 자` 로 가리키는 같은 법의 제N조(제M항)에 의무·금지 양상이 없을 때 후보(`penalty_targets.jsonl`)와 통계 JSON, 그리고 `lean/KLawC/PenaltyTargets.lean` 을 생성합니다.

결정적 코드만 씁니다. 파이프라인에 LLM 은 없습니다.

## 옮긴 것 (`ksem/klawc.py`)

- **벌칙 인용 추출 (`penalty_targets`)**: `PENALTY` / `SANCTION` (`ok=true`) 레코드의 `ir[].subj` 및 `ir[].conds` 에서 `⟦R(\d+)⟧(?:의\s*규정)?(?:을|를)\s*위반` 번호를 찾아 같은 법 `제N조(의B)(제M항)` 또는 같은 조 `제M항` 으로 정규화
- **대상 양상 판정**: 대상 범위의 모든 단위가 `ok=true` 인지(`held_failed`), 추출된 모든 양상이 `_NONDUTY_MODS` (`DEF`, `DELEG`, `DELEG_PERM`, `PURPOSE`, `ENUM`, `EFFECTIVE`, `NOAPPLY`, `DEEM`, `PRESUME`) 인지(`candidates` vs `has_duty_or_other`), 범위 밖(`out_of_scope`)·대상 없음(`no_target`) 집계 (`Counter` 키 순서 보존)
- **Lean 생성 (`emit_penalty_targets`)**: `KLawC.Core.Deontic` 의 `noDuty` 정리 생성, `lean_doc` (`/-`·`-/` 주석 토큰 분리), `write_if_changed`, 후보가 0건이면 기존 `PenaltyTargets.lean` 삭제

## 빌드

```bash
cd rust/klaw-penalty
cargo test --release
cargo build --release
```

Windows PowerShell 환경에서는 `cargo` 실행 시 TLS 프록시 인증서 env(`CARGO_HTTP_CAINFO=$env:SSL_CERT_FILE`, `CARGO_HTTP_CHECK_REVOKE=false`)가 필요할 수 있습니다.

## 쓰기

```bash
target/release/klaw-penalty run --laws LAWS.jsonl --sem-dir OUT/sem \
    [--out penalty_targets.jsonl|-] [--lean-out OUT] [--stats penalty_stats.json] [--jobs N]
```

입력:
- `--laws`: 한 줄에 법령 dict JSON 하나 (`context` 법령은 건너뜀, `klaw-xml parse` 래퍼 지원)
- `--sem-dir`: `OUT/sem/<id>.jsonl` 캐시 디렉터리

출력:
- `--out`: `penalty_targets.jsonl` (생략하거나 `-` 이면 stdout)
- `--lean-out`: 지정 시 `<lean-out>/lean/KLawC/PenaltyTargets.lean` 을 쓰거나, 후보가 없으면 기존 파일을 지움
- `--stats`: 집계 JSON (`{"penalty_refs": ..., ...}`)

## 파이썬과 견주기

```bash
python rust/klaw-penalty/compare.py --self-test
python rust/klaw-penalty/compare.py --laws LAWS.jsonl --sem-dir OUT/sem
```

파이썬 `klawc.penalty_targets` 및 `klawc.emit_penalty_targets` 와 후보 JSONL, 통계 `dict`, `PenaltyTargets.lean` 내용, stale `.lean` 파일 삭제 동작을 모두 견줍니다. 불일치가 있으면 종료 코드 1.
