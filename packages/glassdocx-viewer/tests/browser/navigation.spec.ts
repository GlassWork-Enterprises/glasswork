import { test, expect } from '@playwright/test';

test('vertical arrows enter a bullet from the paragraph above and below', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=report.docx&edit');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const target = await page.evaluate(() => {
    const item = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
      .find((node) => node.textContent === 'Bulleted beta')!;
    const above = item.previousElementSibling as HTMLElement;
    const below = item.nextElementSibling as HTMLElement;
    return { ordinal: Number(item.dataset.docxOrdinal), above: Number(above.dataset.docxOrdinal),
      below: Number(below.dataset.docxOrdinal), aboveLength: Array.from(above.textContent ?? '').length };
  });
  await page.evaluate(({ above, aboveLength }) => window.editing!.placeCaret({ ordinal: above, offset: aboveLength }), target);
  await page.keyboard.press('ArrowDown');
  expect(await page.evaluate(() => window.editing!.caret())).toMatchObject({ ordinal: target.ordinal });
  await page.evaluate(({ below }) => window.editing!.placeCaret({ ordinal: below, offset: 0 }), target);
  await page.keyboard.press('ArrowUp');
  expect(await page.evaluate(() => window.editing!.caret())).toMatchObject({ ordinal: target.ordinal });
});

test('vertical arrows enter a newly inserted empty bullet from either side', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=report.docx&edit');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const above = await page.evaluate(() => {
    const item = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
      .find((node) => node.textContent === 'Bulleted beta')!;
    const ordinal = Number(item.dataset.docxOrdinal);
    window.editing!.placeCaret({ ordinal, offset: 13 });
    return ordinal;
  });
  await page.keyboard.press('Enter');
  for (const offset of [3, 13]) {
    await page.evaluate(({ ordinal, offset }) => window.editing!.placeCaret({ ordinal, offset }), { ordinal: above, offset });
    await page.keyboard.press('ArrowDown');
    expect(await page.evaluate(() => window.editing!.caret())).toEqual({ ordinal: above + 1, offset: 0 });
    await page.keyboard.press('ArrowDown');
    expect(await page.evaluate(() => window.editing!.caret())).toMatchObject({ ordinal: above + 2 });
  }
  for (const offset of [0, 6]) {
    await page.evaluate(({ ordinal, offset }) => window.editing!.placeCaret({ ordinal: ordinal + 2, offset }), { ordinal: above, offset });
    await page.keyboard.press('ArrowUp');
    expect(await page.evaluate(() => window.editing!.caret())).toEqual({ ordinal: above + 1, offset: 0 });
    await page.keyboard.press('ArrowUp');
    expect(await page.evaluate(() => window.editing!.caret())).toMatchObject({ ordinal: above });
  }
  await page.evaluate((ordinal) => {
    document.querySelector<HTMLElement>('#viewport')!.style.height = '100px';
    window.editing!.placeCaret({ ordinal, offset: 13 });
    document.querySelector(`article p[data-docx-ordinal="${ordinal}"]`)!.scrollIntoView({ block: 'end' });
  }, above);
  await page.keyboard.press('ArrowDown');
  const visible = await page.evaluate((ordinal) => {
    const target = document.querySelector(`article p[data-docx-ordinal="${ordinal + 1}"]`)!.getBoundingClientRect();
    const viewport = document.querySelector('#viewport')!.getBoundingClientRect();
    return target.top >= viewport.top && target.bottom <= viewport.bottom + 1;
  }, above);
  expect(visible).toBe(true);
  await page.keyboard.type('Reached bullet');
  expect(await page.evaluate(() => window.editing!.captureDirty())).toEqual([{ ordinal: above + 1, text: 'Reached bullet' }]);
});

test('vertical arrows keep native wrapped-line movement before crossing paragraphs and lists', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=report.docx&edit');
  await expect(page.locator('#status')).toHaveText('Document ready');
  const ordinal = await page.evaluate(() => {
    const item = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
      .find((node) => node.textContent === 'Bulleted beta')!;
    item.style.width = '180px';
    const ordinal = Number(item.dataset.docxOrdinal);
    window.editing!.placeCaret({ ordinal, offset: 13 });
    return ordinal;
  });
  await page.keyboard.type(' continues over several visual lines with enough words to test movement within a wrapped paragraph.');
  await page.keyboard.press('Enter');
  await page.evaluate((at) => window.editing!.placeCaret({ ordinal: at, offset: 0 }), ordinal);
  const eventCount = await page.evaluate(() => window.editEvents.length);
  await page.keyboard.press('ArrowDown');
  const secondLine = (await page.evaluate(() => window.editing!.caret()))!;
  expect(secondLine.ordinal).toBe(ordinal);
  expect(secondLine.offset).toBeGreaterThan(0);
  await page.keyboard.press('ArrowDown');
  const thirdLine = (await page.evaluate(() => window.editing!.caret()))!;
  expect(thirdLine.ordinal).toBe(ordinal);
  expect(thirdLine.offset).toBeGreaterThan(secondLine.offset);
  await page.keyboard.press('ArrowUp');
  expect(await page.evaluate(() => window.editing!.caret())).toEqual(secondLine);
  // The next ordinary paragraph is the list heading; its down arrow enters
  // the first bullet, and the up arrow returns to the ordinary paragraph.
  const heading = await page.evaluate(() => {
    const node = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
      .find((item) => item.textContent === '1.1 Lists')!;
    const at = Number(node.dataset.docxOrdinal);
    window.editing!.placeCaret({ ordinal: at, offset: 0 });
    return at;
  });
  await page.keyboard.press('ArrowDown');
  expect(await page.evaluate(() => window.editing!.caret())).toMatchObject({ ordinal: heading + 1 });
  await page.keyboard.press('ArrowUp');
  expect(await page.evaluate(() => window.editing!.caret())).toMatchObject({ ordinal: heading });
  expect(await page.evaluate(() => window.editing!.captureDirty())).toEqual([]);
  expect(await page.evaluate(() => window.editEvents.length)).toBe(eventCount);
});
