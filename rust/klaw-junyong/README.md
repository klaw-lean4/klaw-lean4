# klaw-junyong

`ksem/analysis.py` 의 그래프 알고리즘(`sccs`, `dominators`, `dominated_by`)과 `ksem/ksemcheck.py` 의 `delegation_chains`, `propagate_junyong` (#180) 을 Rust 로 옮긴 것입니다.

결정적 코드만 씁니다. 파이프라인에 LLM 은 없습니다.

## 옮긴 것

- **위임 사슬 (`delegation_chains`)**: 반복형 Tarjan / Cooper-Harvey-Kennedy 지배자 트리(`rpo`, `idom`, `dominated_by`)로 법률(`level <= 1`)에서 각 법령으로 이어지는 직접 지배자 사슬 `chains.json` 생성
- **준용 전파 (`propagate_junyong`)**: 조 단위 준용 그래프의 강연결 요소(순환 SCC·self-loop) 내부 간선 제외, 치환쌍(`subs`)이 있는 6-튜플 정렬 간선의 `sem/<dst>.jsonl` 규범을 호출 지점(`src`, `src_art`, `src_para`)으로 옮기고 `klaw_rec::rec::law_records` 로 `norm-NN.jsonl` 샤드 뒤에 `idx >= 10_000_001` · `junyong_from` 을 append
- **복합명사 보호 치환 및 감사**: `subs` 키 길이 내림차순·삽입 순서 보존 정규식, 한글 끝 앞보기 `(?![서원관소청실표권금비율])`, 실제 치환이 일어난 내역 `junyong_audit.jsonl` 기록

## 빌드

```bash
cd rust/klaw-junyong
cargo test --release
cargo build --release
```

Windows PowerShell 환경에서는 `cargo` 실행 시 TLS 프록시 인증서 env(`CARGO_HTTP_CAINFO=$env:SSL_CERT_FILE`, `CARGO_HTTP_CHECK_REVOKE=false`)가 필요할 수 있습니다.

## 쓰기

```bash
# 1. 위임 사슬 계산
target/release/klaw-junyong chains --laws LAWS.jsonl --refs refs.json [--out chains.json|-]

# 2. 치환 준용 전파
target/release/klaw-junyong propagate --laws LAWS.jsonl --junyong junyong.json --out OUT [--chains chains.json] [--knp knp.jsonl]
```

입력:
- `--laws`: 한 줄에 법령 dict JSON 하나 (`klaw-xml parse` 래퍼 지원)
- `--refs` / `--junyong`: JSON 배열 또는 JSONL
- `--chains`: `chains` 서브커맨드 출력 JSON (선택)
- `--knp`: `OUT/sem` 보조 명사구 분석 캐시 JSONL (선택)

출력:
- `chains --out`: 위임 사슬 JSON 객체 (생략하거나 `-` 이면 stdout)
- `propagate --out`: `OUT/shards/norm-NN.jsonl` 에 전파 규범 append (`idx >= 10000001`, `junyong_from`), 발화된 치환이 있으면 `OUT/junyong_audit.jsonl` 덮어쓰기

## 파이썬과 견주기

```bash
python rust/klaw-junyong/compare.py --self-test
python rust/klaw-junyong/compare.py tests/samples/sample_ext tests/samples/sample_checks
```

파이썬 `ksemcheck.delegation_chains` 및 `ksemcheck.propagate_junyong` 과 `chains.json`, `shards/norm-*.jsonl`, `junyong_audit.jsonl` 을 견줍니다. 불일치가 있으면 종료 코드 1.
