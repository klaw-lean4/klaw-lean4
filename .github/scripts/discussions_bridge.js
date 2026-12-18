// Discussions ↔ `idea` 이슈 다리 (#52). 워크플로 .github/workflows/discussions-bridge.yml 에서 부른다.
// 짝은 본문 첫 줄의 표지로 찾는다: 이슈 본문 "<!-- bridge discussion:N -->", Discussion 본문 "<!-- bridge issue:M -->".
const MARK = '<!-- bridge';
const CATEGORY = 'Ideas';
const LABEL = 'idea';

// 본문 첫 줄 단독 표지만 다리가 쓴 글로 본다. 본문 중간·코드 안의 인용은 무시한다.
// 본문이 빈 줄로 시작해도 첫 내용 줄의 표지는 인식한다(앞 빈 줄은 표지가 아니다).
const MARK_LINE_RX = /^<!-- bridge(?: (?:issue|discussion):\d+| source:(?:issue_comment|discussion_comment):\d+)? -->$/;
const EXACT_ISSUE_MARK_RX = /^<!-- bridge issue:(\d+) -->$/;
const EXACT_DISC_MARK_RX = /^<!-- bridge discussion:(\d+) -->$/;
const SOURCE_MARK_RX = /^\uFEFF?[ \t]*<!-- bridge source:((?:issue_comment|discussion_comment):\d+) -->[ \t]*(?:\r?\n|$)/;

const mirrored = (body) => MARK_LINE_RX.test(edgeLinesOutsideFence(body).first);
const bridgeSourceKey = (body) => {
  const m = (body || '').match(SOURCE_MARK_RX);
  return m ? m[1] : null;
};

