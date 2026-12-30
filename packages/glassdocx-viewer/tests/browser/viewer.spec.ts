import { test, expect, type Page } from '@playwright/test';
import { writeFile } from 'node:fs/promises';
import type { DocxRenderEvidence, GlassDocxViewerSession } from '@glasswork/glassdocx-viewer';
import type { DocxDescriptor } from '@glasswork/glassdocx/types';

declare global {
  interface Window { viewer: GlassDocxViewerSession; descriptor: DocxDescriptor; externalUrls: string[] }
}

test('default next-page section boundaries preserve the following section paper size', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=sections.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const pages = page.locator('section.glassdocx');
  await expect(pages).toHaveCount(5);
  await expect(pages.nth(2)).toContainText('Section one, page three');
  await expect(pages.nth(3)).toContainText('Section two: A4 landscape');
  await expect(pages.nth(3)).not.toContainText('Section one, page three');
  await expect(pages.nth(4)).toContainText('Section three: Legal portrait');
  const paper = await pages.evaluateAll((sections) => sections.map((section) => {
    const style = getComputedStyle(section);
    return { width: parseFloat(style.width) * .75, height: parseFloat(style.minHeight) * .75 };
  }));
  expect(paper[0].width).toBeCloseTo(612, 1);
  expect(paper[3].width).toBeCloseTo(841.9, 1);
  expect(paper[3].height).toBeCloseTo(595.3, 1);
  expect(paper[4].height).toBeCloseTo(1008, 1);
});

for (const fixture of ['report.docx', 'review.docx', 'long.docx', 'nested-textbox.docx', 'alternatecontent-textbox.docx', 'lists.docx', 'exact-selection-tracked.docx', 'native-comment-reply.docx', 'nested-textbox-edited.docx', 'alternatecontent-textbox-edited.docx', 'header-and-images.docx', 'moves.docx', 'drawings.docx']) {
  test(`independent viewer renders core-inspected ${fixture} with source-bound evidence`, async ({ page }, testInfo) => {
    const errors: string[] = [];
    page.on('pageerror', (error) => errors.push(error.message));
    await page.goto(`/tests/browser/?fixture=${fixture}`);
    await expect(page.locator('#status')).toHaveText('Document ready');
    const evidence: DocxRenderEvidence = await page.evaluate(() => window.viewer.renderEvidence());
    expect(errors).toEqual([]);
    expect(evidence.revisionMatches).toBe(true);
    expect(evidence.renderedPagesVerified).toBe(true);
    expect(evidence.wordVisualFidelity).toBe('unverified');
    const sourcePageBreaks = await page.evaluate(() => window.descriptor.structure.explicitPageBreakCount);
    expect(evidence.pages.length).toBe(sourcePageBreaks + 1);
    expect(evidence.unmappedParagraphs).toBe(0);
    expect(evidence.reconstructedParagraphs).toBe({ 'review.docx': 2, 'moves.docx': 4 }[fixture] ?? 0);
    expect(evidence.undrawnMoveParagraphs).toBe(0);
    if (fixture === 'long.docx') {
      expect(evidence.pages.length).toBe(200);
      expect(evidence.pages.flatMap((part) => part.anchors).length).toBe(1201);
      expect(evidence.renderMillis).toBeLessThan(10000);
    }
    expect(evidence.pages.every((part) => part.width > 0 && part.height > 0)).toBe(true);
    expect(evidence.pages.flatMap((part) => part.anchors).length).toBeGreaterThan(0);
    const evidencePath = testInfo.outputPath('render-evidence.json');
    await writeFile(evidencePath, JSON.stringify(evidence, null, 2));
    await testInfo.attach('browser-render-evidence', { path: evidencePath, contentType: 'application/json' });
    await page.screenshot({ path: testInfo.outputPath('rendered-page.png') });
  });
}

// Word saves a text box twice (DrawingML choice, VML fallback) and
// docx-preview renders the fallback. Each rendered line must carry the
// choice copy's identity — the one search finds and edits address — and
// the walk must not stall on the unrendered copy's four paragraphs.
for (const fixture of ['alternatecontent-textbox.docx', 'alternatecontent-textbox-edited.docx']) {
  test(`a text box saved twice renders once under its choice identity (${fixture})`, async ({ page }) => {
    await page.goto(`/tests/browser/?fixture=${fixture}`);
    await expect(page.locator('#status')).toHaveText('Document ready');
    const { stamped, shown, fallbacks } = await page.evaluate(() => ({
      stamped: Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-ordinal]'), (node) => Number(node.dataset.docxOrdinal)).sort((a, b) => a - b),
      shown: window.descriptor.paragraphs.filter((paragraph) => paragraph.alternate?.branch !== 'fallback').map((paragraph) => paragraph.ordinal),
      fallbacks: window.descriptor.paragraphs.filter((paragraph) => paragraph.alternate?.branch === 'fallback').length,
    }));
    expect(fallbacks).toBe(4);
    expect(stamped).toEqual(shown);
    expect(await page.locator('article p[data-docx-ordinal="3"]').textContent()).toBe(
      fixture === 'alternatecontent-textbox.docx' ? 'Margins held steady.' : 'Margins widened in both copies.',
    );
  });
}

