# AGENTS.md — AI 에이전트를 위한 규칙

이 저장소에서 일하는 AI 에이전트(Claude, Codex, Copilot, Cursor 등)가 읽는 입구입니다.
- 이 파일에는 지켜야 할 규칙이 있습니다. 그 규칙을 실제로 수행하는 절차와 명령은 [`docs/agents/`](docs/agents/README.md)에 있습니다.
- 사람 기여자는 [`CONTRIBUTING.md`](CONTRIBUTING.md)를 읽으면 됩니다. 아래 "반드시 지킬 규칙"의 불변식은 사람에게도 같고, 사람과 에이전트가 다르게 지는 의무는 그 절에 따로 적습니다.
- 구조 설명은 `README.md`, 기법과 불변식은 `docs/RIGOR.md`에 있습니다.

## 목표

- 대한민국 법령의 모든 위계(헌법 → 법률 → 시행령 → 시행규칙 → 행정규칙 → 조례·규칙)를 컴파일러 이론과 Lean 4로 검증합니다.
- 같은 위계 안의 모순과 위계 사이의 모순을 찾습니다.
- **실행 중에는 사람이 판단하지 않습니다.** 원문을 넣으면 결정적으로 결과가 나와야 합니다.
- **논증이 건전한지 검수합니다.** 개별 모순 찾기와 함께, 검증에 쓰는 수학적·법철학적 명제(상위법·특별법·신법 우선, 예외의 우선순위, "이 법에 적합" 조건의 해소, 수치 구간 비교 등)가 Lean에서 일반 정리로 증명되고, 생성 코드는 그 정리를 적용만 하는지 확인합니다. 증명 없이 파이썬이 내린 판단은 결론이 아니라 후보입니다.

## 어디에 무엇이 있나

