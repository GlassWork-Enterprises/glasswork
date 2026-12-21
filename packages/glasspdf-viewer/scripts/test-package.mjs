// Packs @glasswork/glasspdf, @glasswork/paged-surface and this package,
// installs the tarballs into an empty project outside the workspace, then
// compiles and runs a consumer against their published exports: no
// workspace links, aliases or desktop code.
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const viewer = resolve(dirname(fileURLToPath(import.meta.url)), '..');
// Reuse the pnpm CLI that launched this script, including CI's pinned setup.
const packageManagerCli = process.env.npm_execpath;
if (!packageManagerCli) throw new Error('Run this consumer gate through pnpm test:package.');
const temporary = mkdtempSync(resolve(tmpdir(), 'glasspdf-viewer-consumer-'));
const archives = resolve(temporary, 'archives');
mkdirSync(archives);
try {
  for (const folder of ['glasspdf', 'paged-surface', 'glasspdf-viewer']) {
    execFileSync(process.execPath, [packageManagerCli, '--dir', resolve(viewer, '..', folder), 'pack', '--pack-destination', archives], { stdio: 'pipe' });
  }
  writeFileSync(resolve(temporary, 'package.json'), JSON.stringify({ name: 'independent-pdf-viewer-consumer', private: true, type: 'module' }));
  const tarballs = readdirSync(archives).filter((file) => file.endsWith('.tgz')).map((file) => resolve(archives, file));
  execFileSync('npm', ['install', '--offline', '--ignore-scripts', '--no-audit', '--no-fund', ...tarballs], { cwd: temporary, stdio: 'pipe' });
  writeFileSync(resolve(temporary, 'consumer.mts'), `
import type { PdfPageDescriptor, PdfTextSpan } from '@glasswork/glasspdf/types';
import { rotatedPageSize } from '@glasswork/paged-surface';
import { pdfPointFromClient, positionPdfBox, selectedPageRects, spanBboxAttribute, textSpanStyle, type PdfTextSelection } from '@glasswork/glasspdf-viewer';

const page: PdfPageDescriptor = { pageNumber: 1, label: '1', widthPoints: 400, heightPoints: 300, intrinsicRotationDegrees: 90 };
const span: PdfTextSpan = { text: 'needle', bbox: [30, 300, 150, 350] };
const box = positionPdfBox(span.bbox, page);
if (box.leftPercent !== 75 || box.topPercent !== 10) throw new Error('positionPdfBox: ' + JSON.stringify(box));
const size = rotatedPageSize(page, 0, 2);
const point = pdfPointFromClient({ clientX: 0.8 * size.width, clientY: 0.2 * size.height }, { left: 0, top: 0, ...size }, page, 2, 0);
if (!point || Math.abs(point[0] - 60) > 1e-9 || Math.abs(point[1] - 320) > 1e-9) throw new Error('pdfPointFromClient: ' + point);
if (spanBboxAttribute(span.bbox) !== '30,300,150,350') throw new Error('spanBboxAttribute');
const style = textSpanStyle(span.bbox, page, 2);
if (style.fontSize !== '100px' || style.writingMode !== 'vertical-rl') throw new Error('textSpanStyle: ' + JSON.stringify(style));
export function highlightable(selection: Selection, spans: Iterable<Element>): PdfTextSelection | null {
  return selectedPageRects(selection, spans);
}
`);
  const tsc = resolve(viewer, 'node_modules/typescript/bin/tsc');
  execFileSync(process.execPath, [tsc, '--strict', '--skipLibCheck', '--target', 'ES2020', '--module', 'NodeNext', '--moduleResolution', 'NodeNext', '--lib', 'ES2020,DOM', '--outDir', 'compiled', 'consumer.mts'], { cwd: temporary, stdio: 'pipe' });
  execFileSync(process.execPath, ['compiled/consumer.mjs'], { cwd: temporary, stdio: 'pipe' });
  process.stdout.write('Three packed packages installed, independently typechecked and run as ESM without workspace links.\n');
} catch (error) {
  // execFileSync's message omits the child's output; tsc reports on stdout.
  for (const stream of ['stdout', 'stderr']) if (error[stream]?.length) process.stderr.write(error[stream]);
  throw error;
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
