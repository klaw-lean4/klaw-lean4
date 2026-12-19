---
id: quickstart-and-ops
order: 17
lang: ko
title: 직접 실행해 보기
summary: Rust·Lean 4 환경과 단계 바이너리 설치, 검사(check.sh), 견본 실행, 전체 빌드·부분 빌드, 검토 카드와 현재값 확인, 해설서 PDF 갱신을 안내합니다.
updated: 2026-12-20
basis_commit: 57fc81ad41af
sources:
  - README.md
  - docs/DEVELOPER.md
  - scripts/check.sh
  - scripts/install-deps.sh
  - crates/klaw-build/src/main.rs
  - crates/klaw-tools/src/main.rs
  - crates/klaw-tools/src/render_review.rs
  - crates/klaw-tools/src/guide_check.rs
  - crates/klaw-tools/src/guide_build.rs
  - repos.lock.json
keywords:
  - 빠른 시작
  - 실행 명령
  - check.sh
  - 견본
  - 해설서 갱신
---

# 직접 실행해 보기

이 장은 저장소를 받아 내 컴퓨터에서 직접 돌려 보고 싶은 분을 위한 실행 안내입니다. 명령은 저장소 루트에서 실행하는 것을 기준으로 합니다.

## 1. 필요한 도구

| 도구 | 버전 | 용도 |
|---|---|---|
| Rust | `1.100.1` (`rust-toolchain.toml` 고정) | 허브 크레이트(`klaw-build`, `klaw-emit`, `klaw-tools`) 빌드·시험 |
| Lean 4 | `v4.35.0` (`lean/lean-toolchain`, `pilot/lean-toolchain`) | 커널과 생성 정리 검증 (`elan`으로 설치) |
| Node (선택) | — | 있으면 `check.sh`가 GitHub 스크립트 시험을 함께 돌림 |
| pandoc + XeLaTeX (선택) | pandoc 3.x | 이 해설서 PDF 빌드용 (`klaw-tools guide-build`) |

Python 앞단은 없습니다. 파이프라인 단계는 Rust 바이너리이며, 허브 밖 단계(`klaw-xml`, `klaw-resolve`, `klaw-check`, `klaw-tables`, `klaw-num` 등)는 분할 저장소에서 `repos.lock.json`의 태그·리비전으로 고정해 가져옵니다.

```bash
# 1) 고정된 기능 저장소 바이너리 설치 (.klaw-bin/bin 아래)
bash scripts/install-deps.sh
export PATH="$PWD/.klaw-bin/bin:$PATH"

# 2) 허브 워크스페이스 빌드
cargo build --locked --workspace
```

## 2. 전체 검사 한 번에 돌리기

```bash
bash scripts/check.sh
```

셸 문법, Lean 금지 토큰(`axiom`·`opaque`·`sorry`·`admit`·`implemented_by`), 허브 크레이트 빌드·시험, 게이트 단위 시험, (Node가 있으면) GitHub 스크립트 시험, `lean/` 빌드와 공리 감사, `pilot/` 빌드, 공급망 검사, 설치 고정 시험을 차례로 돌립니다. 마지막 줄이 `CHECK OK`이면 이 검사가 통과한 것입니다. 견본 코퍼스 생성, 커널 재검사(`leanchecker --fresh`)는 이 스크립트에 없습니다. 커널 재검사는 CI `kernel-replay` 작업이 하며, 로컬에서는 `cd lean && lake build && lake env leanchecker --fresh KLawC`로 직접 돌립니다(15장 8절).

손으로 쓴 커널과 시범판만 따로 빌드할 수도 있습니다.

```bash
cd lean && lake build          # 커널·일반 정리·예제 + 공리 감사
cd pilot && lake build         # 헌법·국회법 시범판 + 공리 감사
```

## 3. 견본으로 끝에서 끝까지 실행하기

저장소에 들어 있는 가짜 법령 견본으로 파이프라인을 돌려 봅니다. 단계 바이너리 설치(1절)가 먼저 필요합니다.

```bash
cargo run --locked --bin klaw-build -- all --raw tests/samples/sample --out /tmp/kx
cd /tmp/kx/lean && lake build
```

결과 파일은 `/tmp/kx/` 아래에(`coverage.json`, `conflicts.jsonl`, `check_symbols.json` 등), 생성된 Lean 프로젝트는 `/tmp/kx/lean/` 아래에 생깁니다(12장).