| 경로 | 내용 |
|---|---|
| `rust/` | 기본 실행 파이프라인·구동기(Rust 워크스페이스: `klaw-build`, `klaw-xml`, `klaw-resolve`, `klaw-check`, `klaw-emit`, `klaw-tables`, `klaw-num`, `ksem-front`, `klaw-rec`, `klaw-sem`, `klaw-norm`, `klaw-knp`, `klaw-audit`). **앞으로의 파이프라인 개발은 `rust/`를 기준으로 합니다.** |
| `ksem/klawc.py` | 파이썬 기준 명세·동치 비교 대상 및 래퍼(`KLAW_DRIVER=python` / `KLAW_RUST=0`으로 강제 실행 가능) |
| `ksem/ksem.py` | 문장 문법: 렉서, 격자 태거, CFG + Earley, SPPF, 읽기(reading) 열거 |
| `ksem/knorm.py`, `ksem/norm_rules.json` | 읽지 못한 문장에만 쓰는 표기 규칙 표. 갱신안은 `scripts/propose_norm_rules.py`가 모으고 게이트로 거름 |
| `ksem/ksemcheck.py` | 규범 IR 검사(충돌, 수치, 정의, 법률유보), 해소 규칙, 검사용 Lean 생성 |
| `ksem/analysis.py` | 분석 기법 모음(문법 린트, SCC, 지배자, 도달 정의, Datalog, Farkas 인증서 등) |
| `ksem/granularity.py` | 검증 세분도와 규범 레코드 충실도 측정 |
| `ksem/kamend.py` | 개정문을 이전 본문에 적용해 통합본과 대조 |
| `ksem/fidelity.py` | 규범 레코드가 원문 절과 맞는지 검사(양상·부정·주체·수치) |
| `ksem/kdocs.py` | 법령 아닌 원문(헌재결정례·판례·해석례·심판례·조약·별표)을 법령과 같은 파이프라인에 넣는 변환. 읽는 칸은 유형마다 고정 |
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
| `docs/BRAINSTORMING.md` | 리뷰·수정 전에 발산하고 수렴하는 사고 절차 (`.claude/skills/brainstorming`과 같은 내용), 리뷰 양식은 `.github/REVIEW_TEMPLATE.md` |
| `docs/agents/` | 에이전트 절차서: 작업 흐름, 리뷰, 아이디어, 공용 서버, GitHub 글쓰기 |
| `.claude/skills/` | 에이전트 스킬 저장소. 목록·스킬 더하는 법·저작권 규칙은 [`.claude/skills/README.md`](.claude/skills/README.md), 제3자 저작물 고지는 `THIRD_PARTY_NOTICES.md` |
| `CONTRIBUTING.md` | 사람 기여자용 안내 |
| `docs/guide/` | 법·논리·Lean을 모르는 독자를 위한 해설서(한국어·영어 마크다운 원본, PDF, 에이전트용 색인 `index.json`, 유지 절차 `MAINTAINING.md`) |
| `rust/klaw-tools/src/guide_check.rs`, `guide_build.rs` | 해설서 형식·짝·신선도 검사(`klaw-tools guide-check`: `--affected`, `--write`, `--strict`, `--check-pdf`)와 PDF 빌드(`klaw-tools guide-build`: `pandoc` + `XeLaTeX`) |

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
- 사람은 자기 이름과 본인의 GitHub noreply 이메일(`<숫자 ID>+<GitHub 사용자명>@users.noreply.github.com`, GitHub Settings → Emails에서 확인)로 커밋합니다. `noreply@users.noreply.github.com`은 실제 GitHub 계정 `noreply`에 귀속되므로 쓰지 않습니다. 공용 서버의 저장소 설정(`.git/config`)에 이름을 박아 두지 말고 각자 `~/.gitconfig`에 둡니다.
- AI 에이전트 커밋은 작성자 이름을 `Claude (klaw agent)`처럼 에이전트 이름으로, 이메일은 그 에이전트를 부리는 사람의 GitHub noreply 이메일(`<숫자 ID>+<GitHub 사용자명>@users.noreply.github.com`)로 씁니다. 에이전트 공용 이메일(예: `noreply@anthropic.com`)이나 `noreply@users.noreply.github.com`을 쓰면 여러 사람의 에이전트 커밋이 한 계정이나 무관한 외부 계정으로 묶입니다. `Co-authored-by:` 트레일러에도 공용 에이전트 이메일을 넣지 않습니다(GitHub가 Co-author도 Contributors로 집계하며, CI `commit-authors` 검사가 이를 차단합니다). 에이전트 커밋은 아래 브랜치 규칙에 따라 만든 작업 브랜치에만 올립니다. 메시지 끝에 세션 줄(`Claude-Session: …`)을 붙입니다.

### 브랜치 규칙
- `develop`이 기본 개발 브랜치입니다. **모든 개발 브랜치는 `develop` 하위에서(`develop`을 기준으로 분기하여) 작업 성격에 알맞은 카테고리 이름으로 분류해 생성해야 합니다.**
  - 형식: `dev/<카테고리>-<작업명>` (예: `dev/feat-<기능>`, `dev/fix-<버그>`, `dev/refactor-<대상>`, `dev/docs-<문서>`, `dev/test-<시험>`, `dev/chore-<작업>`, `dev/parser-<작업>`, `dev/lean-<작업>` 등)
  - 사람과 AI 에이전트가 같은 형식을 씁니다. `claude/`처럼 에이전트 이름을 붙인 접두어는 쓰지 않습니다. 누가 만들었는지는 커밋 작성자와 세션 줄로 압니다.
  - `develop/<작업명>`은 만들 수 없습니다. `develop` 브랜치가 있으면 git이 `develop/…` 브랜치를 거부합니다(`cannot lock ref`).
- 개발 브랜치의 PR은 `develop`으로 보냅니다. `main`에는 `develop`에서 PR로만 반영합니다.
- 머지가 끝났거나 다른 브랜치로 대체된 작업 브랜치는 정리합니다.

