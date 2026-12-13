## 변경 요약

<!-- 무엇을, 왜 바꿨는지 한두 문단으로 적습니다. -->

## 접근

<!-- docs/BRAINSTORMING.md. 고른 길, 생각했지만 버린 길 1~2개와 버린 이유(증거로). -->

- 고른 길:
- 버린 길과 이유:

## 검증 결과

```bash
bash scripts/check.sh
```

- [ ] 마지막 줄이 `CHECK OK`입니다.

관련 테스트·빌드 결과를 적습니다 (해당하는 것만):

- Rust 워크스페이스 빌드·시험: `cargo build --manifest-path rust/Cargo.toml --release -j 2 && cargo test --manifest-path rust/Cargo.toml -j 2`
- Rust↔Python 바이트 동치: `python3 -I tests/test_rust_pipeline.py && python3 rust/klaw-build/compare.py kbuild incremental --jobs 2`
- 회귀 테스트: `python3 -I tests/test_regressions.py`
- 분석 기법: `python3 -I tests/test_analysis.py`
- 벤치마크: `python3 -I tests/test_benchmark.py`
- 맥 컴파일러: `(cd compiler && python3 tests.py)`
- Lean 빌드·공리 감사: `(cd lean && lake build)`
- 끝에서 끝까지 (Rust 기본): `python3 ksem/klawc.py all --raw tests/samples/sample --out /tmp/kx && (cd /tmp/kx/lean && lake build)`

## 체크리스트

### AGENTS.md 규칙 준수

- [ ] 파이프라인 기능 추가·수정 시 기본 경로인 `rust/`에 반영하고 Python↔Rust 바이트 동치를 확인했다
- [ ] 실행 파이프라인에 LLM을 넣지 않았다 (원문 → 파서 → IR → Lean은 결정적 코드만 사용)
- [ ] 발견 사항을 가치중립적 사실로 적었다 ("부당", "허점", "입법 의도" 같은 판단 없음)
- [ ] 등급을 부풀리지 않았다 (증명되지 않은 것을 "오류"로 쓰지 않음)

### PR 선행 리뷰

- [ ] (에이전트, 의무) 열린 PR을 모두 확인하고 리뷰를 남겼다 (`gh api repos/{owner}/{repo}/pulls?state=open`)
- [ ] (사람, 권장) 다른 PR 리뷰에 참여했다. 사람은 비워 둬도 됩니다

### Lean 증명

- [ ] `sorry`, `admit`, `native_decide`, 새 `axiom`을 쓰지 않았다
- [ ] `#audit_axioms`를 통과했다
- [ ] `opaque`를 `Core/OpenTexture.lean` 밖에서 쓰지 않았다
- [ ] 사람의 확인이 필요한 진술에 `-- REVIEW: #이슈번호`를 붙였다

### 테스트 보강

- [ ] 문법 규칙을 추가했다면 `tests/sentences.txt`에 예문을 붙였다
- [ ] 오탐을 수정했다면 `tests/test_regressions.py`에 최소 재현을 추가했다

### 커밋 금지 항목 미포함

- [ ] 법령 원문 XML·스냅샷·빌드 결과를 포함하지 않았다
- [ ] law.go.kr Open API 인증키(OC)나 기타 키·토큰을 포함하지 않았다
- [ ] 실제 이메일, 로컬 경로(`/Users/…`, `/Volumes/…`), 기기 이름을 포함하지 않았다