test('native first-page header and body chart decode at their authored size without overlap', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=header-and-images.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const renderedPage = page.locator('section.glassdocx');
  await expect(renderedPage).toHaveCount(1);
  await expect(renderedPage.locator('header')).toContainText('First-page header test');
  await expect(renderedPage.locator('article')).toContainText('GlassDocx native image creation');
  await expect(renderedPage.locator('article')).toContainText('Native chart follows this paragraph.');
  await expect(renderedPage.locator('img')).toHaveCount(2);
  await expect.poll(() => renderedPage.locator('img').evaluateAll((images) => images.every((image) => image instanceof HTMLImageElement && image.complete && image.naturalWidth === 120 && image.naturalHeight === 60))).toBe(true);
  const layout = await renderedPage.evaluate((section) => {
    const rect = (element: Element) => {
      const { top, bottom, left, right, width, height } = element.getBoundingClientRect();
      return { top, bottom, left, right, width, height };
    };
    return {
      page: rect(section),
      header: rect(section.querySelector('header')!),
      logo: rect(section.querySelector('header img')!),
      body: rect(section.querySelector('article')!),
      chart: rect(section.querySelector('article img')!),
    };
  });
  expect(layout.logo.width).toBeCloseTo(96, 0);
  expect(layout.logo.height).toBeCloseTo(48, 0);
  expect(layout.chart.width).toBeCloseTo(576, 0);
  expect(layout.chart.height).toBeCloseTo(288, 0);
  expect(layout.header.bottom).toBeLessThanOrEqual(layout.body.top);
  expect(layout.chart.bottom).toBeLessThanOrEqual(layout.page.bottom);
  expect(layout.chart.left).toBeGreaterThanOrEqual(layout.page.left);
  expect(layout.chart.right).toBeLessThanOrEqual(layout.page.right);
});

test('keyboard page controls, exact selection, link callbacks and cleanup work without desktop adapters', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=report.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  await page.getByRole('button', { name: 'Single page', exact: true }).focus();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('button', { name: 'Single page', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('section.glassdocx:visible')).toHaveCount(1);
  const count = await page.evaluate(() => window.viewer.describePages().length);
  if (count > 1) {
    await page.getByRole('button', { name: 'Next page', exact: true }).focus();
    await page.keyboard.press('Enter');
    await expect(page.locator('#page-status')).toHaveText(`Page 2 of ${count}`);
  }
  await page.getByRole('button', { name: 'Continuous', exact: true }).click();
  const selection = await page.evaluate(() => {
    const paragraph = window.descriptor.paragraphs.find((p) => p.partKind === 'main_document' && !p.parentParagraphId && p.runs.some((run) => run.text.length > 0) && p.text.trim().length > 4)!;
    const resolved = window.viewer.highlight(paragraph.anchor);
    if (!resolved) throw new Error('The core anchor was not mapped');
    const range = document.createRange();
    range.selectNodeContents(resolved.element);
    const selection = window.getSelection()!;
    selection.removeAllRanges(); selection.addRange(range);
    return { target: window.viewer.selectionTarget(selection), id: paragraph.anchor.paragraphId };
  });
  expect(selection.target.status).toBe('ready');
  if (selection.target.status === 'ready') expect(selection.target.paragraphId).toBe(selection.id);
  const link = page.locator('.glassdocx a[href^="https://"]').first();
  await expect(link).toBeVisible();
  await link.focus();
  await page.keyboard.press('Enter');
  await expect.poll(() => page.evaluate(() => window.externalUrls.length)).toBe(1);
  await page.getByRole('button', { name: 'Close document', exact: true }).click();
  await expect(page.locator('#status')).toHaveText('Document closed');
  await expect(page.locator('#document')).toBeEmpty();
});

// A paragraph that shows only a picture has no text to stamp it by. A
// click selects the picture, and position names its paragraph; a picture
// in a paragraph with text is that stamped paragraph's, not a gap's.
for (const fixture of ['report.docx', 'drawings.docx']) {
  test(`a click selects a picture, and position names the paragraph showing only it (${fixture})`, async ({ page }) => {
    await page.goto(`/tests/browser/?fixture=${fixture}`);
    await expect(page.locator('#status')).toHaveText('Document ready');
    const alone = await page.evaluate(() => window.imagePlacements.filter((placement) => placement.paragraphImageOnly).map((placement) => placement.paragraphOrdinal));
    expect(alone).toEqual(fixture === 'report.docx' ? [22] : [2]);
    await page.locator('article p:not([data-docx-ordinal]) img').first().click();
    const named = await page.evaluate(() => {
      const ordinals = window.imagePlacements.map((placement) => placement.paragraphOrdinal);
      const selection = window.getSelection();
      return {
        selected: selection?.rangeCount === 1 && selection.getRangeAt(0).cloneContents().querySelector('img') !== null,
        found: window.viewer.pictureParagraphAt(selection, ordinals),
        unpaired: window.viewer.pictureParagraphAt(selection, []),
      };
    });
    expect(named).toEqual({ selected: true, found: alone[0], unpaired: null });
    if (fixture === 'drawings.docx') {
      // The floating squares sit in stamped text paragraphs: no gap names them.
      await page.locator('article p[data-docx-ordinal="3"] img').first().click();
      expect(await page.evaluate(() => window.viewer.pictureParagraphAt(window.getSelection(), window.imagePlacements.map((placement) => placement.paragraphOrdinal)))).toBeNull();
      expect(await page.evaluate(() => window.viewer.paragraphsInSelection(window.getSelection()).map((paragraph) => paragraph.ordinal))).toEqual([3]);
    }
  });
}

test('render evidence refuses a falsely claimed package revision', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=report.docx&stale=1');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const evidence = await page.evaluate(() => window.viewer.renderEvidence());
  expect(evidence.revisionMatches).toBe(false);
  expect(evidence.renderedPagesVerified).toBe(false);
  expect(evidence.warnings.some((warning) => warning.includes('revision'))).toBe(true);
});

