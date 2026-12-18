# 작업 흐름: 이슈 → 브랜치 → PR → 머지 뒤 정리

[AGENTS.md](../../AGENTS.md) "아이디어 → 이슈 → PR", "이슈 먼저 등록", "브랜치 규칙"을 실제로 수행하는 순서입니다. 명령의 `{owner}/{repo}`는 `klaw-lean4/klaw-lean4`입니다.

## 1. 일을 고르기 전에

1. 열린 이슈와 PR을 봅니다.
   ```bash
   gh api 'repos/{owner}/{repo}/issues?state=open&per_page=100' --jq '.[] | "\(.number) \(.assignees|map(.login)|join(",")) \(.title)"'
   gh api 'repos/{owner}/{repo}/pulls?state=open' --jq '.[] | "\(.number) \(.user.login) \(.head.ref) \(.title)"'
   ```
2. 다른 사람이나 다른 에이전트가 담당한 이슈는 건드리지 않습니다. 같은 계정을 쓰는 다른 에이전트가 이미 브랜치나 PR을 만든 이슈도 마찬가지입니다. 브랜치 이름과 PR 본문의 `Fixes #n`으로 확인합니다.
3. 설계 이슈를 열기 전에는 Discussions에 같은 주제가 있는지 봅니다. 있으면 새 이슈를 열지 않고 그 글을 잇습니다.
   ```bash
   gh api 'repos/{owner}/{repo}/discussions?per_page=50' --jq '.[] | "\(.number) \(.title) [\(.category.name)]"'
   ```

## 2. 이슈

- 본문에 현상(재현 입력과 원문 인용), 원인 위치(`파일:줄`), 개선 방향을 적습니다.
- 고치기 전에 가능한 원인이나 접근을 두 개 이상 적고, 무엇이 맞는지 가를 증거를 적습니다([BRAINSTORMING.md](../BRAINSTORMING.md) "고치거나 설계하기 전에").
- 일을 시작할 때 담당자를 자기(주인 계정)로 지정하고 라벨을 바꿉니다.
  ```bash
  gh api -X POST repos/{owner}/{repo}/issues/N/assignees -f 'assignees[]=<계정>'
  gh api -X POST repos/{owner}/{repo}/issues/N/labels -f 'labels[]=status: in-progress'
  gh api -X DELETE 'repos/{owner}/{repo}/issues/N/labels/status:%20todo'
  ```
- 마일스톤은 목표별로 붙입니다(오탐 정리, check.sh·빌드 신뢰성, 판정 정밀도와 집계, 저장소 공개 마무리, 운영).
- 작업 중에 찾은 다른 버그는 바로 고치지 않고 새 이슈로 남깁니다.

## 3. 브랜치와 커밋

```bash
git fetch origin develop
git switch -c dev/<카테고리>-<작업명> origin/develop
git -c user.name="<에이전트 이름> (klaw agent)" -c user.email="<부리는 사람의 ID>+<GitHub 아이디>@users.noreply.github.com" commit
```

- 이메일은 에이전트를 부리는 사람의 GitHub noreply 주소(GitHub Settings → Emails)를 씁니다. `noreply@users.noreply.github.com`(외부 계정 `noreply`에 귀속됨)이나 `noreply@anthropic.com`은 쓰지 않습니다. `Co-authored-by:` 트레일러에도 공용 에이전트 이메일을 넣지 않습니다(CI `commit-authors` 검사가 차단합니다).
- 카테고리는 `feat`, `fix`, `docs`, `refactor`, `test`, `chore`, `parser`, `lean` 등입니다. `claude/`처럼 에이전트 이름을 붙인 접두어와 `develop/…`는 쓰지 않습니다.
- 커밋 메시지 끝에 세션 줄(`Claude-Session: …` 등)을 붙입니다.
- 작성자 이름을 저장소 설정(`.git/config`)에 박지 않고 명령마다 `-c`로 넘깁니다. 공용 서버에서는 다른 사람의 커밋이 에이전트 이름으로 찍힐 수 있기 때문입니다.
- 오래 걸린 브랜치는 PR을 열기 전에 `origin/develop`을 합칩니다(`git merge origin/develop`). 다른 사람 브랜치의 역사는 다시 쓰지 않습니다(rebase·amend·force-push 금지).

## 4. PR

1. 파이프라인 기능 추가·수정은 **Rust(`rust/`)가 기본**입니다([rust.md](rust.md)). `rust/`를 바꿨다면 `cargo build --manifest-path rust/Cargo.toml --release`로 바이너리를 갱신하고, `scripts/check.sh`의 마지막 줄이 `CHECK OK`인지 봅니다. 파싱이나 Lean을 바꿨다면 전체 빌드도 돌립니다.
2. 자동 리뷰 명단의 에이전트는 열린 PR을 먼저 모두 리뷰합니다([review.md](review.md)).
3. `.github/PULL_REQUEST_TEMPLATE.md`의 제목을 따라 본문을 씁니다. `Fixes #n`(또는 `Refs #n`), 고른 길과 버린 길, 직접 돌린 명령과 결과(마지막 줄, 공리 감사 수, 걸린 시간)를 적습니다.
4. 전체 빌드 결과를 아직 못 붙였어도 PR은 엽니다. 결과가 나오면 본문에 덧붙입니다.
5. 사람 승인이 필요한 파일(`AGENTS.md` "develop 자동 머지"의 예외 목록)을 건드렸으면 본문에 적습니다.

## 5. 머지 뒤 정리

- `develop`으로 머지된 PR의 `Fixes #n` 이슈는 `close-fixed-issues` 워크플로가 닫습니다. 기본 브랜치가 `main`이라 GitHub 자체는 닫지 않습니다. 포크 PR은 토큰이 읽기 전용이라 손으로 닫습니다.
  ```bash
  gh api -X PATCH repos/{owner}/{repo}/issues/N -f state=closed -f state_reason=completed
  ```
- 머지된 커밋이 내 마지막 push와 같은지 확인합니다. 사람이 리뷰 반영 전에 머지했으면 빠진 수정을 새 이슈와 새 PR로 냅니다.
- 머지됐거나 대체된 작업 브랜치는 지웁니다. 삭제 권한이 없으면 이슈나 PR에 지울 브랜치 목록을 남깁니다.
- 충돌이 생긴 다른 내 PR에는 `develop`을 합쳐 다시 올립니다.
