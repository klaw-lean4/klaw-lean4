# klaw-tools

CI·거버넌스·보안 훅·릴리스·가이드·현황 보고서 인프라 도구를 묶은 순수 Rust CLI 워크스페이스 크레이트입니다(`crates/klaw-tools`). 런타임에 Python이나 LLM을 사용하지 않습니다.

## 빌드 및 시험

```bash
cargo build --release -p klaw-tools
cargo test -p klaw-tools
```

## 하위 명령 (`src/main.rs`)

| 명령 | 역할 |
|---|---|
| `commit-authors --range <rev-range> [--cwd <dir>]` | 커밋 범위의 작성자 규칙 검사 |
| `skill-check [--root <dir>]` | `.claude/skills/` 메타데이터·규칙 검사 |
| `sensitive-guard [--self-test]` | 민감 정보(내부 IP, 계정명, 토큰, 로컬 경로 등) 사전 차단 |
| `readme-sync <corpus|build|check> [options]` | `README.md`·`README.en.md` 자동 블록 동기화 및 정합 검사 |
| `snapshot-manifest <build|verify> [options]` | 법령 스냅샷 해시 매니페스트 생성·검증 |
| `release-check <check|bump|prepare|notes> [options]` | 릴리스 버전·체인지로그·노트 점검 |
| `site-data [--root <dir>] [--commit <sha>] [--check]` | 문서 사이트용 JSON 데이터 생성·검사 |
| `guide-check [--root <dir>] [--write] [--check-pdf] [--strict] [--affected [BASE]]` | 해설서(`docs/guide`) 구조·링크·PDF 검사 |
| `guide-build [--root <dir>] [--lang ko|en] [--out <dir>] [--md-only]` | 해설서 마크다운·PDF 빌드 |
| `mention-audit --repo <owner/repo> [--since <iso>] [--format table|json]` | GitHub 멘션·응답 현황 감사 |
| `corpus-summary OUT [--export DIR]` | 코퍼스 빌드 출력 집계 요약 |
| `compare-build OLD_OUT NEW_OUT` | 두 빌드 출력의 결정성·차이 비교 |
| `make-brand <out-dir>` | 브랜드 SVG·에셋 생성 |
| `render-review (--build DIR | --diff OLD NEW) --out FILE [--reviewed JSON]` | 원문 대조 리뷰 보고서 렌더링 |
| `ir-findings <check|verify|status> [OUT] [--file PATH] [--snap DIR]` | `docs/ir-report/findings.jsonl` 형식·원문 인용·빌드 상태 검사 |
| `ir-metrics <pack|fail|check> [options]` | 빌드 출력에서 IR 지표(`metrics.jsonl`) 추출·검증 |
| `ir-report <github|apply|render|guard|comment> [options]` | 현황 보고서 데이터 병합·렌더링·가드 |
| `audit-candidates --build DIR --snap DIR --out DIR [--limit N]` | 원문 대조 후보 표본 추출 |
| `propose-norm-rules <propose|gate> --build DIR --work DIR [options]` | 규범 규칙 후보 제안·게이트 검사 |
| `mutation-survey --body DIR --evidence DIR [--seed N] [--per-kind N]` | 변이 검출 조사 |
| `auto-build [--once] [--interval SEC] [--debounce SEC] [--root DIR] [-- CMD...]` | 변경 감지 자동 빌드 루프 |
| `supply-chain-check [--root DIR]` | 워크플로·툴체인·의존성 공급망 고정 검사 |
