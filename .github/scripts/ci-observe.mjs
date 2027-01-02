// Read-only replay: GH_REPO=owner/repo node .github/scripts/ci-observe.mjs RUN_ID ATTEMPT
import { execFileSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

const browser = ['Playwright Linux'];
const rust = ['Rust compile + clippy', 'Windows Rust compile + regressions'];
const desktop = [
  ...browser, ...rust, 'Windows frontend + Playwright', 'Windows NSIS build + smoke',
  'Lint + typecheck', 'Unit tests', 'Build (frontend)',
];

// Only named jobs are candidates. Keep host contract tests even for prose:
// they check documentation, command names and frontend/backend agreement.
const rules = [
  ['docs', /^(?:README\.md|docs\/(?:faq|getting-started|providers)\.md)$/, desktop],
  ['cloud', /^apps\/cloud-api\/(?:src|tests)\/.+\.ts$/, desktop],
  ['frontend', /^apps\/desktop\/(?:src|e2e)\/.+\.(?:tsx?|css)$/, rust],
  ['host', /^apps\/desktop\/src-tauri\/src\/(?!managed_programs|background_process).+\.rs$/, browser],
];

export function classify(files) {
  // GitHub compare responses stop at 300 files. Treat even an exact cap as incomplete.
  if (!files?.length || files.length >= 300) return ['incomplete', []];
  const paths = [];
  for (const { filename, previous_filename, status } of files) {
    if (!['added', 'modified', 'removed', 'renamed'].includes(status) ||
        (status === 'renamed' && !previous_filename)) return ['incomplete', []];
    paths.push(filename);
    if (previous_filename) paths.push(previous_filename);
  }
  const match = rules.find(([, pattern]) => paths.every(path => pattern.test(path)));
  return match ? [match[0], match[2]] : ['mixed or unknown', []];
}

function candidatePR(run) {
  if (run.event !== 'pull_request' || run.run_attempt !== 1 || run.pull_requests?.length !== 1) return;
  const [pr] = run.pull_requests;
  if (pr.base?.ref === 'main' && pr.base.sha && pr.head?.sha === run.head_sha) return pr;
}

export function observe(run, files, jobs) {
  const pr = run.pull_requests?.length === 1 ? run.pull_requests[0] : null;
  const [rule, candidates] = candidatePR(run) ? classify(files) : ['keep all', []];
  // The original CI used these names for work. Phase 2 uses the same
  // names for required result checks, which must remain visible.
  const names = new Set(jobs.map(job => job.name));
  const skip = new Set(candidates);
  // Replays of the two-shard layout must still account for both halves.
  for (const suite of ['Playwright Linux', 'Windows frontend + Playwright']) {
    const shards = [suite + ' (1/2)', suite + ' (2/2)'];
    if (skip.has(suite) && shards.some(name => names.has(name))) {
      skip.delete(suite);
      for (const name of shards) skip.add(name);
    }
  }
  if (skip.has(browser[0]) && !names.has(browser[0])) {
    for (const name of browser) skip.delete(name);
    skip.add('Playwright E2E');
  }
  if (skip.has('Windows NSIS build + smoke') && !names.has('Windows NSIS build + smoke')) {
    for (const name of candidates) if (name.startsWith('Windows ')) skip.delete(name);
    skip.add('Windows installer + packaged smoke');
  }
  const results = jobs.map(({ name, conclusion }) => ({
    name, conclusion, wouldSkip: skip.has(name),
  }));
  const proposed = results.filter(job => job.wouldSkip);
  const misses = proposed.filter(job => ['failure', 'timed_out'].includes(job.conclusion));
  let verdict = 'keep all';
  if (misses.length) verdict = 'REVIEW: would skip a failed job';
  else if (skip.size) {
    const complete = [...skip].every(name => names.has(name));
    verdict = complete && run.conclusion === 'success' &&
      proposed.every(job => job.conclusion === 'success') ? 'no observed miss' : 'inconclusive';
  }
  return {
    url: run.html_url, run: run.id, attempt: run.run_attempt, event: run.event,
    pr: run.event === 'pull_request' ? pr?.number : undefined,
    head: run.head_sha, base: pr?.base?.sha, conclusion: run.conclusion, rule, verdict, results,
  };
}

export function replay(id, attempt, api) {
  if (!/^\d+$/.test(id) || !/^\d+$/.test(attempt)) throw new Error('Expected run ID and attempt');
  const endpoint = `actions/runs/${id}/attempts/${attempt}`;
  const run = api(endpoint);
  if (run.path !== '.github/workflows/ci.yml' || run.status !== 'completed') {
    throw new Error('Expected a completed CI attempt');
  }
  const { jobs, total_count } = api(`${endpoint}/jobs?per_page=100`);
  // GitHub can cancel a queued attempt before it creates its first job.
  if (run.conclusion === 'cancelled' && total_count === 0 && jobs.length === 0) {
    return { ...observe(run, undefined, jobs), rule: 'keep all', verdict: 'inconclusive' };
  }
  if (!jobs.length || jobs.length !== total_count) throw new Error('Incomplete job list');
  const pr = candidatePR(run);
  let files;
  if (pr) {
    try {
      files = api(`compare/${pr.base.sha}...${run.head_sha}`, '.files | map({filename,previous_filename,status})');
    } catch {
      console.error('Comparison unavailable. Retaining all checks.');
    }
  }
  return observe(run, files, jobs);
}

export function summary(report) {
  const proposed = report.results.filter(job => job.wouldSkip);
  return [
    '## CI observation only — no checks changed',
    '',
    `[Run ${report.run}](${report.url}), attempt ${report.attempt}${report.pr ? ' · PR #' + report.pr : ''}`,
    '',
    `**${report.rule}** — ${report.verdict}. Proposed skips: ${proposed.length} of ${report.results.length} jobs.`,
    '',
    ...(report.conclusion === 'cancelled' && !report.results.length
      ? ['Cancelled before any jobs started. No jobs to compare.'] : []),
    ...(proposed.length ? ['| Would skip | Actual result |', '|---|---|',
      ...proposed.map(job => `| ${job.name} | ${job.conclusion} |`)] : ['No proposed skips.']),
    '',
  ].join('\n');
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const repo = process.env.GITHUB_REPOSITORY || process.env.GH_REPO;
  if (!repo) throw new Error('Set GH_REPO to owner/repo');
  const report = replay(process.argv[2], process.argv[3], (path, filter = '.') =>
    JSON.parse(execFileSync('gh', ['api', `repos/${repo}/${path}`, '--jq', filter], {
      encoding: 'utf8', maxBuffer: 8 * 1024 * 1024,
    })));
  report.observer = process.env.GITHUB_WORKFLOW_SHA;
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, summary(report));
  console.log(JSON.stringify(report, null, 2));
}
