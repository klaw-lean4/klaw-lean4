# AGENTS.md — AI 에이전트와 기여자를 위한 규칙

이 저장소에서 일하는 AI 코딩 에이전트(Claude, Codex, Copilot, Cursor 등)와 사람 기여자가 함께 따르는 규칙입니다. 구조 설명은 `README.md`, 기법과 불변식은 `docs/RIGOR.md`에 있습니다.

## 목표

- 대한민국 법령의 모든 위계(헌법 → 법률 → 시행령 → 시행규칙 → 행정규칙 → 조례·규칙)를 컴파일러 이론과 Lean 4로 검증합니다.
- 같은 위계 안의 모순과 위계 사이의 모순을 찾습니다.
- **실행 중에는 사람이 판단하지 않습니다.** 원문을 넣으면 결정적으로 결과가 나와야 합니다.

## 어디에 무엇이 있나

| 경로 | 내용 |
|---|---|
| `ksem/klawc.py` | XML 파싱, 인용 링커(`resolve`), 구조 검사(`check`), Lean 생성(`emit`) |
| `ksem/ksem.py` | 문장 문법: 렉서, 격자 태거, CFG + Earley, SPPF, 읽기(reading) 열거 |
| `ksem/ksemcheck.py` | 규범 IR 검사(충돌, 수치, 정의, 법률유보), 해소 규칙, 검사용 Lean 생성 |
| `ksem/analysis.py` | 분석 기법 모음(문법 린트, SCC, 지배자, 도달 정의, Datalog, Farkas 인증서 등) |
| `ksem/granularity.py` | 검증 세분도와 규범 레코드 충실도 측정 |
| `ksem/kamend.py` | 개정문을 이전 본문에 적용해 통합본과 대조 |
| `ksem/fidelity.py` | 규범 레코드가 원문 절과 맞는지 검사(양상·부정·주체·수치) |
| `ksem/kfine.py` | 과태료 금액과 상한 추출 |
| `compiler/` | 맥 판 앞단과 링커. `ksem`과 N-버전 교차검증 |
| `lean/KLawC/Core/` | Lean 커널 어휘: `Level`, `Refs`, `Deontic`, `Arith`, `Farkas`, `Fine`, `Readings`, `OpenTexture` |
| `lean/KLawC/Theories/` | 한 번 증명해 두고 생성 코드가 적용만 하는 일반 정리(`Fit`, `Restrict`, `Consistency`, `DutyClash`, `GraphCheck`) |
| `lean/KLawC/Audit.lean` | 공리 감사(`#audit_axioms`) |
| `pilot/` | 헌법·국회법 정족수 시범판 |
| `tests/` | 회귀 테스트, 기법별 시험, 손으로 쓴 견본 XML. `test_benchmark.py`는 `samples/sample_ext/`로 결함 종류별 재현율·정밀도를 확인 |
| `scripts/check.sh` | 전체 검사 |
| `scripts/render_review.py` | 검토 카드와 스냅샷 간 발견 차이 보고서 |
| `docs/ROADMAP.md` | 로드맵과 진행 상태 |

`lean/KLawC`가 커널의 유일한 원본입니다. 생성기(`klawc.kernel_tree`)가 이 파일들을 생성 프로젝트에 그대로 복사합니다.

## 반드시 지킬 규칙

### 1. 실행 파이프라인에 LLM을 넣지 않는다
- 원문 → 문법 파서 → IR → Lean은 모두 결정적 코드입니다.
- LLM은 개발 중에 **문법 확장(규칙, 술어 표)을 제안할 때만** 씁니다. 제안은 테스트를 통과해야 들어옵니다.

### 2. AI가 조문을 Lean으로 직접 번역하거나 모순을 판정하지 않는다
- 조문을 Lean으로 옮기는 일은 문법과 의미 규칙만 합니다.
- 문법이 읽지 못한 문장은 억지로 채우지 않고 **"형식화 실패"**로 따로 셉니다. 실패도 결과입니다.
- 모순이라는 주장은 Lean 정리(증인 상황, 모든 상황, 모든 읽기)로만 합니다.