test('core list labels survive hiding pages and zoom without renderer counter drift', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=report.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const labels = await page.evaluate(() => {
    const wanted = window.descriptor.paragraphs.filter((paragraph) => paragraph.listLabel?.text != null);
    if (!wanted.length) throw new Error('Corpus must exercise real list numbering');
    return wanted.map((paragraph) => {
      const node = window.viewer.resolveAnchor(paragraph.anchor)!.element;
      return { id: paragraph.anchor.paragraphId, label: paragraph.listLabel!.text, stamped: node.dataset.docxListLabel,
        shown: getComputedStyle(node, '::before').content, font: getComputedStyle(node, '::before').fontFamily, paragraphFont: getComputedStyle(node).fontFamily };
    });
  });
  expect(labels.every((item) => item.label === item.stamped && item.shown === JSON.stringify(item.label) && item.font === item.paragraphFont)).toBe(true);
  await page.getByRole('button', { name: 'Single page', exact: true }).click();
  await page.getByRole('button', { name: 'Next page', exact: true }).click();
  await page.getByRole('button', { name: 'Previous page', exact: true }).click();
  await page.getByRole('button', { name: 'Zoom in', exact: true }).click();
  await page.getByRole('button', { name: 'Continuous', exact: true }).click();
  const after = await page.evaluate(() => Array.from(document.querySelectorAll<HTMLElement>('[data-docx-list-label]')).map((node) => ({ id: node.dataset.docxParagraphId, label: node.dataset.docxListLabel, shown: getComputedStyle(node, '::before').content })));
  expect(after).toEqual(labels.map(({ id, label, shown }) => ({ id, label, shown })));
});

test('an unavailable secure hashing API keeps reading available without verified evidence', async ({ page }) => {
  await page.addInitScript(() => Object.defineProperty(window.crypto, 'subtle', { value: undefined }));
  await page.goto('/tests/browser/?fixture=report.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const evidence = await page.evaluate(() => window.viewer.renderEvidence());
  expect(evidence.renderedSourceRevision).toBeNull();
  expect(evidence.renderedPagesVerified).toBe(false);
  expect(evidence.warnings.some((warning) => warning.includes('secure browser context'))).toBe(true);
});

test('native style inheritance produces stable decimal continuation and a readable Symbol bullet', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=lists.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const labels = await page.evaluate(() => Array.from(document.querySelectorAll<HTMLElement>('[data-docx-list-label]')).map((node) => ({ label: node.dataset.docxListLabel, shown: getComputedStyle(node, '::before').content, font: getComputedStyle(node, '::before').fontFamily })));
  expect(labels.map((label) => label.label)).toEqual(['1.', '2.', '•', '3.']);
  expect(labels.every((item) => item.shown === JSON.stringify(item.label) && !item.font.includes('Symbol'))).toBe(true);
});

