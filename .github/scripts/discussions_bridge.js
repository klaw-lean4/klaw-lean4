// Discussions ↔ `idea` 이슈 다리 (#52). 워크플로 .github/workflows/discussions-bridge.yml 에서 부른다.
// 짝은 본문 첫 줄의 표지로 찾는다: 이슈 본문 "<!-- bridge discussion:N -->", Discussion 본문 "<!-- bridge issue:M -->".
const MARK = '<!-- bridge';
const CATEGORY = 'Ideas';
const LABEL = 'idea';

const mirrored = (body) => (body || '').includes(MARK);
const quote = (who, url, body) =>
  `${MARK} -->\n> **${who}** 님이 [원문](${url})에 쓴 글을 옮겼습니다.\n\n${body || ''}`;

async function repoInfo(github, owner, repo) {
  const q = `query($o:String!,$r:String!){repository(owner:$o,name:$r){id discussionCategories(first:50){nodes{id name}}}}`;
  const r = await github.graphql(q, {o: owner, r: repo});
  const cat = r.repository.discussionCategories.nodes.find((c) => c.name === CATEGORY);
  return {repoId: r.repository.id, categoryId: cat && cat.id};
}

async function issueForDiscussion(github, owner, repo, num) {
  const items = await github.paginate(github.rest.issues.listForRepo, {owner, repo, labels: LABEL, state: 'all', per_page: 100});
  return items.find((i) => (i.body || '').includes(`${MARK} discussion:${num} -->`));
}

async function discussionForIssue(github, owner, repo, issue) {
  const m = (issue.body || '').match(/<!-- bridge discussion:(\d+) -->/);
  if (m) return Number(m[1]);
  const q = `query($o:String!,$r:String!){repository(owner:$o,name:$r){discussions(first:100,orderBy:{field:CREATED_AT,direction:DESC}){nodes{number body}}}}`;
  const r = await github.graphql(q, {o: owner, r: repo});
  const d = r.repository.discussions.nodes.find((x) => (x.body || '').includes(`${MARK} issue:${issue.number} -->`));
  return d ? d.number : null;
}

async function discussionId(github, owner, repo, num) {
  const q = `query($o:String!,$r:String!,$n:Int!){repository(owner:$o,name:$r){discussion(number:$n){id}}}`;
  return (await github.graphql(q, {o: owner, r: repo, n: num})).repository.discussion.id;
}

module.exports = async ({github, context, core}) => {
  const {owner, repo} = context.repo;
  const ev = context.eventName;
  const p = context.payload;

  if (ev === 'discussion') {  // 새 Ideas 글 → idea 이슈
    const d = p.discussion;
    if (d.category.name !== CATEGORY || mirrored(d.body)) return;
    const body = `${MARK} discussion:${d.number} -->\nDiscussion #${d.number} 의 사본입니다. 이 이슈에 단 댓글은 Discussion 에도 실립니다.\n\n` +
      quote(d.user.login, d.html_url, d.body).replace(`${MARK} -->\n`, '');
    const it = await github.rest.issues.create({owner, repo, title: d.title, body, labels: [LABEL]});
    core.info(`discussion #${d.number} → issue #${it.data.number}`);
    return;
  }

  if (ev === 'discussion_comment') {  // Discussion 댓글 → 짝 이슈 댓글
    const c = p.comment, d = p.discussion;
    if (d.category.name !== CATEGORY || mirrored(c.body)) return;
    const m = (d.body || '').match(/<!-- bridge issue:(\d+) -->/);
    const num = m ? Number(m[1]) : (await issueForDiscussion(github, owner, repo, d.number) || {}).number;
    if (!num) return core.info(`discussion #${d.number}: 짝 이슈 없음`);
    await github.rest.issues.createComment({owner, repo, issue_number: num, body: quote(c.user.login, c.html_url, c.body)});
    return;
  }

  if (ev === 'issues') {  // idea 이슈(다리가 만든 것 말고) → 새 Discussion
    const i = p.issue;
    const isIdea = (i.labels || []).some((l) => l.name === LABEL);
    if (!isIdea || mirrored(i.body)) return;
    if (await discussionForIssue(github, owner, repo, i)) return;
    const {repoId, categoryId} = await repoInfo(github, owner, repo);
    if (!categoryId) return core.setFailed(`Discussion 범주 ${CATEGORY} 가 없습니다`);
    const body = `${MARK} issue:${i.number} -->\n이슈 #${i.number} 에서 옮겼습니다. 여기 단 댓글은 이슈에도 실립니다.\n\n` +
      quote(i.user.login, i.html_url, i.body).replace(`${MARK} -->\n`, '');
    const m = `mutation($r:ID!,$c:ID!,$t:String!,$b:String!){createDiscussion(input:{repositoryId:$r,categoryId:$c,title:$t,body:$b}){discussion{number}}}`;
    const r = await github.graphql(m, {r: repoId, c: categoryId, t: i.title, b: body});
    const n = r.createDiscussion.discussion.number;
    await github.rest.issues.createComment({owner, repo, issue_number: i.number,
      body: `${MARK} -->\nDiscussion #${n} 을 만들었습니다. 이 이슈의 댓글과 Discussion 댓글은 서로 옮겨집니다.`});
    core.info(`issue #${i.number} → discussion #${n}`);
    return;
  }

  if (ev === 'issue_comment') {  // idea 이슈 댓글 → 짝 Discussion 댓글
    const i = p.issue, c = p.comment;
    if (i.pull_request || !(i.labels || []).some((l) => l.name === LABEL) || mirrored(c.body)) return;
    const n = await discussionForIssue(github, owner, repo, i);
    if (!n) return core.info(`issue #${i.number}: 짝 Discussion 없음`);
    const id = await discussionId(github, owner, repo, n);
    const m = `mutation($d:ID!,$b:String!){addDiscussionComment(input:{discussionId:$d,body:$b}){comment{id}}}`;
    await github.graphql(m, {d: id, b: quote(c.user.login, c.html_url, c.body)});
  }
};
