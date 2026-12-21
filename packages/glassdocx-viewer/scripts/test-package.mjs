import { execFileSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdtempSync, mkdirSync, readFileSync, writeFileSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { build } from 'vite';

const viewer = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const packagesRoot = resolve(viewer, '..');
const folders = ['glassdocx', 'glassdocx-editor', 'glassdocx-viewer'];
// Every package claims the workspace's Node floor, the one CI tests.
const nodeFloor = JSON.parse(readFileSync(resolve(packagesRoot, '../package.json'), 'utf8')).engines.node;
// Reuse the pnpm CLI that launched this script, including CI's pinned setup.
// A second Corepack download could resolve a different package manager or key set.
// pnpm, not npm, must pack: only pnpm rewrites workspace: ranges and applies
// publishConfig.exports, which the checks below prove it did.
const packageManagerCli = process.env.npm_execpath;
// GLASSDOCX_KEEP_TARBALLS names a directory that receives the three tarballs once
// every check passes. The release publishes exactly those files.
const keepTarballs = process.env.GLASSDOCX_KEEP_TARBALLS;
if (!packageManagerCli) throw new Error('Run this consumer gate through pnpm test:package.');
const temporary = mkdtempSync(resolve(tmpdir(), 'glassdocx-package-consumer-'));
const archives = resolve(temporary, 'archives');
mkdirSync(archives);

const exportTargets = (entry) => (typeof entry === 'string' ? [entry] : Object.values(entry).flatMap(exportTargets));
const isTypeScriptSource = (path) => /\.[cm]?ts$/.test(path) && !/\.d\.[cm]?ts$/.test(path);
// The workspace map minus its browser conditions is what publishConfig.exports must say.
const withoutBrowser = (entry) => (typeof entry === 'string'
  ? entry
  : Object.fromEntries(Object.entries(entry).filter(([condition]) => condition !== 'browser').map(([condition, target]) => [condition, withoutBrowser(target)])));

/** What an external consumer would get wrong from this packed package. */
function packedManifestProblems(folder, unpacked) {
  const manifest = JSON.parse(readFileSync(resolve(unpacked, 'package.json'), 'utf8'));
  const workspaceExports = JSON.parse(readFileSync(resolve(packagesRoot, folder, 'package.json'), 'utf8')).exports;
  const problems = [];
  // Two export maps (workspace and publishConfig) must agree, or a subpath silently vanishes on publish.
  for (const subpath of new Set([...Object.keys(workspaceExports), ...Object.keys(manifest.exports)])) {
    const expected = workspaceExports[subpath] === undefined ? 'missing' : JSON.stringify(withoutBrowser(workspaceExports[subpath]));
    const packed = JSON.stringify(manifest.exports[subpath]) ?? 'missing';
    if (expected !== packed) problems.push(`packed exports["${subpath}"] is ${packed}, but the workspace map without browser is ${expected}`);
  }
  for (const field of ['dependencies', 'peerDependencies', 'optionalDependencies', 'devDependencies']) {
    for (const [name, range] of Object.entries(manifest[field] ?? {})) {
      if (range.startsWith('workspace:')) problems.push(`${field}.${name} is ${range}`);
    }
  }
  for (const [subpath, entry] of Object.entries(manifest.exports)) {
    if (typeof entry !== 'string' && Object.keys(entry)[0] !== 'types') problems.push(`exports["${subpath}"] does not list types first`);
    for (const target of exportTargets(entry)) {
      if (isTypeScriptSource(target)) problems.push(`exports["${subpath}"] resolves to TypeScript source ${target}`);
      if (!existsSync(resolve(unpacked, target))) problems.push(`exports["${subpath}"] target ${target} is not in the tarball`);
    }
  }
  if (manifest.license !== 'Apache-2.0') problems.push(`license is ${manifest.license}`);
  for (const file of ['LICENSE', 'NOTICE']) {
    const packed = resolve(unpacked, file);
    if (!existsSync(packed) || !readFileSync(packed).equals(readFileSync(resolve(packagesRoot, 'glassdocx', file)))) {
      problems.push(`${file} is missing or differs from packages/glassdocx/${file}`);
    }
  }
  if (manifest.engines?.node !== nodeFloor) problems.push(`engines.node is ${manifest.engines?.node}, not the workspace floor ${nodeFloor}`);
  if (manifest.repository?.directory !== `packages/${folder}`) problems.push(`repository.directory is ${manifest.repository?.directory}`);
  return problems.map((problem) => `${manifest.name}: ${problem}`);
}

try {
  const problems = [];
  for (const folder of folders) {
    const before = new Set(readdirSync(archives));
    execFileSync(process.execPath, [packageManagerCli, '--dir', resolve(packagesRoot, folder), 'pack', '--pack-destination', archives], { stdio: 'pipe' });
    const archive = readdirSync(archives).find((file) => !before.has(file));
    const unpacked = resolve(temporary, 'unpacked', folder);
    mkdirSync(unpacked, { recursive: true });
    execFileSync('tar', ['-xzf', resolve(archives, archive), '-C', unpacked, '--strip-components=1']);
    problems.push(...packedManifestProblems(folder, unpacked));
  }
  if (problems.length) throw new Error(`Packed manifests are not publish-correct:\n${problems.join('\n')}`);

  writeFileSync(resolve(temporary, 'package.json'), JSON.stringify({ name: 'independent-docx-consumer', private: true, type: 'module' }));
  execFileSync('npm', ['install', '--prefer-offline', '--ignore-scripts', '--no-audit', '--no-fund', ...readdirSync(archives).map((file) => resolve(archives, file))], { cwd: temporary, stdio: 'pipe' });
  writeFileSync(resolve(temporary, 'consumer.mts'), `
import type { DocxDescriptor, DocxAnchor, DocxTextRange } from '@glasswork/glassdocx/types';
import { GlassDocxViewerSession } from '@glasswork/glassdocx-viewer';
import { textRangeTransaction, replyCommentTransaction } from '@glasswork/glassdocx-editor';
export async function render(container: HTMLElement, source: Uint8Array, descriptor: DocxDescriptor) {
  const viewer = await GlassDocxViewerSession.render(container, source, descriptor, { openExternalUrl: async (_url: string) => {} });
  return viewer.renderEvidence();
}
export function edit(descriptor: DocxDescriptor, anchor: DocxAnchor, range: DocxTextRange) {
  return textRangeTransaction({ revision: descriptor.revision, anchor, range, text: 'updated' });
}
const reply = replyCommentTransaction({ revision: { byteSize: 2, contentHash: 'abc' }, parentId: '1', text: 'Confirmed' });
if (reply.edits[0].op !== 'reply_comment' || typeof GlassDocxViewerSession.render !== 'function') throw new Error('Packed APIs were not usable');
`);
  const tsc = resolve(viewer, 'node_modules/typescript/bin/tsc');
  execFileSync(process.execPath, [tsc, '--strict', '--skipLibCheck', '--target', 'ES2020', '--module', 'NodeNext', '--moduleResolution', 'NodeNext', '--outDir', 'compiled', 'consumer.mts'], { cwd: temporary, stdio: 'pipe' });
  execFileSync(process.execPath, ['compiled/consumer.mjs'], { cwd: temporary, stdio: 'pipe' });

  // A browser bundler resolves the browser condition, which the workspace
  // points at TypeScript source; the published packages must give it JavaScript.
  writeFileSync(resolve(temporary, 'browser.js'), `
import '@glasswork/glassdocx/types';
import '@glasswork/glassdocx-viewer/styles.css';
export { GlassDocxViewerSession } from '@glasswork/glassdocx-viewer';
export { exactDocxTextRange } from '@glasswork/glassdocx-viewer/selection';
export { textRangeTransaction } from '@glasswork/glassdocx-editor';
export * from '@glasswork/glassdocx-editor/review';
`);
  const bundled = [];
  await build({
    root: temporary,
    configFile: false,
    logLevel: 'silent',
    build: { write: false, lib: { entry: resolve(temporary, 'browser.js'), formats: ['es'], fileName: 'browser' } },
    plugins: [{ name: 'record-bundled-modules', buildEnd() { bundled.push(...this.getModuleIds()); } }],
  });
  const packaged = bundled.filter((id) => id.includes('/node_modules/@glasswork/'));
  const source = packaged.filter(isTypeScriptSource);
  const missing = ['glassdocx-viewer/dist/index.js', 'glassdocx-editor/dist/index.js'].filter((entry) => !packaged.some((id) => id.endsWith(`/@glasswork/${entry}`)));
  if (source.length || missing.length) throw new Error(`Browser bundle resolved TypeScript source ${source.join(', ') || 'none'}; missing JavaScript entries ${missing.join(', ') || 'none'}`);

  if (keepTarballs) {
    mkdirSync(keepTarballs, { recursive: true });
    for (const file of readdirSync(archives)) copyFileSync(resolve(archives, file), resolve(keepTarballs, file));
  }
  process.stdout.write(`Three pnpm-packed packages passed the manifest checks, installed, independently typechecked, loaded as ESM and bundled for the browser from ${packaged.length} compiled modules.\n`);
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
