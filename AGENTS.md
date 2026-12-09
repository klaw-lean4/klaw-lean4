# AGENTS.md — AI 에이전트와 기여자를 위한 규칙

이 저장소에서 일하는 AI 코딩 에이전트(Claude, Codex, Copilot, Cursor 등)와 사람 기여자가 함께 따르는 규칙입니다. 구조 설명은 `README.md`, 기법과 불변식은 `docs/RIGOR.md`에 있습니다.

## 목표

- 대한민국 법령의 모든 위계(헌법 → 법률 → 시행령 → 시행규칙 → 행정규칙 → 조례·규칙)를 컴파일러 이론과 Lean 4로 검증합니다.
- 같은 위계 안의 모순과 위계 사이의 모순을 찾습니다.
- **실행 중에는 사람이 판단하지 않습니다.** 원문을 넣으면 결정적으로 결과가 나와야 합니다.
- **논증이 건전한지 검수합니다.** 개별 모순 찾기와 함께, 검증에 쓰는 수학적·법철학적 명제(상위법·특별법·신법 우선, 예외의 우선순위, "이 법에 적합" 조건의 해소, 수치 구간 비교 등)가 Lean에서 일반 정리로 증명되고, 생성 코드는 그 정리를 적용만 하는지 확인합니다. 증명 없이 파이썬이 내린 판단은 결론이 아니라 후보입니다.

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
- **검증에는 LLM을 쓰지 않습니다.** 모순 판정, 등급, 증명, 해소 규칙 어디에도 LLM 출력이 들어가지 않습니다.
- 허용되는 쓰임은 하나입니다. **파싱에 실패한 문장**(`coverage.json`의 실패 버킷)을 LLM에 주고 정규화 규칙(술어 표, 렉서 규칙, 문법 규칙)의 갱신안을 받는 것입니다. 갱신안은 사람이 아니라 게이트가 받아들입니다.
  1. 갱신안은 데이터(규칙 표) 변경이어야 하고, 실행 코드는 그대로입니다.
  2. 전체 말뭉치를 다시 돌려 파싱률이 떨어지지 않고, 이미 파싱되던 문장의 IR이 바뀌지 않아야 합니다(바뀌면 거부하고 차이를 기록).
  3. `scripts/check.sh`가 CHECK OK여야 합니다.
  4. 받아들인 규칙은 어떤 실패 문장에서 나왔는지 출처를 남깁니다. 같은 입력과 같은 규칙 표에서는 늘 같은 결과가 나옵니다.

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

### 커밋 작성자
- 사람은 자기 이름과 GitHub noreply 이메일로 커밋합니다. 공용 서버의 저장소 설정(`.git/config`)에 이름을 박아 두지 말고 각자 `~/.gitconfig`에 둡니다.
- AI 에이전트 커밋은 작성자를 `Claude (klaw agent)`처럼 에이전트 이름으로 쓰고, 아래 브랜치 규칙에 따라 만든 작업 브랜치에만 올립니다. 메시지 끝에 세션 줄(`Claude-Session: …`)을 붙입니다.

### 브랜치 규칙
- `develop`이 기본 개발 브랜치입니다. **모든 개발 브랜치는 `develop` 하위에서(`develop`을 기준으로 분기하여) 작업 성격에 알맞은 카테고리 이름으로 분류해 생성해야 합니다.**
  - 형식: `<카테고리>/<작업명>` (예: `feat/<기능>`, `fix/<버그>`, `refactor/<대상>`, `docs/<문서>`, `test/<시험>`, `chore/<작업>`, `parser/<작업>`, `lean/<작업>` 등)
  - AI 에이전트도 마찬가지로 `develop`에서 분기하며, 에이전트별 접두어가 필요하면 `claude/<카테고리>-<작업명>`처럼 작업 성격이 드러나게 분류합니다.
- 개발 브랜치의 PR은 `develop`으로 보냅니다. `main`에는 `develop`에서 PR로만 반영합니다.
- 머지가 끝났거나 다른 브랜치로 대체된 작업 브랜치는 정리합니다.

### 공용 서버 작업 공간
- 공용 서버의 빌드용 워크트리는 브랜치를 바꾸지 않습니다. 자기 작업은 별도 클론이나 워크트리에서 합니다.

### PR 올리기 전에 다른 사람 PR부터 리뷰
- 사람이든 에이전트든, 자기 PR을 올리려면 먼저 다른 사람이 올려 둔 열린 PR(`gh api repos/{owner}/{repo}/pulls?state=open`)을 **모두** 리뷰합니다. 내 변경과 관계없는 파일을 건드리는 PR도 마찬가지입니다.
- 리뷰에는 무엇을 바꾸는지, `scripts/check.sh` 결과, 내 변경과 충돌하는지를 적고 그 PR에 남깁니다. 리뷰가 끝나야 내 PR을 엽니다.
- `main`으로 가는 PR은 사람이 승인하고 합칩니다. `develop`으로 가는 PR은 아래 "develop 자동 머지" 조건을 채우면 에이전트가 합칠 수 있습니다.

### develop 자동 머지
- 대상은 `develop`으로 가는 PR뿐입니다. `main`은 지금처럼 사람이 합칩니다.
- 조건을 모두 채워야 합니다.
  1. 서버에서 돌린 `scripts/check.sh`가 `CHECK OK`이고 CI도 통과했습니다.
  2. 작성자가 아닌 다른 에이전트가 **모두** Approve했습니다(지금은 둘).
  3. 남아 있는 변경 요청(Request changes)이 하나도 없습니다.
- 예외: Lean 커널(`lean/KLawC/Core/`, `lean/KLawC/Theories/`), 공리 감사(`lean/KLawC/Audit.lean`, `AuditCmd.lean`), CI 설정(`.github/workflows/`), `scripts/check.sh`, 이 규칙을 담은 `AGENTS.md`·`CLAUDE.md`·`CONTRIBUTING.md`를 건드리는 PR은 위 조건에 더해 사람 한 명의 승인이 있어야 합니다.
- 조건이 채워지면 마지막으로 승인한 에이전트가 squash merge합니다. 조건이 하나라도 빠지면 합치지 않고 PR에 무엇이 남았는지 적습니다.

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
