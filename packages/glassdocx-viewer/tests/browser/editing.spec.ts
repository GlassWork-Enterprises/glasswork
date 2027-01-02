import { test, expect, type Page } from '@playwright/test';
import type { DocxStructureDecision, GlassDocxEditing, GlassDocxViewerSession } from '@glasswork/glassdocx-viewer';
import type { DocxDescriptor } from '@glasswork/glassdocx/types';

declare global {
  interface Window {
    viewer: GlassDocxViewerSession; descriptor: DocxDescriptor; externalUrls: string[];
    editEvents: Record<string, unknown>[]; editing: GlassDocxEditing | null; structure: DocxStructureDecision; takesListLevel: boolean; takesHistory: boolean;
  }
}

/** Real keystrokes against the real renderer. The harness host only records
 * what the editor asked for, so these assert the editor's intents and its
 * DOM honesty without any core behind it. */
async function open(page: Page, fixture = 'report.docx', query = '') {
  await page.goto(`/tests/browser/?fixture=${fixture}&edit${query}`);
  await expect(page.locator('#status')).toHaveText('Document ready');
}

const paragraph = (page: Page, text: string) => page.locator('article p[data-docx-editable]', { hasText: text }).first();
const structural = (page: Page) => page.evaluate(() => window.editEvents.filter((event) => event.type !== 'input'));
const dirty = (page: Page) => page.evaluate(() => window.editing!.captureDirty());

async function caretToEnd(page: Page, text: string) {
  await paragraph(page, text).click();
  await page.keyboard.press(process.platform === 'darwin' ? 'Meta+ArrowDown' : 'Control+End');
  // Platform "end of document" differs; land deterministically instead.
  await page.evaluate((needle) => {
    const node = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
      .find((candidate) => candidate.textContent?.includes(needle))!;
    const ordinal = Number(node.dataset.docxOrdinal);
    const length = Array.from(node.textContent ?? '').length;
    window.editing!.placeCaret({ ordinal, offset: length });
  }, text);
}

test('typing changes only the paragraph it is in, in plain spaces, and is reported dirty', async ({ page }) => {
  await open(page);
  await caretToEnd(page, 'Bulleted beta');
  await page.keyboard.type('  and more');
  const changed = await dirty(page);
  expect(changed).toHaveLength(1);
  expect(changed![0].text).toBe('Bulleted beta  and more');
  // A browser in normal white-space writes U+00A0 to keep a typed space
  // visible; that character must never reach the document.
  expect(changed![0].text).not.toContain('\u00a0');
  expect(await structural(page)).toEqual([]);
});

test('a caret maps to Unicode scalars and back', async ({ page }) => {
  await open(page);
  const located = await page.evaluate(() => {
    const node = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
      .find((candidate) => candidate.textContent?.includes('Curly quotes'))!;
    const ordinal = Number(node.dataset.docxOrdinal);
    // Past a bold and an italic run, so the walk crosses several spans.
    return [0, 5, 40, 90].map((offset) => {
      window.editing!.placeCaret({ ordinal, offset });
      return window.editing!.caret();
    });
  });
  expect(located.map((caret) => caret?.offset)).toEqual([0, 5, 40, 90]);
});

test('Enter splits the paragraph in place and asks the host for a split at that caret', async ({ page }) => {
  await open(page);
  const before = await page.locator('article p[data-docx-ordinal]').count();
  await page.evaluate(() => {
    const node = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
      .find((candidate) => candidate.textContent === 'Bulleted beta')!;
    window.editing!.placeCaret({ ordinal: Number(node.dataset.docxOrdinal), offset: 8 });
  });
  await page.keyboard.press('Enter');
  await page.keyboard.type('new ');
  const events = await structural(page);
  expect(events).toHaveLength(1);
  expect(events[0]).toMatchObject({ type: 'split', offset: 8, text: 'Bulleted beta' });
  expect(await page.locator('article p[data-docx-ordinal]').count()).toBe(before + 1);
  const ordinal = events[0].ordinal as number;
  const texts = await page.evaluate((at) => [at, at + 1, at + 2].map((value) =>
    document.querySelector(`article p[data-docx-ordinal="${value}"]`)?.textContent), ordinal);
  expect(texts).toEqual(['Bulleted', 'new  beta', 'Bulleted gamma']);
  // The halves already read as the model will; only the typing is dirty.
  expect(await dirty(page)).toEqual([{ ordinal: ordinal + 1, text: 'new  beta' }]);
});

// The browser skips the layout of a page until it knows the page is on
// screen: for a moment on any page, always at the end of a long document. Each
// case runs in one task, so the page never comes on screen in between.
for (const { act, offset, reads } of [
  { act: 'Enter', offset: 5, reads: ['Page ', 'NEW200 paragraph 2'] },
  { act: 'Backspace at the start', offset: 0, reads: ['re-parse.NEWPage 200 paragraph 2'] },
  { act: 'a paste of two lines', offset: 5, reads: ['Page one', 'twoNEW200 paragraph 2'] },
]) {
  test(`typing goes on at the caret after ${act} on a page not laid out yet`, async ({ page }) => {
    await open(page, 'long.docx');
    const texts = await page.evaluate(({ action, at }) => {
      const texts = () => Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'));
      const node = texts().find((candidate) => candidate.textContent?.startsWith('Page 200 paragraph 2'))!;
      window.editing!.placeCaret({ ordinal: Number(node.dataset.docxOrdinal), offset: at });
      if (action === 'Enter') document.execCommand('insertParagraph');
      else if (action === 'Backspace at the start') document.execCommand('delete');
      else {
        const clipboardData = new DataTransfer();
        clipboardData.setData('text/plain', 'one\ntwo');
        node.dispatchEvent(new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true }));
      }
      document.execCommand('insertText', false, 'NEW');
      return texts().map((candidate) => candidate.textContent ?? '');
    }, { action: act, at: offset });
    const typed = texts.findIndex((text) => text.includes('NEW'));
    const around = texts.slice(typed + 1 - reads.length, typed + 1);
    expect(around).toEqual(reads.map((part) => expect.stringContaining(part)));
  });
}

test('Enter at the end gives an empty paragraph the caret can sit in', async ({ page }) => {
  await open(page);
  await caretToEnd(page, 'Bulleted gamma');
  await page.keyboard.press('Enter');
  await page.keyboard.type('typed into the new line');
  const [event] = await structural(page);
  expect(event).toMatchObject({ type: 'split', offset: 14 });
  expect(await dirty(page)).toEqual([{ ordinal: (event.ordinal as number) + 1, text: 'typed into the new line' }]);
});

/** Real breaks in a paragraph: docx-preview's and the editor's, not the
 * placeholder that only gives an empty line its box. */
const breaks = (page: Page, ordinal: number) => page.evaluate((at) =>
  document.querySelectorAll(`article p[data-docx-ordinal="${at}"] br:not([data-docx-placeholder])`).length, ordinal);
const height = (page: Page, ordinal: number) => page.evaluate((at) =>
  document.querySelector(`article p[data-docx-ordinal="${at}"]`)!.getBoundingClientRect().height, ordinal);

test('Shift+Enter breaks the line inside the paragraph, as typed text; Enter still splits', async ({ page }) => {
  await open(page);
  const before = await page.locator('article p[data-docx-ordinal]').count();
  const ordinal = await page.evaluate(() => {
    const node = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
      .find((candidate) => candidate.textContent === 'Bulleted beta')!;
    window.editing!.placeCaret({ ordinal: Number(node.dataset.docxOrdinal), offset: 8 });
    return Number(node.dataset.docxOrdinal);
  });
  const oneLine = await height(page, ordinal);
  await page.keyboard.press('Shift+Enter');
  await page.keyboard.type('new');
  // No split was asked for and none was refused: the break is text.
  expect(await structural(page)).toEqual([]);
  expect(await page.locator('article p[data-docx-ordinal]').count()).toBe(before);
  expect(await breaks(page, ordinal)).toBe(1);
  expect(await height(page, ordinal)).toBeGreaterThan(oneLine * 1.5);
  expect(await dirty(page)).toEqual([{ ordinal, text: 'Bulleted\nnew beta' }]);
  expect(await page.evaluate(() => window.editing!.caret())).toEqual({ ordinal, offset: 12 });
  // The break counts as one scalar, so Enter after it splits where it should.
  await page.keyboard.press('Enter');
  expect(await structural(page)).toEqual([expect.objectContaining({ type: 'split', ordinal, offset: 12, text: 'Bulleted\nnew beta' })]);
});

// Word's page break shortcut: the host saves an `insert_break`, which the
// model reads as "\n", so until the pages are laid out again it shows as a
// line break and only typing after it is dirty.
for (const chord of ['Control+Enter', 'Meta+Enter']) {
  test(`${chord} asks the host for a page break at the caret and shows it as the "\\n" the model reads`, async ({ page }) => {
    await open(page);
    const before = await page.locator('article p[data-docx-ordinal]').count();
    const ordinal = await page.evaluate(() => {
      const node = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
        .find((candidate) => candidate.textContent === 'Bulleted beta')!;
      window.editing!.placeCaret({ ordinal: Number(node.dataset.docxOrdinal), offset: 8 });
      return Number(node.dataset.docxOrdinal);
    });
    await page.keyboard.press(chord);
    expect(await structural(page)).toEqual([{ type: 'break', ordinal, offset: 8, text: 'Bulleted beta' }]);
    expect(await page.locator('article p[data-docx-ordinal]').count()).toBe(before);
    expect(await breaks(page, ordinal)).toBe(1);
    expect(await dirty(page)).toEqual([]);
    await page.keyboard.type('new');
    expect(await dirty(page)).toEqual([{ ordinal, text: 'Bulleted\nnew beta' }]);
  });
}

test('a refused or deferred page break leaves the paragraph as it was, and a selection is refused by name', async ({ page }) => {
  await open(page);
  const ordinal = await page.evaluate(() => {
    const node = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
      .find((candidate) => candidate.textContent === 'Bulleted beta')!;
    const at = Number(node.dataset.docxOrdinal);
    window.editing!.placeSelection({ ordinal: at, start: 0, end: 4 });
    return at;
  });
  await page.keyboard.press('Control+Enter');
  expect(await structural(page)).toEqual([{ type: 'blocked', reason: expect.stringContaining('nothing selected') }]);
  for (const decision of [false, 'deferred'] as const) {
    await page.evaluate((value) => {
      window.editEvents.length = 0;
      window.structure = value;
      window.editing!.placeCaret({ ordinal: window.editing!.selection()!.ordinal, offset: 8 });
    }, decision);
    await page.keyboard.press('Control+Enter');
    expect(await structural(page)).toEqual([expect.objectContaining({ type: 'break', ordinal, offset: 8 })]);
    expect(await breaks(page, ordinal)).toBe(0);
    expect(await dirty(page)).toEqual([]);
  }
});

