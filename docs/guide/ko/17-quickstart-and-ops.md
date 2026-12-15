---
id: quickstart-and-ops
order: 17
lang: ko
title: 직접 실행해 보기
summary: Python과 Lean 4 환경, 모든 원문 유형의 XML 감사가 포함된 전체 빌드·부분 빌드, 검사(check.sh), 견본 실행, 세분도·충실도·왕복 측정, 두 구현 교차 검증, 검토 카드와 해설서 PDF 갱신을 안내합니다.
updated: 2026-12-15
basis_commit: fd5e02b54125
sources:
  - README.md
  - scripts/check.sh
  - scripts/check_runner.sh
  - tests/test_check_runner.sh
  - rust/klaw-build/src/main.rs
  - rust/klaw-audit/src/main.rs
  - rust/klaw-tools/src/render_review.rs
  - rust/klaw-tools/src/guide_check.rs
  - rust/klaw-tools/src/guide_build.rs
keywords:
  - 빠른 시작
  - 실행 명령
  - check.sh
  - 견본
  - 해설서 갱신
---

# 직접 실행해 보기

이 장은 저장소를 받아 내 컴퓨터에서 직접 돌려 보고 싶은 분을 위한 실행 안내입니다.

## 1. 필요한 도구

| 도구 | 버전 | 용도 |
|---|---|---|
| Python | 3.12 이상 | 앞단, 문장층, 검사기 (`pip install -r requirements.txt`) |
| Lean 4 | `v4.35.0` | 커널과 생성 정리 검증 (`elan`으로 설치, `lean/lean-toolchain` 참조) |
| C 컴파일러 (선택) | gcc / clang 등 | `ksem/_ksem_fast.c` 가속용. 없으면 자동으로 순수 파이썬 경로 사용 |
| Kiwi (선택) | `kiwipiepy==0.25.1` | 명사구 층 `ksem/knp.py`. `requirements.txt`에 포함 |
| pandoc + XeLaTeX (선택) | pandoc 3.x | 이 해설서 PDF 빌드용 (`klaw-tools guide-build`) |

## 2. 전체 검사 한 번에 돌리기

저장소가 건강한지 확인하는 가장 빠른 방법입니다.

```bash
bash scripts/check.sh

# Python 시험을 직렬로 실행해 진단 (기본 2개 병렬, 1~4개 설정 가능)
CHECK_JOBS=1 bash scripts/check.sh
```

각 Python 시험의 종료 상태와 실행 시간, 검사 단계별 시간이 출력되고, 실패는 마지막에 이름과 함께 모아 보고합니다. 실패한 실행의 임시 로그와 산출물을 보존하려면 `CHECK_KEEP_TMP=1 bash scripts/check.sh`를 씁니다. 마지막 줄이 `CHECK OK`이면 스크립트에 명시된 Python 시험, Lean 빌드와 공리 감사, 견본별 검사, 시범판 빌드, Farkas·Datalog 대조가 통과한 것입니다. 이는 가능한 모든 결함이 없음을 보증하는 뜻은 아닙니다.

## 3. 견본으로 끝에서 끝까지 실행하기

저장소에 들어 있는 가짜 법령 견본으로 파이프라인 전체를 돌려 봅니다.

```bash
python3 ksem/klawc.py all --raw tests/samples/sample --out /tmp/kx
cd /tmp/kx/lean && lake build
```

결과 파일은 `/tmp/kx/` 아래에(`summary.json`, `conflicts.jsonl`, `quantity_conflicts.jsonl` 등), 생성된 Lean 프로젝트는 `/tmp/kx/lean/` 아래에 생깁니다.

손으로 쓴 커널과 시범판만 따로 빌드할 수도 있습니다.

```bash
cd lean && lake build          # 커널·일반 정리·약사법 예 + 공리 감사
cd pilot && lake build         # 헌법·국회법 시범판
```

## 4. 측정과 검토 도구

```bash
# 검증 세분도와 규범 레코드 충실도 측정
python3 ksem/granularity.py /tmp/kx

# IR 왕복 검사
python3 ksem/roundtrip.py /tmp/kx

# 발견을 검토 카드 마크다운으로 변환
rust/target/release/klaw-tools render-review --build /tmp/kx --out /tmp/kx/REVIEW_CARDS.md

# 두 실행 사이의 발견 차이 보고서
rust/target/release/klaw-tools render-review --diff /tmp/old /tmp/kx --out /tmp/diff.md
```

