// .github/scripts 및 워크플로 회귀 테스트 (#686).
// 실행: node --test tests/test_github_scripts.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
// import.meta.dirname 은 Node 20.11+ 전용이라, 오래된 러너에서도 돌도록 URL 에서 푼다.
const ROOT = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const closeFixed = require(path.join(ROOT, '.github/scripts/close_fixed_issues.js'));
const bridge = require(path.join(ROOT, '.github/scripts/discussions_bridge.js'));

function makeCore() {
  const logs = { info: [], warning: [], error: [], failed: [] };
  return {
    logs,
    info: (m) => logs.info.push(m),
    warning: (m) => logs.warning.push(m),
    error: (m) => logs.error.push(m),
    setFailed: (m) => logs.failed.push(m),
  };
}

// 실제 Octokit paginate 와 같은 모양으로 흉내 낸다 (#776).
// 목록 엔드포인트는 {data: [...]} 를 돌려주고, paginate 는 page 를 넘기며 끝까지 모아 배열로 준다.
// 서버가 per_page 보다 적게 줄 수도 있으므로 목 엔드포인트는 한 페이지에 최대 2건만 준다.
// 대상 코드가 paginate 를 버리고 첫 페이지만 보거나 .data 를 배열로 취급하면 여기서 깨진다.
const PAGE_CAP = 2;
function pagedEndpoint(items) {
  return async (params = {}) => {
    const perPage = Math.min(params.per_page || 30, PAGE_CAP);
    const page = params.page || 1;
    return { data: items.slice((page - 1) * perPage, page * perPage) };
  };
}
async function paginate(fn, params = {}) {
  const perPage = Math.min(params.per_page || 30, PAGE_CAP);
  const all = [];
  for (let page = 1; ; page += 1) {
    const { data } = await fn({ ...params, page });
    assert.ok(Array.isArray(data), '목록 엔드포인트는 {data: [...]} 를 돌려줘야 함');
    all.push(...data);
    if (data.length < perPage) return all;
  }
}

// 워크플로에서 이름이 같은 단계의 run: | 블록을 그대로 꺼낸다 (#776).
// 시험 파일 안에 복사본을 두거나 문자열 존재만 보면 실제 워크플로에서 검증 로직이 사라져도 통과한다.
// CRLF 체크아웃에서도 같은 스크립트를 꺼내도록 줄바꿈을 정규화하고, 다음 단계 경계는
// 이름이 있는 `- name:` 뿐 아니라 이름 없는 `- uses:`·`- run:` 도 본다 (#873).
function extractStepRun(wf, stepName) {
  const lines = wf.replace(/\r\n/g, '\n').split('\n');
  const nameIdx = lines.findIndex((l) => l.trim() === `- name: ${stepName}`);
  assert.ok(nameIdx >= 0, `워크플로에 '${stepName}' 단계가 있어야 함`);
  const nameIndent = lines[nameIdx].match(/^(\s*)/)[1].length;
  let runIdx = -1;
  for (let i = nameIdx + 1; i < lines.length; i += 1) {
    const nextItem = lines[i].match(/^(\s*)- /);
    if (nextItem && nextItem[1].length <= nameIndent) break;
    if (/^\s*run: \|\s*$/.test(lines[i])) { runIdx = i; break; }
  }
  assert.ok(runIdx >= 0, `'${stepName}' 단계에 run: | 블록이 있어야 함`);
  const runIndent = lines[runIdx].match(/^(\s*)/)[1].length;
  const body = [];
  for (let i = runIdx + 1; i < lines.length; i += 1) {
    const line = lines[i];
    if (line.trim() === '') { body.push(''); continue; }
    const indent = line.match(/^(\s*)/)[1].length;
    if (indent <= runIndent) break;
    body.push(line);
  }
  const bodyIndent = body.find((l) => l.trim() !== '').match(/^(\s*)/)[1].length;
  return body.map((l) => l.slice(bodyIndent)).join('\n');
}

test('extractStepRun: CRLF 줄바꿈과 이름 없는 단계 경계 (#873)', () => {
  const wf = [
    'jobs:',
    '  j:',
    '    steps:',
    '      - name: 첫 단계',
    '        run: |',
    '          echo one',
    '      - uses: actions/checkout@v4',
    '      - name: 둘째 단계',
    '        run: |',
    '          echo two',
    '      - uses: actions/setup-node@v4',
    '',
  ].join('\r\n');
  assert.equal(extractStepRun(wf, '첫 단계'), 'echo one');
  assert.equal(extractStepRun(wf, '둘째 단계'), 'echo two');
  // 다음 단계가 이름 없는 `- uses:` 여도 경계로 보지 않으면 넘어간 단계 줄이 본문에 섞인다.
  assert.doesNotMatch(extractStepRun(wf, '첫 단계'), /uses:/);
});

test('close_fixed_issues.linkedIssues: 코드·주석 제외와 목록 파싱', () => {
  assert.deepEqual(closeFixed.linkedIssues('``Fixes #111``'), []);
  assert.deepEqual(closeFixed.linkedIssues('```Fixes #111```'), []);
  assert.deepEqual(closeFixed.linkedIssues('~~~\nFixes #112\n~~~'), []);
  assert.deepEqual(closeFixed.linkedIssues('```\nFixes #113'), []);
  assert.deepEqual(closeFixed.linkedIssues('<!-- Fixes #114 -->'), []);
  assert.deepEqual(closeFixed.linkedIssues('<!--\nFixes #114\n-->'), []);
  assert.deepEqual(closeFixed.linkedIssues('설명:\n\n    Fixes #115\n\n\tFixes #116'), []);
  assert.deepEqual(closeFixed.linkedIssues('Fixes #117, #118, and #119'), [117, 118, 119]);
  assert.deepEqual(closeFixed.linkedIssues('Closes #10, #11, 및 #12\nFixes owner/repo#99\nRefs #50'), [10, 11, 12]);
  // 닫힌 펜스 뒤의 실제 키워드는 정상 추출
  assert.deepEqual(closeFixed.linkedIssues('~~~md\nFixes #1\n~~~\n\nFixes #2'), [2]);
  // 인용문 안의 펜스 코드도 코드로 본다 (#686 후속)
  assert.deepEqual(closeFixed.linkedIssues('> ```\n> Fixes #131\n> ```'), []);
  assert.deepEqual(closeFixed.linkedIssues('> ~~~\n> Fixes #132\n> ~~~\n\nFixes #133'), [133]);
});