/** Relative luminance contrast of two computed `rgb(...)` colours. */
function contrast(first: string, second: string): number {
  const luminance = (value: string) => {
    const [red, green, blue] = (value.match(/\d+(\.\d+)?/g) ?? []).slice(0, 3).map((channel) => {
      const unit = Number(channel) / 255;
      return unit <= 0.03928 ? unit / 12.92 : ((unit + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
  };
  const [light, dark] = [luminance(first), luminance(second)].sort((a, b) => b - a);
  return (light + 0.05) / (dark + 0.05);
}

/** Every drawn `<ins>`/`<del>` with text, with what the viewer said about it. */
const drawnChanges = (page: Page) => page.evaluate(() => Array.from(document.querySelectorAll<HTMLElement>('#document :is(ins, del)'))
  .filter((element) => element.textContent)
  .map((element) => ({
    tag: element.tagName,
    text: element.textContent,
    ordinal: Number(element.closest<HTMLElement>('p')?.dataset.docxOrdinal),
    authorIndex: element.dataset.docxAuthorIndex ?? null,
    title: element.title,
    color: getComputedStyle(element).color,
    paper: getComputedStyle(element.closest('section')!).backgroundColor,
  })));

// Reviewer, Editor and Commenter each have changes in review.docx; the
// title is the non-colour signal, the colour the at-a-glance one.
test('every tracked change review.docx draws names its author, in a colour of its own in either scheme', async ({ page }) => {
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await page.goto('/tests/browser/?fixture=review.docx');
    await expect(page.locator('#status')).toHaveText('Document ready');
    const changes = await drawnChanges(page);
    expect(changes).toHaveLength(12);
    for (const change of changes) {
      expect(change.title, `${change.tag} "${change.text}"`).toMatch(/^(Inserted|Deleted|Moved from here|Moved here) by (Reviewer|Editor|Commenter), \w+ \d+, 2026$/);
      expect(change.title.startsWith(change.tag === 'INS' ? 'Inserted' : 'Deleted') || change.title.startsWith('Moved')).toBe(true);
      expect(contrast(change.color, change.paper), `${change.text} on the page`).toBeGreaterThanOrEqual(4.5);
    }
    const byAuthor = new Map(changes.map((change) => [change.title.match(/ by (\w+),/)![1], change]));
    // Slots follow first appearance: Reviewer's deletion comes first.
    expect([...byAuthor.entries()].map(([author, change]) => [author, change.authorIndex]).sort())
      .toEqual([['Commenter', '2'], ['Editor', '1'], ['Reviewer', '0']]);
    expect(new Set([...byAuthor.values()].map((change) => change.color)).size).toBe(3);
    // A deletion nested inside an insertion is its own author's.
    const nested = changes.filter((change) => change.ordinal === 3);
    expect(nested.map((change) => [change.tag, change.text, change.title.split(',')[0]])).toEqual([
      ['INS', 'oldnew', 'Inserted by Editor'],
      ['DEL', 'old', 'Deleted by Reviewer'],
    ]);
    // A deletion that swallowed a note mark still lines up with its runs.
    expect(changes.find((change) => change.ordinal === 25)?.title).toMatch(/^Deleted by Reviewer/);
  }
});

// "No markup" reads the document as if every change were accepted: author
// colours and move lines must not survive it.
test('no-markup view hides deletions and draws insertions and moves as plain text', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=review.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  await page.evaluate(() => document.querySelector('#viewport')!.classList.add('glass-docx-no-markup'));
  const shown = await page.evaluate(() => Array.from(document.querySelectorAll<HTMLElement>('#document :is(ins, del)[data-docx-author-index]'), (element) => {
    const style = getComputedStyle(element);
    return { tag: element.tagName, display: style.display, line: style.textDecorationLine, sameColour: style.color === getComputedStyle(element.closest('p')!).color };
  }));
  expect(shown.filter((element) => element.tag === 'DEL' && element.display !== 'none')).toEqual([]);
  expect(shown.filter((element) => element.tag === 'INS' && (element.line !== 'none' || !element.sameColour))).toEqual([]);
  expect(shown.filter((element) => element.tag === 'INS').length).toBe(5);
});

// The descriptor must agree with the page before an element gets a name.
test('a tracked change whose kind or text the model does not back keeps no author', async ({ page }) => {
  await page.route('**/.test-fixtures/review.docx.json', async (route) => {
    const document = await (await route.fetch()).json();
    const paragraphs = document.descriptor.paragraphs;
    // The model now calls "old" an insertion: the drawn <del> has no backer.
    paragraphs.find((paragraph: { text: string }) => paragraph.text === 'Nested: oldnew').runs[1].change.kind = 'inserted';
    // And "Split second" twice, by two authors: the page drew one of them,
    // and read from either end it is a different one.
    const split = paragraphs.find((paragraph: { text: string }) => paragraph.text === 'Split second');
    split.runs.push({ ...split.runs[0], index: 1, change: { ...split.runs[0].change, author: 'Reviewer' } });
    await route.fulfill({ json: document });
  });
  await page.goto('/tests/browser/?fixture=review.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const changes = await drawnChanges(page);
  const unnamed = changes.filter((change) => change.authorIndex === null).map((change) => [change.tag, change.text]);
  expect(unnamed).toEqual([['DEL', 'old'], ['INS', 'Split second']]);
  expect(changes.filter((change) => change.authorIndex === null).every((change) => change.title === '')).toBe(true);
  // The outer insertion still lines up and keeps its author.
  expect(changes.find((change) => change.tag === 'INS' && change.text === 'oldnew')?.title).toMatch(/^Inserted by Editor/);
});

// docx-preview 0.4.0 draws nothing for a w:ruby guide or a tracked move.
test('ruby and move paragraphs are stamped and highlightable; moves are redrawn from the model', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=review.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const found = await page.evaluate(() => ['Ruby: ', 'Move source: ', 'Move target: '].map((prefix) => {
    const paragraph = window.descriptor.paragraphs.find((candidate) => candidate.text.startsWith(prefix))!;
    const resolved = window.viewer.highlight(paragraph.anchor);
    const element = resolved?.element;
    return {
      model: paragraph.text,
      stamped: element?.dataset.docxOrdinal === String(paragraph.ordinal) && element.dataset.docxParagraphId === paragraph.anchor.paragraphId,
      highlighted: element?.classList.contains('glass-docx-anchor-highlight') ?? false,
      reconstructed: element?.dataset.docxReconstructed ?? null,
      shown: element?.textContent ?? null,
      moves: Array.from(element?.querySelectorAll<HTMLElement>('[data-docx-move]') ?? [], (move) => [move.tagName, move.dataset.docxMove, move.textContent, move.title.split(',')[0]]),
    };
  }));
  expect(found).toEqual([
    // The guide and base are not redrawn: the model does not say which runs
    // they are, and a field code looks the same to it.
    { model: 'Ruby: かんじ漢字 after.', stamped: true, highlighted: true, reconstructed: null, shown: 'Ruby:  after.', moves: [] },
    { model: 'Move source: relocated stays.', stamped: true, highlighted: true, reconstructed: 'true', shown: 'Move source: relocated stays.',
      moves: [['DEL', 'from', 'relocated', 'Moved from here by Reviewer']] },
    { model: 'Move target: relocated', stamped: true, highlighted: true, reconstructed: 'true', shown: 'Move target: relocated',
      moves: [['INS', 'to', 'relocated', 'Moved here by Reviewer']] },
  ]);
  const evidence = await page.evaluate(() => window.viewer.renderEvidence());
  expect(evidence.reconstructedParagraphs).toBe(2);
  expect(evidence.warnings.some((warning) => warning.includes('redrawn from the document model'))).toBe(true);
  await expect(page.locator('[data-docx-move="to"]')).toHaveCSS('text-decoration-style', 'double');
});

// A redraw may only ADD the moved text: anything else the page and the
// model disagree on stays as the renderer drew it.
test('a move paragraph the page drew differently from the model is not redrawn', async ({ page }) => {
  await page.route('**/.test-fixtures/review.docx.json', async (route) => {
    const document = await (await route.fetch()).json();
    const target = document.descriptor.paragraphs.find((paragraph: { text: string }) => paragraph.text === 'Move target: relocated');
    target.runs[0].text = 'Move target; ';
    await route.fulfill({ json: document });
  });
  await page.goto('/tests/browser/?fixture=review.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  await expect(page.locator('article p[data-docx-reconstructed]')).toHaveText(['Move source: relocated stays.']);
  await expect(page.locator('article p', { hasText: 'Move target' })).toHaveText('Move target: ');
});

// Word's shape when a paragraph is reordered: every run and the mark sit
// inside the move, so docx-preview draws an empty <p> at both ends. Editor's
// move starts at the first paragraph, a document edge; the two destinations
// sit together past a blank paragraph, which stays unstamped.
test('a paragraph moved whole shows at both ends, stamped, highlightable and redrawn', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=moves.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const ends = await page.evaluate(() => window.descriptor.paragraphs
    .filter((paragraph) => paragraph.runs.some((run) => run.change?.kind === 'moved_from' || run.change?.kind === 'moved_to'))
    .map((paragraph) => {
      const element = window.viewer.highlight(paragraph.anchor)?.element;
      return {
        ordinal: paragraph.ordinal,
        stamped: element?.dataset.docxOrdinal === String(paragraph.ordinal) && element.dataset.docxParagraphId === paragraph.anchor.paragraphId,
        highlighted: element?.classList.contains('glass-docx-anchor-highlight') ?? false,
        reconstructed: element?.dataset.docxReconstructed ?? null,
        moves: Array.from(element?.querySelectorAll<HTMLElement>('[data-docx-move]') ?? [], (move) => [move.tagName, move.textContent, move.title.split(',')[0]]),
      };
    }));
  const end = (ordinal: number, tag: string, text: string, title: string) => ({ ordinal, stamped: true, highlighted: true, reconstructed: 'true', moves: [[tag, text, title]] });
  expect(ends).toEqual([
    end(0, 'DEL', 'Opening line, moved down.', 'Moved from here by Editor'),
    end(2, 'DEL', 'A paragraph moved down.', 'Moved from here by Reviewer'),
    end(5, 'INS', 'A paragraph moved down.', 'Moved here by Reviewer'),
    end(6, 'INS', 'Opening line, moved down.', 'Moved here by Editor'),
  ]);
  // The blank paragraph between them is counted when pairing, never stamped.
  await expect(page.locator('article p:not([data-docx-ordinal])')).toHaveText(['']);
});

// Redrawing replaces the paragraph's children with text markup, so a
// paragraph holding anything else keeps what the renderer drew, and its
// moved text is reported as not shown rather than silently absent.
test('a moved paragraph holding a picture keeps it, and its moved text is reported as not shown', async ({ page }) => {
  await page.route('**/.test-fixtures/drawings.docx.json', async (route) => {
    const document = await (await route.fetch()).json();
    const anchoring = document.descriptor.paragraphs.find((paragraph: { text: string }) => paragraph.text.startsWith('Offset picture: '));
    const last = anchoring.runs[anchoring.runs.length - 1];
    anchoring.runs.push({ ...last, index: last.index + 1, text: ' Moved here.', change: { kind: 'moved_to', author: 'Editor', date: '2026-09-08T00:00:00Z' } });
    anchoring.text += ' Moved here.';
    await route.fulfill({ json: document });
  });
  await page.goto('/tests/browser/?fixture=drawings.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const node = page.locator('article p', { hasText: 'Offset picture: ' });
  await expect(node).not.toHaveAttribute('data-docx-reconstructed', /.*/);
  await expect(node.locator('img')).toHaveCount(1);
  await expect(node).not.toContainText('Moved here.');
  const evidence = await page.evaluate(() => window.viewer.renderEvidence());
  expect([evidence.reconstructedParagraphs, evidence.undrawnMoveParagraphs]).toEqual([0, 1]);
  expect(evidence.warnings).toContain('1 paragraphs with tracked moves do not show their moved text: the renderer draws no moves, and these could not be redrawn from the document model.');
});

// docx-preview marks a comment's range with HTML comment nodes, and the
// comment highlight is bound to them: a redraw would drop them.
test('a moved paragraph holding a comment boundary keeps its comment markers', async ({ page }) => {
  await page.route('**/.test-fixtures/review.docx.json', async (route) => {
    const document = await (await route.fetch()).json();
    const commented = document.descriptor.paragraphs.find((paragraph: { text: string }) => paragraph.text === 'Deleted comment: flagged');
    const last = commented.runs[commented.runs.length - 1];
    commented.runs.push({ ...last, index: last.index + 1, text: ' Moved here.', change: { kind: 'moved_to', author: 'Editor', date: '2026-09-08T00:00:00Z' } });
    commented.text += ' Moved here.';
    await route.fulfill({ json: document });
  });
  await page.goto('/tests/browser/?fixture=review.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const node = page.locator('article p', { hasText: 'Deleted comment: ' });
  await expect(node).not.toHaveAttribute('data-docx-reconstructed', /.*/);
  expect(await node.evaluate((paragraph) => {
    const walker = paragraph.ownerDocument.createTreeWalker(paragraph, NodeFilter.SHOW_COMMENT);
    const markers: string[] = [];
    while (walker.nextNode()) markers.push(walker.currentNode.textContent ?? '');
    return markers;
  })).toEqual(['start of comment #0', 'end of comment #0']);
  const evidence = await page.evaluate(() => window.viewer.renderEvidence());
  expect([evidence.reconstructedParagraphs, evidence.undrawnMoveParagraphs]).toEqual([2, 1]);
});

test('a paragraph redrawn from the model is never typable', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=review.docx&edit');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const redrawn = page.locator('article p[data-docx-reconstructed]');
  await expect(redrawn).toHaveCount(2);
  for (const node of await redrawn.all()) {
    await expect(node).toHaveAttribute('contenteditable', 'false');
    await expect(node).not.toHaveAttribute('data-docx-editable', /.*/);
  }
  const texts = () => redrawn.allTextContents();
  const before = await texts();
  await page.evaluate(() => {
    document.querySelector<HTMLElement>('#document')!.focus();
    const target = document.querySelector<HTMLElement>('article p[data-docx-reconstructed] ins')!;
    const range = document.createRange();
    range.setStart(target.firstChild!.firstChild!, 3);
    range.collapse(true);
    getSelection()!.removeAllRanges();
    getSelection()!.addRange(range);
  });
  await page.keyboard.type('x');
  await page.keyboard.press('Backspace');
  expect(await texts()).toEqual(before);
  const ordinals = await redrawn.evaluateAll((nodes) => nodes.map((node) => Number((node as HTMLElement).dataset.docxOrdinal)));
  expect((await page.evaluate(() => window.editing!.captureDirty()))!.filter((entry) => ordinals.includes(entry.ordinal))).toEqual([]);
});

test('footnotes and endnotes sit under a short rule, as Word draws them', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=notes-fields.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const notes = page.locator('section.glassdocx > ol');
  await expect(notes).toHaveCount(2);
  const rules = await notes.evaluateAll((lists) => lists.map((list) => {
    const rule = getComputedStyle(list, '::before');
    return {
      named: list.classList.contains('glass-docx-notes'),
      style: rule.borderTopStyle,
      thickness: parseFloat(rule.borderTopWidth),
      share: parseFloat(rule.width) / list.getBoundingClientRect().width,
      text: list.textContent,
    };
  }));
  expect(rules.map((rule) => rule.text)).toEqual([' The first footnote. The second footnote.', ' The only endnote.']);
  for (const rule of rules) {
    expect(rule.named).toBe(true);
    expect(rule.style).toBe('solid');
    expect(rule.thickness).toBeGreaterThan(0);
    expect(rule.share).toBeGreaterThan(0.1);
    expect(rule.share).toBeLessThan(0.5);
  }
});

// Header and footer paragraphs are named by their part and their place in
// it, never by their words: same-headers.docx's first-page header reads
// "Default header", as its default header does.
test('each page\'s header paragraphs carry their own part, whatever words another part shares', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=same-headers.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const headers = await page.locator('section.glassdocx').evaluateAll((sections) => sections.map((section) =>
    Array.from(section.querySelectorAll<HTMLElement>('header p'), (node) => [node.textContent, node.dataset.docxPart ?? null])));
  // Section 1: a different first page, then even and odd pages.
  expect(headers.slice(0, 3)).toEqual([
    [['Default header', 'word/header2.xml']],
    [['Even-page header', 'word/header3.xml']],
    [['Default header', 'word/header1.xml']],
  ]);
  expect((await page.evaluate(() => window.viewer.renderEvidence())).unmappedParagraphs).toBe(0);
});

test('an empty header paragraph is stamped on every page with its part and id', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=blank-header.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const header = await page.evaluate(() => window.descriptor.paragraphs.filter((paragraph) => paragraph.partKind === 'header')
    .map((paragraph) => ({ text: paragraph.text, part: paragraph.anchor.part, id: paragraph.anchor.paragraphId, ordinal: paragraph.ordinal })));
  expect(header).toHaveLength(1);
  expect(header[0].text).toBe('');
  const copies = page.locator('header p');
  expect(await copies.count()).toBe(await page.locator('section.glassdocx').count());
  expect(await copies.evaluateAll((nodes) => nodes.map((node) => [
    (node as HTMLElement).dataset.docxOrdinal, (node as HTMLElement).dataset.docxPart, (node as HTMLElement).dataset.docxParagraphId,
  ]))).toEqual(Array(await copies.count()).fill([String(header[0].ordinal), header[0].part, header[0].id]));
});

