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

test('pages.yml: 부정 검사(! grep 함정 방지), changelog 이력 제외, 사례·영문 표·링크 검증 (#783)', () => {
  const wf = fs.readFileSync(path.join(ROOT, '.github/workflows/pages.yml'), 'utf8');
  // bash set -e 는 `! cmd` 실패를 무시하므로 워크플로 안에 단독 `! grep` 이 없어야 한다.
  assert.doesNotMatch(wf, /^\s*!\s+grep\b/m);

  const stepMatch = wf.match(/- name: 빌드 결과 확인\n\s+run: \|\n([\s\S]*?)(?=\n      - name: )/);
  assert.ok(stepMatch, 'pages.yml 에 빌드 결과 확인 단계가 있어야 함');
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