test('Shift+Enter at the end opens a line the caret sits on, and typing lands there', async ({ page }) => {
  await open(page);
  await caretToEnd(page, 'Bulleted gamma');
  const { ordinal } = (await page.evaluate(() => window.editing!.caret()))!;
  const oneLine = await height(page, ordinal);
  await page.keyboard.press('Shift+Enter');
  // A trailing <br> alone draws no line; the new one is visible and empty.
  expect(await height(page, ordinal)).toBeGreaterThan(oneLine * 1.5);
  expect(await breaks(page, ordinal)).toBe(1);
  expect(await dirty(page)).toEqual([{ ordinal, text: 'Bulleted gamma\n' }]);
  expect(await page.evaluate(() => window.editing!.caret())).toEqual({ ordinal, offset: 15 });
  await page.keyboard.type('on the new line');
  expect(await dirty(page)).toEqual([{ ordinal, text: 'Bulleted gamma\non the new line' }]);
  const tops = await page.evaluate((at) => {
    const node = document.querySelector(`article p[data-docx-ordinal="${at}"]`)!;
    const walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
    const top = (needle: string) => {
      for (let text = walker.nextNode(); text; text = walker.nextNode()) {
        if (!text.textContent?.includes(needle)) continue;
        const range = document.createRange();
        range.selectNodeContents(text);
        return range.getBoundingClientRect().top;
      }
      return NaN;
    };
    return [top('Bulleted gamma'), top('on the new line')];
  }, ordinal);
  expect(tops[1]).toBeGreaterThan(tops[0]);
  expect(await structural(page)).toEqual([]);
});

/** The event a real paste fires, without depending on the OS clipboard. */
const paste = (page: Page, text: string) => page.evaluate((plain) => {
  const data = new DataTransfer();
  data.setData('text/plain', plain);
  document.querySelector('#document')!.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
}, text);

test('undo is refused after a line or paragraph break made by hand; typing and single-line paste keep native undo', async ({ page }) => {
  const undo = () => page.keyboard.press('ControlOrMeta+z');
  const blocked = async () => (await structural(page)).filter((event) => event.type === 'blocked').map((event) => String(event.reason));
  const texts = async () => (await dirty(page))!.map((paragraph) => paragraph.text);
  await open(page);
  await caretToEnd(page, 'Bulleted beta');
  const { ordinal } = (await page.evaluate(() => window.editing!.caret()))!;
  // Typing alone keeps the browser's own undo.
  await page.keyboard.type('abc');
  await undo();
  expect(await dirty(page)).toEqual([]);
  expect(await blocked()).toEqual([]);
  // Undo here would remove "def" and then "abc" but never the break.
  await page.keyboard.type('abc');
  await page.keyboard.press('Shift+Enter');
  await page.keyboard.type('def');
  await undo();
  expect(await dirty(page)).toEqual([{ ordinal, text: 'Bulleted betaabc\ndef' }]);
  expect(await blocked()).toEqual([expect.stringContaining('line break')]);

  // A single-line paste is typed through the browser, so undo takes it back
  // with the typing around it: never " typed" alone, leaving " pasted".
  await open(page);
  await caretToEnd(page, 'Bulleted gamma');
  await page.keyboard.type(' typed');
  await paste(page, ' pasted');
  expect(await texts()).toEqual(['Bulleted gamma typed pasted']);
  await undo();
  expect(await blocked()).toEqual([]);
  expect([[], ['Bulleted gamma typed']]).toContainEqual(await texts());
  await page.keyboard.press('ControlOrMeta+Shift+z');
  expect(await texts()).toEqual(['Bulleted gamma typed pasted']);
  // A multi-line paste splits the paragraph, so undo is refused after it.
  await paste(page, ' one\ntwo');
  await undo();
  expect(await blocked()).toEqual([expect.stringContaining('paragraph break')]);
});

test('a host with its own undo takes it only where the browser\'s cannot: after a structural change, or once the page reads as drawn', async ({ page }) => {
  const undo = () => page.keyboard.press('ControlOrMeta+z');
  const redo = () => page.keyboard.press('ControlOrMeta+Shift+z');
  const history = async () => (await structural(page)).filter((event) => event.type === 'undo' || event.type === 'redo');
  const texts = async () => (await dirty(page))!.map((paragraph) => paragraph.text);
  await open(page, 'report.docx', '&history');
  await caretToEnd(page, 'Bulleted beta');
  // Nothing typed yet: the page reads as drawn, so undo is the host's.
  await undo();
  expect(await history()).toEqual([{ type: 'undo', origin: 'drawn' }]);
  // Typing keeps the browser's own undo, and never reaches the host.
  await page.keyboard.type('abc');
  await undo();
  expect(await texts()).toEqual([]);
  expect(await history()).toHaveLength(1);
  // Undone back to the page as drawn: the next undo is the host's again,
  // and the browser keeps the redo of the typing it undid.
  await undo();
  expect(await history()).toEqual([{ type: 'undo', origin: 'drawn' }, { type: 'undo', origin: 'drawn' }]);
  await redo();
  expect(await texts()).toEqual(['Bulleted betaabc']);
  expect(await history()).toHaveLength(2);
  // The ribbon's Undo does what the key does: here, the browser's.
  await page.evaluate(() => window.editing!.historyStep('undo'));
  expect(await texts()).toEqual([]);

  // After Enter the browser's undo would take the typing and leave the
  // split, so every undo and redo is the host's, even one it declines.
  await page.keyboard.type('abc');
  await page.keyboard.press('Enter');
  await page.keyboard.type('x');
  await page.evaluate(() => { window.takesHistory = false; });
  await undo();
  await redo();
  await page.evaluate(() => window.editing!.historyStep('undo'));
  expect((await history()).slice(2)).toEqual([
    { type: 'undo', origin: 'structural' }, { type: 'redo', origin: 'structural' }, { type: 'undo', origin: 'structural' },
  ]);
  expect(await texts()).toContain('x');
  expect((await structural(page)).filter((event) => event.type === 'blocked')).toEqual([]);

  // A drawn undo the host declines stays the browser's.
  await open(page, 'report.docx', '&history');
  await page.evaluate(() => { window.takesHistory = false; });
  await caretToEnd(page, 'Bulleted gamma');
  await page.keyboard.type('xyz');
  await page.evaluate(() => window.editing!.historyStep('undo'));
  expect(await texts()).toEqual([]);
  expect(await history()).toEqual([]);
  await undo();
  expect(await history()).toEqual([{ type: 'undo', origin: 'drawn' }]);
  await redo();
  expect(await texts()).toEqual(['Bulleted gammaxyz']);
  expect((await structural(page)).filter((event) => event.type === 'blocked')).toEqual([]);
});

test('held while the host takes a step, the page refuses every edit and undo by the reason given, keeps its map, and edits again once released', async ({ page }) => {
  await open(page, 'report.docx', '&history');
  await caretToEnd(page, 'Bulleted beta');
  await page.keyboard.type('a');
  await page.evaluate(() => window.editing!.hold('Wait for the undo to finish.'));
  /** The host hears why, once, and never of an edit or an undo. */
  const refused = async (act: () => Promise<unknown>) => {
    const from = await page.evaluate(() => window.editEvents.length);
    await act();
    expect(await page.evaluate((start) => window.editEvents.slice(start), from)).toEqual([{ type: 'blocked', reason: 'Wait for the undo to finish.' }]);
  };
  await refused(() => page.keyboard.type('b'));
  await refused(() => page.keyboard.press('Enter'));
  await refused(() => page.keyboard.press('Backspace'));
  await refused(() => paste(page, 'pasted'));
  await refused(() => page.keyboard.press('ControlOrMeta+z'));
  await refused(() => page.keyboard.press('ControlOrMeta+Shift+z'));
  await refused(() => page.evaluate(() => window.editing!.historyStep('undo')));
  // Ctrl+Enter's page break never reaches the host.
  const from = await page.evaluate(() => window.editEvents.length);
  await page.keyboard.press('Control+Enter');
  expect((await page.evaluate((start) => window.editEvents.slice(start), from)).filter((event) => event.type !== 'blocked')).toEqual([]);
  await expect(paragraph(page, 'Bulleted beta')).toHaveText('Bulleted betaa');
  // What was typed before the hold is still the paragraph's to save.
  expect((await dirty(page))!.map((paragraph) => paragraph.text)).toEqual(['Bulleted betaa']);
  await page.evaluate(() => window.editing!.release());
  await page.keyboard.type('c');
  await expect(paragraph(page, 'Bulleted beta')).toHaveText('Bulleted betaac');
  expect(await page.evaluate(() => window.editEvents.at(-1))).toEqual({ type: 'input' });
});

test('typing deleted back to the page as drawn is still the browser\'s to undo; only its own undo hands the next one to the host', async ({ page }) => {
  const undo = () => page.keyboard.press('ControlOrMeta+z');
  const history = async () => (await structural(page)).filter((event) => event.type === 'undo' || event.type === 'redo');
  const beta = () => paragraph(page, 'Bulleted beta').textContent();
  await open(page, 'report.docx', '&history');
  await caretToEnd(page, 'Bulleted beta');
  await page.keyboard.type('a');
  await page.keyboard.press('Backspace');
  expect(await beta()).toBe('Bulleted beta');
  // Native undo grouping differs: WebKit coalesces typing + Backspace,
  // while Chromium brings "a" back first. Neither may delegate that undo.
  await undo();
  expect(['Bulleted beta', 'Bulleted betaa']).toContain(await beta());
  expect(await history()).toEqual([]);
  if (await beta() === 'Bulleted betaa') await undo();
  expect(await beta()).toBe('Bulleted beta');
  expect(await history()).toEqual([]);
  // Its own undo brought the page back as drawn: the next one is the host's.
  await undo();
  expect(await history()).toEqual([{ type: 'undo', origin: 'drawn' }]);
  expect(await beta()).toBe('Bulleted beta');
});

test('only the input a Shift+Enter key press produced breaks the line; an Enter input with no key behind it splits', async ({ page }) => {
  await open(page);
  await caretToEnd(page, 'Bulleted beta');
  const { ordinal } = (await page.evaluate(() => window.editing!.caret()))!;
  // Shift+Enter where nothing can be typed: the browser fires no input.
  await page.locator('article p', { hasText: 'Footnoted claim.' }).first().click();
  await page.keyboard.press('Shift+Enter');
  expect(await structural(page)).toEqual([]);
  // Back in a paragraph with no key pressed, an Enter input that no key
  // produced arrives, as dictation's "new line" sends.
  await page.evaluate((at) => {
    window.editing!.placeCaret({ ordinal: at, offset: 13 });
    document.querySelector('#document')!.dispatchEvent(new InputEvent('beforeinput', { inputType: 'insertLineBreak', bubbles: true, cancelable: true }));
  }, ordinal);
  expect(await structural(page)).toEqual([expect.objectContaining({ type: 'split', ordinal, offset: 13 })]);
  expect(await breaks(page, ordinal)).toBe(0);
});

test('a line break the core saved re-renders editable and reads exactly as it was typed', async ({ page }) => {
  // line-breaks.docx is report.docx after the core applied insert_text "\n"
  // mid "Bulleted beta" and at the end of "Bulleted gamma".
  await open(page, 'line-breaks.docx');
  const [inside, ending] = await page.evaluate(() => ['Bulleted\n beta', 'Bulleted gamma\n'].map((text) =>
    window.descriptor.paragraphs.find((paragraph) => paragraph.text === text)!.ordinal));
  const editable = (ordinal: number) => page.locator(`article p[data-docx-ordinal="${ordinal}"]`);
  await expect(editable(inside)).toHaveAttribute('data-docx-editable', 'true');
  await expect(editable(ending)).toHaveAttribute('data-docx-editable', 'true');
  // Each renders as the model reads it, through docx-preview's own <br>.
  expect(await dirty(page)).toEqual([]);
  expect([await breaks(page, inside), await breaks(page, ending)]).toEqual([1, 1]);
  const alpha = await page.evaluate(() => window.descriptor.paragraphs.find((paragraph) => paragraph.text === 'Bulleted alpha')!.ordinal);
  expect(await height(page, ending)).toBeGreaterThan((await height(page, alpha)) * 1.5);
  // Carets on either side of a break map back, and typing continues on the
  // saved trailing line.
  const round = await page.evaluate((at) => [8, 9].map((offset) => {
    window.editing!.placeCaret({ ordinal: at, offset });
    return window.editing!.caret()!.offset;
  }), inside);
  expect(round).toEqual([8, 9]);
  await page.evaluate((at) => window.editing!.placeCaret({ ordinal: at, offset: 15 }), ending);
  await page.keyboard.type('more');
  expect(await dirty(page)).toEqual([{ ordinal: ending, text: 'Bulleted gamma\nmore' }]);
  // A page break also reads as "\n" but draws no <br>: its paragraph is
  // never typed into, so no diff can rewrite it as a line break.
  await expect(page.locator('article p', { hasText: 'Second page starts after this explicit break.' }).first())
    .toHaveAttribute('contenteditable', 'false');
});