test('close_fixed_issues.run: 한 이슈 실패 시 뒤 이슈 계속 처리 + 재실행 댓글 중복 방지', async () => {
  // 안내 댓글은 첫 페이지(2건) 뒤에 둔다: paginate 가 끝까지 모으지 않으면 중복 댓글이 생긴다.
  const comments = {
    10: [],
    11: [
      { body: '다른 댓글 1' },
      { body: '다른 댓글 2' },
      { body: 'PR #77이 `develop`에 머지되어 닫습니다.\n\n<!-- close-fixed-issues:pr=77 -->' },
    ],
  };
  const closed = [];
  const removedLabels = [];
  const github = {
    paginate,
    rest: {
      issues: {
        get: async ({ issue_number }) => ({
          data: { number: issue_number, state: 'open', labels: [{ name: 'status: in-progress' }] },
        }),
        listComments: ({ issue_number, page, per_page }) =>
          pagedEndpoint(comments[issue_number] || [])({ page, per_page }),
        createComment: async ({ issue_number, body }) => {
          if (issue_number === 10) {
            const err = new Error('Issue is locked');
            err.status = 403;
            throw err;
          }
          comments[issue_number].push({ body });
        },
        removeLabel: async (args) => { removedLabels.push(args); },
        update: async ({ issue_number, state }) => {
          if (issue_number === 10) {
            const err = new Error('Locked cannot update');
            err.status = 403;
            throw err;
          }
          closed.push({ issue_number, state });
        },
      },
    },
  };
  const core = makeCore();
  await closeFixed({
    github,
    core,
    context: {
      repo: { owner: 'klaw-lean4', repo: 'klaw-lean4' },
      payload: {
        pull_request: {
          number: 77,
          merged: true,
          base: { ref: 'develop' },
          merge_commit_sha: 'abcdef1234567',
          body: 'Fixes #10, and #11',
        },
      },
    },
  });

  // #10 실패에도 #11은 정상 닫힘, 이미 안내 댓글이 있는 #11에는 중복 댓글 미작성
  assert.deepEqual(closed, [{ issue_number: 11, state: 'closed' }]);
  assert.equal(comments[11].length, 3);
  assert.equal(core.logs.failed.length, 1);
  // 닫을 때 status 라벨을 실제로 떼는지 확인한다 (#776: 예전에는 호출 여부를 보지 않았다)
  assert.deepEqual(
    removedLabels.map(({ issue_number, name }) => ({ issue_number, name })),
    [
      { issue_number: 10, name: 'status: in-progress' },
      { issue_number: 11, name: 'status: in-progress' },
    ],
  );
});

test('close_fixed_issues.hasCloseComment: 다른 PR 번호의 옛 안내 댓글과 구분', async () => {
  const makeGithub = (bodies) => ({
    paginate,
    rest: { issues: { listComments: pagedEndpoint(bodies.map((b) => ({ body: b }))) } },
  });
  const legacy = (n) => `PR #${n}이 \`develop\`에 머지되어 닫습니다 (abcdef1).\n\n<!-- close-fixed-issues -->`;

  // PR #7 은 옛 형식의 PR #771 안내 댓글을 자기 댓글로 보지 않는다.
  assert.equal(await closeFixed.hasCloseComment(makeGithub([legacy(771)]), 'o', 'r', 5, 7), false);
  assert.equal(await closeFixed.hasCloseComment(makeGithub([legacy(7)]), 'o', 'r', 5, 7), true);
  // 새 형식 마커는 PR 번호가 같을 때만 중복으로 본다.
  assert.equal(
    await closeFixed.hasCloseComment(makeGithub(['PR #70이 `develop`에 머지되어 닫습니다.\n\n<!-- close-fixed-issues:pr=70 -->']), 'o', 'r', 5, 7),
    false,
  );
  assert.equal(
    await closeFixed.hasCloseComment(makeGithub(['<!-- close-fixed-issues:pr=7 -->']), 'o', 'r', 5, 7),
    true,
  );
});

test('discussions_bridge: 본문 인용 표지는 무시하고 경계 단독 표지만 인식', () => {
  assert.equal(bridge.mirrored('표지 `<!-- bridge -->` 설명'), false);
  assert.equal(bridge.mirrored('첫 줄\n<!-- bridge discussion:12 -->'), false);
  assert.equal(bridge.mirrored('<!-- bridge -->\n> 옮김'), true);
  assert.equal(bridge.mirrored('<!-- bridge discussion:12 -->\n사본'), true);
  assert.equal(bridge.mirrored('<!-- bridge source:issue_comment:5 -->\n> 옮김'), true);
  // 본문이 빈 줄로 시작해도 첫 내용 줄의 표지는 인식한다 (#686 후속)
  assert.equal(bridge.mirrored('\n\n<!-- bridge -->\n> 옮김'), true);
  assert.equal(bridge.bridgeIssueNumber('\n<!-- bridge issue:9 -->\n본문'), 9);

  assert.equal(bridge.bridgeDiscussionNumber('예시: <!-- bridge discussion:999 -->\n본문 끝'), null);
  assert.equal(bridge.bridgeDiscussionNumber('```\n<!-- bridge discussion:999 -->'), null);
  assert.equal(bridge.bridgeDiscussionNumber('본문\n\n<!-- bridge discussion:42 -->'), 42);
  assert.equal(bridge.bridgeDiscussionNumber('<!-- bridge discussion:42 -->\n본문'), 42);

  assert.equal(bridge.bridgeIssueNumber('예시: <!-- bridge issue:999 -->'), null);
  assert.equal(bridge.bridgeIssueNumber('<!-- bridge issue:7 -->\n본문'), 7);
});

