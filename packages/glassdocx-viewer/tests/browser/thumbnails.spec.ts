import { test, expect, type Page } from '@playwright/test';
import type { GlassDocxViewerSession } from '@glasswork/glassdocx-viewer';

declare global {
  interface Window { viewer: GlassDocxViewerSession; clearThumbnail: () => void }
}

async function mount(page: Page, pageNumber = 1, width = 120) {
  await page.evaluate(({ pageNumber, width }) => {
    const host = document.createElement('div');
    host.id = 'thumbnail';
    host.style.cssText = 'position:fixed;top:120px;left:0;z-index:10;font:9px monospace;letter-spacing:1px;text-align:right';
    document.body.append(host);
    window.clearThumbnail = window.viewer.mountThumbnail(host, pageNumber, width);
  }, { pageNumber, width });
}

test('thumbnails preserve page, header and image geometry from the actual rendered DOCX', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=header-and-images.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  await mount(page);
  const thumbnail = page.locator('#thumbnail');
  await expect(thumbnail.locator('header')).toContainText('First-page header test');
  await expect(thumbnail.locator('img')).toHaveCount(2);
  await expect.poll(() => thumbnail.locator('img').evaluateAll((images) => images.every((image) => image instanceof HTMLImageElement && image.complete && image.naturalWidth === 120))).toBe(true);
  const layout = await page.evaluate(() => {
    const measure = (selector: string) => {
      const section = document.querySelector(selector)!;
      const rect = section.getBoundingClientRect();
      return {
        width: rect.width, height: rect.height,
        images: [...section.querySelectorAll('img')].map((image) => {
          const imageRect = image.getBoundingClientRect();
          return { width: imageRect.width / rect.width, height: imageRect.height / rect.width, top: (imageRect.top - rect.top) / rect.width, left: (imageRect.left - rect.left) / rect.width };
        }),
        headerFont: getComputedStyle(section.querySelector('header p')!).fontFamily,
        letterSpacing: getComputedStyle(section.querySelector('header p')!).letterSpacing,
      };
    };
    return { source: measure('#document section.glassdocx'), thumbnail: measure('#thumbnail section.glassdocx') };
  });
  expect(layout.thumbnail.width).toBeCloseTo(120, 1);
  expect(layout.thumbnail.height / layout.thumbnail.width).toBeCloseTo(layout.source.height / layout.source.width, 3);
  expect(layout.thumbnail.headerFont).toEqual(layout.source.headerFont);
  expect(layout.thumbnail.letterSpacing).toEqual(layout.source.letterSpacing);
  for (let index = 0; index < layout.source.images.length; index += 1) {
    for (const key of ['width', 'height', 'top', 'left'] as const) {
      expect(layout.thumbnail.images[index][key]).toBeCloseTo(layout.source.images[index][key], 3);
    }
  }
});

test('hidden landscape pages stay visible in thumbnails and keep their size across source zoom', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=sections.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  await page.evaluate(() => window.viewer.setViewMode('single_page', 1));
  await mount(page, 4);
  const snapshot = page.locator('#thumbnail section.glassdocx');
  await expect(snapshot).toBeVisible();
  await expect(snapshot).toContainText('Section two: A4 landscape');
  const before = await snapshot.boundingBox();
  expect(before!.height / before!.width).toBeCloseTo(595.3 / 841.9, 3);
  await page.evaluate(() => {
    window.viewer.setScale(2);
    window.viewer.setViewMode('continuous', 4);
  });
  await expect.poll(async () => (await snapshot.boundingBox())?.width ?? 0).toBeCloseTo(120, 1);
  await expect.poll(async () => (await snapshot.boundingBox())?.height ?? 0).toBeCloseTo(before!.height, 1);
});

test('typed edits refresh on blur without splitting native Undo; snapshots remain inert and cleanup stops updates', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=report.docx&edit');
  await expect(page.locator('#status')).toHaveText('Document ready');
  await page.evaluate(() => {
    const source = document.querySelector('#document section.glassdocx')!;
    // The same clip/reference arrangement used by rendered vector drawings.
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.innerHTML = '<defs><clipPath id="thumbnail-clip"><rect width="20" height="20"/></clipPath></defs><rect width="20" height="20" clip-path="url(#thumbnail-clip)"/>';
    source.append(svg);
  });
  await mount(page);
  const source = page.locator('#document section.glassdocx').first();
  const paragraph = source.locator('article p[data-docx-editable]').first();
  const before = await paragraph.textContent();
  await paragraph.click();
  await page.keyboard.press('End');
  await page.keyboard.type(' Thumbnail live typing', { delay: 30 });
  const thumbnail = page.locator('#thumbnail');
  await expect(thumbnail).not.toContainText('Thumbnail live typing');
  await page.keyboard.press('ControlOrMeta+z');
  await expect(paragraph).toHaveText(before!);
  await page.keyboard.type(' Thumbnail live typing', { delay: 30 });
  await page.getByRole('button', { name: 'Zoom in', exact: true }).focus();
  await expect(thumbnail).toContainText('Thumbnail live typing');
  await expect(thumbnail.locator('[data-docx-paragraph-id], [data-docx-ordinal], [data-docx-editable], [data-docx-readonly], [data-page-number], [contenteditable="true"], a[href]')).toHaveCount(0);
  await expect(thumbnail.locator('[aria-hidden="true"][inert]')).toHaveCount(1);
  const references = await thumbnail.evaluate((host) => {
    const clip = host.querySelector('clipPath')!;
    const rect = host.querySelector('rect[clip-path]')!;
    return { id: clip.id, references: document.querySelectorAll(`[id="${clip.id}"]`).length, clip: rect.getAttribute('clip-path') };
  });
  expect(references.id).not.toBe('thumbnail-clip');
  expect(references.references).toBe(1);
  expect(references.clip).toBe(`url(#${references.id})`);
  await page.evaluate(() => window.clearThumbnail());
  await expect(thumbnail).toBeEmpty();
  await paragraph.click();
  await page.keyboard.type(' after collapse');
  await expect(thumbnail).toBeEmpty();
});

test('markup visibility follows the reader and disposing a render clears its thumbnails', async ({ page }) => {
  await page.goto('/tests/browser/?fixture=review.docx');
  await expect(page.locator('#status')).toHaveText('Document ready');
  await mount(page);
  const deletion = page.locator('#thumbnail del').first();
  await expect(deletion).toBeVisible();
  await page.evaluate(() => document.querySelector('#viewport')!.classList.add('glass-docx-no-markup'));
  await expect(deletion).toBeHidden();
  await page.getByRole('button', { name: 'Close document', exact: true }).click();
  await expect(page.locator('#thumbnail')).toBeEmpty();
});