test('a carriage return draws as the line break the core reads, so its paragraph is typable in the body, header and footer', async ({ page }) => {
  // carriage-return.docx is report.docx with `w:cr` inside a text run in the
  // body, header and footer, and in a run of its own in the body. The core
  // reads each as "\n"; docx-preview drew nothing for it before
  // patches/docx-preview@0.4.0.patch, so these paragraphs read "AlphaBravo"
  // and stayed read-only.
  await open(page, 'carriage-return.docx');
  const ordinals = await page.evaluate(() => Object.fromEntries(window.descriptor.paragraphs
    .filter((paragraph) => paragraph.text === 'Alpha\nBravo' || paragraph.text === 'One\nTwoThree')
    .map((paragraph) => [paragraph.partKind === 'main_document' ? paragraph.anchor.paragraphId : paragraph.partKind, paragraph.ordinal])));
  expect(Object.keys(ordinals).sort()).toEqual(['0C0C0C01', '0C0C0C02', 'footer', 'header']);
  for (const ordinal of Object.values(ordinals)) {
    // Every copy draws the return, and every copy is typed in.
    const copies = page.locator(`p[data-docx-ordinal="${ordinal}"]`);
    expect(await copies.locator('br').count()).toBe(await copies.count());
    for (const copy of await copies.all()) await expect(copy).toHaveAttribute('data-docx-editable', 'true');
  }
  expect(await dirty(page)).toEqual([]);
  const inRun = ordinals['0C0C0C01'];
  const ownRun = ordinals['0C0C0C02'];
  const alpha = await page.evaluate(() => window.descriptor.paragraphs.find((paragraph) => paragraph.text === 'Bulleted alpha')!.ordinal);
  expect(await height(page, inRun)).toBeGreaterThan((await height(page, alpha)) * 1.5);
  // A selection across the return maps to the retained text exactly.
  const range = await page.evaluate((at) => {
    window.editing!.placeSelection({ ordinal: at, start: 3, end: 8 });
    return window.viewer.selectionTarget(getSelection());
  }, inRun);
  expect(range).toMatchObject({ status: 'ready', range: { start: 3, end: 8, expectedText: 'ha\nBr' } });
  // Carets either side of it map back, and what is typed there sits at the
  // offset the core counts (5 before the return, 6 after it).
  const round = await page.evaluate((at) => [5, 6].map((offset) => {
    window.editing!.placeCaret({ ordinal: at, offset });
    return window.editing!.caret()!.offset;
  }), inRun);
  expect(round).toEqual([5, 6]);
  await page.evaluate((at) => window.editing!.placeCaret({ ordinal: at, offset: 5 }), inRun);
  await page.keyboard.type('X');
  await page.evaluate((at) => window.editing!.placeCaret({ ordinal: at, offset: 7 }), inRun);
  await page.keyboard.type('Y');
  await page.evaluate((at) => window.editing!.placeCaret({ ordinal: at, offset: 5 }), ownRun);
  await page.keyboard.type('Z');
  expect(await dirty(page)).toEqual([
    { ordinal: inRun, text: 'AlphaX\nYBravo' },
    { ordinal: ownRun, text: 'One\nTZwoThree' },
  ]);
});

test('Backspace at the start joins onto the paragraph above; mid-paragraph it is just a delete', async ({ page }) => {
  await open(page);
  const before = await page.locator('article p[data-docx-ordinal]').count();
  await page.evaluate(() => {
    const node = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
      .find((candidate) => candidate.textContent === 'Bulleted gamma')!;
    window.editing!.placeCaret({ ordinal: Number(node.dataset.docxOrdinal), offset: 0 });
  });
  await page.keyboard.press('Backspace');
  const events = await structural(page);
  expect(events).toHaveLength(1);
  expect(events[0]).toMatchObject({ type: 'join', text: 'Bulleted gamma', aboveText: 'Bulleted beta' });
  expect(await page.locator('article p[data-docx-ordinal]').count()).toBe(before - 1);
  await expect(paragraph(page, 'Bulleted betaBulleted gamma')).toHaveCount(1);
  // The caret sits at the seam, so typing continues there.
  await page.keyboard.type('|');
  await expect(paragraph(page, 'Bulleted beta|Bulleted gamma')).toHaveCount(1);
  await page.keyboard.press('Backspace');
  expect(await structural(page)).toHaveLength(1);
});

test('a deferred structural key leaves the pages alone for the host to re-render', async ({ page }) => {
  await open(page);
  await page.evaluate(() => { window.structure = 'deferred'; });
  const before = await page.locator('article p[data-docx-ordinal]').count();
  await caretToEnd(page, 'Bulleted beta');
  await page.keyboard.press('Enter');
  expect(await structural(page)).toHaveLength(1);
  expect(await page.locator('article p[data-docx-ordinal]').count()).toBe(before);
});

/** Select from `offset` scalars into the paragraph reading `from` to `to`
 * scalars into the one reading `until`, and focus the page. */
async function selectAcross(page: Page, from: string, offset: number, until: string, to: number) {
  await page.evaluate(([from, offset, until, to]) => {
    const nodes = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'));
    const first = nodes.find((node) => node.textContent === from)!;
    const last = nodes.find((node) => node.textContent === until)!;
    const range = document.createRange();
    range.setStart(first.firstChild!.firstChild!, offset as number);
    range.setEnd(last.firstChild!.firstChild!, to as number);
    const selection = getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    document.querySelector<HTMLElement>('#document')!.focus();
  }, [from, offset, until, to] as const);
}

test('typing over a selection across paragraphs asks for one span and joins them in the page', async ({ page }) => {
  await open(page);
  const before = await page.locator('article p[data-docx-ordinal]').count();
  const alpha = Number(await paragraph(page, 'Bulleted alpha').getAttribute('data-docx-ordinal'));
  const closing = await paragraph(page, 'Numbered one').getAttribute('data-docx-ordinal');
  await selectAcross(page, 'Bulleted alpha', 3, 'Bulleted gamma', 4);
  await page.keyboard.type('x');
  const events = await structural(page);
  expect(events).toEqual([{
    type: 'span', start: { ordinal: alpha, offset: 3 }, end: { ordinal: alpha + 2, offset: 4 },
    selectedText: 'leted alpha\nBulleted beta\nBull', text: 'x', continues: false,
  }]);
  expect(await page.locator('article p[data-docx-ordinal]').count()).toBe(before - 2);
  await expect(paragraph(page, 'Bulxeted gamma')).toHaveCount(1);
  // The page already reads as the saved file will; later paragraphs moved up.
  expect(await dirty(page)).toEqual([]);
  expect(Number(await paragraph(page, 'Numbered one').getAttribute('data-docx-ordinal'))).toBe(Number(closing) - 2);
  // The caret follows the typed text.
  await page.keyboard.type('|');
  await expect(paragraph(page, 'Bulx|eted gamma')).toHaveCount(1);
  expect(await dirty(page)).toEqual([{ ordinal: alpha, text: 'Bulx|eted gamma' }]);
});

test('deleting across paragraphs asks for an empty span and joins them in the page', async ({ page }) => {
  await open(page);
  await selectAcross(page, 'Bulleted beta', 8, 'Bulleted gamma', 8);
  await page.keyboard.press('Backspace');
  expect((await structural(page)).at(-1)).toMatchObject({ type: 'span', selectedText: ' beta\nBulleted', text: '' });
  await expect(paragraph(page, 'Bulleted gamma')).toHaveCount(1);
  expect(await page.locator('article p[data-docx-editable]', { hasText: /^Bulleted$/ })).toHaveCount(0);
  await expect(page.locator('article p[data-docx-editable]', { hasText: /^Bulleted gamma$/ })).toHaveCount(1);
});

test('deferred (tracked), a span keeps the paragraphs as the saved file does, and typed text goes where the file puts it', async ({ page }) => {
  await open(page);
  // Deferred (tracked): the file keeps both paragraphs and their text.
  await page.evaluate(() => { window.structure = 'deferred'; });
  const snapshot = () => page.evaluate(() => document.querySelector('#document')!.textContent);
  const original = await snapshot();
  const one = Number(await paragraph(page, 'Numbered one').getAttribute('data-docx-ordinal'));
  await selectAcross(page, 'Numbered one', 3, 'Numbered two', 3);
  await page.keyboard.press('Backspace');
  expect((await structural(page)).at(-1)).toMatchObject({ type: 'span', text: '', selectedText: 'bered one\nNum' });
  expect(await snapshot()).toBe(original);
  expect(await page.evaluate(() => window.editing!.caret())).toEqual({ ordinal: one, offset: 3 });

  // Typed, the text goes where the tracked file puts it — after the last
  // paragraph's selected head — and the caret follows, so the page reads as
  // the saved model and the host's adopt accepts it.
  await selectAcross(page, 'Numbered one', 3, 'Numbered two', 3);
  await page.keyboard.type('y');
  expect((await structural(page)).at(-1)).toMatchObject({ type: 'span', text: 'y', selectedText: 'bered one\nNum' });
  expect(await snapshot()).toBe(original.replace('Numbered two', 'Numybered two'));
  expect(await dirty(page)).toEqual([]);
  expect(await page.evaluate(() => window.editing!.caret())).toEqual({ ordinal: one + 1, offset: 4 });
  const adopted = await page.evaluate((ordinal) => {
    const paragraphs = structuredClone(window.descriptor.paragraphs);
    const last = paragraphs.find((candidate) => candidate.ordinal === ordinal)!;
    last.runs = [{ ...last.runs[0], text: 'Numybered two' }];
    return window.viewer.adoptParagraphs(paragraphs);
  }, one + 1);
  expect(adopted).toBe(true);
  // Typing on lands after it, in order, in that paragraph.
  await page.keyboard.type('z!');
  expect(await dirty(page)).toEqual([{ ordinal: one + 1, text: 'Numyz!bered two' }]);
});

test('a multi-line paste over paragraphs replaces the span with its first line and splits for the rest', async ({ page }) => {
  await open(page);
  await selectAcross(page, 'Bulleted alpha', 9, 'Bulleted beta', 9);
  await page.evaluate(() => {
    const data = new DataTransfer();
    data.setData('text/plain', 'one\ntwo\n');
    document.querySelector('#document')!.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
  });
  const events = await structural(page);
  expect(events[0]).toMatchObject({ type: 'span', selectedText: 'alpha\nBulleted ', text: 'one', continues: true });
  expect(events.slice(1).map((event) => event.type)).toEqual(['split']);
  await expect(paragraph(page, 'Bulleted one')).toHaveCount(1);
  await expect(page.locator('article p[data-docx-editable]', { hasText: /^twobeta$/ })).toHaveCount(1);
});