## 4. 검토 도구와 현재값 확인

```bash
# 발견을 검토 카드 마크다운으로 변환
cargo run --locked --bin klaw-tools -- render-review --build /tmp/kx --out /tmp/kx/REVIEW_CARDS.md

# 두 실행 사이의 발견 차이 보고서
cargo run --locked --bin klaw-tools -- render-review --diff /tmp/old /tmp/kx --out /tmp/diff.md
```

세분도·충실도·왕복 같은 측정치는 별도 Python 도구가 아니라 빌드 산출물에서 읽습니다. 읽은 비율은 `coverage.json`, 발견 목록은 `conflicts.jsonl` 등 산출 파일이 현재값입니다. 코퍼스 전체의 일일 수치는 `reports` 저장소의 보고서에서 확인합니다. 해설서에 적힌 수치는 시점을 붙인 스냅샷이므로, 현재값과 다르면 산출물이 맞습니다.

## 5. 실데이터 돌리기

`law.go.kr` Open API로 법령 본문 XML을 내려받은 디렉터리가 있다면 다음과 같이 실행합니다. 원문 수집 자체는 `klaw-ingest` 저장소의 수집기가 맡고, 인증키는 환경변수나 파일로만 주입합니다.

```bash
# 법률·시행령·시행규칙
cargo run --locked --bin klaw-build -- all --raw /path/to/law/body --out /tmp/out --jobs 4

# 자치법규 (상위 법률을 문맥으로 함께 줌)
cargo run --locked --bin klaw-build -- all --raw /path/to/ordinance/body --context /path/to/law/body --out /tmp/ord --jobs 4

# 큰 코퍼스를 조각으로 나누어 실행 (8조각 중 0번째)
cargo run --locked --bin klaw-build -- all --raw /path/to/body --out /tmp/part0 --part 0/8

# 이전 실행과 비교해 바뀐 법령만 다시
cargo run --locked --bin klaw-build -- all --raw /path/to/body --out /tmp/out --incremental

# 판례·해석례·심판례는 문서 종류를 지정해 빌드
cargo run --locked --bin klaw-build -- all --raw /path/to/prec/body --out /tmp/prec --doc prec
```

스냅샷 전체를 감사·빌드하거나 일부 법령만 확인하려면 `full`과 `slice`를 씁니다.

```bash
cargo run --locked --bin klaw-build -- full --snap /path/to/snapshot --out /tmp/full
cargo run --locked --bin klaw-build -- slice --base /tmp/full/law --target "개인정보 보호법 시행령" --out /tmp/part --dry-run
```

`full`은 스냅샷의 원문 유형별 빌드를 오케스트레이션합니다. 옵션 전체는 인자 없이 실행하거나 잘못된 인자를 주면 나오는 usage 줄에서 확인하세요. `slice`는 대상을 포함해 인용하는 같은 위계·상위 위계 문서와 이름상 부모 법령을 따라가며, `--down`은 대상을 직접 인용하는 문서도 추가합니다. 계획은 `--dry-run`으로 확인할 수 있습니다.

## 6. 이 해설서를 갱신하고 PDF로 만들기

코드를 수정한 뒤 어느 장을 다시 봐야 하는지 확인하고, 색인과 PDF를 다시 만듭니다.

```bash
# origin/develop 이후 바뀐 소스가 설명된 장 찾기
cargo run --locked --bin klaw-tools -- guide-check --affected

# 장의 머리말에서 docs/guide/index.json 과 docs/guide/README.md 차례 다시 만들기
cargo run --locked --bin klaw-tools -- guide-check --write

# 한국어·영어 PDF 다시 만들기 (docs/guide/pdf/)
cargo run --locked --bin klaw-tools -- guide-build

# 형식·ko/en 짝·색인 검사 (신선도는 경고)
cargo run --locked --bin klaw-tools -- guide-check
# 생성된 PDF의 원문 해시 검사
cargo run --locked --bin klaw-tools -- guide-check --check-pdf
```

`--strict`는 신선도 경고까지 실패로 처리할 때만 사용합니다. 각 검사와 기준 커밋 규칙은 `docs/guide/MAINTAINING.md`에 있습니다. 해설서 사본은 `klaw-web` 저장소에도 있어 두 사본이 갈라질 수 있으며, 정합은 #1000에서 추적합니다.
