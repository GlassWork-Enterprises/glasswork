import { expect, test, type Page } from '@playwright/test';
import type { PdfPageContent, PdfPageDescriptor } from '@glasswork/glasspdf/types';

// Every number below comes from the real core (scripts/prepare-fixtures.mjs).
// `linked` is linked-annotated.pdf with a highlight added on page 1 and two
// overlaid lines on page 2, whose /Rotate 90 makes its render 400 x 300
// points while its content stays in the 300 x 400 user space. `rotated` is
// that output turned half a turn by the core: pages at /Rotate 180 and 270.
type Rect = [number, number, number, number];
interface Fixture { pages: PdfPageDescriptor[]; contents: PdfPageContent[] }
type Doc = 'linked' | 'rotated';
const DOCS: readonly Doc[] = ['linked', 'rotated'];

async function open(page: Page, doc: Doc = 'linked'): Promise<Fixture> {
  await page.goto(`/tests/browser/?doc=${doc}`);
  await expect(page.locator('body')).toHaveAttribute('data-ready', 'true');
  return page.evaluate(() => ({ pages: window.harness.pages, contents: window.harness.contents }));
}

/** Where a user-space rect sits in the displayed page, in top-left points:
 *  written out per /Rotate here, independently of the package. */
function displayed(bbox: Rect, page: PdfPageDescriptor) {
  const [x0, y0, x1, y1] = bbox;
  const { widthPoints: width, heightPoints: height } = page;
  switch (page.intrinsicRotationDegrees) {
    case 0: return { left: x0, top: height - y1, width: x1 - x0, height: y1 - y0 };
    case 90: return { left: y0, top: x0, width: y1 - y0, height: x1 - x0 };
    case 180: return { left: width - x1, top: y0, width: x1 - x0, height: y1 - y0 };
    case 270: return { left: width - y1, top: height - x1, width: y1 - y0, height: x1 - x0 };
    default: throw new Error(`no expectation written for /Rotate ${page.intrinsicRotationDegrees}`);
  }
}

/** The client point `fraction` of the way along a text run's box, from the
 *  end the run starts at on the displayed page: the core's spans run along
 *  user-space x, which /Rotate turns to point right, down, left or up. */
function alongRun(box: { x: number; y: number; width: number; height: number }, rotation: number, fraction: number) {
  switch (rotation) {
    case 0: return { x: box.x + box.width * fraction, y: box.y + box.height / 2 };
    case 90: return { x: box.x + box.width / 2, y: box.y + box.height * fraction };
    case 180: return { x: box.x + box.width * (1 - fraction), y: box.y + box.height / 2 };
    case 270: return { x: box.x + box.width / 2, y: box.y + box.height * (1 - fraction) };
    default: throw new Error(`no run direction written for /Rotate ${rotation}`);
  }
}

test('the fixture is the edited core output this suite expects', async ({ page }) => {
  const { pages, contents } = await open(page);
  expect(pages.map((entry) => [entry.widthPoints, entry.heightPoints, entry.intrinsicRotationDegrees])).toEqual([[300, 400, 0], [400, 300, 90]]);
  expect(contents[0].textSpans.map((span) => span.text)).toEqual(['GlassPDF linked fixture', 'Jump to page two']);
  expect(contents[0].annotations.map((annotation) => annotation.kind)).toEqual(['link', 'link', 'sticky_note', 'highlight']);
  expect(contents[1].textSpans.map((span) => span.text)).toEqual(['Second page needle', 'Overlay line two', 'Overlay line one']);
  const rotated = await open(page, 'rotated');
  expect(rotated.pages.map((entry) => [entry.widthPoints, entry.heightPoints, entry.intrinsicRotationDegrees])).toEqual([[300, 400, 180], [400, 300, 270]]);
  expect(rotated.contents.map((content) => content.textSpans.length)).toEqual([2, 3]);
});