// docx-preview draws a section's even-page header on every even page; the
// core says when odd and even pages do not differ, and then they do not.
test('with odd and even pages the same, an even page shows the default header', async ({ page }) => {
  const evenPage = async (fixture: string) => {
    await page.goto(`/tests/browser/?fixture=${fixture}`);
    await expect(page.locator('#status')).toHaveText('Document ready');
    return page.locator('section.glassdocx').nth(1).locator('header p').evaluateAll((nodes) =>
      nodes.map((node) => [node.textContent, (node as HTMLElement).dataset.docxPart]));
  };
  expect(await evenPage('sections.docx')).toEqual([['Even-page header', 'word/header3.xml']]);
  expect(await evenPage('odd-even-off.docx')).toEqual([['Default header', 'word/header1.xml']]);
});

// Word draws a different first page with no first-page header or footer
// of its own blank, ready to type in; docx-preview draws the default there.
test('with a different first page and no first-page part, page 1 draws no header or footer', async ({ page }) => {
  const parts = async (fixture: string) => {
    await page.goto(`/tests/browser/?fixture=${fixture}`);
    await expect(page.locator('#status')).toHaveText('Document ready');
    return page.locator('section.glassdocx').evaluateAll((sections) => sections.map((section) =>
      Array.from(section.querySelectorAll<HTMLElement>('header p, footer p'), (node) => node.dataset.docxPart ?? null)));
  };
  expect((await parts('report.docx')).slice(0, 2)).toEqual([['word/header1.xml', 'word/footer1.xml'], ['word/header1.xml', 'word/footer1.xml']]);
  expect((await parts('title-page-unset.docx')).slice(0, 2)).toEqual([[], ['word/header1.xml', 'word/footer1.xml']]);
  expect((await page.evaluate(() => window.viewer.renderEvidence())).unmappedParagraphs).toBe(0);
});