test('a span that crosses a table, a text box or a picture is refused by name before the page moves', async ({ page }) => {
  await open(page);
  const snapshot = () => page.evaluate(() => document.querySelector('#document')!.textContent);
  const original = await snapshot();
  const reason = async () => String((await structural(page)).filter((event) => event.type === 'blocked').at(-1)?.reason);
  // "2. Figures" and "Figure 1: quarterly figures" have a table between them.
  await selectAcross(page, '2. Figures', 2, 'Figure 1: quarterly figures', 3);
  await page.keyboard.type('x');
  expect(await reason()).toContain('crosses a table, a text box, a page break or the end of a page');
  // A selection ending in a paragraph the page cannot edit.
  await page.evaluate(() => {
    const paragraphs = Array.from(document.querySelectorAll<HTMLElement>('article p'));
    const first = paragraphs.find((node) => node.textContent === 'Bookmarked terms paragraph.')!;
    // Drawn across the page break it holds, so on two pages: read-only.
    const last = paragraphs.find((node) => node.textContent?.startsWith('Second page starts'))!;
    const range = document.createRange();
    range.setStart(document.createTreeWalker(first, NodeFilter.SHOW_TEXT).nextNode()!, 3);
    range.setEnd(last, 1);
    getSelection()!.removeAllRanges();
    getSelection()!.addRange(range);
  });
  await page.keyboard.press('Backspace');
  expect(await reason()).toContain('reaches text that cannot be edited here');
  expect(await snapshot()).toBe(original);
  // Two paragraphs of one table cell (Enter made them): the core joins body
  // paragraphs only, so the page refuses before asking.
  await caretToEnd(page, 'Q1 2026');
  await page.evaluate(() => {
    const node = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]')).find((candidate) => candidate.textContent === 'Q1 2026')!;
    window.editing!.placeCaret({ ordinal: Number(node.dataset.docxOrdinal), offset: 2 });
  });
  await page.keyboard.press('Enter');
  await selectAcross(page, 'Q1', 1, ' 2026', 2);
  await page.keyboard.type('x');
  expect(await reason()).toContain('Paragraphs in a table cell, a text box, a header or a footer cannot be joined');
  await expect(paragraph(page, ' 2026')).toHaveCount(1);
  expect((await structural(page)).some((event) => event.type === 'span')).toBe(false);
});

test('what no retained operation can express is refused before the page moves', async ({ page }) => {
  // A host without span replacement keeps the one-paragraph rule.
  await open(page, 'report.docx', '&nospan');
  const snapshot = () => page.evaluate(() => document.querySelector('#document')!.textContent);
  const original = await snapshot();
  // A selection across two paragraphs.
  await page.evaluate(() => {
    const nodes = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'));
    const first = nodes.find((node) => node.textContent === 'Bulleted alpha')!;
    const second = nodes.find((node) => node.textContent === 'Bulleted gamma')!;
    const range = document.createRange();
    range.setStart(first.firstChild!.firstChild!, 3);
    range.setEnd(second.firstChild!.firstChild!, 4);
    const selection = getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    document.querySelector<HTMLElement>('#document')!.focus();
  });
  await page.keyboard.type('x');
  await page.keyboard.press('Backspace');
  expect(await snapshot()).toBe(original);
  const blocked = (await structural(page)).filter((event) => event.type === 'blocked');
  expect(blocked.length).toBeGreaterThan(0);
  expect(String(blocked[0].reason)).toContain('one paragraph');
  // A paragraph the renderer shows differently from the model is read-only:
  // docx-preview draws no paragraph-level PAGE field, so the footer reads
  // "Page " where the file reads "Page 1".
  await expect(page.locator('footer p[data-docx-ordinal]').first()).toHaveAttribute('contenteditable', 'false');
  await expect(page.locator('footer p[data-docx-editable]')).toHaveCount(0);
});

// The browser types nothing into read-only text and fires no input there, so
// without an answer in `keydown` a key typed in such a paragraph is lost in
// silence. page-break.docx is report.docx after Ctrl+Enter in "Bookmarked
// terms paragraph.", as a host shows it once the pages are laid out again.
test('a key typed into a read-only paragraph is answered with why, and types nothing', async ({ page }) => {
  await open(page, 'page-break.docx');
  const snapshot = () => page.evaluate(() => document.querySelector('#document')!.textContent);
  const original = await snapshot();
  const ordinal = await page.evaluate(() => window.descriptor.paragraphs.find((candidate) => candidate.text === 'Bookmarked\n terms paragraph.')!.ordinal);
  const copies = page.locator(`article p[data-docx-ordinal="${ordinal}"]`);
  await expect(copies).toHaveText(['Bookmarked', ' terms paragraph.']);
  await expect(copies.and(page.locator('[data-docx-editable]'))).toHaveCount(0);
  const across = 'This paragraph runs across two pages, so it is read-only on the page.';
  // Where a host puts the caret back after a re-render (it must survive the
  // focus moving to the page), and a click on the copy on the next page,
  // where the user goes on typing.
  const carets = [
    async () => {
      await page.locator('#dispose').focus();
      expect(await page.evaluate((at) => window.editing!.placeCaret({ ordinal: at, offset: 6 }), ordinal)).toBe(true);
    },
    () => copies.nth(1).click(),
  ];
  for (const caret of carets) {
    await page.evaluate(() => { window.editEvents.length = 0; });
    await caret();
    // A modifier or a copy is not typing: nothing is said.
    await page.keyboard.press('Shift');
    await page.keyboard.press('Control+c');
    expect(await structural(page)).toEqual([]);
    for (const key of ['x', 'Enter', 'Backspace', 'Delete', 'Control+Enter']) await page.keyboard.press(key);
    await paste(page, 'y');
    expect(await blockedReasons(page)).toEqual(Array(6).fill(across));
  }
  // Option+character types on macOS; elsewhere Alt+letter is a menu
  // accelerator, left alone.
  for (const [platform, said] of [['MacIntel', [across]], ['Win32', []]] as const) {
    await page.evaluate((name) => {
      window.editEvents.length = 0;
      Object.defineProperty(navigator, 'platform', { value: name, configurable: true });
    }, platform);
    await page.keyboard.press('Alt+x');
    expect(await blockedReasons(page)).toEqual(said);
  }
  // The page keeps focus with no caret on it: the browser has nowhere to
  // type, so that is said too.
  await page.evaluate(() => { window.editEvents.length = 0; getSelection()!.removeAllRanges(); });
  expect(await page.evaluate(() => (document.activeElement as HTMLElement | null)?.isContentEditable)).toBe(true);
  await page.keyboard.press('x');
  expect(await blockedReasons(page)).toEqual(['Place the caret in a paragraph to type.']);
  expect(await snapshot()).toBe(original);
  expect(await dirty(page)).toEqual([]);
  expect((await structural(page)).filter((event) => event.type !== 'blocked')).toEqual([]);
  // Each read-only paragraph says its own reason: the footer reads its PAGE
  // field, which the page does not draw as text.
  await open(page);
  const footer = Number(await page.locator('footer p[data-docx-ordinal]').first().getAttribute('data-docx-ordinal'));
  await page.evaluate((at) => { window.editEvents.length = 0; window.editing!.placeCaret({ ordinal: at, offset: 0 }); }, footer);
  await page.keyboard.type('x');
  expect(await blockedReasons(page)).toEqual([expect.stringContaining('does not show as text, such as a field')]);
});

test('a multi-line paste becomes paragraphs, each asked for as a split', async ({ page }) => {
  await open(page);
  await caretToEnd(page, 'Bulleted gamma');
  // The event a real paste fires, without depending on the OS clipboard.
  // Rich content is offered too: only the plain text may be used.
  await page.evaluate(() => {
    const data = new DataTransfer();
    data.setData('text/plain', ' one\ntwo\nthree\n');
    data.setData('text/html', '<h1>one</h1><script>window.pwned = true</script>');
    document.querySelector('#document')!.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
  });
  expect(await page.evaluate(() => document.querySelector('#document h1'))).toBeNull();
  const splits = (await structural(page)).filter((event) => event.type === 'split');
  expect(splits).toHaveLength(2);
  await expect(paragraph(page, 'Bulleted gamma one')).toHaveCount(1);
  await expect(page.locator('article p[data-docx-editable]', { hasText: /^two$/ })).toHaveCount(1);
  await expect(page.locator('article p[data-docx-editable]', { hasText: /^three$/ })).toHaveCount(1);
});

test('rebinding to a fresh descriptor accepts typed paragraphs and rejects a wrong map', async ({ page }) => {
  await open(page);
  await caretToEnd(page, 'Bulleted beta');
  await page.keyboard.type('!');
  const result = await page.evaluate(() => {
    const paragraphs = structuredClone(window.descriptor.paragraphs);
    const target = paragraphs.find((candidate) => candidate.text === 'Bulleted beta')!;
    // What the core would report after committing the typing.
    target.runs = [{ ...target.runs[0], text: 'Bulleted beta!' }];
    target.anchor = { ...target.anchor, paragraphId: 'gw-after-the-edit' };
    const adopted = window.viewer.adoptParagraphs(paragraphs);
    const clean = window.editing!.captureDirty();
    const stamped = document.querySelector<HTMLElement>(`article p[data-docx-ordinal="${target.ordinal}"]`)!.dataset.docxParagraphId;
    // A model that disagrees about a paragraph nobody touched is a wrong map.
    const wrong = structuredClone(paragraphs);
    const other = wrong.find((candidate) => candidate.text === 'Bulleted alpha')!;
    other.runs = [{ ...other.runs[0], text: 'Something else entirely' }];
    return { adopted, clean, stamped, wrongAdopted: window.viewer.adoptParagraphs(wrong) };
  });
  expect(result).toEqual({ adopted: true, clean: [], stamped: 'gw-after-the-edit', wrongAdopted: false });
});

test('typing undone while its save is on the way is rebound as a change of its own, not a wrong map', async ({ page }) => {
  await open(page);
  await caretToEnd(page, 'Bulleted beta');
  await page.keyboard.type('!');
  const ordinal = await page.evaluate(() => window.editing!.captureDirty()![0].ordinal);
  // The save of "!" is on its way when the page goes back to how it read.
  await page.keyboard.press('Backspace');
  const result = await page.evaluate(() => {
    const paragraphs = structuredClone(window.descriptor.paragraphs);
    const target = paragraphs.find((candidate) => candidate.text === 'Bulleted beta')!;
    target.runs = [{ ...target.runs[0], text: 'Bulleted beta!' }];
    return { adopted: window.viewer.adoptParagraphs(paragraphs), dirty: window.editing!.captureDirty() };
  });
  expect(result).toEqual({ adopted: true, dirty: [{ ordinal, text: 'Bulleted beta' }] });
});

test('typing undone while its save is on the way still rejects a model that is not that save', async ({ page }) => {
  await open(page);
  await caretToEnd(page, 'Bulleted beta');
  await page.keyboard.type('!');
  await page.evaluate(() => window.editing!.captureDirty());
  await page.keyboard.press('Backspace');
  const adopted = await page.evaluate(() => {
    const paragraphs = structuredClone(window.descriptor.paragraphs);
    // The ordinal names another paragraph's text, not "Bulleted beta!".
    const target = paragraphs.find((candidate) => candidate.text === 'Bulleted beta')!;
    target.runs = [{ ...target.runs[0], text: 'Something else entirely' }];
    return window.viewer.adoptParagraphs(paragraphs);
  });
  expect(adopted).toBe(false);
});

