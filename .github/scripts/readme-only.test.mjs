import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { mergeReadme } from './merge-readme.mjs';
import { readmeOnly } from './readme-only.mjs';

const repo = 'org/project';
const pr = {
  base: { ref: 'main', sha: 'base', repo: { full_name: repo } },
  head: { sha: 'head', repo: { full_name: repo } },
  user: { id: 123, login: 'author', type: 'User' },
};
const file = { filename: 'README.md', status: 'modified', sha: 'blob', changes: 2 };
const entry = { path: 'README.md', type: 'blob', mode: '100644', sha: 'blob' };

function eligible({ request = pr, files = [file], blob = entry, truncated = false,
  permission = 'write', id = 123 } = {}) {
  return readmeOnly(request, repo, path => {
    if (path === 'compare/base...head?per_page=1') return { files };
    if (path === 'git/trees/head') return { tree: [blob], truncated };
    assert.equal(path, 'collaborators/author/permission');
    return { user: { id }, permission };
  });
}

test('only trusted edits to the existing root README qualify', () => {
  assert.equal(eligible(), true);
  assert.equal(eligible({ permission: 'admin' }), true);
  for (const files of [[], [file, { filename: 'app.ts' }], [{ ...file, filename: 'docs/README.md' }],
    [{ ...file, filename: 'Readme.md' }], [{ ...file, changes: 0 }],
    ...['added', 'removed', 'renamed'].map(status => [{ ...file, status }])]) {
    assert.equal(eligible({ files }), false);
  }
});

test('reject forks, other bases, bots and users without current write permission', () => {
  for (const request of [
    { ...pr, head: { repo: { full_name: 'fork/project' } } },
    { ...pr, base: { ...pr.base, ref: 'other' } },
    { ...pr, user: { ...pr.user, type: 'Bot' } },
  ]) assert.equal(eligible({ request }), false);
  assert.equal(eligible({ permission: 'read' }), false);
  assert.equal(eligible({ id: 456 }), false);
});

test('reject symlinks, mode changes, truncated trees and mismatched content', () => {
  for (const change of [{ mode: '120000' }, { mode: '100755' }, { sha: 'other' }, { type: 'tree' }]) {
    assert.equal(eligible({ blob: { ...entry, ...change } }), false);
  }
  assert.equal(eligible({ truncated: true }), false);
});

test('checks and merge use the same trusted policy and only the verified head can merge', () => {
  const workflow = name => readFileSync(new URL(`../workflows/${name}.yml`, import.meta.url), 'utf8');
  for (const name of ['ci', 'gitleaks']) {
    assert.ok(workflow(name).includes('git show "$BASE:.github/scripts/readme-only.mjs"'));
    assert.ok(workflow(name).includes('BASE: ${{ github.event.pull_request.base.sha }}'));
  }
  const merge = workflow('readme-merge');
  assert.ok(merge.includes('workflows: [DCO]'));
  assert.ok(workflow('dco').includes('ready_for_review'));
  assert.ok(merge.includes("github.event.workflow_run.conclusion == 'success'"));
  assert.ok(merge.includes('ref: ${{ github.sha }}'));
  assert.ok(!merge.includes('pull_request_target'));
  assert.ok(merge.includes('node .github/scripts/merge-readme.mjs'));
});

const run = {
  event: 'pull_request', conclusion: 'success', head_repository: pr.head.repo,
  head_sha: pr.head.sha, pull_requests: [{ ...pr, number: 87 }],
};
const ready = { ...pr, state: 'open', draft: false, changed_files: 1, mergeable_state: 'clean' };
const blocked = { ...ready, mergeable_state: 'blocked' };

async function simulate(revisions, event = run, author = () => 'write') {
  const merges = [];
  function get(path) {
    if (path === 'pulls/87') return revisions.shift();
    if (path.startsWith('compare/')) return { files: [file] };
    if (path === 'git/trees/head') return { tree: [entry], truncated: false };
    assert.equal(path, 'collaborators/author/permission');
    return { user: pr.user, permission: author() };
  }
  await mergeReadme(event, repo, get, (path, sha) => merges.push([path, sha]), async () => {});
  return merges;
}

test('wait for normal protection and merge only the verified head', async () => {
  assert.deepEqual(await simulate([blocked, ready]), [['pulls/87/merge', 'head']]);
  const roles = ['write', 'read'];
  assert.deepEqual(await simulate([blocked, ready], run, () => roles.shift()), []);
});

test('a draft, extra file, closed PR or changed revision stops the merge', async () => {
  for (const patch of [{ draft: true }, { state: 'closed' }, { changed_files: 2 },
    { head: { sha: 'changed' } }, { base: { sha: 'new' } }]) {
    assert.deepEqual(await simulate([blocked, { ...ready, ...patch }]), []);
  }
});

test('reject failed, unrelated or ambiguous workflow runs', async () => {
  for (const patch of [{ conclusion: 'failure' }, { event: 'push' }, { head_sha: 'stale' },
    { head_repository: null }, { pull_requests: [] }, { pull_requests: [...run.pull_requests, ...run.pull_requests] }]) {
    assert.deepEqual(await simulate([], { ...run, ...patch }), []);
  }
});