// title-page-linked.docx: sections.docx with a different first page turned
// on in section 2, which declares no header of its own, as Word links one.
test('a later section with a different first page and no first-page header of its own shows the earlier section\'s', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=title-page-linked.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const pages = page.locator('section.glassdocx');
  await expect(pages.nth(3)).toContainText('Section two: A4 landscape');
  await expect(pages.nth(0).locator('header p')).toHaveText(['First-page header']);
  await expect(pages.nth(3).locator('header p')).toHaveText(['First-page header']);
  await expect(pages.nth(3).locator('header p')).toHaveAttribute('data-docx-part', 'word/header2.xml');
});

test('a caret in a header or footer names its paragraph, as one in the body does', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=report.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const at = (selector: string) => page.evaluate((selector) => {
    const node = document.querySelector<HTMLElement>(selector)!;
    const range = document.createRange();
    range.setStart(node, 0);
    getSelection()!.removeAllRanges();
    getSelection()!.addRange(range);
    return { named: window.viewer.paragraphsInSelection(getSelection()), ordinal: Number(node.dataset.docxOrdinal), part: node.dataset.docxPart };
  }, selector);
  for (const selector of ['header p[data-docx-ordinal]', 'footer p[data-docx-ordinal]', 'article p[data-docx-ordinal]']) {
    const { named, ordinal, part } = await at(selector);
    expect(named).toEqual([{ part, paragraphId: expect.any(String), ordinal }]);
  }
});