test('a tracked deletion undone while its save is on the way is not taken for a wrong map', async ({ page }) => {
  await open(page);
  await caretToEnd(page, 'Bulleted beta');
  await page.keyboard.press('Backspace');
  await page.evaluate(() => window.editing!.captureDirty());
  await page.keyboard.type('a');
  const adopted = await page.evaluate(() => {
    const paragraphs = structuredClone(window.descriptor.paragraphs);
    // The tracked save keeps the deleted "a" in the model's text.
    const target = paragraphs.find((candidate) => candidate.text === 'Bulleted beta')!;
    target.runs = [
      { ...target.runs[0], text: 'Bulleted bet' },
      { ...target.runs[0], text: 'a', change: { kind: 'deleted', author: 'GlassWork', date: null } },
    ];
    return window.viewer.adoptParagraphs(paragraphs);
  });
  expect(adopted).toBe(true);
});

// A picture is not text: the text diff cannot see one go, so a removal the
// page showed would never reach the file. drawings.docx's paragraph 3 is
// typable text anchoring a floating picture.
test('a picture in a typed paragraph is never selected by a click, deleted or typed over', async ({ page }) => {
  await open(page, 'drawings.docx');
  const anchor = page.locator('article p[data-docx-ordinal="3"]');
  await expect(anchor).toHaveAttribute('data-docx-editable', 'true');
  const text = await anchor.textContent();
  const kept = async () => {
    await expect(anchor.locator('img')).toHaveCount(1);
    expect(await anchor.textContent()).toBe(text);
    expect(await dirty(page)).toEqual([]);
  };
  // A click leaves a caret that names the paragraph, never a selection of the picture.
  await anchor.locator('img').click();
  expect(await page.evaluate(() => ({
    picture: getSelection()!.getRangeAt(0).cloneContents().querySelector('img') !== null,
    named: window.viewer.paragraphsInSelection(getSelection()).map((paragraph) => paragraph.ordinal),
  }))).toEqual({ picture: false, named: [3] });
  // However a selection came to take the picture in, Delete, Backspace,
  // typing and paste over it are refused before the page moves.
  const select = (whole: boolean) => page.evaluate((whole) => {
    const node = document.querySelector<HTMLElement>('article p[data-docx-ordinal="3"]')!;
    const range = document.createRange();
    if (whole) range.selectNodeContents(node);
    else range.selectNode(node.querySelector('img')!);
    getSelection()!.removeAllRanges();
    getSelection()!.addRange(range);
    document.querySelector<HTMLElement>('#document')!.focus();
  }, whole);
  for (const whole of [true, false]) {
    // A selection of the picture alone is refused at keydown too: WebKit
    // otherwise treats Backspace in that non-editable run as navigation.
    for (const key of ['Delete', 'Backspace', 'Z']) {
      await select(whole);
      await page.keyboard.press(key);
      await kept();
    }
    await select(whole);
    await page.evaluate(() => {
      const data = new DataTransfer();
      data.setData('text/plain', 'pasted');
      document.querySelector('#document')!.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
    });
    await kept();
  }
  // A caret right before the picture: the browser reports Delete as a
  // range over it. Right after it, Backspace.
  for (const [key, side] of [['Delete', 'before'], ['Backspace', 'after']] as const) {
    await page.evaluate((side) => {
      const object = document.querySelector('article p[data-docx-ordinal="3"] .glassdocx-picture')!;
      const range = document.createRange();
      if (side === 'before') range.setStartBefore(object);
      else range.setStartAfter(object);
      getSelection()!.removeAllRanges();
      getSelection()!.addRange(range);
      document.querySelector<HTMLElement>('#document')!.focus();
    }, side);
    await page.keyboard.press(key);
    await kept();
  }
  const reasons = (await structural(page)).filter((event) => event.type === 'blocked').map((event) => String(event.reason));
  expect(reasons.filter((reason) => reason.includes('picture'))).toHaveLength(10);
});

/** A collapsed caret right before or right after the first inline object
 *  (`selector`) of an editable paragraph. */
async function caretBeside(page: Page, selector: string, side: 'before' | 'after') {
  await page.evaluate(([selector, side]) => {
    const object = document.querySelector(`article p[data-docx-editable] ${selector}`)!;
    const range = document.createRange();
    if (side === 'before') range.setStartBefore(object);
    else range.setStartAfter(object);
    getSelection()!.removeAllRanges();
    getSelection()!.addRange(range);
    document.querySelector<HTMLElement>('#document')!.focus();
  }, [selector, side] as const);
}
const blockedReasons = async (page: Page) => (await structural(page)).filter((event) => event.type === 'blocked').map((event) => String(event.reason));

// report.docx's "Footnoted claim." ends in a footnote mark, which is no text
// to the core: the paragraph is typable, the mark is kept, and what is typed
// on either side of it is reported by the segment it went into, one segment
// per capture, so the host can say which side (`after_objects`).
test('a paragraph with a footnote mark is typable on either side of it, and the mark is kept', async ({ page }) => {
  await open(page);
  const claim = page.locator('article p[data-docx-editable]', { hasText: 'Footnoted claim.' });
  await expect(claim).toHaveCount(1);
  await expect(claim.locator('.glassdocx-note-mark')).toHaveAttribute('contenteditable', 'false');
  const ordinal = Number(await claim.getAttribute('data-docx-ordinal'));
  await caretBeside(page, '.glassdocx-note-mark', 'after');
  await page.keyboard.type(' More.');
  // Typing on the other side of the mark takes what was typed first.
  await caretBeside(page, '.glassdocx-note-mark', 'before');
  await page.keyboard.type('!');
  expect((await structural(page)).filter((event) => event.type === 'capture')).toEqual([{
    type: 'capture',
    dirty: [{ ordinal, text: 'Footnoted claim. More.', segments: ['Footnoted claim.', ' More.'], segment: 1 }],
  }]);
  expect(await dirty(page)).toEqual([{ ordinal, text: 'Footnoted claim.! More.', segments: ['Footnoted claim.!', ' More.'], segment: 0 }]);
  // The renderer numbers the mark itself; it is kept, between the two.
  expect(await claim.textContent()).toBe('Footnoted claim.!1 More.');
  // Backspace right after the mark, or Delete right before it, would take
  // it; a selection across it too.
  await caretBeside(page, '.glassdocx-note-mark', 'after');
  await page.keyboard.press('Backspace');
  await caretBeside(page, '.glassdocx-note-mark', 'before');
  await page.keyboard.press('Delete');
  await page.evaluate((at) => window.editing!.placeSelection({ ordinal: at, start: 10, end: 19 }), ordinal);
  await page.keyboard.type('x');
  expect(await blockedReasons(page)).toEqual(Array(3).fill('A note mark cannot be deleted or typed over here.'));
  expect(await claim.textContent()).toBe('Footnoted claim.!1 More.');
  // Enter right before the mark would carry it into the new paragraph,
  // where the core keeps it with the text before it; a page break beside
  // it would land on that side too.
  await caretBeside(page, '.glassdocx-note-mark', 'before');
  await page.keyboard.press('Enter');
  await page.keyboard.press('Control+Enter');
  expect((await blockedReasons(page)).slice(3)).toEqual([
    'Place the caret after the note mark or picture to start a new paragraph there.',
    'Move the caret off the note mark or picture to break the page there.',
  ]);
  // Right after it, Enter splits there, the mark staying above.
  await caretBeside(page, '.glassdocx-note-mark', 'after');
  await page.keyboard.press('Enter');
  expect((await structural(page)).at(-1)).toMatchObject({ type: 'split', ordinal, offset: 17 });
  await expect(page.locator(`article p[data-docx-ordinal="${ordinal}"] .glassdocx-note-mark`)).toHaveCount(1);
  await expect(page.locator(`article p[data-docx-ordinal="${ordinal + 1}"]`)).toHaveText(' More.');
});

// The browser's undo takes back one change wherever it was: after a save of
// typing on both sides of a mark, two undos change both sides. What the
// first one leaves is captured before the second runs, from the keys and
// from the ribbon's button (`historyStep`, whose `execCommand` fires no
// `beforeinput`) alike.
test('each browser undo beside a note mark captures what the one before it left, from the keys or the ribbon', async ({ page }) => {
  for (const undo of [
    () => page.keyboard.press('ControlOrMeta+z'),
    () => page.evaluate(() => window.editing!.historyStep('undo')),
  ]) {
    await open(page);
    const claim = page.locator('article p[data-docx-editable]', { hasText: 'Footnoted claim.' });
    const ordinal = Number(await claim.getAttribute('data-docx-ordinal'));
    await caretBeside(page, '.glassdocx-note-mark', 'after');
    await page.keyboard.type(' More.');
    await caretBeside(page, '.glassdocx-note-mark', 'before');
    await page.keyboard.type('!');
    // The host saves both sides and adopts the saved model.
    expect(await dirty(page)).toEqual([{ ordinal, text: 'Footnoted claim.! More.', segments: ['Footnoted claim.!', ' More.'], segment: 0 }]);
    expect(await page.evaluate((at) => {
      const paragraphs = structuredClone(window.descriptor.paragraphs);
      const saved = paragraphs.find((candidate) => candidate.ordinal === at)!;
      saved.runs = [{ ...saved.runs[0], text: 'Footnoted claim.! More.' }];
      return window.viewer.adoptParagraphs(paragraphs);
    }, ordinal)).toBe(true);
    await undo();
    // WebKit can undo both native edits in one gesture, emitting two
    // input events; Chromium uses two gestures. Assert both intermediate
    // captures below, without asking an empty browser stack to undo again.
    if (await claim.textContent() !== 'Footnoted claim.1') await undo();
    expect(await claim.textContent()).toBe('Footnoted claim.1');
    // One capture before "!" (typing on the other side), one before the
    // second undo; none before the first, which had nothing to take.
    const captures = (await structural(page)).filter((event) => event.type === 'capture').map((event) => event.dirty);
    expect(captures).toEqual([1, 0].map((segment) => [{ ordinal, text: 'Footnoted claim. More.', segments: ['Footnoted claim.', ' More.'], segment }]));
    expect(await dirty(page)).toEqual([{ ordinal, text: 'Footnoted claim.', segments: ['Footnoted claim.', ''], segment: 1 }]);
    expect((await structural(page)).filter((event) => event.type === 'desync')).toEqual([]);
  }
});

// contained-note-marks.docx: the core splits between a paragraph's top-level
// children and moves a tracked insertion or link that holds text past the
// caret to the new paragraph whole. Enter right after a mark opening one is
// refused by name; right after a mark closing one, it splits.
test('Enter right after a note mark that opens a tracked insertion or link going on past it is refused by name', async ({ page }) => {
  await open(page, 'contained-note-marks.docx');
  const enterAfterMark = async (text: string) => {
    await page.evaluate((text) => {
      const node = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
        .find((candidate) => candidate.textContent?.startsWith(text))!;
      const range = document.createRange();
      range.setStartAfter(node.querySelector('.glassdocx-note-mark')!);
      getSelection()!.removeAllRanges();
      getSelection()!.addRange(range);
      document.querySelector<HTMLElement>('#document')!.focus();
    }, text);
    await page.keyboard.press('Enter');
  };
  for (const [text, container] of [['Tracked claim.', 'ins'], ['Linked claim.', 'a']] as const) {
    await expect(paragraph(page, text).locator(`${container} .glassdocx-note-mark`)).toHaveCount(1);
    await enterAfterMark(text);
  }
  expect(await structural(page)).toEqual(Array(2).fill({
    type: 'blocked',
    reason: 'The note mark or picture before the caret shares a tracked change or link with the text after it. Start the new paragraph outside that.',
  }));
  await expect(page.locator('article p', { hasText: 'Typed in the same revision.' })).toHaveCount(1);
  await expect(paragraph(page, 'Tracked claim.')).toContainText('Typed in the same revision.');
  const closing = await ordinalOf(page, 'Inserted claim.');
  await expect(paragraph(page, 'Inserted claim.').locator('ins .glassdocx-note-mark')).toHaveCount(1);
  await enterAfterMark('Inserted claim.');
  expect((await structural(page)).at(-1)).toEqual({ type: 'split', ordinal: closing, offset: 15, text: 'Inserted claim. Plain text after it.' });
  await expect(page.locator(`article p[data-docx-ordinal="${closing}"] .glassdocx-note-mark`)).toHaveCount(1);
});

