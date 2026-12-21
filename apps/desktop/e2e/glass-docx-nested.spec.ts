import { expect, test } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { bypassOnboarding, installTauriMock } from './support/tauri-mock';

const bytes = readFileSync(new URL('../../../packages/glassdocx/crates/glassdocx-core/fixtures/docx/nested-textbox.docx', import.meta.url));
const source = bytes.toString('base64');
const revision = { byteSize: bytes.length, contentHash: createHash('sha256').update(bytes).digest('hex') };

// Real retained VML/textbox package through the browser layout adapter. The
// companion Rust corpus lock proves the same direct texts and postorder.
test('nested text boxes retain distinct anchors and exact inner selections', async ({ page }) => {
  await bypassOnboarding(page);
  await installTauriMock(page);
  await page.goto('/');
  const result = await page.evaluate(async ({ base64, revision }) => {
    const modulePath = '/src/lib/glassDocxViewer.ts';
    const { GlassDocxViewerSession } = await import(modulePath);
    const texts = ['Before the text box', 'First nested paragraph', 'Second nested paragraph',
      'Outer paragraph before  outer paragraph after', 'After the text box'];
    const paragraphs = texts.map((text, ordinal) => ({
      anchor: { kind: 'docx', part: 'word/document.xml', paragraphId: `paragraph-${ordinal}`, text },
      ordinal, commentIds: [], bookmarks: [], partKind: 'main_document', text,
      parentParagraphId: ordinal === 1 || ordinal === 2 ? 'paragraph-3' : null,
      runs: [{ index: 0, text, change: null }],
    }));
    const host = document.createElement('div');
    host.style.cssText = 'position:absolute;top:0;left:0;width:1000px;background:white';
    document.body.append(host);
    const session = await GlassDocxViewerSession.render(host, Uint8Array.from(atob(base64), (character) => character.charCodeAt(0)), { paragraphs, revision }, { openExternalUrl: async () => {} });
    const identities = paragraphs.map(({ anchor }) => {
      const element = host.querySelector(`[data-docx-paragraph-id="${anchor.paragraphId}"]`);
      const own = element?.cloneNode(true) as HTMLElement | undefined;
      own?.querySelectorAll('p').forEach((nested) => nested.remove());
      return { id: anchor.paragraphId, ownText: own?.textContent };
    });
    const inner = host.querySelector('[data-docx-paragraph-id="paragraph-1"]')!;
    const text = document.createTreeWalker(inner, NodeFilter.SHOW_TEXT).nextNode()!;
    const range = document.createRange();
    range.setStart(text, 6);
    range.setEnd(text, 12);
    window.getSelection()!.removeAllRanges();
    window.getSelection()!.addRange(range);
    const selection = session.selectionTarget(window.getSelection());
    const outer = host.querySelector('[data-docx-paragraph-id="paragraph-3"]')!;
    const containment = outer.contains(inner);
    const resolved = session.resolveAnchor(paragraphs[1].anchor);
    session.dispose();
    host.remove();
    return { identities, selection, containment, resolvedId: resolved?.element.dataset.docxParagraphId };
  }, { base64: source, revision });
  expect(result.identities.map((paragraph) => paragraph.ownText)).toEqual([
    'Before the text box', 'First nested paragraph', 'Second nested paragraph',
    'Outer paragraph before  outer paragraph after', 'After the text box',
  ]);
  expect(result.containment).toBe(true);
  expect(result.selection).toMatchObject({ status: 'ready', paragraphId: 'paragraph-1', range: { start: 6, end: 12, expectedText: 'nested' } });
  expect(result.resolvedId).toBe('paragraph-1');
});