// Each page draws its header, body and footer in that order, so a body
// range across a page break passes over a footer and a header: they are
// not what it selects.
test('a body selection across a page break names body paragraphs only', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=report.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const named = await page.evaluate(() => {
    const pages = document.querySelectorAll('section.glassdocx');
    const from = Array.from(pages[0].querySelectorAll<HTMLElement>('article p[data-docx-ordinal]')).at(-1)!;
    const to = pages[1].querySelector<HTMLElement>('article p[data-docx-ordinal]')!;
    const range = document.createRange();
    range.setStart(from, 0);
    range.setEnd(to, to.childNodes.length);
    getSelection()!.removeAllRanges();
    getSelection()!.addRange(range);
    return window.viewer.paragraphsInSelection(getSelection());
  });
  expect(named.length).toBeGreaterThanOrEqual(2);
  expect(named.map((paragraph) => paragraph.part)).toEqual(named.map(() => 'word/document.xml'));
});

// A page height read after another page's style was written makes the
// browser lay the document out again, so reads that alternate with writes
// cost one layout per page: 200 pages rendered in 156 ms of geometry reads,
// 402 pages in 1,013 ms (Chromium, 2026-12-04). The pages are measured in
// passes instead: a layout is forced once per pass, whatever the page count.
test('the render reads every page height before it contains any page', async ({ page }) => {
  await page.addInitScript(() => {
    const counters = { layoutsForced: 0, contained: -1 };
    (window as unknown as { pageGeometry: typeof counters }).pageGeometry = counters;
    const read = Element.prototype.getBoundingClientRect;
    Element.prototype.getBoundingClientRect = function getBoundingClientRect(this: Element) {
      if (this.matches('#document > section.glassdocx')) {
        // Each page is contained by an inline style: a different count than
        // the last read saw means a write came between the two reads.
        const contained = document.querySelectorAll('#document > section.glassdocx[style*="content-visibility"]').length;
        if (contained !== counters.contained) counters.layoutsForced += 1;
        counters.contained = contained;
      }
      return read.call(this);
    };
  });
  await page.goto('/tests/browser/?fixture=long.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const pages = page.locator('#document > section.glassdocx');
  await expect(pages).toHaveCount(200);
  // One pass before the pages are contained, one after for the evidence.
  expect(await page.evaluate(() => (window as unknown as { pageGeometry: { layoutsForced: number } }).pageGeometry.layoutsForced)).toBe(2);
  // Each page still reserves exactly the height it was laid out at.
  const reserved = await pages.evaluateAll((sections) => sections.map((section) => {
    const element = section as HTMLElement;
    const contained = { visibility: element.style.contentVisibility, reserved: parseFloat(element.style.containIntrinsicSize.replace('auto', '')) };
    element.style.contentVisibility = 'visible';
    const natural = element.getBoundingClientRect().height;
    element.style.contentVisibility = contained.visibility;
    return { ...contained, natural };
  }));
  expect(reserved.every((item) => item.visibility === 'auto' && Math.abs(item.reserved - item.natural) < 0.5)).toBe(true);
});

// A host asks what the selection names on every selection change, so on
// every key. Reading every paragraph for it cost by the document's length:
// 17 ms a key on 5,057 paragraphs in one section (Chromium, 2026-12-04).
test('a caret is named from its own paragraph, whatever the document\'s length', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=long.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const read = await page.evaluate(() => {
    const pages = document.querySelectorAll('#document > section.glassdocx');
    const node = pages[120].querySelector<HTMLElement>('article p[data-docx-ordinal]')!;
    const text = document.createTreeWalker(node, NodeFilter.SHOW_TEXT).nextNode()!;
    const range = document.createRange();
    range.setStart(text, 1);
    getSelection()!.removeAllRanges();
    getSelection()!.addRange(range);
    const calls = { intersectsNode: 0, querySelectorAll: 0 };
    const intersectsNode = Range.prototype.intersectsNode;
    const querySelectorAll = Element.prototype.querySelectorAll;
    Range.prototype.intersectsNode = function counted(this: Range, other: Node) { calls.intersectsNode += 1; return intersectsNode.call(this, other); };
    Element.prototype.querySelectorAll = function counted(this: Element, selector: string) { calls.querySelectorAll += 1; return querySelectorAll.call(this, selector); } as typeof querySelectorAll;
    try {
      const named = window.viewer.paragraphsInSelection(getSelection());
      const picture = window.viewer.pictureParagraphAt(getSelection(), [1, 2, 3]);
      return { named: named.map((paragraph) => paragraph.ordinal), expected: Number(node.dataset.docxOrdinal), picture, calls, paragraphs: document.querySelectorAll('#document p[data-docx-ordinal]').length };
    } finally {
      Range.prototype.intersectsNode = intersectsNode;
      Element.prototype.querySelectorAll = querySelectorAll;
    }
  });
  expect(read.paragraphs).toBeGreaterThan(1000);
  expect(read.named).toEqual([read.expected]);
  expect(read.picture).toBeNull();
  expect(read.calls.intersectsNode).toBeLessThanOrEqual(2);
  expect(read.calls.querySelectorAll).toBeLessThanOrEqual(4);
});