// drawings.docx's paragraph 3 starts with the run of a floating picture.
test('typing before a picture and after it is reported by the segment it went into', async ({ page }) => {
  await open(page, 'drawings.docx');
  const text = await page.evaluate(() => window.descriptor.paragraphs[3].text);
  await caretBeside(page, '.glassdocx-picture', 'before');
  await page.keyboard.type('A');
  expect(await dirty(page)).toEqual([{ ordinal: 3, text: `A${text}`, segments: ['A', text], segment: 0 }]);
  await caretBeside(page, '.glassdocx-picture', 'after');
  await page.keyboard.type('B');
  expect(await dirty(page)).toEqual([{ ordinal: 3, text: `AB${text}`, segments: ['A', `B${text}`], segment: 1 }]);
});

test('a host that cannot capture keeps a paragraph with a note mark or picture read-only', async ({ page }) => {
  await open(page, 'report.docx', '&nocapture');
  await expect(page.locator('article p', { hasText: 'Footnoted claim.' })).toHaveAttribute('contenteditable', 'false');
  await open(page, 'drawings.docx', '&nocapture');
  await expect(page.locator('article p[data-docx-ordinal="3"]')).toHaveAttribute('contenteditable', 'false');
});

// A header is drawn on every page from one part, and every page's copy is
// typed in: the first one typed in holds the part until the pages are laid
// out again, and the others say why they take no key meanwhile.
test('every copy of a header paragraph is typable, and typing in page 2\'s holds the part there', async ({ page }) => {
  await open(page);
  const copies = page.locator('header p[data-docx-ordinal]');
  const count = await copies.count();
  expect(count).toBeGreaterThan(1);
  for (let index = 0; index < count; index += 1) await expect(copies.nth(index)).toHaveAttribute('data-docx-editable', 'true');
  const { ordinal, header } = await headerParagraph(page);
  await copies.nth(1).click();
  await page.evaluate(([at, text]) => window.editing!.placeCaret({ ordinal: at as number, offset: Array.from(text as string).length, page: 2 }), [ordinal, header] as const);
  await page.keyboard.type(' draft');
  await expect(copies.nth(1)).toHaveText(`${header} draft`);
  await expect(copies.nth(0)).toHaveText(header);
  expect(await dirty(page)).toEqual([{ ordinal, text: `${header} draft` }]);
  // Page 1's copy is held: read-only, and a key there says why.
  await expect(copies.nth(0)).toHaveAttribute('contenteditable', 'false');
  await expect(copies.nth(0)).not.toHaveAttribute('data-docx-editable');
  // Enter splits it as it does a body paragraph, on page 2; a page break,
  // which the core writes in body text only, is refused by name.
  await page.keyboard.press('Enter');
  expect((await structural(page)).at(-1)).toMatchObject({ type: 'split', ordinal });
  expect(await caretPage(page)).toBe('2');
  await page.keyboard.press('Control+Enter');
  expect((await blockedReasons(page)).at(-1)).toContain('not in a table cell, a text box, a header or a footer');
  await page.evaluate((at) => { window.editEvents.length = 0; window.editing!.placeCaret({ ordinal: at, offset: 0, page: 1 }); }, ordinal);
  expect(await caretPage(page)).toBe('1');
  await page.keyboard.type('x');
  expect(await blockedReasons(page)).toEqual(['This header or footer is being edited on another page; this copy shows the change once the pages are laid out again.']);
  await expect(copies.nth(0)).toHaveText(header);
  // A read-only paragraph (report.docx's footer) takes no focus: a
  // selection placed there focuses the page.
  await page.locator('#dispose').focus();
  const footer = Number(await page.locator('footer p[data-docx-ordinal]').first().getAttribute('data-docx-ordinal'));
  expect(await page.evaluate((at) => window.editing!.placeSelection({ ordinal: at, start: 0, end: 0 }), footer)).toBe(true);
  expect(await focusedInPage(page)).toBe(true);
});

// blank-header.docx: a new, empty header as the core creates one. It draws
// no line of its own, so it is given one for the caret; blank-running-header.docx
// draws an emptied header on three pages, and each copy is given one.
test('an empty header paragraph takes a caret and typed text on any page; the body\'s empty paragraphs are as they were', async ({ page }) => {
  await open(page, 'blank-header.docx');
  const copies = page.locator('header p[data-docx-ordinal]');
  await expect(copies.first()).toHaveAttribute('data-docx-editable', 'true');
  await expect(copies.first().locator('[data-docx-placeholder]')).toHaveCount(1);
  await expect(page.locator('article [data-docx-placeholder]')).toHaveCount(0);
  const ordinal = Number(await copies.first().getAttribute('data-docx-ordinal'));
  await page.evaluate((at) => window.editing!.placeCaret({ ordinal: at, offset: 0 }), ordinal);
  await page.keyboard.type('Acme');
  expect(await dirty(page)).toEqual([{ ordinal, text: 'Acme' }]);

  await open(page, 'blank-running-header.docx');
  await expect(copies).toHaveCount(3);
  for (let index = 0; index < 3; index += 1) {
    await expect(copies.nth(index)).toHaveAttribute('data-docx-editable', 'true');
    await expect(copies.nth(index).locator('[data-docx-placeholder]')).toHaveCount(1);
  }
  const blank = Number(await copies.last().getAttribute('data-docx-ordinal'));
  await page.evaluate((at) => window.editing!.placeCaret({ ordinal: at, offset: 0, page: 3 }), blank);
  await page.keyboard.type('Acme');
  await expect(copies.last()).toHaveText('Acme');
  expect(await dirty(page)).toEqual([{ ordinal: blank, text: 'Acme' }]);
  for (let index = 0; index < 2; index += 1) {
    await expect(copies.nth(index)).toHaveAttribute('contenteditable', 'false');
    await expect(copies.nth(index)).toHaveText('');
  }
});

test('a held header lets its other copies be typed in again once its typing is taken back before any capture', async ({ page }) => {
  await open(page);
  const copies = page.locator('header p[data-docx-ordinal]');
  const { ordinal, header } = await headerParagraph(page);
  const atEnd = () => page.evaluate(([at, text]) => window.editing!.placeCaret({ ordinal: at as number, offset: Array.from(text as string).length, page: 2 }), [ordinal, header] as const);
  await atEnd();
  await page.keyboard.type('x');
  await expect(copies.nth(0)).toHaveAttribute('contenteditable', 'false');
  // Deleted back before a save took it: no save of the part is coming,
  // and so no re-render to release the other copies.
  await page.keyboard.press('Backspace');
  await expect(copies.nth(1)).toHaveText(header);
  await expect(copies.nth(0)).toHaveAttribute('data-docx-editable', 'true');
  expect(await dirty(page)).toEqual([]);
  // Captured, its save is on the way: the other copies wait for the
  // re-render it asks for, even once the typing is deleted back.
  await atEnd();
  await page.keyboard.type('y');
  expect(await dirty(page)).toEqual([{ ordinal, text: `${header}y` }]);
  await page.keyboard.press('Backspace');
  await expect(copies.nth(1)).toHaveText(header);
  await expect(copies.nth(0)).toHaveAttribute('contenteditable', 'false');
  await expect(copies.nth(0)).not.toHaveAttribute('data-docx-editable');
});

test('a save typed in a later copy is adopted without the other copies\' old text ever being captured', async ({ page }) => {
  await open(page);
  const copies = page.locator('header p[data-docx-ordinal]');
  const { ordinal, header } = await headerParagraph(page);
  await page.evaluate(([at, text]) => window.editing!.placeCaret({ ordinal: at as number, offset: Array.from(text as string).length, page: 2 }), [ordinal, header] as const);
  await page.keyboard.type(' draft');
  expect(await dirty(page)).toEqual([{ ordinal, text: `${header} draft` }]);
  // The model as the save left it; page 1's copy still draws the part before it.
  const adopted = await page.evaluate(([at, text]) => window.viewer.adoptParagraphs(window.descriptor.paragraphs.map((paragraph) => (paragraph.ordinal === at
    ? { ...paragraph, text: text as string, runs: [{ ...paragraph.runs[0], text: text as string }] }
    : paragraph))), [ordinal, `${header} draft`] as const);
  expect(adopted).toBe(true);
  expect(await page.evaluate(() => window.editing!.isDirty())).toBe(false);
  await expect(copies.nth(0)).toHaveText(header);
  await page.keyboard.type(' two');
  expect(await dirty(page)).toEqual([{ ordinal, text: `${header} draft two` }]);
  expect(await page.evaluate(() => window.editEvents.some((event) => event.type === 'desync'))).toBe(false);
});

test('a caret in a header names its page, and is put back in that page\'s copy', async ({ page }) => {
  await open(page);
  const { ordinal } = await headerParagraph(page);
  await page.evaluate((at) => window.editing!.placeCaret({ ordinal: at, offset: 3, page: 2 }), ordinal);
  expect(await caretPage(page)).toBe('2');
  expect(await page.evaluate(() => window.editing!.caret())).toEqual({ ordinal, offset: 3, page: 2 });
  const range = await page.evaluate(() => window.editing!.selection());
  expect(range).toEqual({ ordinal, start: 3, end: 3, page: 2 });
  await page.evaluate(() => { getSelection()!.removeAllRanges(); });
  expect(await page.evaluate((target) => window.editing!.placeSelection(target!), range)).toBe(true);
  expect(await caretPage(page)).toBe('2');
  expect(await page.evaluate(() => window.editing!.selection())).toEqual({ ordinal, start: 3, end: 3, page: 2 });
  // No page, or one that draws no copy: the first copy, as before.
  await page.evaluate((at) => window.editing!.placeCaret({ ordinal: at, offset: 3 }), ordinal);
  expect(await caretPage(page)).toBe('1');
  await page.evaluate((at) => window.editing!.placeCaret({ ordinal: at, offset: 3, page: 40 }), ordinal);
  expect(await caretPage(page)).toBe('1');
  // A body paragraph is drawn once: its caret names no page.
  await caretToEnd(page, 'Bulleted beta');
  expect(await page.evaluate(() => window.editing!.caret())).not.toHaveProperty('page');
});