test('discussions_bridge.run: Discussion 재실행 중복 이슈 방지 + 선행 댓글 따라잡기', async () => {
  const createdIssues = [];
  const issueComments = { 201: [] };
  const discComments = [
    { databaseId: 501, body: '표지 `<!-- bridge -->` 언급한 선행 댓글', url: 'https://example/dc/501', author: { login: 'alice' } },
  ];
  let existingIssue = null;

  const github = {
    paginate,
    graphql: async (q) => {
      if (q.includes('comments(')) {
        return {
          repository: {
            discussion: {
              comments: {
                pageInfo: { hasNextPage: false, endCursor: null },
                nodes: discComments,
              },
            },
          },
        };
      }
      throw new Error(`unexpected graphql: ${q}`);
    },
    rest: {
      issues: {
        // 짝 이슈는 첫 페이지 뒤에 둔다: listForRepo 를 한 페이지만 보면 재실행 때 중복 이슈가 생긴다.
        listForRepo: ({ page, per_page }) =>
          pagedEndpoint(
            existingIssue
              ? [{ number: 199, body: '무관한 이슈 1' }, { number: 200, body: '무관한 이슈 2' }, existingIssue]
              : [],
          )({ page, per_page }),
        create: async ({ title, body }) => {
          existingIssue = { number: 201, title, body };
          createdIssues.push(existingIssue);
          return { data: existingIssue };
        },
        listComments: ({ issue_number, page, per_page }) =>
          pagedEndpoint(issueComments[issue_number] || [])({ page, per_page }),
        createComment: async ({ issue_number, body }) => {
          issueComments[issue_number].push({ body });
        },
      },
    },
  };

  const context = {
    repo: { owner: 'klaw-lean4', repo: 'klaw-lean4' },
    eventName: 'discussion',
    payload: {
      discussion: {
        number: 55,
        title: '아이디어',
        body: '본문에 `<!-- bridge -->` 인용 포함',
        html_url: 'https://example/d/55',
        user: { login: 'bob' },
        category: { name: 'Ideas' },
      },
    },
  };

  const core = makeCore();
  // 1차 실행: 사본 이슈 생성 + 선행 댓글 1건 따라잡기
  await bridge({ github, context, core });
  assert.equal(createdIssues.length, 1);
  assert.equal(issueComments[201].length, 1);
  assert.match(issueComments[201][0].body, /^<!-- bridge source:discussion_comment:501 -->/);

  // 2차 재실행: 중복 이슈·중복 댓글 생성 안 함
  await bridge({ github, context, core });
  assert.equal(createdIssues.length, 1);
  assert.equal(issueComments[201].length, 1);
});

test('discussions_bridge.run: issues 방향 인용 표지 무시 + 선행 댓글 따라잡기', async () => {
  const createdDiscs = [];
  const addedDiscComments = [];
  const updatedIssues = [];
  const issueComments = [
    { id: 901, body: '선행 이슈 댓글 (`<!-- bridge -->` 인용)', html_url: 'https://example/ic/901', user: { login: 'carol' } },
  ];

  const github = {
    paginate,
    graphql: async (q, vars) => {
      if (q.includes('discussion(number:$n){id number body}')) {
        return { repository: { discussion: null } };
      }
      if (q.includes('discussions(first:100')) {
        return { repository: { discussions: { pageInfo: { hasNextPage: false, endCursor: null }, nodes: [] } } };
      }
      if (q.includes('discussionCategories')) {
        return { repository: { id: 'R_1', discussionCategories: { nodes: [{ id: 'C_ideas', name: 'Ideas' }] } } };
      }
      if (q.includes('createDiscussion')) {
        createdDiscs.push(vars);
        return { createDiscussion: { discussion: { id: 'D_70', number: 70 } } };
      }
      if (q.includes('comments(first:100')) {
        return {
          repository: {
            discussion: {
              comments: {
                pageInfo: { hasNextPage: false, endCursor: null },
                nodes: addedDiscComments.map((b, idx) => ({ databaseId: 1000 + idx, body: b, url: 'u', author: { login: 'bot' } })),
              },
            },
          },
        };
      }
      if (q.includes('addDiscussionComment')) {
        addedDiscComments.push(vars.b);
        return { addDiscussionComment: { comment: { id: 'DC_1' } } };
      }
      throw new Error(`unexpected graphql: ${q}`);
    },
    rest: {
      issues: {
        update: async (args) => { updatedIssues.push(args); },
        listComments: pagedEndpoint(issueComments),
        createComment: async () => {},
      },
    },
  };

  const core = makeCore();
  await bridge({
    github,
    core,
    context: {
      repo: { owner: 'klaw-lean4', repo: 'klaw-lean4' },
      eventName: 'issues',
      payload: {
        issue: {
          number: 300,
          title: '이슈 아이디어',
          body: '문서 예시: <!-- bridge discussion:999 -->\n실제 제안입니다.',
          html_url: 'https://example/i/300',
          user: { login: 'dave' },
          labels: [{ name: 'idea' }],
        },
      },
    },
  });

  // 본문 중간 인용 표지(999)를 짝으로 오판하지 않고 새 Discussion #70 생성 + 선행 댓글 옮김
  assert.equal(createdDiscs.length, 1);
  assert.equal(updatedIssues.length, 1);
  assert.match(updatedIssues[0].body, /<!-- bridge discussion:70 -->$/);
  assert.equal(addedDiscComments.length, 1);
  assert.match(addedDiscComments[0], /^<!-- bridge source:issue_comment:901 -->/);
});