// The paragraphs a selection names are those the whole document names for
// it: every stamped paragraph that touches the range, innermost only, body
// or one header or footer. The picture a selection is on is the one picture
// paragraph of the whole document that touches it.
for (const fixture of ['report.docx', 'nested-textbox.docx', 'alternatecontent-textbox.docx', 'drawings.docx', 'sections.docx', 'running-header.docx', 'review.docx']) {
  test(`a selection names what a read of the whole document names (${fixture})`, async ({ page }) => {
    await page.goto(`/tests/browser/?fixture=${fixture}`);
    await expect(page.locator('#status')).toHaveText('Document ready');
    const result = await page.evaluate(() => {
      const root = document.querySelector<HTMLElement>('#document')!;
      const wholeDocument = (range: Range) => {
        const common = range.commonAncestorContainer;
        const region = (common instanceof Element ? common : common.parentElement)?.closest<HTMLElement>('header, footer');
        const candidates = region && root.contains(region)
          ? region.querySelectorAll<HTMLElement>('p[data-docx-ordinal]')
          : root.querySelectorAll<HTMLElement>('article p[data-docx-ordinal]');
        const touched = Array.from(candidates).filter((node) => range.intersectsNode(node));
        const seen = new Set<number>();
        return touched.filter((node) => !touched.some((other) => other !== node && node.contains(other))).flatMap((node) => {
          const ordinal = Number(node.dataset.docxOrdinal);
          if (!node.dataset.docxPart || !node.dataset.docxParagraphId || seen.has(ordinal)) return [];
          seen.add(ordinal);
          return [ordinal];
        });
      };
      const ownText = (node: HTMLElement) => {
        const copy = node.cloneNode(true) as HTMLElement;
        copy.querySelectorAll('p, .glassdocx-object').forEach((nested) => nested.remove());
        return (copy.textContent ?? '').replace(/\s+/g, '');
      };
      const picturesTouched = (range: Range) => Array.from(root.querySelectorAll<HTMLElement>('article p'))
        .filter((node) => node.dataset.docxOrdinal === undefined && node.querySelector('img') !== null && !ownText(node) && range.intersectsNode(node)).length;
      const pictureOrdinals = window.imagePlacements.map((placement) => placement.paragraphOrdinal);
      const between = (start: Node, startOffset: number, end: Node, endOffset: number) => {
        const range = document.createRange();
        range.setStart(start, startOffset);
        range.setEnd(end, endOffset);
        return range;
      };
      const stamped = Array.from(root.querySelectorAll<HTMLElement>('p[data-docx-ordinal]'));
      const ranges: Range[] = [];
      for (const node of stamped) {
        ranges.push(between(node, 0, node, 0), between(node, 0, node, node.childNodes.length));
        const text = document.createTreeWalker(node, NodeFilter.SHOW_TEXT).nextNode();
        if (text) ranges.push(between(text, 0, text, 0), between(text, 0, text, (text.textContent ?? '').length));
      }
      for (let index = 0; index + 1 < stamped.length; index += 1) {
        if (stamped[index].compareDocumentPosition(stamped[index + 1]) & Node.DOCUMENT_POSITION_FOLLOWING) {
          ranges.push(between(stamped[index], 0, stamped[index + 1], stamped[index + 1].childNodes.length));
        }
      }
      for (const node of root.querySelectorAll<HTMLElement>('header, footer, article, section.glassdocx, article p img, article p:not([data-docx-ordinal])')) {
        const around = document.createRange();
        around.selectNode(node);
        const inside = document.createRange();
        inside.selectNodeContents(node);
        ranges.push(around, inside);
      }
      const all = document.createRange();
      all.selectNodeContents(root);
      ranges.push(all);
      const selection = getSelection()!;
      let differences = 0;
      let named = 0;
      let pictures = 0;
      for (const range of ranges) {
        selection.removeAllRanges();
        selection.addRange(range);
        const live = selection.getRangeAt(0);
        const got = window.viewer.paragraphsInSelection(selection).map((paragraph) => paragraph.ordinal);
        const want = wholeDocument(live);
        if (JSON.stringify(got) !== JSON.stringify(want)) differences += 1;
        if (got.length) named += 1;
        const picture = window.viewer.pictureParagraphAt(selection, pictureOrdinals);
        const touched = picturesTouched(live);
        // Exactly one touched picture is what the pairing is asked about;
        // any other count names nothing.
        if (touched !== 1 && picture !== null) differences += 1;
        if (picture !== null) pictures += 1;
      }
      selection.removeAllRanges();
      return { ranges: ranges.length, differences, named, pictures };
    });
    expect(result.ranges).toBeGreaterThan(20);
    expect(result.named).toBeGreaterThan(10);
    expect(result.differences).toBe(0);
    if (fixture === 'report.docx' || fixture === 'drawings.docx') expect(result.pictures).toBeGreaterThan(0);
  });
}

test('a long section without saved breaks flows across pages without duplicating anchors', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=flowing.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const sections = page.locator('section.glassdocx');
  expect(await sections.count()).toBeGreaterThan(1);
  const paragraphs = sections.locator('article > p[data-docx-paragraph-id]');
  expect(await paragraphs.allTextContents()).toEqual(Array.from({ length: 120 }, (_, i) => `Paragraph ${i}`));
  expect(await paragraphs.evaluateAll((nodes) => new Set(nodes.map((node) => node.getAttribute('data-docx-paragraph-id'))).size)).toBe(120);
});
