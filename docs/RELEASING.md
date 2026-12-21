# 릴리스

`develop`에 쌓인 작업을 정해진 기준으로 확인하고 `main`에 올리는 절차입니다. 설계와 논의는 #155에 있습니다.

## 버전

결과는 **코드**와 **법령 데이터 스냅샷 날짜** 두 가지로 정해집니다. 그래서 둘을 따로 적습니다.

| 무엇 | 어디에 | 꼴 |
|---|---|---|
| 코드 버전 | 저장소 뿌리 `VERSION`, 태그 `v<VERSION>` | SemVer `MAJOR.MINOR.PATCH` |
| 데이터 판 | CHANGELOG 절 제목, 릴리스 제목 | 스냅샷 날짜 `데이터 YYYY-MM-DD` |

- `develop`의 `VERSION`은 마지막으로 준비한 릴리스의 버전입니다(첫 릴리스 전에는 `0.0.0`).
- `1.0.0` 전까지(0.x):
  - **MINOR**: 지난 태그 뒤로 판정 결과에 닿는 경로(루트 `Cargo.toml`·`Cargo.lock`·`rust-toolchain.toml`, `crates/`, `lean/KLawC/`와 Lean 설정 파일, `pilot/`)가 바뀌었을 때.
  - **PATCH**: 그 경로가 그대로일 때(문서, 스크립트, CI, 새 데이터로 README 통계만 갱신 등).
  - 이 판단은 `cargo run -p klaw-tools -- release-check bump`가 `git diff`로 내립니다. 사람이 고르지 않습니다.
- 데이터만 새로 받으면 태그를 따로 만들지 않고, 다음 릴리스 절 제목의 데이터 날짜가 바뀝니다.
- `1.0.0` 조건은 따로 정합니다(마일스톤 "저장소 공개 마무리").

## 릴리스 기준

모두 채워야 `main`에 올립니다.

1. **`cargo run -p klaw-tools -- release-check check` 통과** (릴리스 머리에서 사람이 돌립니다. CI `release-gate`는 머리 브랜치가 `develop`인지 확인한 뒤 `scripts/check.sh`만 돌립니다.)
   - `VERSION`이 지난 태그보다 크고, 올림 폭이 위 규칙과 맞음
   - CHANGELOG에 그 버전 절이 있고 제목에 릴리스 날짜와 데이터 날짜가 있음
   - README 코퍼스 보고의 입력 스냅샷 날짜 = CHANGELOG 데이터 날짜
   - 절의 빌드 커밋이 릴리스 머리의 조상이고, 둘 사이에 결과 경로 변경이 없음
   - 데이터 날짜의 스냅샷 목록 `data/snapshots/<날짜>.json`이 있음
   - 머리 브랜치가 `develop`이고, `release-blocker` 라벨이 붙은 열린 이슈가 없음
2. **서버 `scripts/check.sh`가 `CHECK OK`**: 릴리스 머리에서. 명령, 마지막 줄, 공리 감사 수를 릴리스 PR에 붙입니다.
3. **CI 통과**: `check`, `kernel-replay`(`lake env leanchecker --fresh KLawC`), `governance`, CodeQL. 별도 설치 시험(`install-image`·`install-tarball`) 워크플로는 아직 없습니다.
4. **깨끗한 리눅스 설치**: `bash scripts/install.sh --check`가 새 클론에서 `CHECK OK`로 끝나는지 한 번 확인합니다.
5. **발견 차이**: 지난 릴리스가 있으면 `cargo run -p klaw-tools -- render-review --diff <지난 빌드> <이번 빌드> --out <파일>`의 새로 생김·사라짐 수를 릴리스 PR에 붙입니다.
6. **사람이 승인하고 합칩니다.** 방식은 **Create a merge commit**입니다. squash나 rebase를 하면 `main`과 `develop`의 이력이 갈라져 다음 릴리스 PR이 충돌합니다.

## 주기

- 매주 금요일(KST)에 후보를 봅니다. 기준을 모두 채우면 릴리스하고, 못 채우면 빠진 것을 #155(또는 그 주의 릴리스 추적 이슈)에 적고 다음 주로 넘깁니다.
- 빈 릴리스는 만들지 않습니다(`[Unreleased]`가 비어 있으면 `prepare`가 거부).
- 새 스냅샷의 전체 코퍼스 빌드가 끝나 README 통계가 바뀌면 주기와 상관없이 릴리스할 수 있습니다.
- 급한 수정도 `main`에 바로 올리지 않습니다. `develop`에 보통 PR로 합친 뒤 릴리스합니다.

## Dependabot 보안 업데이트

