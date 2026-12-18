# Rust 파이프라인 작성·리뷰 지침

이 저장소의 기본 실행·개발 파이프라인은 **`rust/` 워크스페이스**입니다([AGENTS.md](../../AGENTS.md)). 파이프라인 기능 추가, 성능 개선, 버그 수정은 `rust/`를 기준으로 작업합니다. Python(`ksem/`)은 기준 명세·동치 비교 대상 및 최상위 오케스트레이터(`kbuild.py`, `klawc.py` 래퍼)로 유지합니다.

## 1. 어디를 고치나

| 단계 / 역할 | Rust 크레이트 (`rust/`) | 대응 Python 기준 (`ksem/`) |
|---|---|---|
| 구동기·증분·DAG 병렬화 | `klaw-build` | `klawc.py` |
| XML 파싱·부칙 효력 기한 | `klaw-xml` | `klawc.py` |
| 인용·위임·준용 해소 | `klaw-resolve` | `klawc.py` |
| 구조·헌재결정례 검사 | `klaw-check` | `klawc.py`, `kdetc.py` |
| Lean 생성(법령·벌칙·검사) | `klaw-emit` | `klawc.py`, `ksemcheck.py` |
| 표·비율·개정·위임 근거 분석 | `klaw-tables` (`run`, `caps`, `deleg`, `mirror`, `amend`, `quorum`, `tax`) | `kequiv.py`, `kcap.py`, `kdeleg.py`, `kmirror.py`, `kamend.py`, `kquorum.py`, `ktax.py` |
| 수치·과태료 | `klaw-num` | `karith.py`, `kcap.py`, `kfine.py` |
| 문장층 앞단·정규화·Earley | `ksem-front` (`kterm.rs` 지식베이스 실패 재시도 포함), `ksem-earley` | `ksem.py`, `knorm.py` |
| 법령정보 지식베이스 용어·게이트 | `klaw-kb` (수집·색인·게이트·단건 추적, Rust 전용) | (없음, #368) |
| 규범 레코드·문장층 실행 | `klaw-rec`, `klaw-sem` | `ksemcheck.py` |
| 규범 IR 충돌·법률유보 | `klaw-norm` | `ksemcheck.py` |
| 명사구 층 | `klaw-knp` | `knp.py` |
| 전체 원문 XML 감사 | `klaw-audit` | `source_audit.py` |

- **새 파이프라인 기능·수정**: `rust/`에 구현합니다.
- **Python(`ksem/`)과 동치 유지**: `ksem/`의 기준 명세를 함께 갱신해야 할 때는 양쪽이 바이트 단위로 같은 출력을 내도록 맞춥니다. `ksem/`만 고치고 `rust/`를 누락하면 `tests/test_rust_pipeline.py`와 `rust/klaw-build/compare.py`에서 실패합니다.

## 2. 지켜야 할 불변식

1. **바이트 단위 동치와 결정성**
   - 병렬 실행(Rayon, `std::thread::scope`, DAG 병렬화) 뒤 출력 파일, `mods`, `stdout`, `build_stages.json` 기록 순서는 입력 순서와 같은 결정적 순서로 병합합니다.
   - `HashMap`/`HashSet` 순회 결과를 출력에 직접 쓰지 않습니다. `BTreeMap`/`IndexMap` 또는 명시적 정렬을 씁니다.
2. **Unicode 숫자·문자 규칙**
   - Python 정규식의 `\d`는 Unicode `Nd`(Decimal_Number)만 매칭하며 원문자 `②`·`③`(`No`)은 제외합니다. Rust의 `char::is_numeric()` 대신 각 크레이트의 `py::is_decimal`을 씁니다.
3. **메모리·자원 제어**
   - 대용량 말뭉치에서 법령을 한꺼번에 메모리에 올리지 않고 JSONL 스트리밍을 유지합니다.
   - `klaw-build` DAG 병렬화는 가용 메모리 조건을 확인하고 부족하거나 `KLAW_DAG=0`이면 순차 실행으로 폴백합니다.

## 3. 필수 검증 명령

`rust/`나 `ksem/`을 바꾼 뒤에는 아래 명령을 모두 통과해야 합니다(`scripts/check.sh` 4b 단계가 CI에서 동일하게 실행합니다).

```bash
cargo build --manifest-path rust/Cargo.toml --release -j 2
cargo test --manifest-path rust/Cargo.toml -j 2
python3 -I tests/test_rust_pipeline.py
python3 rust/klaw-build/compare.py kbuild incremental --jobs 2
bash scripts/check.sh
```

- `rust/target/release/` 바이너리가 최신이어야 `kbuild.py`·`klawc.py`가 기본 Rust 경로로 새 코드를 실행합니다. 코드를 고친 뒤 반드시 `--release`로 다시 빌드합니다.

## 4. 리뷰할 때 보는 것

| 무엇을 | 차단인 경우 |
|---|---|
| `ksem/` 파이프라인 동작을 바꿨는데 `rust/`에 반영되지 않음 | 언제나(Rust가 기본 실행 경로) |
| 병렬 실행 결과가 비결정적 순서(`HashMap` 순회, 스레드 완료 순서)로 출력됨 | 언제나 |
| Python `\d` 대응에 `char::is_numeric()`을 써서 `②`·`③` 등 `No` 문자를 잘못 매칭함 | 해당 분기에서 오동작이 재현될 때 |
| `cargo test`, `tests/test_rust_pipeline.py`, `rust/klaw-build/compare.py` 검증 누락 | 언제나 |
| 성능 개선 PR인데 전후 측정 숫자(시간·메모리·입력 크기)가 없음 | 차단 아님("가정"으로 적음) |