function edgeLinesOutsideFence(body) {
  const lines = (body || '').replace(/^\uFEFF/, '').replace(/\r\n?/g, '\n').split('\n');
  let first = '';
  let fenceChar = null;
  let fenceLen = 0;
  let lastNonEmpty = '';
  let lastInsideFence = false;

  for (const line of lines) {
    const trimmed = line.trim();
    if (fenceChar !== null) {
      if (trimmed !== '') {
        lastNonEmpty = trimmed;
        lastInsideFence = true;
      }
      const closeMatch = line.match(/^[ ]{0,3}(`{3,}|~{3,})[ \t]*$/);
      if (closeMatch && closeMatch[1][0] === fenceChar && closeMatch[1].length >= fenceLen) {
        fenceChar = null;
        fenceLen = 0;
      }
      continue;
    }
    const btOpen = line.match(/^[ ]{0,3}(`{3,})([^`]*)$/);
    if (btOpen) {
      fenceChar = '`';
      fenceLen = btOpen[1].length;
      lastNonEmpty = trimmed;
      lastInsideFence = true;
      continue;
    }
    const tildeOpen = line.match(/^[ ]{0,3}(~{3,}).*$/);
    if (tildeOpen) {
      fenceChar = '~';
      fenceLen = tildeOpen[1].length;
      lastNonEmpty = trimmed;
      lastInsideFence = true;
      continue;
    }
    if (trimmed !== '') {
      if (first === '') first = trimmed;
      lastNonEmpty = trimmed;
      lastInsideFence = false;
    }
  }

  return {first, last: lastInsideFence ? '' : lastNonEmpty};
}

function bridgeIssueNumber(discussionBody) {
  const {first} = edgeLinesOutsideFence(discussionBody);
  const m = first.match(EXACT_ISSUE_MARK_RX);
  return m ? Number(m[1]) : null;
}

function bridgeDiscussionFromFirstLine(issueBody) {
  const {first} = edgeLinesOutsideFence(issueBody);
  const m = first.match(EXACT_DISC_MARK_RX);
  return m ? Number(m[1]) : null;
}

function bridgeDiscussionNumber(issueBody) {
  const {first, last} = edgeLinesOutsideFence(issueBody);
  for (const ln of [first, last]) {
    if (!ln) continue;
    const m = ln.match(EXACT_DISC_MARK_RX);
    if (m) return Number(m[1]);
  }
  return null;
}
const quote = (who, url, body, sourceKey) =>
  `${sourceKey ? `${MARK} source:${sourceKey} -->` : `${MARK} -->`}\n> **${who}** 님이 [원문](${url})에 쓴 글을 옮겼습니다.\n\n${body || ''}`;

async function repoInfo(github, owner, repo) {
  const q = `query($o:String!,$r:String!){repository(owner:$o,name:$r){id discussionCategories(first:50){nodes{id name}}}}`;
  const r = await github.graphql(q, {o: owner, r: repo});
  const cat = r.repository.discussionCategories.nodes.find((c) => c.name === CATEGORY);
  return {repoId: r.repository.id, categoryId: cat && cat.id};
}

async function discussionByNumber(github, owner, repo, num) {
  const q = `query($o:String!,$r:String!,$n:Int!){repository(owner:$o,name:$r){discussion(number:$n){id number body}}}`;
  try {
    const r = await github.graphql(q, {o: owner, r: repo, n: num});
    return r.repository.discussion || null;
  } catch (_) {
    return null;
  }
}

async function listDiscussionComments(github, owner, repo, num) {
  const q = `query($o:String!,$r:String!,$n:Int!,$c:String){repository(owner:$o,name:$r){discussion(number:$n){comments(first:100,after:$c){pageInfo{hasNextPage endCursor} nodes{databaseId body url author{login}}}}}}`;
  const out = [];
  let cursor = null;
  for (;;) {
    const r = await github.graphql(q, {o: owner, r: repo, n: num, c: cursor});
    const disc = r.repository.discussion;
    if (!disc) break;
    out.push(...disc.comments.nodes);
    if (!disc.comments.pageInfo.hasNextPage) break;
    cursor = disc.comments.pageInfo.endCursor;
  }
  return out;
}

async function addDiscussionComment(github, discId, body) {
  const m = `mutation($d:ID!,$b:String!){addDiscussionComment(input:{discussionId:$d,body:$b}){comment{id}}}`;
  await github.graphql(m, {d: discId, b: body});
}

async function issueForDiscussion(github, owner, repo, num, discBody) {
  const markedIssue = bridgeIssueNumber(discBody);
  if (markedIssue !== null) {
    try {
      const {data} = await github.rest.issues.get({owner, repo, issue_number: markedIssue});
      if (!data.pull_request) return data;
    } catch (e) {
      if (e.status !== 404) throw e;
    }
  }
  const items = await github.paginate(github.rest.issues.listForRepo, {owner, repo, labels: LABEL, state: 'all', per_page: 100});
  return items.find((i) => !i.pull_request && bridgeDiscussionNumber(i.body) === num) || null;
}

async function discussionForIssue(github, owner, repo, issue) {
  // 첫 줄 표지(Discussion→이슈 사본)는 바로 검증, 끝 줄 표지(이슈→Discussion 사후 부착)는 역참조까지 확인한다.
  const firstNum = bridgeDiscussionFromFirstLine(issue.body);
  if (firstNum !== null) {
    const d = await discussionByNumber(github, owner, repo, firstNum);
    if (d) return d.number;
  }
  const edgeNum = bridgeDiscussionNumber(issue.body);
  if (edgeNum !== null && edgeNum !== firstNum) {
    const d = await discussionByNumber(github, owner, repo, edgeNum);
    if (d && bridgeIssueNumber(d.body) === issue.number) return d.number;
  }
  // 표지가 없거나 인용과 어긋난 경우 Discussion 본문 첫 줄 표지를 끝까지 훑는다.
  const q = `query($o:String!,$r:String!,$c:String){repository(owner:$o,name:$r){discussions(first:100,after:$c){pageInfo{hasNextPage endCursor} nodes{number body}}}}`;
  let cursor = null;
  for (;;) {
    const r = (await github.graphql(q, {o: owner, r: repo, c: cursor})).repository.discussions;
    const d = r.nodes.find((x) => bridgeIssueNumber(x.body) === issue.number);
    if (d) return d.number;
    if (!r.pageInfo.hasNextPage) return null;
    cursor = r.pageInfo.endCursor;
  }
}

async function discussionId(github, owner, repo, num) {
  const q = `query($o:String!,$r:String!,$n:Int!){repository(owner:$o,name:$r){discussion(number:$n){id}}}`;
  return (await github.graphql(q, {o: owner, r: repo, n: num})).repository.discussion.id;
}

async function syncDiscussionCommentsToIssue(github, owner, repo, discNum, issueNum) {
  const [discComments, issueComments] = await Promise.all([
    listDiscussionComments(github, owner, repo, discNum),
    github.paginate(github.rest.issues.listComments, {owner, repo, issue_number: issueNum, per_page: 100}),
  ]);
  const seen = new Set(issueComments.map((c) => bridgeSourceKey(c.body)).filter(Boolean));
  for (const c of discComments) {
    if (mirrored(c.body)) continue;
    const key = `discussion_comment:${c.databaseId}`;
    if (seen.has(key)) continue;
    await github.rest.issues.createComment({
      owner,
      repo,
      issue_number: issueNum,
      body: quote((c.author && c.author.login) || 'unknown', c.url, c.body, key),
    });
    seen.add(key);
  }
}

// 이슈→Discussion 짝이 이미 있을 때(생성 뒤 중단·재실행) 본문 표지와 안내 댓글까지 마저 붙인다 (#915).
// 짝 찾기만 하고 돌아가면 표지·안내 댓글이 영원히 달리지 않는다.
async function ensureIssueDiscussionMarker(github, owner, repo, issue, discNum) {
  const body = issue.body || '';
  if (bridgeDiscussionNumber(body) !== discNum) {
    const suffix = `\n\n${MARK} discussion:${discNum} -->`;
    if (!body.endsWith(suffix)) {
      const updatedBody = `${body}${suffix}`;
      await github.rest.issues.update({owner, repo, issue_number: issue.number, body: updatedBody});
      if (issue && typeof issue === 'object') issue.body = updatedBody;
    }
  }
  const intro = `Discussion #${discNum} 을 만들었습니다`;
  const comments = await github.paginate(github.rest.issues.listComments, {
    owner, repo, issue_number: issue.number, per_page: 100,
  });
  if (!comments.some((c) => (c.body || '').includes(intro))) {
    await github.rest.issues.createComment({
      owner,
      repo,
      issue_number: issue.number,
      body: `${MARK} -->\n${intro}. 이 이슈의 댓글과 Discussion 댓글은 서로 옮겨집니다.`,
    });
  }
}

async function syncIssueCommentsToDiscussion(github, owner, repo, issueNum, discNum, discNodeId) {
  const [issueComments, discComments] = await Promise.all([
    github.paginate(github.rest.issues.listComments, {owner, repo, issue_number: issueNum, per_page: 100}),
    listDiscussionComments(github, owner, repo, discNum),
  ]);
  const seen = new Set(discComments.map((c) => bridgeSourceKey(c.body)).filter(Boolean));
  const id = discNodeId || await discussionId(github, owner, repo, discNum);
  for (const c of issueComments) {
    if (mirrored(c.body)) continue;
    const key = `issue_comment:${c.id}`;
    if (seen.has(key)) continue;
    await addDiscussionComment(
      github,
      id,
      quote((c.user && c.user.login) || 'unknown', c.html_url, c.body, key),
    );
    seen.add(key);
  }
}

async function run({github, context, core}) {
  const {owner, repo} = context.repo;
  const ev = context.eventName;
  const p = context.payload;

  if (ev === 'discussion') {  // 새 Ideas 글 → idea 이슈
    const d = p.discussion;
    if (d.category.name !== CATEGORY || mirrored(d.body)) return;
    const existing = await issueForDiscussion(github, owner, repo, d.number, d.body);
    if (existing) {
      await syncDiscussionCommentsToIssue(github, owner, repo, d.number, existing.number);
      core.info(`discussion #${d.number}: 기존 짝 이슈 #${existing.number} 재사용`);
      return;
    }
    const body = `${MARK} discussion:${d.number} -->\nDiscussion #${d.number} 의 사본입니다. 이 이슈에 단 댓글은 Discussion 에도 실립니다.\n\n` +
      quote(d.user.login, d.html_url, d.body).replace(`${MARK} -->\n`, '');
    const it = await github.rest.issues.create({owner, repo, title: d.title, body, labels: [LABEL]});
    await syncDiscussionCommentsToIssue(github, owner, repo, d.number, it.data.number);
    core.info(`discussion #${d.number} → issue #${it.data.number}`);
    return;
  }

  if (ev === 'discussion_comment') {  // Discussion 댓글 → 짝 이슈 댓글
    const c = p.comment, d = p.discussion;
    if (d.category.name !== CATEGORY || mirrored(c.body)) return;
    const paired = await issueForDiscussion(github, owner, repo, d.number, d.body);
    const num = paired && paired.number;
    if (!num) return core.info(`discussion #${d.number}: 짝 이슈 없음`);
    const key = `discussion_comment:${c.id}`;
    const existingComments = await github.paginate(github.rest.issues.listComments, {owner, repo, issue_number: num, per_page: 100});
    if (existingComments.some((x) => bridgeSourceKey(x.body) === key)) return;
    await github.rest.issues.createComment({owner, repo, issue_number: num, body: quote(c.user.login, c.html_url, c.body, key)});
    return;
  }

  if (ev === 'issues') {  // idea 이슈(다리가 만든 것 말고) → 새 Discussion
    const i = p.issue;
    const isIdea = (i.labels || []).some((l) => l.name === LABEL);
    if (!isIdea || mirrored(i.body)) return;
    const existingNum = await discussionForIssue(github, owner, repo, i);
    if (existingNum) {
      // 생성 뒤 중단됐을 수 있으므로 표지·안내 댓글을 먼저 마저 붙인 뒤 댓글을 동기화한다 (#915).
      await ensureIssueDiscussionMarker(github, owner, repo, i, existingNum);
      await syncIssueCommentsToDiscussion(github, owner, repo, i.number, existingNum);
      core.info(`issue #${i.number}: 기존 짝 discussion #${existingNum} 재사용`);
      return;
    }
    const {repoId, categoryId} = await repoInfo(github, owner, repo);
    if (!categoryId) return core.setFailed(`Discussion 범주 ${CATEGORY} 가 없습니다`);
    const body = `${MARK} issue:${i.number} -->\n이슈 #${i.number} 에서 옮겼습니다. 여기 단 댓글은 이슈에도 실립니다.\n\n` +
      quote(i.user.login, i.html_url, i.body).replace(`${MARK} -->\n`, '');
    const m = `mutation($r:ID!,$c:ID!,$t:String!,$b:String!){createDiscussion(input:{repositoryId:$r,categoryId:$c,title:$t,body:$b}){discussion{id number}}}`;
    const r = await github.graphql(m, {r: repoId, c: categoryId, t: i.title, b: body});
    const created = r.createDiscussion.discussion;
    // 짝을 다시 찾을 때 Discussion 목록을 훑지 않도록 이슈 본문 끝에 보이지 않는 표지를 붙인다 (#80 리뷰)
    await github.rest.issues.update({owner, repo, issue_number: i.number, body: `${i.body || ''}\n\n${MARK} discussion:${created.number} -->`});
    await github.rest.issues.createComment({owner, repo, issue_number: i.number,
      body: `${MARK} -->\nDiscussion #${created.number} 을 만들었습니다. 이 이슈의 댓글과 Discussion 댓글은 서로 옮겨집니다.`});
    await syncIssueCommentsToDiscussion(github, owner, repo, i.number, created.number, created.id);
    core.info(`issue #${i.number} → discussion #${created.number}`);
    return;
  }

  if (ev === 'issue_comment') {  // idea 이슈 댓글 → 짝 Discussion 댓글
    const i = p.issue, c = p.comment;
    if (i.pull_request || !(i.labels || []).some((l) => l.name === LABEL) || mirrored(c.body)) return;
    const n = await discussionForIssue(github, owner, repo, i);
    if (!n) return core.info(`issue #${i.number}: 짝 Discussion 없음`);
    const key = `issue_comment:${c.id}`;
    const existingComments = await listDiscussionComments(github, owner, repo, n);
    if (existingComments.some((x) => bridgeSourceKey(x.body) === key)) return;
    const id = await discussionId(github, owner, repo, n);
    await addDiscussionComment(github, id, quote(c.user.login, c.html_url, c.body, key));
  }
}

module.exports = run;
module.exports.mirrored = mirrored;
module.exports.bridgeIssueNumber = bridgeIssueNumber;
module.exports.bridgeDiscussionNumber = bridgeDiscussionNumber;
module.exports.bridgeSourceKey = bridgeSourceKey;
module.exports.quote = quote;