### 3. 해석이 갈리면 고르지 않는다
문법상 가능한 읽기를 모두 매개변수로 남기고, "모든 읽기에서" 또는 "어떤 읽기에서"로 증명합니다.

### 4. 공식 자료만 쓴다
- 법령 원문, 판례, 헌재결정례, 법령해석례만 씁니다.
- **학설과 논문은 쓰지 않습니다.**

### 5. 발견은 가치중립적으로 적는다
"인용 대상 조문이 없다", "상황 W에서 두 규범이 같은 행위에 반대 양상을 준다", "수치가 상위법 구간 밖에 있다"처럼 사실만 적습니다. "부당", "허점", "입법 의도" 같은 판단은 쓰지 않습니다.

### 6. 커밋하지 않는 것
- 법령 원문 데이터(law.go.kr에서 받은 XML, 스냅샷, 빌드 결과)
- law.go.kr Open API 인증키(OC)와 그 밖의 키·토큰
- 개인정보: 실제 이메일, 로컬 경로(`/Users/…`, `/Volumes/…`), 기기 이름

인증키는 환경변수나 명령행 인자로만 넘깁니다. 견본은 `tests/samples/`에 손으로 쓴 가짜 XML만 둡니다.

### 7. Lean 증명
- `sorry`, `native_decide`, `admit`, 새 `axiom`을 쓰지 않습니다. `scripts/check.sh`와 빌드 중 공리 감사가 막습니다.
- `opaque`는 `Core/OpenTexture.lean`에서만 씁니다.
- 커널 `decide`나 일반 정리로 닫습니다. `decide`로 닫는 함수는 구조적 재귀로만 정의합니다.
- 생성 파일(`Checks/`, `Refs/`, `Laws/`)은 손으로 고치지 않습니다. 생성기를 고치세요.
- 사람의 확인이 필요한 진술 옆에는 `-- REVIEW: #이슈번호`를 남깁니다.

### 8. 오탐을 확인하면 회귀 테스트로 남긴다
- 원문과 대조해 거짓으로 확인된 사례는, 고칠 때 `tests/test_regressions.py`에 최소 재현을 추가합니다.
- 두 링커가 일치하는 결과도 표본을 뽑아 원문과 대조합니다. 둘이 같은 버그를 공유할 수 있습니다.

### 9. 등급을 부풀리지 않는다
- **A**: 구조 결함, 커널이 확인
- **B**: 모든 상황에서 충돌
- **C**: 증인이 있거나 읽기에 따라 충돌
- **M**: 기계적 신호

증명되지 않은 것을 "오류"라고 쓰지 않습니다.

## 빌드와 테스트

```bash
scripts/check.sh    # 모두 한 번에. 마지막 줄이 CHECK OK 여야 함
```

`check.sh`가 하는 일은 다음과 같습니다. 하나씩 돌릴 때 참고하세요.

```bash
python3 -I tests/test_regressions.py          # 회귀 테스트 (ok, ok2, ok3)
python3 -I tests/test_analysis.py             # 분석 기법 시험
python3 -I tests/test_benchmark.py            # 합성 견본으로 결함 종류별 재현율·정밀도, 증분 실행의 동치
(cd compiler && python3 tests.py)             # 맥 컴파일러 단위 테스트
(cd lean && lake build)                       # Lean 커널·예시와 공리 감사 (Lean 4.35)
python3 ksem/klawc.py all --raw tests/samples/sample --out /tmp/kx && (cd /tmp/kx/lean && lake build)  # 끝에서 끝까지
```

PR을 올리기 전에 `scripts/check.sh`가 통과해야 합니다. `ksem.py`(문법)를 바꾸면 문장층 캐시 버전이 바뀌어, 실데이터를 다시 분석하는 데 시간이 걸립니다.

## 작업 방식

- 코드 주석과 문서는 한국어로, 식별자는 영어로 씁니다.
- 원문과 대조하지 않고 "찾았다"고 보고하지 않습니다. 보고할 때는 조문 번호와 원문 인용을 함께 적습니다.
- 문법 규칙을 추가하면 `tests/sentences.txt`에 예문을 붙입니다.
- `docs/RIGOR.md`의 기법을 새로 쓰면 11절 표의 코드·시험·상태 칸을 함께 고칩니다.