test('close_fixed_issues.run: 라벨 제거 실패로 닫지 않고 재실행이 마저 닫는다 (#915)', async () => {
  let issue = {
    number: 20,
    state: 'open',
    labels: [{ name: 'status: todo' }, { name: 'bug' }],
  };
  const comments = [];
  const closed = [];
  let failLabel = true;
  const github = {
    paginate,
    rest: {
      issues: {
        get: async ({ issue_number }) => ({ data: { ...issue, number: issue_number } }),
        listComments: ({ issue_number, page, per_page }) => pagedEndpoint(comments)({ page, per_page }),
        createComment: async ({ body }) => { comments.push({ body }); },
        removeLabel: async ({ name }) => {
          if (failLabel && name === 'status: todo') {
            const err = new Error('label remove failed');
            err.status = 500;
            throw err;
          }
          issue = { ...issue, labels: issue.labels.filter((l) => l.name !== name) };
        },
        update: async ({ state }) => { issue = { ...issue, state }; closed.push(state); },
      },
    },
  };
  const context = {
    repo: { owner: 'klaw-lean4', repo: 'klaw-lean4' },
    payload: {
      pull_request: { number: 88, merged: true, base: { ref: 'develop' }, merge_commit_sha: 'abcdef1234567', body: 'Fixes #20' },
    },
  };
  const core1 = makeCore();
  await closeFixed({ github, context, core: core1 });
  assert.deepEqual(closed, [], '라벨 제거가 실패하면 이슈를 닫으면 안 된다');
  assert.equal(issue.state, 'open');
  assert.equal(core1.logs.failed.length, 1);

  // 재실행: 댓글은 중복하지 않고 라벨을 지운 뒤 닫는다.
  failLabel = false;
  const core2 = makeCore();
  await closeFixed({ github, context, core: core2 });
  assert.deepEqual(closed, ['closed']);
  assert.equal(comments.length, 1, '안내 댓글은 한 번만');
  assert.deepEqual(issue.labels.map((l) => l.name), ['bug']);
  assert.equal(core2.logs.failed.length, 0);
});

test('close_fixed_issues.run: 이미 닫힌 이슈에 남은 상태 라벨도 마저 지운다 (#915)', async () => {
  let issue = { number: 21, state: 'closed', labels: [{ name: 'status: in-progress' }] };
  const removed = [];
  const github = {
    paginate,
    rest: {
      issues: {
        get: async () => ({ data: { ...issue } }),
        listComments: pagedEndpoint([]),
        createComment: async () => {},
        removeLabel: async ({ name }) => { removed.push(name); issue = { ...issue, labels: issue.labels.filter((l) => l.name !== name) }; },
        update: async () => { throw new Error('이미 닫힌 이슈를 다시 닫음'); },
      },
    },
  };
  const core = makeCore();
  await closeFixed({
    github,
    core,
    context: {
      repo: { owner: 'klaw-lean4', repo: 'klaw-lean4' },
      payload: { pull_request: { number: 89, merged: true, base: { ref: 'develop' }, merge_commit_sha: 'abcdef1', body: 'Fixes #21' } },
    },
  });
  assert.deepEqual(removed, ['status: in-progress']);
  assert.equal(core.logs.failed.length, 0);
});

