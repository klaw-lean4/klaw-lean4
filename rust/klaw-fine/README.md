# klaw-fine

`ksem/kfine.py` 의 과태료·벌칙 상한 대조(`check_fines` + `klawc.units`)를 Rust 로 옮긴 것입니다 (#180).
같은 입력에서 파이썬과 키·키 순서·값·임의 정밀도 정수 금액이 같은 `fines.jsonl` 을 냅니다.

결정적 코드만 씁니다. 파이프라인에 LLM 은 없습니다.

## 옮긴 것 (`ksem/kfine.py`, `ksem/klawc.py`)

- 금액·분수 반올림: `won` (`BigRational` + Python 3 짝수 반올림 `round-half-to-even`), `amounts`, `law_caps`, `fine_caps`, 임의 정밀도 정수 JSON 출력(`> 2^64` 포함)
- 본문·조례 분석: `sentence_fines`, `fine_clauses`, `local_fines` (`ordinance`, `facility`, `evasion`), `units` (`HEADING` 제거 + 항/호/목 합치기)
- 별표 표 분석: `table_context`, `split_won_hits` (`1000만`/`원`, `1,000`/`만원`), `table_fine_hits`, `(단위: 만원)` 칸, `row_span`, `row_text`, `fine_codes` 근접 줄(`near-line`)·항 폴백(`para-fallback`)·상한 불일치(`caps-differ`)
- 위임·근거 찾기: `parent_cites` (체인·`부터 … 까지` 구간 전개·항 집합 `_paras_at`), `local_basis` (`제1조` `「」` 법률 + `"법"` 약칭 + 문맥 법률 `fine_text`), `offense_refs`, `fine_articles`, 동률 시 지방자치법 상한 우선 선택

## 빌드

```bash
cd rust/klaw-fine
cargo test --release
cargo build --release
```

Windows PowerShell 환경에서는 `cargo` 실행 시 TLS 프록시 인증서 env(`CARGO_HTTP_CAINFO=$env:SSL_CERT_FILE`, `CARGO_HTTP_CHECK_REVOKE=false`)가 필요할 수 있습니다.

## 쓰기

```bash
target/release/klaw-fine run --laws LAWS.jsonl [--out FINES.jsonl|-] [--jobs N]
```

입력 `--laws` 는 한 줄에 법령 dict JSON 하나(`context` 법령 포함) 또는 `klaw-xml parse` 의 `{"file","law","err"}` 래퍼 JSONL 을 받습니다.
출력 `--out` 은 `fines.jsonl` 형식의 JSONL 입니다(생략하거나 `-` 이면 stdout).

## 파이썬과 견주기

```bash
python rust/klaw-fine/compare.py --self-test
python rust/klaw-fine/compare.py --laws LAWS.jsonl
python rust/klaw-fine/compare.py tests/samples/sample tests/samples/sample_ext
```

파이썬 `kfine.check_fines` 와 디코드한 값(키 순서·형 포함) 및 `json.dumps(..., ensure_ascii=False)` 바이트를 모두 견줍니다. 불일치가 있으면 종료 코드 1.
