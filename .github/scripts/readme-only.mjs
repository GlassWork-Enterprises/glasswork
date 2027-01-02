// This policy can authorize a merge. Read only GitHub metadata at pinned SHAs.
// Never load the PR's code or use a mutable list of files from its current tip.
import { execFileSync } from 'node:child_process';
import { appendFileSync, readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

export function readmeOnly(pr, repo, get) {
  if (pr?.base.ref !== 'main' || pr.base.repo.full_name !== repo ||
      pr.head.repo?.full_name !== repo || pr.user.type !== 'User') return false;

  const { files } = get(`compare/${pr.base.sha}...${pr.head.sha}?per_page=1`,
    '.files | map({filename,status,sha,changes}) | {files: .}');
  if (files?.length !== 1) return false;
  const [file] = files;
  if (file.filename !== 'README.md' || file.status !== 'modified' || !(file.changes > 0)) return false;

  const tree = get(`git/trees/${pr.head.sha}`, '{truncated,tree:[.tree[] | select(.path=="README.md")]}');
  if (tree.truncated !== false || !tree.tree.some(entry =>
    entry.path === 'README.md' && entry.mode === '100644' && entry.type === 'blob' && entry.sha === file.sha
  )) return false;

  const author = get(`collaborators/${encodeURIComponent(pr.user.login)}/permission`, '.');
  return author.user.id === pr.user.id && ['write', 'admin'].includes(author.permission);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { GITHUB_REPOSITORY: repo, GITHUB_EVENT_PATH, GITHUB_OUTPUT } = process.env;
  const { pull_request: pr } = JSON.parse(readFileSync(GITHUB_EVENT_PATH, 'utf8'));
  let eligible = false;
  try {
    eligible = readmeOnly(pr, repo, (path, filter) =>
      JSON.parse(execFileSync('gh', ['api', `repos/${repo}/${path}`, '--jq', filter], { encoding: 'utf8' })));
  } catch {
    console.warn('::warning::Unable to verify README-only change. Keep all checks and manual merge.');
  }
  console.log(eligible ? 'Verified collaborator edit to README.md only.' : 'Normal checks apply.');
  appendFileSync(GITHUB_OUTPUT, `readme=${eligible}\n`);
}