// A host lays the pages out again once a header's save is in: a caret then
// in a copy the save held goes back there, where it takes typing again.
test('a caret in a held header copy is kept to put back, moved past the typing that copy does not show', async ({ page }) => {
  const held = (ordinal: number, start: number, end = start) => page.evaluate(([at, from, to]) => {
    window.editing!.placeSelection({ ordinal: at, start: from, end: to, page: 1 });
    return { selection: window.editing!.selection(), restore: window.editing!.selectionToRestore() };
  }, [ordinal, start, end] as const);
  await open(page);
  const copies = page.locator('header p[data-docx-ordinal]');
  const { ordinal, header } = await headerParagraph(page);
  const length = Array.from(header).length;
  await page.evaluate(([at, offset]) => window.editing!.placeCaret({ ordinal: at as number, offset: offset as number, page: 2 }), [ordinal, length] as const);
  // Where it can be typed in, it is `selection()`.
  expect(await page.evaluate(() => window.editing!.selectionToRestore())).toEqual({ ordinal, start: length, end: length, page: 2 });
  await page.keyboard.type(' draft');
  await expect(copies.nth(0)).toHaveAttribute('contenteditable', 'false');
  await expect(copies.nth(0)).toHaveText(header);
  // Page 1's held copy: its end is the typed text's end; before the typing,
  // it stays put.
  expect(await held(ordinal, length)).toEqual({ selection: null, restore: { ordinal, start: length + 6, end: length + 6, page: 1 } });
  expect(await held(ordinal, 3, length)).toEqual({ selection: null, restore: { ordinal, start: 3, end: length + 6, page: 1 } });
  // Typed before it, it moves along by what was typed.
  await open(page);
  await page.evaluate((at) => window.editing!.placeCaret({ ordinal: at, offset: 0, page: 2 }), ordinal);
  await page.keyboard.type('X');
  expect(await held(ordinal, 0)).toEqual({ selection: null, restore: { ordinal, start: 1, end: 1, page: 1 } });
  expect(await held(ordinal, 3)).toEqual({ selection: null, restore: { ordinal, start: 4, end: 4, page: 1 } });
  // A selection outside any paragraph is none.
  await page.evaluate(() => { getSelection()!.removeAllRanges(); });
  expect(await page.evaluate(() => window.editing!.selectionToRestore())).toBeNull();
});

// Holding the part switches the other copies' editing off as the first key
// arrives; removing a node there would end the browser's undo group.
test('the browser\'s undo takes back typing in a held copy in one step, and lets the part go', async ({ page }) => {
  await open(page);
  const copies = page.locator('header p[data-docx-ordinal]');
  const { ordinal, header } = await headerParagraph(page);
  await page.evaluate(([at, text]) => window.editing!.placeCaret({ ordinal: at as number, offset: Array.from(text as string).length, page: 2 }), [ordinal, header] as const);
  await page.keyboard.type(' draft');
  await expect(copies.nth(1)).toHaveText(`${header} draft`);
  await expect(copies.nth(0)).toHaveAttribute('contenteditable', 'false');
  await page.keyboard.press('ControlOrMeta+z');
  await expect(copies.nth(1)).toHaveText(header);
  await expect(copies.nth(0)).toHaveAttribute('data-docx-editable', 'true');
  expect(await dirty(page)).toEqual([]);
  // Its redo holds the part again.
  await page.keyboard.press('ControlOrMeta+Shift+z');
  await expect(copies.nth(1)).toHaveText(`${header} draft`);
  await expect(copies.nth(0)).toHaveAttribute('contenteditable', 'false');
});

// header-picture-caption.docx: a header paragraph holding a logo picture and
// a caption after it. The picture is marked in the header part as in the
// body, so typing on either side of it is reported by its segment.
test('a picture in a header paragraph is marked, and typing beside it is reported by the segment it went into', async ({ page }) => {
  await open(page, 'header-picture-caption.docx');
  const logo = page.locator('header p[data-docx-editable]', { hasText: 'Acme logo' });
  await expect(logo).toHaveCount(1);
  await expect(logo.locator('.glassdocx-picture')).toHaveCount(1);
  const ordinal = Number(await logo.getAttribute('data-docx-ordinal'));
  const beside = async (side: 'before' | 'after') => page.evaluate((side) => {
    const object = document.querySelector('header p[data-docx-editable] .glassdocx-picture')!;
    const range = document.createRange();
    if (side === 'before') range.setStartBefore(object);
    else range.setStartAfter(object);
    getSelection()!.removeAllRanges();
    getSelection()!.addRange(range);
    (object.closest('p') as HTMLElement).focus();
  }, side);
  await beside('after');
  await page.keyboard.type('New ');
  expect(await dirty(page)).toEqual([{ ordinal, text: 'New Acme logo', segments: ['', 'New Acme logo'], segment: 1 }]);
  await beside('before');
  await page.keyboard.type('X');
  expect(await dirty(page)).toEqual([{ ordinal, text: 'XNew Acme logo', segments: ['X', 'New Acme logo'], segment: 0 }]);
});

/** Put a collapsed caret `offset` scalars into the paragraph reading `text`,
 *  the way a click would: the pointer lands in the page first. */
async function caretAt(page: Page, text: string, offset: number) {
  await paragraph(page, text).click();
  await page.evaluate(({ text, offset }) => {
    const node = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
      .find((candidate) => candidate.textContent === text)!;
    window.editing!.placeCaret({ ordinal: Number(node.dataset.docxOrdinal), offset });
  }, { text, offset });
}
const ordinalOf = (page: Page, text: string) => paragraph(page, text).evaluate((node) => Number((node as HTMLElement).dataset.docxOrdinal));
const focusedInPage = (page: Page) => page.evaluate(() => document.querySelector('#document')!.contains(document.activeElement));
/** report.docx's one header paragraph: its ordinal and text. */
const headerParagraph = (page: Page) => page.evaluate(() => {
  const found = window.descriptor.paragraphs.find((paragraph) => paragraph.partKind === 'header')!;
  return { ordinal: found.ordinal, header: found.text };
});
/** The `data-page-number` of the page holding the selection's anchor. */
const caretPage = (page: Page) => page.evaluate(() => {
  const anchor = getSelection()?.anchorNode;
  return (anchor instanceof Element ? anchor : anchor?.parentElement)?.closest<HTMLElement>('.glass-docx-page')?.dataset.pageNumber ?? null;
});

test('Tab and Shift+Tab at the start of a list item ask the host to move its level and keep focus', async ({ page }) => {
  await open(page, 'authoring-list-levels.docx');
  await caretAt(page, 'Bullet at the top level', 0);
  await page.keyboard.press('Tab');
  await caretAt(page, 'Bullet one level in', 0);
  await page.keyboard.press('Shift+Tab');
  expect(await structural(page)).toEqual([
    { type: 'listLevel', ordinal: await ordinalOf(page, 'Bullet at the top level'), delta: 1 },
    { type: 'listLevel', ordinal: await ordinalOf(page, 'Bullet one level in'), delta: -1 },
  ]);
  // Focus stays in the page and nothing was typed.
  expect(await focusedInPage(page)).toBe(true);
  expect(await dirty(page)).toEqual([]);
});

test('a change saved where the page reads the same (a list level, a deferred join) still sends undo to the host', async ({ page }) => {
  const origins = async () => (await structural(page)).filter((event) => event.type === 'undo').map((event) => event.origin);
  await open(page, 'authoring-list-levels.docx', '&history');
  await caretAt(page, 'Bullet at the top level', 0);
  await page.keyboard.press('Tab');
  await page.keyboard.press('ControlOrMeta+z');
  expect(await origins()).toEqual(['structural']);

  await open(page, 'report.docx', '&history');
  await page.evaluate(() => { window.structure = 'deferred'; });
  await caretAt(page, 'Bulleted beta', 0);
  await page.keyboard.press('Backspace');
  expect((await structural(page)).map((event) => event.type)).toEqual(['join']);
  await page.keyboard.press('ControlOrMeta+z');
  expect(await origins()).toEqual(['structural']);
});

test('a second Tab or Shift+Tab before the save reads the level the first one asked for', async ({ page }) => {
  await open(page, 'authoring-list-levels.docx');
  const top = await ordinalOf(page, 'Bullet at the top level');
  // Tab, then Shift+Tab at once: the item is at level 1 by then, so both
  // reach the host and focus stays in the page.
  await caretAt(page, 'Bullet at the top level', 0);
  await page.keyboard.press('Tab');
  await page.keyboard.press('Shift+Tab');
  expect(await structural(page)).toEqual([
    { type: 'listLevel', ordinal: top, delta: 1 },
    { type: 'listLevel', ordinal: top, delta: -1 },
  ]);
  expect(await focusedInPage(page)).toBe(true);
  // One below the deepest level, a second Tab leaves the page: the first
  // took the item to level 8.
  await page.evaluate(() => {
    const paragraphs = window.descriptor.paragraphs.map((candidate) =>
      candidate.text === 'Bullet two levels in' ? { ...candidate, numberingLevel: 7 } : candidate);
    if (!window.editing!.rebind(paragraphs)) throw new Error('rebind refused');
  });
  await caretAt(page, 'Bullet two levels in', 0);
  await page.keyboard.press('Tab');
  expect(await focusedInPage(page)).toBe(true);
  await page.keyboard.press('Tab');
  expect(await focusedInPage(page)).toBe(false);
  expect((await structural(page)).map((event) => event.delta)).toEqual([1, -1, 1]);
});

test('Tab leaves the page everywhere else a list level cannot move', async ({ page }) => {
  await open(page, 'authoring-list-levels.docx');
  // Mid-item, in a paragraph outside any list, Shift+Tab at the top level.
  for (const [text, offset, key] of [
    ['Bullet one level in', 4, 'Tab'],
    ['Plain paragraph between the lists.', 0, 'Tab'],
    ['Bullet at the top level', 0, 'Shift+Tab'],
  ] as const) {
    await caretAt(page, text, offset);
    await page.keyboard.press(key);
    expect(await focusedInPage(page), `${key} at ${offset} of ${text}`).toBe(false);
  }
  // At the deepest level, Tab leaves too.
  await page.evaluate(() => {
    const paragraphs = window.descriptor.paragraphs.map((candidate) =>
      candidate.text === 'Bullet two levels in' ? { ...candidate, numberingLevel: 8 } : candidate);
    if (!window.editing!.rebind(paragraphs)) throw new Error('rebind refused');
  });
  await caretAt(page, 'Bullet two levels in', 0);
  await page.keyboard.press('Tab');
  expect(await focusedInPage(page)).toBe(false);
  // A host that declines the key leaves Tab to move focus.
  await page.evaluate(() => { window.takesListLevel = false; });
  await caretAt(page, 'Bullet one level in', 0);
  await page.keyboard.press('Tab');
  expect(await focusedInPage(page)).toBe(false);
  expect((await structural(page)).map((event) => event.type)).toEqual(['listLevel']);
  expect(await dirty(page)).toEqual([]);
});

test('a Tab that arrives in the page, or follows Escape, leaves it instead of moving a list item', async ({ page }) => {
  await open(page, 'authoring-list-levels.docx');
  // Keyboard focus coming in from another control, the caret already at a
  // list item's start: Tab walks on.
  await page.locator('#dispose').focus();
  await page.evaluate(() => {
    const node = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
      .find((candidate) => candidate.textContent === 'Bullet at the top level')!;
    window.editing!.placeCaret({ ordinal: Number(node.dataset.docxOrdinal), offset: 0 });
  });
  expect(await focusedInPage(page)).toBe(true);
  await page.keyboard.press('Tab');
  expect(await focusedInPage(page)).toBe(false);
  // Working in the page (an arrow key) turns Tab back into a level change.
  await page.locator('#dispose').focus();
  await page.evaluate(() => {
    const node = Array.from(document.querySelectorAll<HTMLElement>('article p[data-docx-editable]'))
      .find((candidate) => candidate.textContent === 'Bullet at the top level')!;
    window.editing!.placeCaret({ ordinal: Number(node.dataset.docxOrdinal), offset: 1 });
  });
  await page.keyboard.press('ArrowLeft');
  await page.keyboard.press('Tab');
  expect(await focusedInPage(page)).toBe(true);
  expect((await structural(page)).map((event) => event.type)).toEqual(['listLevel']);
  // Escape hands Tab back to focus navigation.
  await page.keyboard.press('Escape');
  await page.keyboard.press('Tab');
  expect(await focusedInPage(page)).toBe(false);
  expect((await structural(page)).map((event) => event.type)).toEqual(['listLevel']);
});

