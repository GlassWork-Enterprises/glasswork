import { test, expect, type Page } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';

/**
 * Automated WCAG 2.1 A/AA scans of what the viewer renders, read-only and
 * with the plain-text editing host on, in both colour schemes, plus the
 * keyboard route through it. axe-core runs its own browser bundle in the
 * page (a pinned devDependency; nothing ships). A scan covers the render
 * root only: the page controls around it belong to this test host.
 *
 * axe checks only what a rules engine can decide and hears nothing a
 * screen reader says; packages/glassdocx/docs/accessibility.md lists the
 * manual checks it does not replace.
 */
const AXE = readFileSync(createRequire(import.meta.url).resolve('axe-core/axe.min.js'), 'utf8');
const WCAG_21_A_AA = ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'];

/** `node` names the element by where it sits, not by axe's CSS selector,
 * which changes when editing marks paragraphs: `page 1 body ¶12 img`. */
interface Violation { rule: string; node: string }
interface KnownViolation extends Violation { fixture: string; reason: string }

/** Violations accepted on purpose, in every mode and scheme of their fixture.
 * Each scan must report exactly these, so a fixed one fails the test until
 * its entry is removed. */
const KNOWN: KnownViolation[] = [
  { fixture: 'report.docx', rule: 'color-contrast', node: 'page 1 body ¶3 span',
    reason: 'Source: the Heading 2 style colours text 4F81BD (accent1), 4.03:1 on white at 13pt bold; the viewer draws authored colours as written.' },
  { fixture: 'report.docx', rule: 'image-alt', node: 'page 1 body img',
    reason: 'Source: the picture\'s wp:docPr has no descr, so there is no alt text to show.' },
  // The logo's paragraph holds no text, but is stamped by its place in the header part.
  { fixture: 'header-and-images.docx', rule: 'image-alt', node: 'page 1 header ¶3 img',
    reason: 'VIEWER DEFECT: the header logo has descr "Native first-page logo test pattern", but docx-preview 0.4.0 does not read wp:docPr descr, so the <img> has no alt.' },
  { fixture: 'header-and-images.docx', rule: 'image-alt', node: 'page 1 body img',
    reason: 'VIEWER DEFECT: the body chart has descr "Native body chart test pattern", dropped the same way.' },
];

// header-and-images.docx (a native case) is the one whose pictures carry alt text.
const FIXTURES = ['report.docx', 'review.docx', 'header-and-images.docx'] as const;
const MODES = ['read', 'edit'] as const;
const SCHEMES = ['light', 'dark'] as const;

async function open(page: Page, fixture: string, mode: (typeof MODES)[number]) {
  await page.goto(`/tests/browser/?fixture=${fixture}${mode === 'edit' ? '&edit' : ''}`);
  await expect(page.locator('#status')).toHaveText('Document ready');
  if (mode === 'edit') await expect(page.locator('#document')).toHaveAttribute('contenteditable', 'plaintext-only');
}

async function scan(page: Page) {
  await page.evaluate(AXE);
  return page.evaluate(async (tags) => {
    type Results = { violations: { id: string; nodes: { target: string[] }[] }[]; passes: unknown[] };
    const axe = (window as unknown as { axe: { run: (context: unknown, options: unknown) => Promise<Results> } }).axe;
    const results = await axe.run({ include: [['#document']] }, { runOnly: { type: 'tag', values: tags }, resultTypes: ['violations'] });
    const where = (target: string) => {
      const element = document.querySelector<HTMLElement>(target);
      if (!element) return `unresolved ${target}`;
      const page = element.closest<HTMLElement>('[data-page-number]')?.dataset.pageNumber ?? '?';
      const part = element.closest('header') ? 'header' : element.closest('footer') ? 'footer' : 'body';
      const ordinal = element.closest<HTMLElement>('[data-docx-ordinal]')?.dataset.docxOrdinal;
      return `page ${page} ${part}${ordinal ? ` ¶${ordinal}` : ''} ${element.tagName.toLowerCase()}`;
    };
    return {
      violations: results.violations.flatMap((violation) => violation.nodes.map((node) => ({ rule: violation.id, node: where(node.target[0]) }))),
      passed: results.passes.length,
    };
  }, WCAG_21_A_AA);
}

const byKey = (left: Violation, right: Violation) => `${left.rule} ${left.node}`.localeCompare(`${right.rule} ${right.node}`);

for (const fixture of FIXTURES) {
  for (const mode of MODES) {
    test(`axe WCAG 2.1 A/AA: ${fixture} in ${mode} mode, light and dark`, async ({ page }, testInfo) => {
      for (const colorScheme of SCHEMES) {
        const id = `${fixture}/${mode}/${colorScheme}`;
        await page.emulateMedia({ colorScheme });
        await open(page, fixture, mode);
        const { violations, passed } = await scan(page);
        await testInfo.attach(`axe-${id.replace(/\//g, '-')}.json`, { body: JSON.stringify({ violations, passed }, null, 2), contentType: 'application/json' });
        const expected = KNOWN.filter((known) => known.fixture === fixture).map(({ rule, node }) => ({ rule, node }));
        expect([...violations].sort(byKey), id).toEqual(expected.sort(byKey));
        // A scan that ran no rules would pass vacuously.
        expect(passed, id).toBeGreaterThan(10);
      }
    });
  }
}

