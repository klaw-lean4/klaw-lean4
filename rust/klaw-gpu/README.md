# klaw-gpu

Earley 파싱, 명사구 CYK, 규범 SAT의 GPU 배치 커널과 CPU 폴백을 제공한다.

## 패리티 시험

`tests/parity.rs`와 `tests/norm_sat_parity.rs`는 GPU 결과와 CPU 참조 구현이
100% 일치하는지 검증한다. GPU가 없는 머신에서는 CPU 폴백 경로를 검증하며,
시험 출력에 실행 백엔드별 개수와 `GPU kernel was NOT exercised`를 남긴다.
이 경우 GPU 커널 자체는 검증되지 않는다.

GPU 러너에서 실제 GPU 실행까지 검증하려면 요구 백엔드를 지정한다.
CPU 폴백 결과가 하나라도 있거나 GPU 커널이 실행되지 않으면 시험이 실패한다.

```sh
KLAW_ASSERT_BACKEND=<cuda|rocm|wgpu> cargo test --release --manifest-path rust/klaw-gpu/Cargo.toml
```

10만 문장 대량 시험까지 포함하려면 `-- --ignored`를 붙인다.