/** A paste with HTML beside its plain text, as a copy from a web page, Word
 *  or Google Docs offers it. */
const pasteHtml = (page: Page, html: string, plain: string) => page.evaluate(([html, plain]) => {
  const data = new DataTransfer();
  data.setData('text/plain', plain);
  data.setData('text/html', html);
  document.querySelector('#document')!.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
}, [html, plain] as const);
const formatted = async (page: Page) => (await structural(page)).filter((event) => event.type === 'formatted');

test('a formatted paste keeps bold, italic, underline and strike as runs through the host, and shows them', async ({ page }) => {
  await open(page);
  await caretToEnd(page, 'Bulleted gamma');
  const { ordinal } = (await page.evaluate(() => window.editing!.caret()))!;
  await pasteHtml(page, '<b>a</b> b <i>c</i> <u>d</u><s>e</s>', 'a b c de');
  expect(await formatted(page)).toEqual([{
    type: 'formatted', ordinal, offset: 14, dirty: [],
    runs: [
      { text: 'a', format: { bold: true } }, { text: ' b ', format: {} }, { text: 'c', format: { italic: true } },
      { text: ' ', format: {} }, { text: 'd', format: { underline: true } }, { text: 'e', format: { strike: true } },
    ],
  }]);
  // The page shows the text with its format at once, and reads as the
  // model will: nothing is left for the text diff to save again.
  const node = paragraph(page, 'Bulleted gamma');
  await expect(node).toHaveText('Bulleted gammaa b c de');
  expect(await node.evaluate((element) => Array.from(element.querySelectorAll<HTMLElement>('span[style]'))
    .filter((span) => span.childElementCount === 0)
    .map((span) => [span.textContent, span.style.fontWeight, span.style.fontStyle, span.style.textDecorationLine]))).toEqual([
    ['a', 'bold', '', ''], ['c', '', 'italic', ''], ['d', '', '', 'underline'], ['e', '', '', 'line-through'],
  ]);
  expect(await dirty(page)).toEqual([]);
  expect(await page.evaluate(() => window.editing!.caret())).toEqual({ ordinal, offset: 22 });
  // The browser never saw it: undo is the host's.
  await open(page, 'report.docx', '&history');
  await caretToEnd(page, 'Bulleted gamma');
  await pasteHtml(page, '<b>a</b>', 'a');
  await page.keyboard.press('ControlOrMeta+z');
  expect((await structural(page)).filter((event) => event.type === 'undo')).toEqual([{ type: 'undo', origin: 'structural' }]);
});

test('a formatted paste runs no script and takes no style, script or head content as text', async ({ page }) => {
  await open(page);
  await caretToEnd(page, 'Bulleted gamma');
  // The renderer's own style sheets are in the page before the paste.
  const markup = () => page.locator('#document script, #document style, #document img[src="x"]').count();
  const before = await markup();
  await pasteHtml(page,
    '<html><head><title>T</title><style>b { color: red }</style></head><body><b>safe</b><script>window.pwned = true</script><img src="x" onerror="window.pwned = true"> text</body></html>',
    'safe text');
  expect((await formatted(page)).map((event) => event.runs)).toEqual([[{ text: 'safe', format: { bold: true } }, { text: ' text', format: {} }]]);
  expect(await page.evaluate(() => (window as unknown as { pwned?: boolean }).pwned)).toBeUndefined();
  expect(await markup()).toBe(before);
  await expect(paragraph(page, 'Bulleted gamma')).toHaveText('Bulleted gammasafe text');
  // The picture was left out, and the host is told.
  expect(await blockedReasons(page)).toEqual(['Pictures and other objects in the pasted content were left out.']);
});

test('formatted lines become paragraphs through the host, and Google Docs and Word markup map only the four properties', async ({ page }) => {
  await open(page);
  await caretToEnd(page, 'Bulleted gamma');
  const { ordinal } = (await page.evaluate(() => window.editing!.caret()))!;
  // Google Docs wraps a copy in <b style="font-weight:normal">; its spans
  // say what is bold. Fonts, sizes and colours are never taken.
  await pasteHtml(page,
    '<meta charset="utf-8"><b style="font-weight:normal;" id="docs-internal-guid-1"><p dir="ltr"><span style="font-size:11pt;font-family:Arial;color:#ff0000;font-weight:700;">Bold</span><span style="font-size:11pt;font-weight:400;"> plain</span></p>\n<p><span style="font-style:italic;text-decoration:underline;">under</span>&nbsp;<span style="text-decoration:line-through">gone</span></p></b>',
    'Bold plain\nunder gone');
  const events = (await structural(page)).filter((event) => event.type !== 'input');
  expect(events.map((event) => event.type)).toEqual(['formatted', 'split', 'formatted']);
  expect(events[0]).toMatchObject({ ordinal, offset: 14, runs: [{ text: 'Bold', format: { bold: true } }, { text: ' plain', format: {} }] });
  expect(events[1]).toMatchObject({ ordinal, offset: 24 });
  expect(events[2]).toMatchObject({
    ordinal: ordinal + 1, offset: 0,
    runs: [{ text: 'under', format: { italic: true, underline: true } }, { text: ' ', format: {} }, { text: 'gone', format: { strike: true } }],
  });
  await expect(paragraph(page, 'Bulleted gammaBold plain')).toHaveCount(1);
  await expect(page.locator('article p[data-docx-editable]', { hasText: /^under gone$/ })).toHaveCount(1);
  expect(await dirty(page)).toEqual([]);
  // An empty line between two is an Enter alone, never an empty paste.
  await open(page);
  await caretToEnd(page, 'Bulleted gamma');
  await pasteHtml(page, '<b>one</b><br><br><i>two</i>', 'one\n\ntwo');
  expect((await structural(page)).filter((event) => event.type !== 'input').map((event) => event.type))
    .toEqual(['formatted', 'split', 'split', 'formatted']);
  // Word copies a blank paragraph as a non-breaking space: an Enter alone,
  // never a paragraph holding a space.
  await open(page);
  await caretToEnd(page, 'Bulleted gamma');
  await pasteHtml(page,
    '<p class=MsoNormal><b>Bold</b><o:p></o:p></p><p class=MsoNormal><o:p>&nbsp;</o:p></p><p class=MsoNormal>after<o:p></o:p></p>',
    'Bold\n\nafter');
  const word = (await structural(page)).filter((event) => event.type !== 'input');
  expect(word.map((event) => event.type)).toEqual(['formatted', 'split', 'split', 'formatted']);
  expect(word[3]).toMatchObject({ runs: [{ text: 'after', format: {} }] });
  // A control character the core refuses (C1 too: a mojibake U+0092, a
  // NEL) is left out, rather than failing the paste.
  await open(page);
  await caretToEnd(page, 'Bulleted gamma');
  await pasteHtml(page, '<b>a\u0085b</b> it\u0092s', 'a\u0085b it\u0092s');
  expect((await formatted(page)).map((event) => event.runs))
    .toEqual([[{ text: 'ab', format: { bold: true } }, { text: ' its', format: {} }]]);
});

test('a formatted paste over a selection deletes it first, and beside a note mark names its side', async ({ page }) => {
  await open(page);
  const ordinal = Number(await paragraph(page, 'Bulleted beta').getAttribute('data-docx-ordinal'));
  const beta = page.locator(`article p[data-docx-ordinal="${ordinal}"]`);
  await page.evaluate((at) => window.editing!.placeSelection({ ordinal: at, start: 9, end: 13 }), ordinal);
  await pasteHtml(page, '<i>gamma</i>', 'gamma');
  // The browser deleted the selection, which the host takes first.
  expect(await formatted(page)).toEqual([{
    type: 'formatted', ordinal, offset: 9, dirty: [{ ordinal, text: 'Bulleted ' }],
    runs: [{ text: 'gamma', format: { italic: true } }],
  }]);
  await expect(beta).toHaveText('Bulleted gamma');
  const claim = page.locator('article p[data-docx-editable]', { hasText: 'Footnoted claim.' });
  const note = Number(await claim.getAttribute('data-docx-ordinal'));
  await caretBeside(page, '.glassdocx-note-mark', 'after');
  // A browser writes a copied leading space as &nbsp;, which a line
  // start would otherwise collapse.
  await pasteHtml(page, '<b>&nbsp;More.</b>', ' More.');
  await caretBeside(page, '.glassdocx-note-mark', 'before');
  await pasteHtml(page, '<b>!</b>', '!');
  expect((await formatted(page)).slice(1).map(({ ordinal, offset, afterObjects }) => ({ ordinal, offset, afterObjects }))).toEqual([
    { ordinal: note, offset: 16, afterObjects: 1 },
    { ordinal: note, offset: 16, afterObjects: 0 },
  ]);
  expect(await claim.textContent()).toBe('Footnoted claim.!1 More.');
});

test('a paste without formatting, with a table, across paragraphs or to an older host stays plain text', async ({ page }) => {
  const plainOnly = async () => {
    expect(await formatted(page)).toEqual([]);
    await expect(paragraph(page, 'Bulleted gamma one')).toHaveCount(1);
  };
  // Nothing marked: the browser types the plain text, keeping native undo.
  await open(page);
  await caretToEnd(page, 'Bulleted gamma');
  await pasteHtml(page, '<span style="color:red">one</span>', ' one');
  await plainOnly();
  // A table: plain text, and the host is told why.
  await open(page);
  await caretToEnd(page, 'Bulleted gamma');
  await pasteHtml(page, '<table><tr><td><b>one</b></td></tr></table>', ' one');
  await plainOnly();
  expect(await blockedReasons(page)).toEqual(['A table is pasted as plain text; its formatting was not kept.']);
  // A host without onFormattedPaste.
  await open(page, 'report.docx', '&noformatted');
  await caretToEnd(page, 'Bulleted gamma');
  await pasteHtml(page, '<b>one</b>', ' one');
  await plainOnly();
  // Across paragraphs the span takes the plain first line, and says so.
  await open(page);
  const alpha = Number(await paragraph(page, 'Bulleted alpha').getAttribute('data-docx-ordinal'));
  await page.evaluate((at) => {
    const first = document.querySelector<HTMLElement>(`article p[data-docx-ordinal="${at}"]`)!;
    const second = document.querySelector<HTMLElement>(`article p[data-docx-ordinal="${at + 1}"]`)!;
    const range = document.createRange();
    range.setStart(first.firstChild!, 0);
    range.setEnd(second, second.childNodes.length);
    getSelection()!.removeAllRanges();
    getSelection()!.addRange(range);
  }, alpha);
  await pasteHtml(page, '<b>one</b>', 'one');
  expect(await formatted(page)).toEqual([]);
  expect((await structural(page)).filter((event) => event.type === 'span')).toHaveLength(1);
  expect(await blockedReasons(page)).toEqual(['Pasted as plain text: formatting is kept only when pasting inside one paragraph.']);
});
