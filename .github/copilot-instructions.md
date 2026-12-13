이 저장소의 규칙은 [AGENTS.md](../AGENTS.md)를 따릅니다.

앞으로의 파이프라인 기능 추가·수정은 **Rust(`rust/`)**가 기본입니다([docs/agents/rust.md](../docs/agents/rust.md)). `ksem/`은 기준 명세·동치 비교 대상 및 래퍼로 유지하며, 변경 시 `tests/test_rust_pipeline.py`와 `rust/klaw-build/compare.py`로 바이트 동치를 확인합니다.