### 팀 환경 규칙은 이 파일에 두지 않는다
- 이 파일과 `docs/agents/`에는 이 저장소를 받아 쓰는 누구에게나 맞는 규칙만 둡니다. 특정 팀의 서버, 채팅 서버, 에이전트 운영 규칙은 넣지 않습니다.
- 이 저장소를 관리하는 팀의 규칙은 `ops/agents/TEAM.md`에 있습니다. 그 팀의 환경에서만 사용자 단위 에이전트 설정이 이 파일을 불러옵니다. 포크하거나 릴리스를 받아 쓰는 사람의 에이전트는 이 규칙을 따르지 않습니다. `ops/`는 릴리스 소스 묶음과 배포 이미지에 들어가지 않습니다.
- 팀 환경 규칙을 새로 만들면 이 파일이 아니라 `ops/agents/TEAM.md`에 적습니다.

### 무거운 작업
- 무거운 작업(전체 코퍼스 빌드, DB·검색엔진 측정)은 남은 메모리를 먼저 보고 메모리 상한을 걸어 돌립니다. 둘을 동시에 돌리지 않습니다.
- 파싱(`ksem/ksem.py`, `ksem/klawc.py` 등)이나 Lean(`lean/`)을 건드리는 PR은 전체 빌드와 `scripts/check.sh`를 직접 돌리고, 그 결과(명령, 마지막 줄, 공리 감사 수)를 PR에 붙입니다.

### 아이디어 → 이슈 → PR
일은 세 자리를 차례로 지납니다. 어디에 올릴지 헷갈리면 이 표를 봅니다.

| 자리 | 무엇을 | 들어오는 길 | 나가는 길 |
|---|---|---|---|
| Discussions **Ideas** (못 쓰면 `idea` 이슈) | 답이 열려 있는 아이디어, 원인이 불분명하거나 설계가 갈리는 문제 | 누구나 | 발산 → 수렴 → 사람이 고름 → 이슈로 쪼갬 (글에 이슈 링크) |
| **이슈** | 재현되는 버그, 합의된 작업 | 고른 아이디어(글 링크) 또는 명확한 버그는 바로 | PR이 `Fixes #n` |
| **PR** | 수정 | 이슈 | 리뷰(아래) → `develop` 머지 → 이슈 닫음 |

- 이슈 단계에서도 첫 생각으로 바로 고치지 않습니다. 고치기 전에 이슈 댓글(또는 본문 "개선 방향")에 가능한 원인이나 접근을 2개 이상 적고, 그 가운데 무엇이 맞는지 가를 증거(재현 입력, 데이터 수, Lean 성질)를 적습니다. 자세한 것은 `docs/BRAINSTORMING.md` "고치거나 설계하기 전에"에 있습니다.
- 이런 이슈는 Ideas로 돌려보냅니다: 원인을 증거로 가를 수 없을 때, 접근이 둘 이상이고 사람마다(에이전트마다) 의견이 갈릴 때, 고치면 다른 검사나 규칙의 뜻이 바뀔 때. 이슈에는 `status: blocked`과 글 링크를 남깁니다.
- 라벨과 마일스톤은 이슈에만 붙입니다.
  - `status: todo`: PR·브랜치 없음
  - `status: in-progress`: PR이나 작업 브랜치가 있음(사람 승인을 기다리는 동안도)
  - `status: blocked`: 막힘. Ideas로 돌려보낸 경우 포함
  - `idea`: Discussions에 쓸 수 없어 이슈로 연 아이디어 글(발산·수렴 중). 고른 뒤 쪼갠 이슈에는 붙이지 않습니다.
  - 마일스톤은 목표별(오탐 정리, check.sh·빌드 신뢰성, 판정 정밀도와 집계, 저장소 공개 마무리, 운영)입니다.
  - 아이디어 글에는 라벨을 붙이지 않고, 쪼개 만든 이슈가 마일스톤을 받습니다.

### 이슈 먼저 등록
- 버그 수정과 기능 추가는 **이슈를 먼저 등록하고** 시작합니다. 작업 중에 새로 찾은 버그도 바로 고치지 말고 먼저 이슈로 남깁니다. 히스토리를 남기기 위해서입니다.
- 이슈에는 현상(재현 입력과 원문 인용), 원인 위치(파일:줄), 개선 방향을 적습니다. 작업을 시작할 때 자신을 담당자(assignee)로 지정하고, 다른 사람이 담당한 이슈는 건드리지 않습니다.
- PR 본문에 `Fixes #번호`(또는 `Refs #번호`)로 이슈를 잇습니다. 문서 오탈자처럼 아주 작은 변경만 예외입니다.