## 5. 두 구현 교차 검증하기

주 파이프라인(`ksem/`)과 독립 프런트엔드(`compiler/`)를 같은 데이터에 돌려 비교합니다.

```bash
python3 compiler/build.py --snapshot /tmp/snap --out /tmp/fe --jobs 4
python3 ksem/merge_report.py --fe /tmp/fe --sem /tmp/kx --out /tmp/kx/REPORT.md
```

`compiler/build.py`가 기대는 스냅샷 구조(`law/body/*.xml`, `law/manifest.jsonl`)는 `scripts/check.sh` 6단계에서 만드는 방식을 참고할 수 있습니다.

## 6. 실데이터 돌리기

`law.go.kr` Open API로 법령 본문 XML을 내려받은 디렉터리가 있다면 다음과 같이 실행합니다.

```bash
# 법률·시행령·시행규칙
python3 ksem/klawc.py all --raw /path/to/law/body --out /tmp/out --jobs 4

# 자치법규 (상위 법률을 문맥으로 함께 줌)
python3 ksem/klawc.py all --raw /path/to/ordinance/body --context /path/to/law/body --out /tmp/ord --jobs 4

# 큰 코퍼스를 조각으로 나누어 실행 (8조각 중 0번째)
python3 ksem/klawc.py all --raw /path/to/body --out /tmp/part0 --part 0/8

# 이전 실행과 비교해 바뀐 법령만 다시
python3 ksem/klawc.py all --raw /path/to/body --out /tmp/out --incremental
```

스냅샷의 모든 원문 유형 XML을 감사하고, 지원되는 법률·행정규칙·자치법규를 빌드하거나 일부 법령만 확인하려면 `ksem/kbuild.py`를 씁니다.

```bash
python3 ksem/kbuild.py full --snap /path/to/snapshot --out /tmp/full
python3 ksem/kbuild.py slice --base /tmp/full/law --target "개인정보 보호법 시행령" --out /tmp/part --dry-run

# Rust 구동기 직접 실행 (영속 캐시·정규 저장소·하이브리드 GPU 스케줄러·산출물 0-Diff 대조)
rust/target/release/klaw-build full --snap /path/to/snapshot --out /tmp/full --cache-dir /tmp/cache --store /tmp/store --gpu auto
rust/target/release/klaw-tools compare-build /tmp/out_cpu /tmp/out_gpu
```

`full`은 발견된 모든 원문 유형의 `body/`·`list/` XML을 병렬 점검해 유형별 카탈로그 수, XML 유효성, 루트 태그, 본문 가용성을 `source_audit.json`에 기록합니다. 잘못된 XML은 빌드를 실패시킵니다. 규범 분석은 모든 원문 유형에 적용합니다(#258). 법령·행정규칙·자치법규를 먼저 빌드하고, 나머지 여섯 유형은 법령을 문맥으로 놓고 같은 단계(인용 해석 → 문장 문법 → 충돌 검사 → Lean)를 탑니다(`--no-docs`로 생략). 유형별로 읽는 칸은 6장 11절에 있습니다. `slice`는 대상을 포함해 인용하는 같은 위계·상위 위계 문서와 이름상 부모 법령을 따라가며, `--down`은 대상을 직접 인용하는 문서도 추가합니다. 계획은 `--dry-run`으로 확인할 수 있습니다.

## 7. 이 해설서를 갱신하고 PDF로 만들기

코드를 수정한 뒤 어느 장을 다시 봐야 하는지 확인하고, 색인과 PDF를 다시 만듭니다.

```bash
# origin/develop 이후 바뀐 소스가 설명된 장 찾기
rust/target/release/klaw-tools guide-check --affected

# 장의 머리말에서 docs/guide/index.json 과 docs/guide/README.md 차례 다시 만들기
rust/target/release/klaw-tools guide-check --write

# 한국어·영어 PDF 다시 만들기 (docs/guide/pdf/)
rust/target/release/klaw-tools guide-build

# 형식·ko/en 짝·색인 검사 (신선도는 경고)
rust/target/release/klaw-tools guide-check
# 생성된 PDF의 원문 해시 검사
rust/target/release/klaw-tools guide-check --check-pdf
```

`--strict`는 신선도 경고까지 실패로 처리할 때만 사용합니다. 각 검사와 기준 커밋 규칙은 `docs/guide/MAINTAINING.md`에 있습니다.
