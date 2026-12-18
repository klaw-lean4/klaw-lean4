// develop 으로 머지된 PR 본문의 닫기 키워드가 가리키는 같은 저장소 이슈를 닫는다 (#101).
// 키워드는 GitHub 와 같다: close, closes, closed, fix, fixes, fixed, resolve, resolves, resolved (대소문자 무관).
// "Refs #n", 다른 저장소("owner/repo#n"), PR 번호는 닫지 않는다. 결정적 처리만 한다.
const KW_RX = /\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s*:?\s+((?:#\d+\b)(?:\s*(?:,\s*(?:and\b|및)|,|\band\b|및)\s*#\d+\b)*)/gi;
const STATUS_LABELS = ['status: todo', 'status: in-progress', 'status: blocked'];

// CommonMark 규칙에 따라 펜스 코드 블록(백틱·물결·미닫힘 포함), 들여쓴 코드 블록,
// 다중 백틱 인라인 코드 스팬, HTML 주석을 제거한다.
function stripMarkdownCodeAndComments(body) {
  const lines = (body || '').replace(/\r\n?/g, '\n').split('\n');
  const kept = [];
  let fenceChar = null;
  let fenceLen = 0;
  let inIndented = false;
  let prevBlank = true;

  for (const line of lines) {
    // 인 용문(`> `) 안의 펜스도 펜스로 본다. 인용 안 코드 블록의 닫기 키워드가
    // 이슈를 닫는 일을 막는다.
    const scan = line.replace(/^[ \t]*(?:>[ \t]?)+/, '');
    if (fenceChar !== null) {
      const closeMatch = scan.match(/^[ ]{0,3}(`{3,}|~{3,})[ \t]*$/);
      if (closeMatch && closeMatch[1][0] === fenceChar && closeMatch[1].length >= fenceLen) {
        fenceChar = null;
        fenceLen = 0;
        prevBlank = false;
      }
      kept.push('');
      continue;
    }

    const isBlank = /^[ \t]*$/.test(scan);
    if (inIndented) {
      if (isBlank) {
        kept.push('');
        prevBlank = true;
        continue;
      }
      if (/^(?: {4}|\t)/.test(scan)) {
        kept.push('');
        prevBlank = false;
        continue;
      }
      inIndented = false;
    }

    const btOpen = scan.match(/^[ ]{0,3}(`{3,})([^`]*)$/);
    if (btOpen) {
      fenceChar = '`';
      fenceLen = btOpen[1].length;
      kept.push('');
      prevBlank = false;
      continue;
    }
    const tildeOpen = scan.match(/^[ ]{0,3}(~{3,}).*$/);
    if (tildeOpen) {
      fenceChar = '~';
      fenceLen = tildeOpen[1].length;
      kept.push('');
      prevBlank = false;
      continue;
    }

    if (prevBlank && !isBlank && /^(?: {4}|\t)/.test(scan)) {
      inIndented = true;
      kept.push('');
      prevBlank = false;
      continue;
    }

    kept.push(line);
    prevBlank = isBlank;
  }

  const text = kept.join('\n');
  const out = [];
  let i = 0;
  while (i < text.length) {
    if (text[i] === '`') {
      let j = i;
      while (j < text.length && text[j] === '`') j += 1;
      const runLen = j - i;
      let p = j;
      let closedAt = -1;
      while (p < text.length) {
        if (text[p] === '`') {
          let q = p;
          while (q < text.length && text[q] === '`') q += 1;
          if (q - p === runLen) {
            closedAt = q;
            break;
          }
          p = q;
        } else {
          p += 1;
        }
      }
      if (closedAt !== -1) {
        out.push(' ');
        i = closedAt;
      } else {
        out.push(text.slice(i, j));
        i = j;
      }
      continue;
    }

    if (text.startsWith('<!--', i)) {
      const end = text.indexOf('-->', i + 4);
      out.push(' ');
      i = end === -1 ? text.length : end + 3;
      continue;
    }

    out.push(text[i]);
    i += 1;
  }

  return out.join('');
}

function linkedIssues(body) {
  const nums = new Set();
  const text = stripMarkdownCodeAndComments(body);
  for (const m of text.matchAll(KW_RX)) {
    for (const n of m[1].matchAll(/#(\d+)\b/g)) nums.add(Number(n[1]));
  }
  return [...nums].sort((a, b) => a - b);
}

async function hasCloseComment(github, owner, repo, issueNumber, prNumber) {
  const marker = `<!-- close-fixed-issues:pr=${prNumber} -->`;
  const comments = await github.paginate(github.rest.issues.listComments, {
    owner,
    repo,
    issue_number: issueNumber,
    per_page: 100,
  });
  // 옛 형식(마커에 PR 번호가 없음)은 안내 문구의 `PR #<번호>`를 본다. `PR #7`이 `PR #77` 안에서
  // 걸리지 않도록 번호 뒤에 숫자가 오지 않는지 확인한다.
  const legacyRx = new RegExp(`PR #${Number(prNumber)}(?![0-9])`);
  return comments.some((c) => {
    const b = c.body || '';
    return b.includes(marker) || (b.includes('<!-- close-fixed-issues -->') && legacyRx.test(b));
  });
}

async function run({github, context, core}) {
  const pr = context.payload.pull_request;
  if (!pr || !pr.merged || pr.base.ref !== 'develop') return;
  const {owner, repo} = context.repo;
  const marker = `<!-- close-fixed-issues:pr=${pr.number} -->`;
  const failures = [];

  for (const n of linkedIssues(pr.body)) {
    let issue;
    try {
      issue = (await github.rest.issues.get({owner, repo, issue_number: n})).data;
    } catch (e) {
      if (e.status === 404) {
        core.warning(`#${n}: 찾을 수 없음 (404)`);
        continue;
      }
      core.error(`#${n}: 조회 실패 (${e.status || e.message})`);
      failures.push(`#${n} 조회 실패: ${e.message || e}`);
      continue;
    }
    if (issue.pull_request) { core.info(`#${n}: PR 이라 건너뜀`); continue; }
    const alreadyClosed = issue.state === 'closed';
    const remainingLabels = STATUS_LABELS.filter((name) =>
      (issue.labels || []).some((l) => (l.name || l) === name));

    // 안내 댓글: 실패하면 이번 실행에서 닫지 않는다 (#915). 먼저 닫아 버리면
    // 재실행이 "이미 닫힘"으로 건너뛰어 댓글이 영원히 달리지 않는다.
    let commentOk = true;
    try {
      const already = await hasCloseComment(github, owner, repo, n, pr.number);
      if (!already) {
        await github.rest.issues.createComment({
          owner,
          repo,
          issue_number: n,
          body: `PR #${pr.number}이 \`develop\`에 머지되어 닫습니다 (${pr.merge_commit_sha.slice(0, 7)}).\n\n${marker}`,
        });
      } else {
        core.info(`#${n}: PR #${pr.number} 안내 댓글이 이미 있어 중복 작성 생략`);
      }
    } catch (e) {
      commentOk = false;
      core.warning(`#${n}: 댓글 작성 실패 (${e.status || e.message})`);
      failures.push(`#${n} 댓글 작성 실패: ${e.message || e}`);
    }

    if (alreadyClosed && remainingLabels.length === 0) { core.info(`#${n}: 이미 닫힘`); continue; }

    // 상태 라벨 제거: 실패를 삼키지 않는다 (#915). 닫는 것보다 먼저 성공해야 한다.
    // 이미 닫힌 이슈라도 남은 상태 라벨은 재실행에서 지운다.
    let labelsOk = true;
    for (const name of remainingLabels) {
      try {
        await github.rest.issues.removeLabel({owner, repo, issue_number: n, name});
      } catch (e) {
        if (e && e.status === 404) continue;
        labelsOk = false;
        core.warning(`#${n}: 라벨 '${name}' 제거 실패 (${e.status || e.message})`);
        failures.push(`#${n} 라벨 '${name}' 제거 실패: ${e.message || e}`);
      }
    }

    if (alreadyClosed) {
      core.info(`#${n}: 이미 닫힘${remainingLabels.length > 0 ? (labelsOk ? ' — 남은 상태 라벨 제거함' : ' — 상태 라벨 제거 실패') : ''}`);
      continue;
    }
    if (!commentOk || !labelsOk) {
      core.info(`#${n}: 미완료 단계가 있어 닫지 않음(재실행이 다시 시도)`);
      continue;
    }

    try {
      await github.rest.issues.update({owner, repo, issue_number: n, state: 'closed', state_reason: 'completed'});
      core.info(`#${n}: 닫음`);
    } catch (e) {
      core.error(`#${n}: 닫기 실패 (${e.status || e.message})`);
      failures.push(`#${n} 닫기 실패: ${e.message || e}`);
    }
  }

  if (failures.length > 0 && core && typeof core.setFailed === 'function') {
    core.setFailed(`이슈 자동 닫기 중 일부 실패:\n- ${failures.join('\n- ')}`);
  }
}

module.exports = run;
module.exports.linkedIssues = linkedIssues;
module.exports.stripMarkdownCodeAndComments = stripMarkdownCodeAndComments;
module.exports.hasCloseComment = hasCloseComment;