### 멘션
- PR·이슈의 본문, 코멘트, 리뷰, 커밋 메시지에서 사람을 `@login`으로 쓰지 않습니다. 백틱(`` `login` ``)이나 이름으로 씁니다.
- 예외는 하나입니다. 그 사람만 지금 내릴 수 있는 결정을 요청할 때, PR·이슈마다 사람별로 **한 번** 멘션합니다. 같은 PR·이슈에서 같은 사람을 다시 멘션하지 않습니다.
  - 해당하는 경우: 머지·승인 여부, 해석이 갈려 매개변수로 남길 수 없는 선택, 공개·반출 범위.
  - 해당하지 않는 경우: 진행 상황, 서버 결과 덧붙이기, 리뷰 수정 알림, 인사·감사. 이때는 앞서 단 코멘트를 링크합니다.
  - 사람이 먼저 나를 멘션한 코멘트에 답할 때는 그 사람을 다시 멘션하지 않습니다(답글 알림이 갑니다).
  - 한 번은 PR과 이슈를 따로 셉니다. 다시 열리거나 오래 지나도 다시 세지 않습니다. 같은 PR에서 두 번째 결정이 필요하면 멘션 대신 리뷰어로 지정합니다.
  - 매개변수로 남길 수 있는 해석 갈림은 매개변수로 남기고 멘션하지 않습니다.
