import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { readmeOnly } from './readme-only.mjs';

// Do not leave native auto-merge armed across a change to the PR.
export async function mergeReadme(run, repo, get, merge, wait = delay) {
  if (run.event !== 'pull_request' || run.conclusion !== 'success' ||
      run.pull_requests?.length !== 1 || run.head_repository?.full_name !== repo) return;
  const [ref] = run.pull_requests;
  if (ref.base.ref !== 'main' || ref.head.sha !== run.head_sha) return;
  const path = `pulls/${ref.number}`;
  for (let attempt = 0; attempt < 60; attempt++) {
    const pr = get(path);
    if (pr.state !== 'open' || pr.draft !== false || pr.changed_files !== 1 ||
        pr.head.sha !== run.head_sha || pr.base.sha !== ref.base.sha || pr.base.ref !== 'main') return;
    // Most runs stop on the first check. Revalidate permission at merge time.
    const ready = pr.mergeable_state === 'clean';
    if ((attempt === 0 || ready) && !readmeOnly(pr, repo, get)) return;
    if (ready) return merge(`${path}/merge`, run.head_sha);
    await wait(8000);
  }
  console.warn('::warning::PR is still blocked. No merge attempted.');
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { GITHUB_REPOSITORY: repo, GITHUB_EVENT_PATH } = process.env;
  const { workflow_run: run } = JSON.parse(readFileSync(GITHUB_EVENT_PATH, 'utf8'));
  const api = (path, ...args) => JSON.parse(execFileSync('gh',
    ['api', `repos/${repo}/${path}`, ...args], { encoding: 'utf8' }));
  const result = await mergeReadme(run, repo,
    (path, filter = '.') => api(path, '--jq', filter),
    (path, sha) => api(path, '--method', 'PUT', '-f', `sha=${sha}`, '-f', 'merge_method=squash'));
  console.log(result?.merged ? `Merged README edit at ${result.sha}` : 'No automatic merge.');
}
