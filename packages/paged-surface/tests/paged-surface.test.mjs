import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readFile, readdir } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { clampScale, normalizedRotation, pagedSurfaceScale, rotatedPageSize } from '@glasswork/paged-surface';

const page = { widthPoints: 600, heightPoints: 800 };

test('rotation normalizes to a quarter turn and swaps the displayed page axes', () => {
  assert.equal(normalizedRotation(450), 90);
  assert.equal(normalizedRotation(-90), 270);
  assert.equal(normalizedRotation(44), 0);
  assert.equal(normalizedRotation(46), 90);
  assert.deepEqual(rotatedPageSize(page, 90, 0.5), { width: 400, height: 300 });
  assert.deepEqual(rotatedPageSize(page, 180, 0.5), { width: 300, height: 400 });
});

test('fit width and fit page scale to the viewport less padding, within the zoom bounds', () => {
  const fit = (mode, viewport, rotationDegrees = 0) =>
    pagedSurfaceScale({ page, rotationDegrees, mode, customScale: 1, viewport });
  assert.equal(fit('fit_width', { width: 648, height: 900 }), 1);
  assert.equal(fit('fit_page', { width: 900, height: 448 }), 0.5);
  // A quarter turn fits the page's height to the width.
  assert.equal(fit('fit_width', { width: 848, height: 900 }, 90), 1);
  assert.equal(fit('fit_width', { width: 100_000, height: 900 }), 4);
  assert.equal(fit('fit_page', { width: 10, height: 10 }), 0.25);
  assert.equal(pagedSurfaceScale({ page, rotationDegrees: 0, mode: 'custom', customScale: 9, viewport: { width: 1, height: 1 } }), 4);
  assert.equal(clampScale(0.1), 0.25);
});

test('the package imports nothing', async () => {
  const sources = resolve(dirname(fileURLToPath(import.meta.url)), '../src');
  const files = (await readdir(sources)).filter((file) => file.endsWith('.ts'));
  assert.ok(files.length >= 1);
  for (const file of files) {
    const source = await readFile(resolve(sources, file), 'utf8');
    assert.deepEqual([...source.matchAll(/(?:from|import)\s*\(?\s*['"]([^'"]+)['"]/g)].map((m) => m[1]), [], `${file} imports`);
  }
});
