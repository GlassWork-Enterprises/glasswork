import { test, expect } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock, mockTauriCommand } from './support/tauri-mock';

for (const extension of ['png', 'jpeg']) {
  test(`${extension} opens in a persistent Workbench preview with fit, zoom and external actions`, async ({ page }, testInfo) => {
    await bypassOnboarding(page);
    await installTauriMock(page, { defaults: {
      list_projects: () => [{ id: 'images', name: 'Flyer project', workingDirectory: '/tmp/flyer', additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false, permissionLevel: 'standard', projectType: 'workroom', createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z' }],
      workbench_list_sessions: () => ['png', 'jpeg'].map((format) => ({
        id: `flyer-${format}`, projectId: 'images', kind: 'word', title: `flyer.${format}`, sourcePath: `/tmp/flyer/flyer.${format}`,
        importModel: { format, summary: 'Image preview · 1200 × 1600 pixels', textPreview: '', document: null, spreadsheet: null, slides: null },
        createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-02T00:00:00Z', currentVersionId: `flyer-${format}:v1`,
        versions: [{ id: `flyer-${format}:v1`, label: 'v1', path: `/tmp/flyer/flyer.${format}`, createdAt: '2026-01-01T00:00:00Z', author: 'user', summary: 'Opened source image' }], patches: [], comments: [], links: [], provenance: [], commands: [],
      })),
      workbench_image_read: ({ request }) => {
        const canvas = document.createElement('canvas');
        canvas.width = 1200; canvas.height = 1600;
        const context = canvas.getContext('2d')!;
        context.fillStyle = '#102040'; context.fillRect(0, 0, 1200, 1600);
        context.fillStyle = '#7ad2f5'; context.font = 'bold 96px sans-serif';
        context.fillText('S I U X', 100, 230);
        context.fillStyle = '#d9e3f7'; context.font = '64px sans-serif';
        context.fillText('Weekend event', 100, 370);
        const mime = (request as { path: string }).path.endsWith('.png') ? 'image/png' : 'image/jpeg';
        return Uint8Array.from(atob(canvas.toDataURL(mime).split(',')[1]), (char) => char.charCodeAt(0)).buffer;
      },
    } });
    await page.goto('/');
    await page.locator('aside').first().getByRole('button', { name: /Flyer project/ }).click();
    await page.getByRole('button', { name: /^Workbench$/ }).click();
    await page.getByTestId('workbench-home-session').filter({ hasText: `flyer.${extension}` }).click();
    const preview = page.getByTestId('workbench-image-preview');
    const image = preview.getByRole('img', { name: `flyer.${extension}` });
    await expect(image).toBeVisible();
    await expect(preview).toContainText('1200 × 1600');
    await expect(preview).toContainText('Read-only image');
    await expect(page.getByPlaceholder('Ask GlassWork about this image.')).toBeVisible();
    const fitWidth = (await image.boundingBox())!.width;
    await preview.getByRole('button', { name: 'Zoom in', exact: true }).click();
    await expect.poll(async () => (await image.boundingBox())!.width).toBeGreaterThan(fitWidth);
    await preview.getByRole('button', { name: 'Fit', exact: true }).click();
    await expect.poll(async () => (await image.boundingBox())!.width).toBeCloseTo(fitWidth, 0);
    await expect(page.getByRole('button', { name: 'Export DOCX', exact: true })).toHaveCount(0);
    // The preview must expose both external actions before they are exercised.
    const openExternally = preview.getByRole('button', { name: 'Open externally', exact: true });
    const showInFolder = preview.getByRole('button', { name: 'Show image in folder', exact: true });
    await expect(openExternally).toBeVisible();
    await expect(showInFolder).toBeVisible();
    await openExternally.click();
    await showInFolder.click();
    const calls = await getTauriCalls(page);
    expect(calls.filter((call) => call.cmd === 'artifact_export_open').at(-1)?.args).toEqual({ request: { path: `/tmp/flyer/flyer.${extension}` } });
    expect(calls.filter((call) => call.cmd === 'artifact_export_reveal').at(-1)?.args).toEqual({ request: { path: `/tmp/flyer/flyer.${extension}` } });
    // An external edit lands while GlassWork is in the background; focus re-reads the file.
    await mockTauriCommand(page, 'workbench_image_read', ({ request }) => {
      const canvas = document.createElement('canvas');
      canvas.width = 800; canvas.height = 600;
      canvas.getContext('2d')!.fillRect(0, 0, 800, 600);
      const mime = (request as { path: string }).path.endsWith('.png') ? 'image/png' : 'image/jpeg';
      return Uint8Array.from(atob(canvas.toDataURL(mime).split(',')[1]), (char) => char.charCodeAt(0)).buffer;
    });
    await page.evaluate(() => window.dispatchEvent(new Event('focus')));
    await expect(preview).toContainText('800 × 600');
    await expect(image).toBeVisible();
    // A deleted file replaces the stale pixels with the error on the same session.
    await mockTauriCommand(page, 'workbench_image_read', () => { throw new Error('Image file no longer exists'); });
    await page.evaluate(() => window.dispatchEvent(new Event('focus')));
    await expect(preview.getByRole('alert')).toContainText('Image file no longer exists');
    await expect(image).toHaveCount(0);
    // A new page load restores the file-backed title-bar tab from persisted session data.
    await page.reload();
    const restoredTab = page.locator('header').getByTestId('workbench-title-tab').filter({ hasText: `flyer.${extension}` });
    await expect(restoredTab).toBeVisible();
    await restoredTab.click();
    await expect(page.getByTestId('workbench-image-preview').getByRole('img', { name: `flyer.${extension}` })).toBeVisible();
    await page.screenshot({ path: testInfo.outputPath(`image-preview-${extension}.png`) });
    await mockTauriCommand(page, 'workbench_image_read', () => { throw new Error('Image file no longer exists'); });
    // Switching files asks the loader again and surfaces a real failure.
    await page.getByRole('button', { name: 'Workbench home', exact: true }).click();
    await page.getByTestId('workbench-home-session').filter({ hasText: `flyer.${extension === 'png' ? 'jpeg' : 'png'}` }).click();
    await expect(page.getByTestId('workbench-image-preview').getByRole('alert')).toContainText('Image file no longer exists');
  });
}
