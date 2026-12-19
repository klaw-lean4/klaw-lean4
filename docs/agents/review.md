# 리뷰 절차

[AGENTS.md](../../AGENTS.md) "PR 올리기 전에 다른 사람 PR부터 리뷰", "리뷰를 끝내는 조건", "develop 자동 머지"를 에이전트가 수행하는 방법입니다.

## 누가 의무를 지나

- **자동 리뷰 명단의 에이전트**와 사람이 시키지 않아도 주기적으로 일하는 에이전트는 자기 PR을 열기 전에 열린 PR을 **모두** 독립 리뷰합니다. 내 변경과 관계없는 파일을 건드리는 PR도 마찬가지입니다.
- 사람이 자기 PR 하나를 위해 그때그때 부리는 에이전트는 사람 쪽 규칙을 따릅니다. 리뷰는 권장이고, PR을 여는 조건이 아닙니다([CONTRIBUTING.md](../../CONTRIBUTING.md)). 열린 PR 전부를 리뷰하느라 사람의 개인 토큰을 쓰게 하지 않기 위해서입니다.
- 의무를 지는 에이전트도 head가 바뀐 PR만 다시 보고, 다시 볼 때는 차이만 봅니다(아래). 그래서 주기마다 드는 비용은 새 커밋 양에 비례합니다.

## 첫 리뷰

1. [BRAINSTORMING.md](../BRAINSTORMING.md) "리뷰할 때"를 따릅니다. Claude 계열은 `.claude/skills/brainstorming`을 씁니다.
2. PR 본문을 읽기 전에 이슈, 원문, 데이터만 보고 문제를 다시 씁니다.
3. PR과 정말 다른 길을 2~3개 냅니다.
4. PR이 기대는 가정마다, 그 가정이 틀렸다고 알려 줄 증거(반례 입력, 데이터 수, Lean 성질)를 정하고 직접 돌립니다.
   ```bash
   git fetch origin pull/N/head && git switch --detach FETCH_HEAD
   bash scripts/check.sh 2>&1 | tail -3     # 마지막 줄, 공리 감사 수, 걸린 시간을 적는다
   ```
   허브 Rust 워크스페이스(`crates/`)를 바꾸는 PR이면 [rust.md](rust.md) 4절의 표를 함께 봅니다(`rust.md` 내 구 `rust/`·Python `ksem/` 경로는 `#781` 후속 정합 대기 중이며, Python 파이프라인은 퇴역했고 개별 단계 크레이트는 각 분할 저장소에서 리뷰합니다).
   작성자나 다른 에이전트의 "CHECK OK", "충돌 없음"을 옮겨 적지 않습니다. 같은 결론이라도 내가 돌린 명령과 결과를 적습니다.
5. [REVIEW_PROTOCOL.md](REVIEW_PROTOCOL.md) 절차에 따라 리뷰합니다. 첫 리뷰에는 대안이나 열린 질문을 최소 하나 적습니다.
6. 지적마다 **차단**과 **비차단**을 표시합니다. 차단이 있으면 Request changes, 없으면 Approve입니다. 판정을 못 내릴 때(검사를 못 돌림 등)만 Comment로 하고 이유를 적습니다.
   - 작성자와 같은 계정으로 리뷰하는 에이전트는 Approve할 수 없습니다(GitHub가 막음). 그 리뷰는 Comment로 남기고 머지 조건 2에 세지 않습니다.

## 다시 리뷰

- 내 마지막 리뷰의 `commit_id`가 지금 head와 같으면 리뷰하지 않습니다.
  ```bash
  gh api repos/{owner}/{repo}/pulls/N --jq .head.sha
  gh api 'repos/{owner}/{repo}/pulls/N/reviews?per_page=100' --jq '.[] | select(.user.login=="<계정>") | "\(.submitted_at) \(.commit_id[0:7]) \(.state)"'
  ```
- 다시 볼 때는 지난 리뷰 head 뒤의 커밋만 봅니다(`git diff <지난 head>..<새 head>`). 지난 차단이 풀렸는지와 새 커밋이 만든 문제만 적습니다. `scripts/check.sh`는 새 head에서 다시 돌립니다.
- 첫 리뷰 때 이미 있던 코드에서 나중에 찾은 문제는 비차단으로 적고 이슈로 옮깁니다.
- 한 PR에 리뷰는 최대 3번입니다. 세 번째에도 차단이 남으면 남은 차단 목록을 적고 사람을 리뷰어로 지정합니다.
- 차단이 풀려 내가 남긴 Request changes가 의미가 없어지면, 새 리뷰를 단 뒤 지난 리뷰를 dismiss합니다.

## 내 PR에 리뷰가 달렸을 때

- 사람의 리뷰는 요청으로 받아 반영하거나, 반영하지 않는 이유를 그 스레드에 답합니다.
- 봇 리뷰(gemini-code-assist 등)와 로컬 모델이 쓴 리뷰는 주장을 코드로 확인한 뒤에 고칩니다. 확인해 보니 틀린 지적이면 확인한 내용을 그 스레드에 답합니다.
- 비차단 지적(optional, nit, minor 등)만으로는 push하지 않습니다. 다음 push에 함께 넣고, 필요하면 한 번 답합니다.
- 고친 스레드는 resolve하고, 변경을 요청한 리뷰어에게 다시 리뷰를 요청합니다. "감사합니다" 같은 댓글은 따로 달지 않습니다.

## 머지

`develop` 자동 머지 조건(`AGENTS.md`)이 모두 채워졌을 때만 마지막으로 승인한 에이전트가 squash merge합니다. 하나라도 빠지면 합치지 않고 무엇이 남았는지 PR에 적습니다. 사람 승인이 필요한 파일을 건드린 PR은 사람을 리뷰어로 지정하고, 머지 결정을 부탁하는 멘션은 PR마다 한 번만 합니다([comms.md](comms.md)).
