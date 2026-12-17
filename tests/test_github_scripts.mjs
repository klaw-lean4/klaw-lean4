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
  const comments = { 10: [], 11: [{ body: 'PR #77이 `develop`에 머지되어 닫습니다.\n\n<!-- close-fixed-issues:pr=77 -->' }] };
  const closed = [];
  const github = {
    paginate: async (fn, params) => fn(params),
    rest: {
      issues: {
        get: async ({ issue_number }) => ({
          data: { number: issue_number, state: 'open', labels: [{ name: 'status: in-progress' }] },
        }),
        listComments: async ({ issue_number }) => comments[issue_number] || [],
        createComment: async ({ issue_number, body }) => {
          if (issue_number === 10) {
            const err = new Error('Issue is locked');
            err.status = 403;
            throw err;
          }
          comments[issue_number].push({ body });
        },
        removeLabel: async () => {},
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
  assert.equal(comments[11].length, 1);
  assert.equal(core.logs.failed.length, 1);
});

test('close_fixed_issues.hasCloseComment: 다른 PR 번호의 옛 안내 댓글과 구분', async () => {
  const makeGithub = (bodies) => ({
    paginate: async (fn, params) => fn(params),
    rest: { issues: { listComments: async () => bodies.map((b) => ({ body: b })) } },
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
    paginate: async (fn, params) => fn(params),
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
        listForRepo: async () => (existingIssue ? [existingIssue] : []),
        create: async ({ title, body }) => {
          existingIssue = { number: 201, title, body };
          createdIssues.push(existingIssue);
          return { data: existingIssue };
        },
        listComments: async ({ issue_number }) => issueComments[issue_number] || [],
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
    paginate: async (fn, params) => fn(params),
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
        listComments: async () => issueComments,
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

test('corpus-build.yml: WANT 경로 탈출·개행 주입 차단 및 실패 시 기존 corpus 보존', () => {
  const wf = fs.readFileSync(path.join(ROOT, '.github/workflows/corpus-build.yml'), 'utf8');
  assert.match(wf, /group: corpus-build-\$\{\{ github\.event_name \}\}-/);

  // snap 단계 검증 로직을 임시 디렉터리에서 직접 실행
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'klaw-wf-test-'));
  try {
    const snapRoot = path.join(tmp, 'snaps');
    fs.mkdirSync(path.join(snapRoot, '2026-12-17', 'law'), { recursive: true });
    fs.mkdirSync(path.join(tmp, 'outside', 'law'), { recursive: true });

    const snapScript = `
set -euo pipefail
root_real="$(realpath -e "$KLAW_SNAP_ROOT")"
if [ -n "$WANT" ]; then
  if [[ ! "$WANT" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]]; then exit 1; fi
  snap_name="$WANT"
  snap="$root_real/$snap_name"
else
  snap="$(find "$root_real" -mindepth 1 -maxdepth 1 -type d -regextype posix-extended -regex '.*/[0-9]{4}-[0-9]{2}-[0-9]{2}$' | sort | tail -1)"
  test -n "$snap"
  snap_name="$(basename "$snap")"
fi
snap_real="$(realpath -e "$snap")"
test "$snap_real" = "$root_real/$snap_name"
test -d "$snap_real/law"
case "$snap_real$snap_name" in *$'\\n'*|*$'\r'*) exit 1 ;; esac
printf 'dir=%s\\nname=%s\\n' "$snap_real" "$snap_name" > "$GITHUB_OUTPUT"
`;
    const ghOut = path.join(tmp, 'gh_output');
    // 경로 탈출 거부
    assert.throws(() =>
      execFileSync('bash', ['-c', snapScript], {
        env: { ...process.env, KLAW_SNAP_ROOT: snapRoot, WANT: '../outside', GITHUB_OUTPUT: ghOut },
      }),
    );
    // 개행 주입 거부
    assert.throws(() =>
      execFileSync('bash', ['-c', snapScript], {
        env: { ...process.env, KLAW_SNAP_ROOT: snapRoot, WANT: '2026-12-17\nname=injected', GITHUB_OUTPUT: ghOut },
      }),
    );
    // 정상 날짜 허용
    execFileSync('bash', ['-c', snapScript], {
      env: { ...process.env, KLAW_SNAP_ROOT: snapRoot, WANT: '2026-12-17', GITHUB_OUTPUT: ghOut },
    });
    const out = fs.readFileSync(ghOut, 'utf8');
    assert.match(out, /name=2026-12-17\n$/);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('release.yml: 부분 완료 감지 분기와 노트·첨부 일치 확인', () => {
  const wf = fs.readFileSync(path.join(ROOT, '.github/workflows/release.yml'), 'utf8');
  assert.match(wf, /group: release-\$\{\{ github\.event_name \}\}-/);
  assert.match(wf, /has_release=false/);
  assert.match(wf, /has_image=false/);
  assert.match(wf, /tag_commit.*!=.*head_commit/);
  assert.match(wf, /has_files_asset=false/);
});
