import { test, expect } from '@playwright/test';

for (const entry of ['Enter', 'ArrowDown', 'ArrowUp'] as const) {
  test(`typing in a new empty bullet through ${entry} retains the displayed run font`, async ({ page }) => {
    await page.goto('/tests/browser/?fixture=report.docx&edit');
    await expect(page.locator('#status')).toHaveText('Document ready');
    const original = await page.evaluate(() => {
      const item = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
        .find((node) => node.textContent === 'Bulleted beta')!;
      const ordinal = Number(item.dataset.docxOrdinal);
      window.editing!.placeCaret({ ordinal, offset: 13 });
      return { ordinal, font: window.docxCaretFont(document.querySelector<HTMLElement>('#document')!, getSelection()) };
    });
    expect(original.font).toEqual({ fontFamily: 'Cambria', fontSizeHalfPoints: 22 });
    await page.keyboard.press('Enter');
    if (entry !== 'Enter') {
      await page.evaluate(({ ordinal, entry }) => {
        window.editing!.placeCaret({ ordinal: entry === 'ArrowDown' ? ordinal : ordinal + 2, offset: entry === 'ArrowDown' ? 13 : 0 });
      }, { ordinal: original.ordinal, entry });
      await page.keyboard.press(entry);
    }
    expect(await page.evaluate(() => window.editing!.caret())).toEqual({ ordinal: original.ordinal + 1, offset: 0 });
    await page.keyboard.type('Inherited bullet');
    expect(await page.evaluate(() => window.docxCaretFont(document.querySelector<HTMLElement>('#document')!, getSelection())))
      .toEqual(original.font);
    expect(await page.evaluate(() => window.editing!.captureDirty()))
      .toEqual([{ ordinal: original.ordinal + 1, text: 'Inherited bullet' }]);
  });
}

test('Enter at a paragraph element boundary creates a run with the document font', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=report.docx&edit');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const ordinal = await page.evaluate(() => {
    const item = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
      .find((node) => node.textContent === 'Bulleted beta')!;
    const ordinal = Number(item.dataset.docxOrdinal);
    window.editing!.placeCaret({ ordinal, offset: 13 });
    // A browser may place the endpoint after the run instead of in its
    // last text node; the new paragraph then has no empty span to clone.
    getSelection()!.collapse(item, item.childNodes.length);
    return ordinal;
  });
  await page.keyboard.press('Enter');
  const font = () => page.evaluate(() => window.docxCaretFont(document.querySelector<HTMLElement>('#document')!, getSelection()));
  expect(await font()).toEqual({ fontFamily: 'Cambria', fontSizeHalfPoints: 22 });
  await page.keyboard.type('Empty paragraph');
  expect(await font()).toEqual({ fontFamily: 'Cambria', fontSizeHalfPoints: 22 });
  expect(await page.evaluate(() => window.editing!.captureDirty()))
    .toEqual([{ ordinal: ordinal + 1, text: 'Empty paragraph' }]);
});

test('caret font reads inherited styles, text-run styles, element boundaries and empty paragraphs', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=report.docx&edit');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const fonts = await page.evaluate(() => {
    const root = document.querySelector<HTMLElement>('#document')!;
    const paragraph = root.querySelector<HTMLElement>('article p[data-docx-editable]')!;
    paragraph.style.fontFamily = 'Georgia, serif';
    paragraph.style.fontSize = '14pt';
    const first = document.createElement('span');
    first.style.fontFamily = 'inherit';
    first.style.fontSize = 'inherit';
    first.textContent = 'Inherited';
    const second = document.createElement('span');
    second.style.fontFamily = '"Courier New", monospace';
    second.style.fontSize = '18pt';
    second.textContent = 'Explicit';
    paragraph.replaceChildren(first, second);
    const selection = document.getSelection()!;
    const fontAt = (node: Node, offset: number) => {
      selection.collapse(node, offset);
      return window.docxCaretFont(root, selection);
    };
    const cases = [fontAt(first.firstChild!, 3), fontAt(second.firstChild!, 2),
      fontAt(paragraph, 0), fontAt(paragraph, 1), fontAt(paragraph, 2), fontAt(second.firstChild!, 0)];
    // Layout zoom changes the rendered bounds, not the font in the file.
    window.viewer.setScale(1.5);
    cases.push(fontAt(second.firstChild!, 2));
    paragraph.replaceChildren(document.createElement('br'));
    cases.push(fontAt(paragraph, 0));
    return cases;
  });
  const inherited = { fontFamily: 'Georgia', fontSizeHalfPoints: 28 };
  const explicit = { fontFamily: 'Courier New', fontSizeHalfPoints: 36 };
  expect(fonts).toEqual([inherited, explicit, inherited, inherited, explicit, explicit, explicit, inherited]);
});

test('caret font ignores selections outside the document and selected ranges', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=report.docx&edit');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const result = await page.evaluate(() => {
    const root = document.querySelector<HTMLElement>('#document')!;
    const selection = document.getSelection()!;
    selection.collapse(document.querySelector('#status')!.firstChild, 0);
    const outside = window.docxCaretFont(root, selection);
    const range = document.createRange();
    range.selectNodeContents(root.querySelector('article p[data-docx-editable]')!);
    selection.removeAllRanges();
    selection.addRange(range);
    return [outside, window.docxCaretFont(root, selection)];
  });
  expect(result).toEqual([null, null]);
});