for (const doc of DOCS) test(`${doc}: page and text boxes are the core points times the zoom, at three zooms`, async ({ page }) => {
  const { pages, contents } = await open(page, doc);
  for (const scale of [0.5, 1, 2.25]) {
    const measured = await page.evaluate((zoom) => {
      window.harness.layout(zoom, 0);
      return [...document.querySelectorAll<HTMLElement>('.page')].map((section) => {
        const frame = section.getBoundingClientRect();
        return {
          width: frame.width,
          height: frame.height,
          spans: [...section.querySelectorAll('.text-span')].map((span) => {
            const box = span.getBoundingClientRect();
            return { left: box.left - frame.left, top: box.top - frame.top, width: box.width, height: box.height };
          }),
        };
      });
    }, scale);
    pages.forEach((descriptor, index) => {
      expect(measured[index].width).toBeCloseTo(descriptor.widthPoints * scale, 0);
      expect(measured[index].height).toBeCloseTo(descriptor.heightPoints * scale, 0);
      contents[index].textSpans.forEach((span, spanIndex) => {
        const expected = displayed(span.bbox, descriptor);
        const actual = measured[index].spans[spanIndex];
        for (const key of ['left', 'top', 'width', 'height'] as const) {
          expect(Math.abs(actual[key] - expected[key] * scale), `page ${index + 1} "${span.text}" ${key} at ${scale}x`).toBeLessThan(0.75);
        }
      });
    });
  }
});

for (const doc of DOCS) test(`${doc}: every text, link and annotation box lands on the ink the core rendered for it`, async ({ page }) => {
  const { contents } = await open(page, doc);
  const sampleAt = (pageNumber: number, bbox: Rect) =>
    page.evaluate(([number, rect]) => window.harness.sample(number, rect), [pageNumber, bbox] as const);
  for (const [index, content] of contents.entries()) {
    for (const span of content.textSpans) {
      expect((await sampleAt(index + 1, span.bbox)).minLuma, `page ${index + 1} "${span.text}" covers no glyph ink`).toBeLessThan(96);
    }
    for (const link of content.links) {
      expect((await sampleAt(index + 1, link.bbox)).minLuma, `page ${index + 1} link covers no ink`).toBeLessThan(96);
    }
  }
  const highlight = contents[0].annotations.find((annotation) => annotation.kind === 'highlight')!;
  const [red, green, blue] = (await sampleAt(1, highlight.rect)).mean;
  expect(red).toBeGreaterThan(220);
  expect(green).toBeGreaterThan(200);
  expect(blue).toBeLessThan(140);
  const note = contents[0].annotations.find((annotation) => annotation.kind === 'sticky_note')!;
  expect((await sampleAt(1, note.rect)).mean[2], 'the sticky note icon is yellow, not page white').toBeLessThan(200);
});

for (const doc of DOCS) test(`${doc}: a click maps back to the PDF point under it, at every view rotation`, async ({ page }) => {
  const { contents } = await open(page, doc);
  for (const rotation of [0, 90, 180, 270] as const) {
    await page.evaluate((turn) => window.harness.layout(1.5, turn), rotation);
    const targets: Array<{ pageNumber: number; selector: string; bbox: Rect }> = [];
    contents.forEach((content, index) => {
      const section = `.page[data-page-number="${index + 1}"]`;
      content.textSpans.forEach((span, spanIndex) => targets.push({ pageNumber: index + 1, selector: `${section} .text-span >> nth=${spanIndex}`, bbox: span.bbox }));
      content.links.forEach((link, linkIndex) => targets.push({ pageNumber: index + 1, selector: `${section} .link[data-link-index="${linkIndex}"]`, bbox: link.bbox }));
    });
    const highlight = contents[0].annotations.find((annotation) => annotation.kind === 'highlight')!;
    targets.push({ pageNumber: 1, selector: '.page[data-page-number="1"] .annotation[data-kind="highlight"]', bbox: highlight.rect });
    for (const target of targets) {
      const box = (await page.locator(target.selector).boundingBox())!;
      await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
      const click = await page.evaluate(() => window.harness.clicks.at(-1)!);
      const [x0, y0, x1, y1] = target.bbox;
      expect(click.pageNumber).toBe(target.pageNumber);
      expect(click.point, `${target.selector} at ${rotation}°`).not.toBeNull();
      const [x, y] = click.point!;
      expect(Math.abs(x - (x0 + x1) / 2), `${target.selector} x at ${rotation}°`).toBeLessThan(1);
      expect(Math.abs(y - (y0 + y1) / 2), `${target.selector} y at ${rotation}°`).toBeLessThan(1);
    }
  }
});

