import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from '@playwright/test';
import { latencyDocument, PDF_PAGES } from './support/documents';
import { keep, ms } from './support/probe';

// What the webview pays to decode the PNG page rasters GlassPDF sends, on a
// blank page so nothing else competes for the main thread. The reader asks
// for a 224 px preview frame, then a raster at the viewport's width times
// the device pixel ratio.
const WIDTHS = [224, 850, 1700, 2550];
const SAMPLES = 15;

test('pdf decode @probe: decoding a rendered page, by width', async ({ page, browserName }, testInfo) => {
  const cli = process.env.GLASSPDF_CLI;
  test.skip(!cli, 'needs GLASSPDF_PDFIUM_LIB_DIR (the directory holding libpdfium) to render pages');
  const directory = mkdtempSync(join(tmpdir(), 'glasswork-pdf-decode-'));
  const pdf = latencyDocument(`text-${PDF_PAGES}p.pdf`);
  const rasters = WIDTHS.map((width) => {
    const png = join(directory, `page-${width}.png`);
    execFileSync(cli!, ['render', pdf, '2', String(width), png]);
    return { width, base64: readFileSync(png).toString('base64') };
  });
  await page.route('**/blank.html', (route) => route.fulfill({ contentType: 'text/html', body: '<!doctype html><title>blank</title><body></body>' }));
  await page.goto('/blank.html');
  const results = await page.evaluate(async ({ rasters, samples }) => {
    const median = (values: number[]) => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];
    const out = [];
    for (const { width, base64 } of rasters) {
      const bytes = Uint8Array.from(atob(base64), (char) => char.charCodeAt(0));
      const decode: number[] = [];
      for (let index = 0; index < samples; index += 1) {
        const url = URL.createObjectURL(new Blob([bytes], { type: 'image/png' }));
        const image = new Image();
        const started = performance.now();
        image.src = url;
        await image.decode();
        decode.push(performance.now() - started);
        URL.revokeObjectURL(url);
      }
      out.push({ width, pngBytes: bytes.length, decodeP50Ms: median(decode) });
    }
    return out;
  }, { rasters, samples: SAMPLES });

  keep(testInfo, { browserName, results });
  // eslint-disable-next-line no-console
  console.log(
    `| Width | PNG bytes | Decode p50 of ${SAMPLES} (${browserName}) |\n|---:|---:|---:|\n`
    + results.map((row) => `| ${row.width.toLocaleString('en-US')} px | ${row.pngBytes.toLocaleString('en-US')} | ${ms(row.decodeP50Ms)} ms |`).join('\n'),
  );
});
