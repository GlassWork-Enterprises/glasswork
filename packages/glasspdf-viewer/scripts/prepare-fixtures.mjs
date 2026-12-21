// Writes the browser specs' fixtures with the real GlassPDF core, through
// its CLI: a committed corpus file edited by `glasspdf apply` (a highlight on
// page 1, two overlaid lines on its /Rotate 90 page 2) as `linked`, that
// output turned half a turn by a second `apply` (pages at /Rotate 180 and
// 270) as `rotated`, then for each `inspect`, and each page's `content` and
// `render`. Nothing here is mocked or hand-written.
import { execFileSync } from 'node:child_process';
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const sdk = resolve(root, '../glasspdf');
const source = resolve(sdk, 'crates/glasspdf-core/fixtures/pdf/generated/linked-annotated.pdf');
const output = resolve(root, '.test-fixtures');
/** Render width in pixels: 3 px per point on the 300-point-wide page 1. */
const RENDER_WIDTH = 900;

if (!process.env.GLASSPDF_PDFIUM_LIB_DIR) {
  throw new Error('Set GLASSPDF_PDFIUM_LIB_DIR to the directory holding libpdfium: every fixture is a real GlassPDF read or render.');
}
const cargo = process.env.CARGO ?? resolve(homedir(), '.cargo', 'bin', process.platform === 'win32' ? 'cargo.exe' : 'cargo');
const manifest = resolve(sdk, 'Cargo.toml');
execFileSync(cargo, ['build', '--locked', '--quiet', '--manifest-path', manifest, '-p', 'glasspdf-cli'], { stdio: 'inherit' });
const workspace = JSON.parse(execFileSync(cargo, ['metadata', '--locked', '--no-deps', '--format-version', '1', '--manifest-path', manifest], { encoding: 'utf8' }));
const cli = resolve(workspace.target_directory, 'debug', process.platform === 'win32' ? 'glasspdf.exe' : 'glasspdf');
const run = (...args) => execFileSync(cli, args, { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 });

rmSync(output, { recursive: true, force: true });
mkdirSync(output, { recursive: true });
const linked = resolve(output, 'linked.pdf');
const rotated = resolve(output, 'rotated.pdf');
const edits = [
  { op: 'annotate', annotations: [{ kind: 'highlight', page: 1, rects: [[30, 360, 200, 375]] }] },
  {
    op: 'overlay',
    operations: [
      { kind: 'text', page: 2, x: 40, y: 120, text: 'Overlay line one', size: 14 },
      { kind: 'text', page: 2, x: 40, y: 90, text: 'Overlay line two', size: 14 },
    ],
  },
];

/** `apply` exits non-zero unless the output verifies; check it said so. */
function apply(from, operations, to, name) {
  const { revision: base } = JSON.parse(run('inspect', from));
  const transaction = resolve(output, `${name}-transaction.json`);
  writeFileSync(transaction, JSON.stringify({
    base_revision: { byte_size: base.byte_size, content_hash: base.content_hash },
    edits: operations,
  }));
  const applied = JSON.parse(run('apply', from, transaction, to));
  if (applied.completion !== 'verified') throw new Error(`${name}: apply did not verify: ${applied.completion}`);
}

/** Writes `<name>.json` (inspect) and each page's `<name>-page-N.json`
 *  (content) and `<name>-page-N.png` (render). */
function read(document, name) {
  const inspected = JSON.parse(run('inspect', document));
  writeFileSync(resolve(output, `${name}.json`), JSON.stringify(inspected));
  for (const { page_number: page } of inspected.pages) {
    writeFileSync(resolve(output, `${name}-page-${page}.json`), run('content', document, String(page)));
    const rendered = JSON.parse(run('render', document, String(page), String(RENDER_WIDTH), resolve(output, `${name}-page-${page}.png`)));
    if (rendered.width_px !== RENDER_WIDTH) throw new Error(`${name} page ${page} rendered ${rendered.width_px} px wide, not ${RENDER_WIDTH}`);
  }
  return inspected.pages.length;
}

apply(source, edits, linked, 'linked');
apply(linked, [{ op: 'rotate', degrees: 180 }], rotated, 'rotated');
const counts = [read(linked, 'linked'), read(rotated, 'rotated')];
process.stdout.write(`Core fixtures for ${counts.join(' and ')} pages written to ${output}\n`);
