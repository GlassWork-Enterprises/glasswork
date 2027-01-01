import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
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
  assert.ok(merge.includes('ref: ${{ github.event.pull_request.base.sha }}'));
  assert.ok(merge.includes('node .github/scripts/readme-only.mjs'));
  assert.ok(merge.includes("if: steps.policy.outputs.readme == 'true'"));
  assert.ok(merge.includes('HEAD_SHA: ${{ github.event.pull_request.head.sha }}'));
  assert.ok(merge.includes('-f sha="$HEAD_SHA"'));
  assert.ok(merge.includes('.draft == false'));
});