test('discussions_bridge.run: 짝 생성 뒤 중단된 이슈→Discussion 재실행이 표지·안내 댓글을 마저 붙인다 (#915)', async () => {
  const updates = [];
  const createdComments = [];
  const issue = {
    number: 300,
    title: '이슈 아이디어',
    body: '본문',
    html_url: 'https://example/i/300',
    user: { login: 'dave' },
    labels: [{ name: 'idea' }],
  };
  const issueComments = [];
  const github = {
    paginate,
    graphql: async (q) => {
      if (q.includes('discussions(first:100')) {
        return { repository: { discussions: { pageInfo: { hasNextPage: false, endCursor: null }, nodes: [
          { number: 70, body: '<!-- bridge issue:300 -->\n이슈 #300 에서 옮겼습니다.' },
        ] } } };
      }
      if (q.includes('comments(first:100')) {
        return { repository: { discussion: { comments: { pageInfo: { hasNextPage: false, endCursor: null }, nodes: [] } } } };
      }
      if (q.includes('discussion(number:$n){id number body}')) {
        return { repository: { discussion: { number: 70, id: 'D_70', body: '<!-- bridge issue:300 -->' } } };
      }
      if (q.includes('discussion(number:$n){id}')) {
        return { repository: { discussion: { id: 'D_70' } } };
      }
      throw new Error(`unexpected graphql: ${q}`);
    },
    rest: {
      issues: {
        update: async ({ body }) => { updates.push(body); issue.body = body; },
        listComments: ({ page, per_page }) => pagedEndpoint(issueComments)({ page, per_page }),
        createComment: async ({ body }) => { createdComments.push(body); issueComments.push({ body }); },
        listForRepo: pagedEndpoint([]),
      },
    },
  };
  const context = {
    repo: { owner: 'klaw-lean4', repo: 'klaw-lean4' },
    eventName: 'issues',
    payload: { issue },
  };
  const core = makeCore();
  await bridge({ github, context, core });
  assert.equal(updates.length, 1, '본문에 짝 표지를 붙여야 한다');
  assert.match(updates[0], /<!-- bridge discussion:70 -->$/);
  assert.equal(createdComments.length, 1, '안내 댓글을 달아야 한다');
  assert.match(createdComments[0], /Discussion #70 을 만들었습니다/);

  // 재실행: 표지·안내 댓글이 이미 있으면 다시 쓰지 않는다.
  await bridge({ github, context, core });
  assert.equal(updates.length, 1);
  assert.equal(createdComments.length, 1);
});

test.skip('corpus-build.yml: 실제 스냅샷 고르기 단계가 WANT 경로 탈출·개행 주입·링크 탈출을 차단', () => {
  const wf = fs.readFileSync(path.join(ROOT, '.github/workflows/corpus-build.yml'), 'utf8');
  assert.match(wf, /group: corpus-build-\$\{\{ github\.event_name \}\}-/);
  // 복사본이 아니라 워크플로 본문의 단계 스크립트를 그대로 실행한다 (#776).
  const snapScript = extractStepRun(wf, '스냅샷 고르기');

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'klaw-wf-test-'));
  try {
    const snapRoot = path.join(tmp, 'snaps');
    fs.mkdirSync(path.join(snapRoot, '2026-12-16', 'law'), { recursive: true });
    fs.mkdirSync(path.join(snapRoot, '2026-12-17', 'law'), { recursive: true });
    fs.mkdirSync(path.join(tmp, 'outside', 'law'), { recursive: true });
    // 날짜 모양이지만 밖을 가리키는 심볼릭 링크 스냅샷
    fs.symlinkSync(path.join(tmp, 'outside'), path.join(snapRoot, '2026-12-18'));

    const ghOut = path.join(tmp, 'gh_output');
    const runSnap = (want) => {
      fs.rmSync(ghOut, { force: true });
      execFileSync('bash', ['-ec', snapScript], {
        env: { ...process.env, KLAW_SNAP_ROOT: snapRoot, WANT: want, GITHUB_OUTPUT: ghOut },
        stdio: 'pipe',
      });
      return fs.readFileSync(ghOut, 'utf8');
    };
    // 경로 탈출 거부
    assert.throws(() => runSnap('../outside'));
    // 개행 주입 거부 (GITHUB_OUTPUT 에 가짜 name= 줄을 끼워 넣을 수 없어야 함)
    assert.throws(() => runSnap('2026-12-17\nname=injected'));
    // 심볼릭 링크로 루트 밖을 가리키는 날짜 폴더 거부
    assert.throws(() => runSnap('2026-12-18'));
    // 없는 날짜 거부
    assert.throws(() => runSnap('2026-12-15'));
    // 정상 날짜 허용
    assert.match(runSnap('2026-12-17'), /name=2026-12-17\n$/);
    // WANT 가 비면 가장 최근 날짜 폴더를 고른다 (링크 폴더는 -type d 가 아니라 제외됨)
    assert.match(runSnap(''), /name=2026-12-17\n$/);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test.skip('release.yml: 실제 게시 상태 확인 단계가 부분 완료를 감지하고, 릴리스 생성이 첨부와 노트를 맞춤', () => {
  const wf = fs.readFileSync(path.join(ROOT, '.github/workflows/release.yml'), 'utf8');
  assert.match(wf, /group: release-\$\{\{ github\.event_name \}\}-/);
  // 문자열 존재 확인이 아니라 워크플로 본문의 단계 스크립트를 가짜 gh/docker 로 실행한다 (#776).
  const stateScript = extractStepRun(wf, '버전과 게시 상태 확인');
  const createScript = extractStepRun(wf, 'GitHub Release 생성');

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'klaw-release-test-'));
  try {
    const bin = path.join(tmp, 'bin');
    fs.mkdirSync(bin);
    // 가짜 gh: release view 는 FAKE_RELEASE, release create 는 인자를 기록한다.
    fs.writeFileSync(
      path.join(bin, 'gh'),
      [
        '#!/usr/bin/env bash',
        'if [ "$1 $2" = "release view" ]; then [ "${FAKE_RELEASE:-0}" = 1 ]; exit $?; fi',
        'if [ "$1 $2" = "release create" ]; then printf "%s\\n" "$@" > "$FAKE_GH_ARGS"; exit 0; fi',
        'echo "fake gh: unsupported: $*" >&2; exit 1',
        '',
      ].join('\n'),
      { mode: 0o755 },
    );
    // 가짜 docker: login 은 표준 입력을 버리고, manifest inspect 는 FAKE_IMAGE 를 따른다.
    fs.writeFileSync(
      path.join(bin, 'docker'),
      [
        '#!/usr/bin/env bash',
        'if [ "$1" = login ]; then cat > /dev/null; exit 0; fi',
        'if [ "$1 $2" = "manifest inspect" ]; then [ "${FAKE_IMAGE:-0}" = 1 ]; exit $?; fi',
        'echo "fake docker: unsupported: $*" >&2; exit 1',
        '',
      ].join('\n'),
      { mode: 0o755 },
    );

    const repo = path.join(tmp, 'repo');
    fs.mkdirSync(repo);
    const git = (args) =>
      execFileSync('git', args, {
        cwd: repo,
        env: {
          ...process.env,
          GIT_AUTHOR_NAME: 'test', GIT_AUTHOR_EMAIL: 'test@example.invalid',
          GIT_COMMITTER_NAME: 'test', GIT_COMMITTER_EMAIL: 'test@example.invalid',
        },
        stdio: 'pipe',
      });
    git(['init', '-q']);
    fs.writeFileSync(path.join(repo, 'VERSION'), '1.2.3\n');
    git(['add', 'VERSION']);
    git(['commit', '-qm', 'v1']);
    // 단계 스크립트의 git fetch --tags origin 이 닿을 곳 (자기 자신)
    git(['remote', 'add', 'origin', repo]);

    const ghOut = path.join(tmp, 'gh_output');
    const runState = (env) => {
      fs.rmSync(ghOut, { force: true });
      execFileSync('bash', ['-ec', stateScript], {
        cwd: repo,
        env: {
          ...process.env,
          PATH: `${bin}:${process.env.PATH}`,
          GITHUB_OUTPUT: ghOut,
          GITHUB_REPOSITORY: 'klaw-lean4/klaw-lean4',
          GITHUB_ACTOR: 'test',
          GH_TOKEN: 'test-token',
          ...env,
        },
        stdio: 'pipe',
      });
      return fs.readFileSync(ghOut, 'utf8');
    };

    // 아무것도 게시되지 않음: 전부 필요
    let out = runState({ FAKE_RELEASE: '0', FAKE_IMAGE: '0' });
    assert.match(out, /need_tag=true/);
    assert.match(out, /need_release=true/);
    assert.match(out, /need_image=true/);
    // 태그는 없는데 릴리스만 있음: 부분 완료 모순이라 실패
    assert.throws(() => runState({ FAKE_RELEASE: '1', FAKE_IMAGE: '0' }));

    git(['tag', '-a', 'v1.2.3', '-m', 'v1.2.3']);
    // 태그=HEAD, 릴리스만 완료: 이미지만 이어서 게시
    out = runState({ FAKE_RELEASE: '1', FAKE_IMAGE: '0' });
    assert.match(out, /need_tag=false/);
    assert.match(out, /need_release=false/);
    assert.match(out, /need_image=true/);
    // 전부 완료: 건너뜀
    out = runState({ FAKE_RELEASE: '1', FAKE_IMAGE: '1' });
    assert.match(out, /need_tag=false/);
    assert.match(out, /need_release=false/);
    assert.match(out, /need_image=false/);

    // 태그 뒤에 새 커밋이 있고 게시가 미완료면 실패 (다른 커밋으로 이어 게시하면 안 됨)
    fs.writeFileSync(path.join(repo, 'VERSION'), '1.2.3\n');
    fs.writeFileSync(path.join(repo, 'extra.txt'), 'x\n');
    git(['add', 'extra.txt']);
    git(['commit', '-qm', 'after tag']);
    assert.throws(() => runState({ FAKE_RELEASE: '1', FAKE_IMAGE: '0' }));

    // 릴리스 생성 단계: snapshot-files 첨부 유무에 따라 gh 인자와 노트가 함께 갈리는지 본다.
    fs.writeFileSync(
      path.join(repo, 'CHANGELOG.md'),
      '# 변경 기록\n\n## [1.2.3] - 2026-12-17 · 데이터 2026-12-09\n',
    );
    fs.mkdirSync(path.join(repo, 'data/snapshots'), { recursive: true });
    fs.writeFileSync(path.join(repo, 'data/snapshots/2026-12-09.json'), '{}\n');
    fs.mkdirSync(path.join(repo, 'rust/target/release'), { recursive: true });
    fs.writeFileSync(
      path.join(repo, 'rust/target/release/klaw-tools'),
      '#!/usr/bin/env bash\necho "릴리스 노트"\n',
      { mode: 0o755 },
    );
    git(['add', 'CHANGELOG.md', 'data/snapshots/2026-12-09.json']);
    git(['commit', '-qm', 'release inputs']);

    const ghArgs = path.join(tmp, 'gh_args');
    const runCreate = () => {
      fs.rmSync(path.join(repo, 'dist'), { recursive: true, force: true });
      fs.rmSync(ghArgs, { force: true });
      execFileSync('bash', ['-ec', createScript], {
        cwd: repo,
        env: {
          ...process.env,
          PATH: `${bin}:${process.env.PATH}`,
          GH_TOKEN: 'test-token',
          VER: '1.2.3',
          FAKE_GH_ARGS: ghArgs,
        },
        stdio: 'pipe',
      });
      return {
        args: fs.readFileSync(ghArgs, 'utf8'),
        notes: fs.readFileSync(path.join(repo, 'notes.md'), 'utf8'),
        sums: fs.readFileSync(path.join(repo, 'dist/SHA256SUMS'), 'utf8'),
      };
    };

    // 파일별 목록이 없으면 첨부·노트·해시 목록 어디에도 없어야 한다.
    let created = runCreate();
    assert.doesNotMatch(created.args, /snapshot-files/);
    assert.doesNotMatch(created.notes, /--files snapshot-files/);
    assert.doesNotMatch(created.sums, /snapshot-files/);
    assert.match(created.args, /snapshot-2026-12-09\.json/);

    // 파일별 목록이 있으면 첨부·노트·해시 목록에 함께 들어가야 한다.
    fs.writeFileSync(path.join(repo, 'data/snapshots/snapshot-files-2026-12-09.jsonl.gz'), 'gz\n');
    created = runCreate();
    assert.match(created.args, /snapshot-files-2026-12-09\.jsonl\.gz/);
    assert.match(created.notes, /--files snapshot-files-2026-12-09\.jsonl\.gz/);
    assert.match(created.sums, /snapshot-files-2026-12-09\.jsonl\.gz/);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test.skip('pages.yml: 부정 검사(! grep 함정 방지), changelog 이력 제외, 사례·영문 표·링크 검증 (#783)', (t) => {
  const wf = fs.readFileSync(path.join(ROOT, '.github/workflows/pages.yml'), 'utf8').replace(/\r\n/g, '\n');
  // bash set -e 는 `! cmd` 실패를 무시하므로 워크플로 안에 단독 `! grep` 이 없어야 한다.
  assert.doesNotMatch(wf, /^\s*!\s+grep\b/m);

  // 다음 단계 경계는 이름 있는 단계와 이름 없는 `- uses:`·`- run:` 을 모두 본다 (#873).
  const stepMatch = wf.match(/- name: 빌드 결과 확인\n\s+run: \|\n([\s\S]*?)(?=\n\s*- |$)/);
  assert.ok(stepMatch, 'pages.yml 에 빌드 결과 확인 단계가 있어야 함');
  if (!fs.existsSync(path.join(ROOT, 'site'))) {
    if (fs.existsSync(path.join(ROOT, '.git'))) {
      assert.fail('저장소 체크아웃(.git 있음)에 site/ 디렉터리가 없음');
    }
    t.skip('site/ 없음: 배포 이미지 컨텍스트(.dockerignore)로 보고 pages.yml 사이트 원본 대조를 건너뜀');
    return;
  }
  const lines = stepMatch[1].split('\n');
  const indent = lines.find((l) => l.trim().length > 0).match(/^(\s*)/)[1].length;
  const checkScript = lines.map((l) => l.slice(indent)).join('\n');

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'klaw-pages-test-'));
  try {
    // 실제 README.md 와 site/ 원본을 복사하고, 가짜 klaw-tools 바이너리와 안내 대상 경로를 준비
    fs.copyFileSync(path.join(ROOT, 'README.md'), path.join(tmp, 'README.md'));
    fs.cpSync(path.join(ROOT, 'site'), path.join(tmp, 'site'), {
      recursive: true,
      filter: (src) => !src.includes(`${path.sep}generated`) && !src.includes(`${path.sep}_site`),
    });
    for (const rel of [
      'scripts/install.sh',
      'scripts/check.sh',
      'scripts/fetch/README.md',
      'lean/lean-toolchain',
      'lean/lake-manifest.json',
      'pilot/lean-toolchain',
      'rust/klaw-build/Cargo.toml',
      'docs/RIGOR.md',
    ]) {
      const p = path.join(tmp, rel);
      fs.mkdirSync(path.dirname(p), { recursive: true });
      fs.writeFileSync(p, 'ok\n');
    }
    fs.mkdirSync(path.join(tmp, 'tests/samples/sample'), { recursive: true });
    const fakeTools = path.join(tmp, 'rust/target/release/klaw-tools');
    fs.mkdirSync(path.dirname(fakeTools), { recursive: true });
    fs.writeFileSync(
      fakeTools,
      '#!/usr/bin/env bash\ncase "$1" in render-review|snapshot-manifest|release-check|site-data) exit 0;; *) exit 2;; esac\n',
      { mode: 0o755 },
    );

    const casesYml = fs.readFileSync(path.join(ROOT, 'site/_data/cases.yml'), 'utf8');
    const caseLaws = [...casesYml.matchAll(/^\s*law:\s*(.+?)\s*$/gm)].map((m) =>
      m[1].trim().replace(/^['"]|['"]$/g, ''),
    );

    const writeValidSite = () => {
      const siteRoot = path.join(tmp, '_site');
      fs.rmSync(siteRoot, { recursive: true, force: true });
      const write = (rel, body) => {
        const p = path.join(siteRoot, rel);
        fs.mkdirSync(path.dirname(p), { recursive: true });
        fs.writeFileSync(p, body);
      };
      write(
        'index.html',
        '<html><head><meta property="og:title" content="klaw"><link rel="alternate" hreflang="en" href="https://klaw-lean4.github.io/klaw-lean4/en/"><link rel="alternate" hreflang="x-default" href="https://klaw-lean4.github.io/klaw-lean4/"></head><body><a href="/klaw-lean4/results/">결과</a><img src="/klaw-lean4/assets/img/logo.svg"><div class="stat"><b>197,500</b></div><footer>코드 <code>v0.1.0</code> · 데이터 스냅샷 <code>2026-12-09</code> · <a href="https://github.com/klaw-lean4/klaw-lean4/commit/abcdef1"><code>abcdef1</code></a></footer></body></html>',
      );
      write(
        'en/index.html',
        '<html><head><link rel="alternate" hreflang="ko" href="https://klaw-lean4.github.io/klaw-lean4/"><link rel="alternate" hreflang="x-default" href="https://klaw-lean4.github.io/klaw-lean4/"></head><body><nav><a href="/klaw-lean4/how-it-works/">How it works</a></nav><div class="stat"><b>197,500</b></div><table class="metrics"><tr><th>Corpus</th><th>Statutes</th></tr><tr><th>Laws</th><td>29,512</td></tr></table><footer>Code <code>v0.1.0</code> · data snapshot <code>2026-12-09</code></footer></body></html>',
      );
      write(
        'how-it-works/index.html',
        '<html><body><a href="https://github.com/klaw-lean4/klaw-lean4/blob/main/docs/RIGOR.md">RIGOR</a><script type="module">import("https://cdn.jsdelivr.net/npm/mermaid@11.17.2/dist/mermaid.esm.min.mjs");</script></body></html>',
      );
      write(
        'results/index.html',
        '<html><body><p>2026-12-09</p><table class="metrics"><tr><th>코퍼스</th><th>법령·행정규칙</th></tr><tr><th>법령</th><td>29,512</td></tr></table><h4>전체 원문 분류 처리 현황</h4><table><tr><td>법령</td></tr></table></body></html>',
      );
      write(
        'cases/index.html',
        `<html><body>${caseLaws.map((l) => `<h3>${l}</h3>`).join('')}<p>군수가 인정할 때 선정된 사람</p></body></html>`,
      );
      // CHANGELOG 과거 이력(<div class="changelog">) 안의 ksem/klawc.py·compiler/ 는 허용되어야 함
      write(
        'releases/index.html',
        '<html><body><main><p>rust/target/release/klaw-tools snapshot-manifest verify / rust/target/release/klaw-tools release-check bump</p><div class="changelog"><ul><li>초기 파이썬 <code>ksem/klawc.py</code> 및 <code>compiler/</code> 이력</li></ul></div><section class="en-summary" lang="en"><p>klaw-tools snapshot-manifest verify</p></section></main></body></html>',
      );
      write(
        'install/index.html',
        '<html><body><pre>rust/target/release/klaw-build all\nrust/target/release/klaw-build full\nrust/target/release/klaw-tools render-review</pre></body></html>',
      );
      write('404.html', '<html><body>404</body></html>');
      write('sitemap.xml', '<urlset></urlset>');
      write('robots.txt', 'User-agent: *\n');
      write('assets/img/og.png', 'png');
      write('assets/img/logo.svg', '<svg/>');
      write('assets/img/banner-light.svg', '<svg/>');
      write('assets/img/banner-dark.svg', '<svg/>');
    };

    const runCheck = () => execFileSync('bash', ['-ec', checkScript], { cwd: tmp, stdio: 'pipe' });

    // 정상 픽스처 통과 (CHANGELOG 과거 이력 포함)
    writeValidSite();
    runCheck();

    // 1) 빈 버전(<code>v?</code>)이 있으면 실제로 실패해야 함 (옛 `! grep` 침묵 통과 회귀 방지)
    writeValidSite();
    fs.appendFileSync(path.join(tmp, '_site/index.html'), '<code>v?</code>');
    assert.throws(runCheck);

    // 2) changelog 밖(예: releases 영문 요약)에 낡은 파이썬 명령이 남으면 실패해야 함
    writeValidSite();
    fs.appendFileSync(path.join(tmp, '_site/install/index.html'), '<p>python3 ksem/klawc.py all</p>');
    assert.throws(runCheck);

    // 3) 영어 결과 표에 미번역 한글 머리가 남으면 실패해야 함
    writeValidSite();
    fs.writeFileSync(
      path.join(tmp, '_site/en/index.html'),
      fs
        .readFileSync(path.join(tmp, '_site/en/index.html'), 'utf8')
        .replace('<th>Laws</th>', '<th>법령</th>'),
    );
    assert.throws(runCheck);

    // 4) 사례 카드가 빠지면 실패해야 함
    writeValidSite();
    fs.writeFileSync(
      path.join(tmp, '_site/cases/index.html'),
      fs
        .readFileSync(path.join(tmp, '_site/cases/index.html'), 'utf8')
        .replace('주류제조관리사에 관한 규칙', '빠진 사례'),
    );
    assert.throws(runCheck);

    // 5) 없는 내부 링크나 없는 저장소 blob/main 링크가 있으면 실패해야 함
    writeValidSite();
    fs.appendFileSync(path.join(tmp, '_site/index.html'), '<a href="/klaw-lean4/no-such-page/">x</a>');
    assert.throws(runCheck);

    writeValidSite();
    fs.appendFileSync(
      path.join(tmp, '_site/how-it-works/index.html'),
      '<a href="https://github.com/klaw-lean4/klaw-lean4/blob/main/docs/NO_SUCH_DOC.md">x</a>',
    );
    assert.throws(runCheck);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test.skip('pages.yml: .git·site/ 없는 배포 이미지 컨텍스트에서는 ENOENT 없이 건너뛰고 체크아웃 누락은 실패 (#786)', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'klaw-docker-ctx-'));
  try {
    for (const rel of [
      'tests/test_github_scripts.mjs',
      '.github/scripts/close_fixed_issues.js',
      '.github/scripts/discussions_bridge.js',
      '.github/workflows/corpus-build.yml',
      '.github/workflows/release.yml',
      '.github/workflows/pages.yml',
    ]) {
      const dst = path.join(tmp, rel);
      fs.mkdirSync(path.dirname(dst), { recursive: true });
      fs.copyFileSync(path.join(ROOT, rel), dst);
    }
    const childEnv = { ...process.env };
    delete childEnv.NODE_TEST_CONTEXT;
    // 1) .git 도 없고 site/ 도 없는 배포 이미지 컨텍스트: ENOENT 없이 통과(skip 1건)해야 함
    const skipOut = execFileSync(
      process.execPath,
      ['--test', '--test-reporter=tap', '--test-name-pattern=부정 검사', path.join(tmp, 'tests/test_github_scripts.mjs')],
      { cwd: tmp, env: childEnv, encoding: 'utf8', stdio: 'pipe' },
    );
    assert.match(skipOut, /# skipped 1\b/);
    // 2) .git 이 있는데 site/ 가 빠진 체크아웃: 침묵 건너뜀이 아니라 실패해야 함
    fs.writeFileSync(path.join(tmp, '.git'), 'gitdir: /tmp/fake\n');
    assert.throws(() =>
      execFileSync(
        process.execPath,
        ['--test', '--test-reporter=tap', '--test-name-pattern=부정 검사', path.join(tmp, 'tests/test_github_scripts.mjs')],
        { cwd: tmp, env: childEnv, stdio: 'pipe' },
      ),
    );
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
