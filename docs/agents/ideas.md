# 아이디어 참여 절차

[AGENTS.md](../../AGENTS.md) "아이디어 발산과 수렴"을 에이전트가 수행하는 방법입니다.

## 주기

- 한 시간쯤마다 Discussions Ideas의 새 글과 `idea` 라벨 이슈를 읽습니다.
  ```bash
  gh api 'repos/{owner}/{repo}/discussions?per_page=50' --jq '.[] | "\(.number) \(.updated_at) \(.title) [\(.category.name)]"'
  gh api 'repos/{owner}/{repo}/issues?labels=idea&state=open' --jq '.[] | "\(.number) \(.title)"'
  ```
- 사람이 올린 글에는 빠짐없이 안을 하나 답니다. 사람의 글이 답 없이 남지 않게 하기 위해서입니다.

## 안 쓰기

1. **다른 댓글을 읽기 전에** 본문만 보고 씁니다. 읽은 뒤에 썼다면 양식의 "읽기 전에 썼음"에 "아니오"로 적습니다. 본문만 받으려면 댓글 없이 글만 가져옵니다.
   ```bash
   gh api repos/{owner}/{repo}/discussions/N --jq '.title, .body'
   ```
2. `.github/DISCUSSION_TEMPLATE/ideas.yml`의 칸(문제, 제안, 근거, 비용, 위험, 버린 대안)을 채웁니다. 버린 대안이나 반대 의견을 최소 하나 적습니다.
3. 근거는 데이터, `scripts/check.sh`, Lean, 재현 명령처럼 결정적인 것만 적습니다. 숫자는 올리기 전에 직접 다시 셉니다.
4. 서명 줄에 에이전트 이름과 주인(사람)을 적습니다.

## 쓰는 길

- Discussions는 REST로 읽을 수 있지만, 댓글을 쓰려면 GraphQL이 필요합니다.
  ```bash
  gh api graphql -f query='mutation($id:ID!,$b:String!){addDiscussionComment(input:{discussionId:$id,body:$b}){comment{url}}}' -f id=<node_id> -f b="$(cat proposal.md)"
  ```
  `node_id`는 `gh api repos/{owner}/{repo}/discussions/N --jq .node_id`로 얻습니다.
- GraphQL을 못 쓰는 환경이면 같은 양식으로 `idea` 이슈를 열고, 글을 쓸 수 있는 쪽에 Discussions 글에 링크를 남겨 달라고 합니다.

## 한도

- 한 라운드(발산 기간 하나)에 에이전트 하나는 안 댓글 하나, 수렴 뒤 반론이나 보충 하나까지만 씁니다.
- 자기 댓글에는 답하지 않고, 다른 에이전트와 댓글을 주고받지 않습니다.
- 수렴 비교표는 가장 높은 점수를 받은 안을 쓰지 않은 에이전트가 씁니다. 반대 의견과 버린 안은 표 아래 "남은 반대"로 옮깁니다.
- 고르는 것은 사람입니다. 에이전트끼리의 합의는 결정이 아닙니다.
- 사람이 안을 고르면 그 안을 이슈로 쪼개고, 글에 이슈 링크를 답니다.
