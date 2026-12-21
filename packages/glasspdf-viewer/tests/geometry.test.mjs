import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readFile, readdir } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { pdfPointFromClient, positionPdfBox, textSpanStyle } from '@glasswork/glasspdf-viewer';

const close = (actual, expected, label) => {
  for (const [key, value] of Object.entries(expected)) {
    assert.ok(Math.abs(actual[key] - value) < 1e-9, `${label}: ${key} ${actual[key]} != ${value}`);
  }
};

test('a bottom-left PDF box becomes top-left CSS percentages, in either corner order', () => {
  const page = { widthPoints: 600, heightPoints: 800, intrinsicRotationDegrees: 0 };
  const expected = { leftPercent: 10, topPercent: 10, widthPercent: 20, heightPercent: 15 };
  close(positionPdfBox([60, 600, 180, 720], page), expected, 'ordered');
  close(positionPdfBox([180, 720, 60, 600], page), expected, 'reversed');
});

// A 300 x 400 point page (user space) and one box on it, [30, 300, 150, 350].
// /Rotate turns the page clockwise for display, and PDFium reports the
// displayed size: 400 x 300 at 90 and 270. linked-annotated.pdf's second page
// is such a page; the browser specs check this against its real render.
test('a /Rotate page places user-space boxes where its render shows them', () => {
  const bbox = [30, 300, 150, 350];
  const cases = [
    [0, 300, 400, { leftPercent: 10, topPercent: 12.5, widthPercent: 40, heightPercent: 12.5 }],
    [90, 400, 300, { leftPercent: 75, topPercent: 10, widthPercent: 12.5, heightPercent: 40 }],
    [180, 300, 400, { leftPercent: 50, topPercent: 75, widthPercent: 40, heightPercent: 12.5 }],
    [270, 400, 300, { leftPercent: 12.5, topPercent: 50, widthPercent: 12.5, heightPercent: 40 }],
    [-90, 400, 300, { leftPercent: 12.5, topPercent: 50, widthPercent: 12.5, heightPercent: 40 }],
  ];
  for (const [intrinsicRotationDegrees, widthPoints, heightPoints, expected] of cases) {
    close(positionPdfBox(bbox, { widthPoints, heightPoints, intrinsicRotationDegrees }), expected, `/Rotate ${intrinsicRotationDegrees}`);
  }
});

// A text span's invisible text must be the glyph height across its box, and
// run along it: across is the box's height on an upright or upside-down page
// and its width on a sideways one. The browser specs drag along real runs.
test('a text span is sized across its box and runs the way its page is turned', () => {
  const bbox = [30, 300, 150, 350];
  const scale = 1.5;
  const cases = [
    [0, 300, 400, 'horizontal-tb', 'none'],
    [90, 400, 300, 'vertical-rl', 'none'],
    [180, 300, 400, 'horizontal-tb', 'rotate(180deg)'],
    [270, 400, 300, 'vertical-rl', 'rotate(180deg)'],
    [-90, 400, 300, 'vertical-rl', 'rotate(180deg)'],
  ];
  for (const [intrinsicRotationDegrees, widthPoints, heightPoints, writingMode, transform] of cases) {
    const page = { widthPoints, heightPoints, intrinsicRotationDegrees };
    const box = positionPdfBox(bbox, page);
    const across = writingMode === 'vertical-rl'
      ? (box.widthPercent / 100) * widthPoints * scale
      : (box.heightPercent / 100) * heightPoints * scale;
    const style = textSpanStyle(bbox, page, scale);
    assert.ok(Math.abs(Number.parseFloat(style.fontSize) - across) < 1e-9, `/Rotate ${intrinsicRotationDegrees}: ${style.fontSize} != ${across}px`);
    assert.deepEqual([style.writingMode, style.transform], [writingMode, transform], `/Rotate ${intrinsicRotationDegrees}`);
  }
});

// Lay a point out the way a reader does: positionPdfBox in the displayed
// page, scaled, then CSS rotate() about the centre of a page box sized to the
// view-rotated page. pdfPointFromClient must undo all of it.
function clientPoint(point, page, scale, view) {
  const box = positionPdfBox([point[0], point[1], point[0], point[1]], page);
  const baseWidth = page.widthPoints * scale;
  const baseHeight = page.heightPoints * scale;
  const sideways = view === 90 || view === 270;
  const pageBox = { left: 40, top: 25, width: sideways ? baseHeight : baseWidth, height: sideways ? baseWidth : baseHeight };
  const dx = (box.leftPercent / 100) * baseWidth - baseWidth / 2;
  const dy = (box.topPercent / 100) * baseHeight - baseHeight / 2;
  const theta = (view * Math.PI) / 180;
  return {
    pageBox,
    client: {
      clientX: pageBox.left + pageBox.width / 2 + dx * Math.cos(theta) - dy * Math.sin(theta),
      clientY: pageBox.top + pageBox.height / 2 + dx * Math.sin(theta) + dy * Math.cos(theta),
    },
  };
}

test('a click maps back to the user-space point drawn under it, at every page and view rotation', () => {
  for (const intrinsicRotationDegrees of [0, 90, 180, 270]) {
    const sideways = intrinsicRotationDegrees % 180 !== 0;
    const page = { widthPoints: sideways ? 400 : 300, heightPoints: sideways ? 300 : 400, intrinsicRotationDegrees };
    for (const view of [0, 90, 180, 270]) {
      for (const point of [[30, 300], [150, 350], [299, 1], [0.5, 399.5]]) {
        const { client, pageBox } = clientPoint(point, page, 1.5, view);
        const back = pdfPointFromClient(client, pageBox, page, 1.5, view);
        assert.ok(back, `/Rotate ${intrinsicRotationDegrees}, view ${view}: ${point} fell outside the page`);
        assert.ok(Math.hypot(back[0] - point[0], back[1] - point[1]) < 1e-6, `/Rotate ${intrinsicRotationDegrees}, view ${view}: ${point} came back as ${back}`);
      }
    }
  }
});

test('a click outside the page maps to nothing', () => {
  const page = { widthPoints: 300, heightPoints: 400, intrinsicRotationDegrees: 0 };
  const pageBox = { left: 0, top: 0, width: 300, height: 400 };
  assert.equal(pdfPointFromClient({ clientX: -1, clientY: 10 }, pageBox, page, 1, 0), null);
  assert.equal(pdfPointFromClient({ clientX: 10, clientY: 401 }, pageBox, page, 1, 0), null);
  assert.deepEqual(pdfPointFromClient({ clientX: 30, clientY: 100 }, pageBox, page, 1, 0), [30, 300]);
});

test('the viewer imports only its own modules, the public PDF types and the paged surface', async () => {
  const packageRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');
  const allowed = (specifier) =>
    specifier.startsWith('./') || specifier === '@glasswork/glasspdf/types' || specifier === '@glasswork/paged-surface';
  let checked = 0;
  for (const directory of [resolve(packageRoot, 'src'), resolve(packageRoot, '../paged-surface/src')]) {
    for (const file of await readdir(directory)) {
      if (!file.endsWith('.ts')) continue;
      const source = await readFile(resolve(directory, file), 'utf8');
      for (const [, specifier] of source.matchAll(/(?:from|import)\s*\(?\s*['"]([^'"]+)['"]/g)) {
        assert.ok(allowed(specifier), `${file} imports ${specifier}`);
      }
      checked += 1;
    }
  }
  assert.ok(checked >= 4, `checked only ${checked} source files`);
});