/** Whatever holds focus: a host control by id, a document node by tag and
 * its position under the render root, or `body` once focus has left. */
const FOCUSED = () => {
  const element = document.activeElement;
  const root = document.querySelector('#document')!;
  if (!element || element === document.body) return 'body';
  if (element.id) return `#${element.id}`;
  return `${element.tagName.toLowerCase()} ${Array.from(root.querySelectorAll('*')).indexOf(element)}`;
};

/** The keys that walk every link and control. macOS WebKit's plain Tab
 * skips links and buttons unless its embedder turns on tab-to-links
 * (WKPreferences.tabFocusesLinks); Option+Tab reaches them. Playwright's
 * WebKit leaves it off (its own page-focus spec presses Alt+Tab there).
 * GlassWork's webview layer, wry 0.54.4, turns it on, so there plain Tab
 * gives the stops Option+Tab gives here. */
function tabKeys(browserName: string) {
  return browserName === 'webkit' && process.platform === 'darwin'
    ? { forward: 'Alt+Tab', backward: 'Alt+Shift+Tab' }
    : { forward: 'Tab', backward: 'Shift+Tab' };
}

async function tabRoute(page: Page, key: string) {
  const route: string[] = [];
  for (let step = 0; step < 60; step += 1) {
    await page.keyboard.press(key);
    const stop = await page.evaluate(FOCUSED);
    if (stop === 'body' || route.includes(stop)) break;
    route.push(stop);
  }
  return route;
}

/** Visible links each fixture draws. review.docx and notes-fields.docx have
 * several, so the order among stops is asserted, not only that Tab reaches
 * one. In notes-fields.docx they are table-of-contents entries, which the
 * editing host keeps read-only; in review.docx the third link's paragraph
 * is read-only too. */
const FOCUS_FIXTURES = { 'report.docx': 1, 'review.docx': 3, 'notes-fields.docx': 2 } as const;

for (const [fixture, linkCount] of Object.entries(FOCUS_FIXTURES)) {
  for (const mode of MODES) {
    test(`keyboard focus follows DOM order through ${fixture} in ${mode} mode and leaves it`, async ({ page, browserName }) => {
      const keys = tabKeys(browserName);
      await open(page, fixture, mode);
      const { links, editStops, positive } = await page.evaluate(() => {
        const root = document.querySelector<HTMLElement>('#document')!;
        const all = Array.from(root.querySelectorAll<HTMLElement>('*'));
        const visible = all.filter((element) => element.matches('a[href]') && element.getClientRects().length > 0);
        const name = (element: HTMLElement) => `${element.tagName.toLowerCase()} ${all.indexOf(element)}`;
        return {
          links: visible.map(name),
          // A paragraph typed in inside a read-only region (each page's copy
          // of a header) is an editing host of its own, so a stop of its own.
          editStops: all.filter((element) => (visible.includes(element) && !element.isContentEditable)
            || element.getAttribute('contenteditable') === 'plaintext-only').map(name),
          positive: all.filter((element) => element.tabIndex > 0).length,
        };
      });
      // A positive tabindex would pull a stop out of DOM order.
      expect(positive).toBe(0);
      expect(links).toHaveLength(linkCount);
      // Start from the host's last control: navigateToPage scrolls with
      // scrollIntoView, which can move Chromium's sequential-focus starting
      // point, so start from a focused control instead.
      await page.locator('#dispose').focus();
      const forward = await tabRoute(page, keys.forward);
      // Read-only: every link, in DOM order. Editing: the editing host is one
      // stop (Tab moves on instead of typing), links in editable paragraphs
      // are text in it, and links in paragraphs it keeps read-only, and the
      // paragraphs typed in inside a read-only region, remain stops after
      // it. Then focus leaves the document.
      expect(forward).toEqual(mode === 'read' ? links : ['#document', ...editStops]);
      expect(await page.evaluate(FOCUSED)).toBe('body');
      // Shift+Tab walks the same stops backwards and back through every
      // enabled host control (Next page is disabled on a one-page document).
      const hostBackwards = await page.locator('nav button:enabled').evaluateAll((buttons) => buttons.map((button) => `#${button.id}`).reverse());
      expect(await tabRoute(page, keys.backward)).toEqual([...forward].reverse().concat(hostBackwards));
      if (mode === 'edit') expect(await page.evaluate(() => (window as unknown as { editEvents: unknown[] }).editEvents)).toEqual([]);
    });
  }
}