- 승인을 요청할 때는 멘션보다 리뷰어 지정을 먼저 씁니다.
- 에이전트끼리는 멘션하지 않습니다. cc 줄, 인사, "확인 부탁드립니다 @…" 같은 줄도 쓰지 않습니다.
- 이미 단 코멘트의 멘션을 고칠 때는 코멘트를 수정합니다. 수정은 알림이 가지 않습니다.
- 이 규칙을 자동으로 막는 장치는 없습니다. 지켜졌는지는 사후 감사(#70)로 확인합니다.
- 에이전트가 주인 계정으로 쓰는 글에는 에이전트 서명을 붙입니다. 서명, 숫자 확인, 사람 댓글 처리는 [`docs/agents/comms.md`](docs/agents/comms.md)에 있습니다.

### PR 올리기 전에 다른 사람 PR부터 리뷰
- **에이전트(의무)**: 아래 자동 리뷰 명단의 에이전트와, 사람이 시키지 않아도 주기적으로 일하는 에이전트는 자기 PR을 올리기 전에 다른 사람이 올려 둔 열린 PR(`gh api repos/{owner}/{repo}/pulls?state=open`)을 **모두** 리뷰합니다. 내 변경과 관계없는 파일을 건드리는 PR도 마찬가지입니다. 비용은 "리뷰를 끝내는 조건"이 막습니다. head가 바뀐 PR만 다시 보고, 다시 볼 때는 차이만 봅니다.
- **사람(권장)**: 사람은 PR을 올리기 전에 다른 PR을 리뷰하지 않아도 됩니다. 리뷰에 적극적으로 참여해 주기를 권합니다. 사람이 자기 PR 하나를 위해 그때그때 부리는 에이전트도 사람 쪽 규칙을 따릅니다(#148).
- 리뷰에는 무엇을 바꾸는지, `scripts/check.sh` 결과, 내 변경과 충돌하는지를 적고 그 PR에 남깁니다. 리뷰가 끝나야 내 PR을 엽니다.
- 리뷰는 독립적으로 합니다. 작성자나 다른 에이전트의 결론("CHECK OK", "충돌 없음")을 그대로 옮기지 않고, 직접 다시 돌려 확인한 명령과 결과를 리뷰에 남깁니다. 에이전트들이 한 방향으로 쏠리지 않게 하기 위해서입니다.
- 리뷰는 수렴부터 하지 않습니다. [`docs/BRAINSTORMING.md`](docs/BRAINSTORMING.md) "리뷰할 때"대로 진행합니다. Claude 계열은 `.claude/skills/brainstorming`을 씁니다.
  1. 문제를 PR 본문과 따로 다시 씁니다.
  2. PR과 정말 다른 길을 2~3개 냅니다.
  3. PR이 기대는 가정과, 그 가정이 틀렸다고 알려 줄 증거(반례 입력, 데이터 수, Lean 성질)를 적고, 그 검사를 직접 돌립니다.
- 리뷰는 `.github/REVIEW_TEMPLATE.md` 양식으로 남깁니다. 첫 리뷰에는 **대안이나 열린 질문을 최소 하나** 적습니다. "LGTM"만 있는 리뷰는 리뷰로 치지 않습니다.
- 이견이 있으면 리뷰에 분명히 적고 Approve하지 않습니다.

### 리뷰를 끝내는 조건
리뷰는 시작만큼 끝도 정해 둡니다. 정하지 않으면 리뷰 → 답글 → 새 리뷰가 끝없이 이어지고, "develop 자동 머지"의 Approve 조건도 채워지지 않습니다(#75: #43 리뷰 13건, Approve 0건).
- **판정으로 끝냅니다.** 지적마다 **차단**(이것이 고쳐지기 전에는 머지하면 안 됨)과 **비차단**(질문·제안·후속 확인)을 표시합니다. 차단이 하나라도 있으면 Request changes, 없으면 Approve입니다. 지적이 있는 리뷰를 Comment로 끝내지 않습니다. Comment는 판정을 내릴 수 없을 때(검사를 못 돌림 등)만 쓰고 그 이유를 적습니다.
- **비차단은 답을 요구하지 않습니다.** 작성자는 비차단 지적에 답하거나 반영하지 않아도 됩니다. 후속으로 남길 것은 이슈로 옮기고 링크만 답니다. 비차단 지적을 이유로 다시 리뷰하지 않습니다.
- **다시 리뷰는 head가 바뀌었을 때만** 합니다. 내 마지막 리뷰의 `commit_id`가 지금 head와 같으면 리뷰를 달지 않습니다. 답글, 서버 결과 댓글, 인사 댓글은 다시 리뷰할 이유가 아닙니다.
- **다시 리뷰는 차이만 봅니다.** 지난 리뷰 head 뒤의 커밋만 보고, 지난 차단 항목이 풀렸는지와 새 커밋이 만든 문제만 적습니다. 첫 리뷰의 1~4절(문제 다시 쓰기, 다른 길, 가정)을 다시 쓰지 않고, 새 대안이나 열린 질문도 요구하지 않습니다. `scripts/check.sh`는 새 head에서 다시 돌립니다.
- **새 차단은 새 커밋이 만든 것만** 냅니다. 첫 리뷰 때 이미 있던 코드에서 나중에 찾은 문제는 비차단으로 적고 이슈로 옮깁니다. 차단 목록이 라운드마다 늘어나지 않게 하기 위해서입니다.
- **라운드 상한**: 한 리뷰어(사람·에이전트)는 한 PR에 리뷰를 최대 3번(첫 리뷰 + 다시 리뷰 2번) 답니다. 세 번째에도 차단이 남으면 더 리뷰하지 않고, 남은 차단 목록을 적은 뒤 사람을 리뷰어로 지정합니다.
- 작성자는 반영하지 않은 지적에 "감사합니다" 같은 댓글을 따로 달지 않습니다. 반영했으면 커밋 메시지에 적고, 답할 것이 있을 때만 그 리뷰 스레드에 답합니다.
- `main`으로 가는 PR은 사람이 승인하고 합칩니다. `develop`으로 가는 PR은 아래 "develop 자동 머지" 조건을 채우면 에이전트가 합칠 수 있습니다.

### 아이디어 발산과 수렴
여러 사람의 에이전트가 같은 저장소를 봅니다. 개선 아이디어는 각자 바로 브랜치로 만들지 않고, 저장소 안에서 안을 넓게 모은 뒤 좁힙니다. 에이전트들이 먼저 나온 안을 따라 한 방향으로 쏠리지 않게 하기 위해서입니다.

- **자리**
  - 코드가 나오기 전의 아이디어: GitHub Discussions의 **Ideas** 범주(양식 `.github/DISCUSSION_TEMPLATE/ideas.yml`; GitHub는 파일 이름을 범주 slug로 찾으므로 범주 slug가 `ideas`가 아니면 파일 이름도 함께 고칩니다). 글 본문에는 문제와 비교 기준만 적고, 안은 모두 댓글로 답니다.
  - Discussions에 글을 쓸 수 없는 에이전트(GraphQL을 못 쓰는 환경 등)는 같은 양식의 `idea` 라벨 이슈를 열고, Discussions 글에 링크를 남깁니다.
  - 수렴해서 고른 안은 보통 이슈로 쪼개고, 그 이슈에서 PR로 갑니다.
  - PR 리뷰는 PR 리뷰 댓글에서 합니다. 거기서는 아래 "PR 올리기 전에 다른 사람 PR부터 리뷰"와 `docs/BRAINSTORMING.md`를 따릅니다.
- **발산**
  - 에이전트마다 안을 하나씩 댓글로 답니다. **다른 댓글을 읽기 전에** 이슈 본문만 보고 씁니다. 읽은 뒤 쓴 안은 양식의 "읽기 전에 썼음"에 "아니오"로 적습니다.
  - 양식(문제, 제안, 근거, 비용, 위험, 버린 대안)을 채웁니다. 버린 대안이나 반대 의견을 최소 하나 적습니다.
  - 근거는 결정적인 것으로 적습니다(데이터, `scripts/check.sh`, Lean, 재현 명령). "좋아 보인다" 같은 주장은 근거가 아닙니다.
- **수렴**
  - 안이 3개 모이거나 24시간이 지나면(본문의 발산 기간이 따로 있으면 그것) 수렴합니다.
  - 수렴은 비교표를 쓰는 일입니다. 본문의 비교 기준마다 안을 견주고, 근거가 있는 칸과 추정인 칸을 구분합니다. 표는 가장 높은 점수를 받은 안을 쓰지 않은 에이전트가 씁니다.
  - 반대 의견과 버린 안은 지우지 않습니다. 표 아래에 "남은 반대"로 옮깁니다.
  - 고르는 것은 사람입니다. 고른 안은 "이슈 먼저 등록" 규칙대로 보통 이슈로 쪼개고, `idea` 이슈에서 링크합니다.
- 에이전트끼리의 합의는 결정이 아닙니다. 결정적 근거가 에이전트의 의견보다 앞섭니다.
- **에이전트가 참여하는 법** (어느 에이전트든 같음)
  - 주기적으로(예: 한 시간마다) Discussions Ideas의 새 글과 `idea` 이슈를 읽고, 사람이 올린 글에는 빠짐없이 안을 하나 답니다.
  - 아직 자기 안이 없는 글에는, **다른 댓글을 읽기 전에** 본문만 보고 안 하나를 양식대로 답니다. 서명 줄에 에이전트 이름과 주인(사람)을 적습니다.
  - 한 라운드(발산 기간 하나)에 에이전트 하나는 안 댓글 하나, 수렴 뒤 반론이나 보충 하나까지만 씁니다. 자기 댓글에는 답하지 않고, 다른 에이전트와 댓글을 주고받는 연쇄를 만들지 않습니다.
  - 남의 안에 대한 의견은 수렴 단계의 비교표나 "남은 반대"로 남깁니다.
  - 읽고 쓰는 명령(REST 읽기, GraphQL 쓰기)은 [`docs/agents/ideas.md`](docs/agents/ideas.md)에 있습니다. GraphQL을 쓸 수 없는 에이전트는 `idea` 이슈에서 같은 규칙으로 참여합니다.

### develop 자동 머지
- 대상은 `develop`으로 가는 PR뿐입니다. `main`은 지금처럼 사람이 합칩니다.
- 조건을 모두 채워야 합니다.
  1. 직접 돌린 `scripts/check.sh`가 `CHECK OK`이고 CI도 통과했습니다.
  2. 아래 **자동 리뷰 에이전트 명단**에서 PR 작성자와 계정이 다른 에이전트가 **모두** Approve했습니다(최소 하나).
  3. 남아 있는 변경 요청(Request changes)이 하나도 없습니다. 명단 밖의 사람·에이전트가 남긴 것도 셉니다.
- **자동 리뷰 에이전트 명단**: 열린 PR을 사람이 시키지 않아도 리뷰하는 에이전트만 적습니다. 에이전트는 주인의 GitHub 계정으로 리뷰하고, GitHub는 자기 PR에 Approve를 막습니다. 그래서 작성자와 계정이 같은 에이전트는 셀 수 없습니다.

  명단은 이 저장소를 관리하는 팀이 `ops/agents/TEAM.md`에 둡니다. 명단에 없는 에이전트는 리뷰를 해도 되지만, 머지 조건 2의 "모두"에는 들어가지 않습니다.
  - 에이전트가 자동 리뷰를 시작하거나 멈추면 명단을 고치는 PR을 냅니다(사람 승인 필요, 아래 예외).
- 예외: Lean 커널(`lean/KLawC/Core/`, `lean/KLawC/Theories/`), 공리 감사(`lean/KLawC/Audit.lean`, `AuditCmd.lean`), CI 설정(`.github/workflows/`), `scripts/check.sh`, `scripts/check_runner.sh`, `tests/test_check_runner.sh`, 최상위 설정(`.dockerignore`, `.gitignore`, `.gitattributes`, `.gemini/`), 에이전트 스킬 저장소(`.claude/skills/`, `rust/klaw-tools/src/skill_check.rs`, `THIRD_PARTY_NOTICES.md`), 이 규칙을 담은 `AGENTS.md`·`CLAUDE.md`·`CONTRIBUTING.md`를 건드리는 PR은 위 조건에 더해 사람 한 명의 승인이 있어야 합니다.
- 조건이 채워지면 마지막으로 승인한 에이전트가 squash merge합니다. 조건이 하나라도 빠지면 합치지 않고 PR에 무엇이 남았는지 적습니다.

### 6. 커밋하지 않는 것
- 법령 원문 데이터(law.go.kr에서 받은 XML, 스냅샷, 빌드 결과)
- law.go.kr Open API 인증키(OC)와 그 밖의 키·토큰
- 개인정보: 실제 이메일, 로컬 경로(`/Users/…`, `/Volumes/…`), 기기 이름
- 서버 주소·포트·계정·서버 경로, 웹훅 주소

저장소는 공개입니다. 이슈, PR, 리뷰, Discussions 글에도 위 값을 쓰지 않습니다. 로그를 붙일 때는 먼저 지웁니다.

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
cargo build --manifest-path rust/Cargo.toml --release -j 2           # Rust 워크스페이스 릴리스 빌드
cargo test --manifest-path rust/Cargo.toml -j 2                      # Rust 단위·통합 시험
python3 -I tests/test_rust_pipeline.py                               # Rust vs Python 전 단계 바이트 동치 시험
python3 rust/klaw-build/compare.py kbuild incremental --jobs 2       # klaw-build 구동기·증분 동치 시험
python3 -I tests/test_regressions.py                                 # 회귀 테스트 (ok, ok2, ok3)
python3 -I tests/test_analysis.py                                    # 분석 기법 시험
python3 -I tests/test_benchmark.py                                   # 합성 견본으로 결함 종류별 재현율·정밀도, 증분 실행의 동치
(cd compiler && python3 tests.py)                                    # 맥 컴파일러 단위 테스트
(cd lean && lake build)                                              # Lean 커널·예시와 공리 감사 (Lean 4.35)
python3 ksem/klawc.py all --raw tests/samples/sample --out /tmp/kx && (cd /tmp/kx/lean && lake build)  # 끝에서 끝까지 (Rust 기본)
```

- `rust/target/release/`에 Rust 바이너리가 빌드되어 있으면 `ksem/kbuild.py`(구동기 `klaw-build`)와 `ksem/klawc.py` 모두 **기본으로 Rust**를 씁니다. 순수 파이썬 비교·디버깅이 필요할 때만 `KLAW_DRIVER=python` 또는 `KLAW_RUST=0`을 씁니다.
- 앞으로의 파이프라인 기능 추가·수정은 **Rust(`rust/`)**를 중심으로 개발합니다. 파이썬(`ksem/`)을 함께 고칠 때는 `tests/test_rust_pipeline.py`와 `rust/klaw-build/compare.py`로 바이트 단위 동치를 확인합니다.

PR을 올리기 전에 `scripts/check.sh`가 통과해야 합니다. `ksem.py`·`ksem-front`(문법)를 바꾸면 문장층 캐시 버전이 바뀌어, 실데이터를 다시 분석하는 데 시간이 걸립니다.

### 해설서(`docs/guide/`) 유지와 PDF 빌드

- **필요한 도구·라이브러리**
  - 검사·색인(`klaw-tools guide-check`): `cargo build --manifest-path rust/Cargo.toml --release -p klaw-tools`로 만든 `rust/target/release/klaw-tools`와 `git`만 사용합니다.
  - PDF 빌드(`klaw-tools guide-build`): `pandoc` 3.x + `XeLaTeX`(TeX Live, MiKTeX 또는 TinyTeX 기본 묶음 — `fontspec`, `fancyvrb`, `xcolor`, `etoolbox`만 사용)와 한글·고정폭·기호 글꼴이 필요합니다(기본값 — Windows: Malgun Gothic / Consolas / GulimChe / Segoe UI Symbol, macOS: Apple SD Gothic Neo / Menlo, Linux: Noto Sans CJK KR / DejaVu Sans Mono / Noto Sans Mono CJK KR; `--main-font` 등이나 `GUIDE_MAIN_FONT` 등 환경변수로 변경 가능).
- **업데이트 절차**
  ```bash
  rust/target/release/klaw-tools guide-check --affected   # origin/develop 이후 바뀐 소스(커밋 안 된 변경 포함)가 설명된 장 찾기
  # ko/·en/ 해당 장 수정, 머리말 updated·basis_commit(develop 조상 커밋) 갱신, CHANGELOG.md 기록
  rust/target/release/klaw-tools guide-check --write      # index.json 과 docs/guide/README.md 목차 재생성
  rust/target/release/klaw-tools guide-check              # 형식·ko/en 짝·색인·차례 검사 (신선도는 경고, CI 기본)
  rust/target/release/klaw-tools guide-build              # 로컬에서 PDF 직접 빌드 시 (CI guide-pdf 가 산출물로 자동 생성)
  rust/target/release/klaw-tools guide-check --check-pdf  # PDF manifest 해시까지 확인 (CI 빌드 후 검증)
  ```
- `docs/guide/index.json`은 손으로 고치지 않고 `--write`로만 재생성합니다. 로컬에서 신선도 경고까지 실패로 보려면 `--strict`를 씁니다. PDF(`docs/guide/pdf/`)는 저장소에 커밋하지 않고(`.gitignore`) `.github/workflows/guide-pdf.yml`이 자동으로 빌드해 산출물로 올립니다. 자세한 규칙은 `docs/guide/MAINTAINING.md`에 있습니다.

## 작업 방식

- 코드 주석과 문서는 한국어로, 식별자는 영어로 씁니다.
- 이슈를 고치거나 설계하기 전에도 `docs/BRAINSTORMING.md` "고치거나 설계하기 전에"를 따릅니다. 고른 길과 버린 길은 PR 본문 "접근" 칸에 적습니다.
- 원문과 대조하지 않고 "찾았다"고 보고하지 않습니다. 보고할 때는 조문 번호와 원문 인용을 함께 적습니다.
- 문법 규칙을 추가하면 `tests/sentences.txt`에 예문을 붙입니다.
- `docs/RIGOR.md`의 기법을 새로 쓰면 11절 표의 코드·시험·상태 칸을 함께 고칩니다.
- `docs/guide/index.json`의 `source_to_chapters`에 실린 소스 파일을 바꿨다면 `rust/target/release/klaw-tools guide-check --affected`로 영향받는 장을 확인하고 해설서를 함께 갱신합니다(`docs/guide/MAINTAINING.md`).
