import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { classify, observe, replay, summary } from './ci-observe.mjs';

const run = {
  id: 123, run_attempt: 1, path: '.github/workflows/ci.yml', status: 'completed',
  event: 'pull_request', head_sha: 'abc', conclusion: 'success',
  pull_requests: [{ number: 42, base: { ref: 'main', sha: 'def' }, head: { sha: 'abc' } }],
};
const file = filename => ({ filename, status: 'modified' });
const docs = file('docs/faq.md');
const cloud = file('apps/cloud-api/src/app.ts');
const frontend = file('apps/desktop/src/components/Example.tsx');
const host = file('apps/desktop/src-tauri/src/storage/example.rs');
const job = (name, conclusion = 'success') => ({ name, conclusion });
const proposed = report => report.results.filter(j => j.wouldSkip).map(j => j.name);

test('the proposed workloads exist in CI, required result checks and contract tests stay', () => {
  const ci = readFileSync(new URL('../workflows/ci.yml', import.meta.url), 'utf8');
  const jobs = [...ci.matchAll(/^    name: (.+)$/gm)].flatMap(([, name]) =>
    name.includes('matrix.shard') ? [1, 2].map(i => job(name.replace('${{ matrix.shard }}', i))) : [job(name)]);
  for (const [input, rule] of [[docs, 'docs'], [cloud, 'cloud'], [frontend, 'frontend'], [host, 'host']]) {
    const report = observe(run, [input], jobs);
    assert.equal(report.rule, rule);
    assert.deepEqual(proposed(report).sort(), [...classify([input])[1]].sort());
    assert.equal(report.verdict, 'no observed miss');
    for (const required of ['Rust compile + tests', 'Cloud API typecheck + tests', 'Playwright E2E',
      'Windows installer + packaged smoke', 'Rust dependency audit', 'Rust dependency licenses']) {
      assert.equal(report.results.find(j => j.name === required).wouldSkip, false);
    }
  }
});

test('mixed changes, unknown files, packaging and incomplete comparisons keep all', () => {
  for (const files of [[], undefined, Array(300).fill(docs), [cloud, frontend], [host, docs],
    [file('docs/configuration.md')], [file('apps/desktop/src-tauri/src/managed_programs.rs')],
    [file('pnpm-lock.yaml')], [file('.github/workflows/ci.yml')], [file('apps/cloud-api/package.json')],
    [{ ...docs, status: 'renamed' }], [{ ...docs, status: 'renamed', previous_filename: 'build.rs' }]]) {
    assert.deepEqual(classify(files)[1], []);
  }
  assert.equal(classify([{ ...frontend, status: 'removed' }])[0], 'frontend');
});

test('push, dispatch, ambiguous PRs, changed heads and reruns never earn skip evidence', () => {
  for (const patch of [{ event: 'push' }, { event: 'workflow_dispatch' }, { run_attempt: 2 },
    { pull_requests: [] }, { pull_requests: [...run.pull_requests, ...run.pull_requests] },
    { head_sha: 'different' }]) {
    assert.deepEqual(proposed(observe({ ...run, ...patch }, [docs], [job('Unit tests')])), []);
  }
});

test('surface a missed failure, including in an original unsharded run', () => {
  for (const name of ['Playwright E2E', 'Playwright Linux (2/2)', 'Windows installer + packaged smoke']) {
    const report = observe({ ...run, conclusion: 'failure' }, [docs], [job(name, 'failure')]);
    assert.match(summary(report), /REVIEW/);
    assert.deepEqual(proposed(report), [name]);
  }
});

test('a missing shard cannot count as a clean run', () => {
  const report = observe(run, [host], [job('Playwright Linux (1/2)'), job('Playwright E2E')]);
  assert.equal(report.verdict, 'inconclusive');
  assert.deepEqual(proposed(report), ['Playwright Linux (1/2)']);
});

test('cancellations, skipped candidates and unrelated failures are inconclusive', () => {
  for (const result of ['cancelled', 'skipped', 'neutral']) {
    assert.equal(observe(run, [docs], [job('Unit tests', result)]).verdict, 'inconclusive');
  }
  const report = observe({ ...run, conclusion: 'failure' }, [docs], [
    job('Unit tests'), job('Rust compile + tests', 'failure'),
  ]);
  assert.equal(report.verdict, 'inconclusive');
});

test('replay reads the pinned attempt and comparison, with safe fallback on missing data', () => {
  const routes = {
    'actions/runs/123/attempts/1': run,
    'actions/runs/123/attempts/1/jobs?per_page=100': { total_count: 1, jobs: [job('Unit tests')] },
    'compare/def...abc': [docs],
  };
  const read = path => {
    if (!(path in routes)) throw new Error('unavailable');
    return routes[path];
  };
  assert.deepEqual(proposed(replay('123', '1', read)), ['Unit tests']);
  delete routes['compare/def...abc'];
  assert.equal(replay('123', '1', read).verdict, 'keep all');
  routes['actions/runs/123/attempts/1/jobs?per_page=100'].total_count = 101;
  assert.throws(() => replay('123', '1', read), /Incomplete job list/);
});

test('a run cancelled before any jobs started produces an inconclusive observation', () => {
  const empty = { total_count: 0, jobs: [] };
  const replayWith = (conclusion, jobs) => replay('123', '1', path => {
    if (path === 'actions/runs/123/attempts/1') return { ...run, conclusion };
    if (path.endsWith('/jobs?per_page=100')) return jobs;
    assert.fail('No comparison is needed without jobs');
  });
  const report = replayWith('cancelled', empty);
  assert.equal(report.verdict, 'inconclusive');
  assert.equal(report.rule, 'keep all');
  assert.deepEqual(report.results, []);
  assert.match(summary(report), /cancelled.*no jobs/i);
  assert.throws(() => replayWith('success', empty), /Incomplete job list/);
  assert.throws(() => replayWith('cancelled', { ...empty, total_count: 1 }), /Incomplete job list/);
});
