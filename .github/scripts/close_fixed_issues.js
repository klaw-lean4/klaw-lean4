// develop 으로 머지된 PR 본문의 닫기 키워드가 가리키는 같은 저장소 이슈를 닫는다 (#101).
// 키워드는 GitHub 와 같다: close, closes, closed, fix, fixes, fixed, resolve, resolves, resolved (대소문자 무관).
// "Refs #n", 다른 저장소("owner/repo#n"), PR 번호는 닫지 않는다. 결정적 처리만 한다.
const KW_RX = /\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s*:?\s+((?:#\d+)(?:\s*(?:,|and|및)\s*#\d+)*)/gi;
const STATUS_LABELS = ['status: todo', 'status: in-progress', 'status: blocked'];

function linkedIssues(body) {
  const nums = new Set();
  // 코드 블록과 인라인 코드 안의 키워드는 무시한다.
  const text = (body || '').replace(/```[\s\S]*?```/g, '').replace(/`[^`\n]*`/g, '');
  for (const m of text.matchAll(KW_RX)) {
    for (const n of m[1].matchAll(/#(\d+)/g)) nums.add(Number(n[1]));
  }
  return [...nums].sort((a, b) => a - b);
}

async function run({github, context, core}) {
  const pr = context.payload.pull_request;
  if (!pr || !pr.merged || pr.base.ref !== 'develop') return;
  const {owner, repo} = context.repo;
  for (const n of linkedIssues(pr.body)) {
    let issue;
    try {
      issue = (await github.rest.issues.get({owner, repo, issue_number: n})).data;
    } catch (e) {
      core.warning(`#${n}: 찾을 수 없음 (${e.status || e.message})`);
      continue;
    }
    if (issue.pull_request) { core.info(`#${n}: PR 이라 건너뜀`); continue; }
    if (issue.state === 'closed') { core.info(`#${n}: 이미 닫힘`); continue; }
    await github.rest.issues.createComment({owner, repo, issue_number: n,
      body: `PR #${pr.number}이 \`develop\`에 머지되어 닫습니다 (${pr.merge_commit_sha.slice(0, 7)}).\n\n<!-- close-fixed-issues -->`});
    for (const name of STATUS_LABELS) {
      if (issue.labels.some(l => (l.name || l) === name)) {
        await github.rest.issues.removeLabel({owner, repo, issue_number: n, name}).catch(() => {});
      }
    }
    await github.rest.issues.update({owner, repo, issue_number: n, state: 'closed', state_reason: 'completed'});
    core.info(`#${n}: 닫음`);
  }
}

module.exports = run;
module.exports.linkedIssues = linkedIssues;