`.github/dependabot.yml`의 `target-branch: develop`은 버전 업데이트에만 적용됩니다. 보안 업데이트는 기본 브랜치(`main`)를 대상으로 열리므로 `release-gate`가 실패합니다(#1049). `main`에 바로 합치지 말고 아래 순서로 처리합니다.

1. 보안 업데이트 PR이 `main` 대상으로 열렸는지 확인합니다(`gh pr view <번호> --json baseRefName`).
2. 베이스를 `develop`으로 바꿉니다: `gh pr edit <번호> --base develop`. 바꿀 수 없으면 PR을 닫고 같은 변경을 `develop`에서 다시 엽니다.
3. 결합 범프가 나뉘었는지 봅니다. `codeql-action` init/autobuild/analyze와 `sha2`·`md-5`는 같은 버전이어야 하므로, 따로 온 PR은 순서대로 병합하거나 하나의 PR로 합쳐서 반영합니다.
4. `klaw-gov sensitive-scan --diff`와 `git diff --check`를 통과시킨 뒤 리뷰를 거쳐 `develop`에 합칩니다. `main` 반영은 다음 릴리스 승격 때 함께 들어갑니다.

## 절차

1. **변경 기록**: 결과 경로를 바꾸는 PR은 `CHANGELOG.md`의 `[Unreleased]`에 한 줄을 남깁니다(추가·바뀜·고침·뺌).
2. **코퍼스 빌드**: 릴리스할 코드로 전체 코퍼스 빌드를 돌리고 README `AUTO_CORPUS_REPORT`를 갱신한 PR을 `develop`에 합칩니다. 그 빌드의 코드 커밋을 적어 둡니다.
3. **준비 PR**: `develop`에서 `dev/chore-release-X.Y.Z` 브랜치를 만들고
   ```bash
   cargo run -p klaw-tools -- release-check bump      # 필요한 올림 폭과 다음 버전
   cargo run -p klaw-tools -- release-check prepare X.Y.Z --data <스냅샷 날짜> --build-commit <빌드 커밋>
   cargo run -p klaw-tools -- release-check check --worktree
   ```
   `prepare`는 `VERSION`, `CHANGELOG.md`를 바꾸고, 이미 있는 `data/snapshots/<날짜>.json`이 빌드 커밋과 맞는지 확인합니다. 스냅샷 목록(`data/snapshots/<날짜>.json`)을 만드는 도구는 아직 없어, 목록을 먼저 만들거나 커밋한 뒤 준비 PR을 엽니다. 이 PR을 `develop`에 합칩니다.
4. **릴리스 PR**: `develop → main` PR을 엽니다. 제목 `릴리스 vX.Y.Z · 데이터 YYYY-MM-DD`, 본문에 기준 2·5 결과와 CHANGELOG 절을 붙입니다. 사람을 리뷰어로 지정합니다.
5. **게시(수동)**: 사람이 merge commit으로 합친 뒤, 태그 `vX.Y.Z`를 달고 GitHub Release를 엽니다(본문은 CHANGELOG 절, 자산은 `klaw-lean4-X.Y.Z.tar.gz`). 게시 자동화(`release / publish`)는 아직 없습니다.
6. **릴리스에 들어가는 것**: 코드(원본 묶음)와 결과(README 코퍼스 통계, CHANGELOG)입니다. 법령 원문 XML(스냅샷 전체)과 서버 전용 코드는 넣지 않습니다.

## 릴리스에 들어가는 것

| 들어감 | 들어가지 않음 |
|---|---|
| 코드(원본 묶음) | 법령 원문 XML(스냅샷 전체, 계속 바뀜) |
| 스냅샷 요약 `data/snapshots/<날짜>.json` | law.go.kr Open API 인증키(OC). 쓰는 사람이 직접 받습니다 |
| 결과: README 코퍼스 통계, CHANGELOG | 서버 전용 코드 `ops/`, 서버 경로·계정 |

같은 결과를 다시 내려면: 같은 날짜의 스냅샷을 받고, 같은 버전의 코드로 `cargo build --release -p klaw-build`로 만든 `target/release/klaw-build full`을 돌립니다. law.go.kr는 지난 시점의 목록을 그대로 다시 주지 않으므로, 나중에 받은 스냅샷은 보통 다릅니다.

## 설치 (리눅스)

이번 판은 리눅스(x86_64)만 지원합니다. 판은 `lean/lean-toolchain`, `lean/lake-manifest.json`, `rust-toolchain.toml`이 정합니다.

컨테이너 이미지는 아직 게시하지 않았습니다(`ghcr.io` 게시 워크플로 없음). `Dockerfile`로 직접 만듭니다:

```bash
docker build -t klaw-lean4 .
docker run --rm klaw-lean4                       # check.sh
# 법령 원문은 따로 받습니다
docker run --rm -v <스냅샷>:/snap:ro -v <출력>:/out klaw-lean4 \
  target/release/klaw-build full --snap /snap --out /out --jobs 4 --lake --detc
```

원본 묶음 또는 클론:

```bash
# 필요한 것: gcc, jq, git, curl, tar
#   Debian/Ubuntu: sudo apt-get install gcc jq git curl tar
bash scripts/install.sh --check     # 도구 체인(RUSTUP_HOME·CARGO_HOME·ELAN_HOME)에만 설치, 마지막에 CHECK OK
```

`install.sh`는 시스템 패키지를 설치하지 않고, 사용자 도구 체인 디렉터리(`ELAN_HOME` 기본 `~/.elan`, `RUSTUP_HOME` 기본 `~/.rustup`, `CARGO_HOME` 기본 `~/.cargo`)에만 씁니다. Python 가상환경(`.venv`·`KLAW_VENV`)은 만들지 않습니다(#903). 경로는 환경변수 `ELAN_HOME`·`RUSTUP_HOME`·`CARGO_HOME` 으로 받습니다.

전체 코퍼스 빌드는 메모리를 많이 씁니다(자치법규 의미 단계 기준 작업당 약 6GB). 공용 서버에서는 메모리 상한을 걸고, 다른 전체 빌드와 함께 돌리지 않습니다.
