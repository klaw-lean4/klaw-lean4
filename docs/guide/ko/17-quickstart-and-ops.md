---
id: quickstart-and-ops
order: 17
lang: ko
title: 직접 실행해 보기
summary: Python과 Lean 4 환경, 단계별 시간·실패를 보고하는 전체 검사(check.sh), 견본 실행, 세분도·충실도·왕복 측정, 두 구현 교차 검증, 검토 카드와 해설서 빌드를 안내합니다.
updated: 2026-12-10
basis_commit: 2d5c41d4b3e9
sources:
  - README.md
  - scripts/check.sh
  - ksem/klawc.py
  - compiler/build.py
  - ksem/merge_report.py
  - scripts/render_review.py
  - scripts/guide_check.py
  - scripts/guide_build.py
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
| pandoc + XeLaTeX (선택) | pandoc 3.x | 이 해설서 PDF 빌드용 (`scripts/guide_build.py`) |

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
python3 scripts/render_review.py --build /tmp/kx --out /tmp/kx/REVIEW_CARDS.md

# 두 실행 사이의 발견 차이 보고서
python3 scripts/render_review.py --diff /tmp/old /tmp/kx --out /tmp/diff.md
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

## 7. 이 해설서를 갱신하고 PDF로 만들기

코드를 수정한 뒤 어느 장을 다시 봐야 하는지 확인하고, 색인과 PDF를 다시 만듭니다.

```bash
# origin/develop 이후 바뀐 소스가 설명된 장 찾기
python3 scripts/guide_check.py --affected

# 장의 머리말에서 docs/guide/index.json 과 docs/guide/README.md 차례 다시 만들기
python3 scripts/guide_check.py --write

# 한국어·영어 PDF 다시 만들기 (docs/guide/pdf/)
python3 scripts/guide_build.py

# 형식·색인·신선도·PDF 최신 여부 모두 검사
python3 scripts/guide_check.py --strict
```

이 명령들의 자세한 규칙은 `docs/guide/MAINTAINING.md`에 있습니다.