// On a /Rotate 90 or 270 page each span's box is long and narrow down the
// page. Its invisible text must run down the box at the glyph height, or it
// spills across the neighbouring runs and takes their pointer events.
for (const doc of DOCS) test(`${doc}: each span is the element along its own run, and a drag along it selects it from its start`, async ({ page }) => {
  const { pages, contents } = await open(page, doc);
  await page.evaluate(() => window.harness.layout(1.5, 0));
  for (const [index, content] of contents.entries()) {
    const rotation = pages[index].intrinsicRotationDegrees;
    for (const [spanIndex, span] of content.textSpans.entries()) {
      const label = `${doc} page ${index + 1} (/Rotate ${rotation}) "${span.text}"`;
      const selector = `.page[data-page-number="${index + 1}"] .text-span`;
      const box = (await page.locator(selector).nth(spanIndex).boundingBox())!;
      for (const fraction of [0.25, 0.5, 0.75]) {
        const point = alongRun(box, rotation, fraction);
        const hit = await page.evaluate(([x, y]) => document.elementFromPoint(x, y)?.textContent ?? null, [point.x, point.y] as const);
        expect(hit, `${label} at ${fraction * 100}% of its run`).toBe(span.text);
      }
      const runLength = rotation % 180 === 0 ? box.width : box.height;
      const start = alongRun(box, rotation, 2 / runLength);
      const end = alongRun(box, rotation, 0.6);
      await page.mouse.move(start.x, start.y);
      await page.mouse.down();
      await page.mouse.move(end.x, end.y, { steps: 8 });
      await page.mouse.up();
      expect(await page.evaluate(() => window.harness.selection()), label).toEqual({ pageNumber: index + 1, rects: [span.bbox] });
      const dom = await page.evaluate(() => {
        const selection = getSelection()!;
        return { anchor: selection.anchorOffset, focus: selection.focusOffset, text: selection.toString() };
      });
      expect(dom.anchor, `${label}: the drag starts at the run's first character`).toBeLessThanOrEqual(1);
      expect(dom.focus, `${label}: the drag runs forward through the text`).toBeGreaterThan(dom.anchor + 1);
      expect(span.text.startsWith(dom.text) || span.text.slice(1).startsWith(dom.text), label).toBe(true);
      await page.evaluate(() => getSelection()!.removeAllRanges());
    }
  }
});

test('a mouse drag over two lines reads back the core rects of both spans', async ({ page }) => {
  const { contents } = await open(page);
  await page.evaluate(() => window.harness.layout(1.25, 0));
  const spans = page.locator('.page[data-page-number="1"] .text-span');
  const first = (await spans.nth(0).boundingBox())!;
  const second = (await spans.nth(1).boundingBox())!;
  await page.mouse.move(first.x + 2, first.y + first.height / 2);
  await page.mouse.down();
  await page.mouse.move(second.x + second.width - 2, second.y + second.height / 2, { steps: 8 });
  await page.mouse.up();
  expect(await page.evaluate(() => window.harness.selection())).toEqual({
    pageNumber: 1,
    rects: contents[0].textSpans.map((span) => span.bbox),
  });
  await page.evaluate(() => getSelection()!.removeAllRanges());
  expect(await page.evaluate(() => window.harness.selection())).toBeNull();
  // A collapsed caret inside a span selects nothing.
  await page.evaluate(() => {
    const text = document.querySelector('.text-span')!.firstChild!;
    getSelection()!.collapse(text, 3);
  });
  expect(await page.evaluate(() => window.harness.selection())).toBeNull();
});

test('a selection across pages takes the page with more selected spans, the first on a tie', async ({ page }) => {
  const { contents } = await open(page);
  const select = (from: [number, number], to: [number, number]) =>
    page.evaluate(([[fromPage, fromSpan], [toPage, toSpan]]) => {
      const span = (pageNumber: number, index: number) =>
        document.querySelectorAll(`.page[data-page-number="${pageNumber}"] .text-span`)[index].firstChild!;
      const range = document.createRange();
      range.setStart(span(fromPage, fromSpan), 0);
      const end = span(toPage, toSpan);
      range.setEnd(end, end.textContent!.length);
      getSelection()!.removeAllRanges();
      getSelection()!.addRange(range);
      return window.harness.selection();
    }, [from, to] as const);
  const page1 = contents[0].textSpans.map((span) => span.bbox);
  const page2 = contents[1].textSpans.map((span) => span.bbox);
  // One span on page 1 against three on page 2.
  expect(await select([1, 1], [2, 2])).toEqual({ pageNumber: 2, rects: page2 });
  // Two on page 1 against one on page 2.
  expect(await select([1, 0], [2, 0])).toEqual({ pageNumber: 1, rects: page1 });
  // One each.
  expect(await select([1, 1], [2, 0])).toEqual({ pageNumber: 1, rects: [page1[1]] });
});
