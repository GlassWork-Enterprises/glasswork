import { expect, test, type Page } from '@playwright/test';
import type { NativeEmbeddingStatus } from '../src/lib/ipc/nativeEmbeddings';
import { bypassOnboarding, getTauriCalls, installTauriMock, mockTauriCommand } from './support/tauri-mock';

type NativeMockWindow = Window & {
  __NATIVE_STATUS__?: NativeEmbeddingStatus;
  __NATIVE_REJECT__?: (reason: unknown) => void;
  __NATIVE_FINISH__?: () => void;
  __TAURI_MOCK_EMIT__: (event: string, payload: unknown) => void;
};

async function openEmbedderPicker(page: Page) {
  await page.locator('aside').getByRole('button', { name: /^Embedding research/i }).first().click();
  await page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i }).click();
  await page.getByRole('menuitem', { name: /^Grounded Research$/i }).click();
  await page.locator('main').getByRole('button', { name: /^Model:/ }).click();
  await expect(page.getByText('Retrieval embedder', { exact: true })).toBeVisible();
}

async function nativeSelections(page: Page) {
  return (await getTauriCalls(page)).filter((call) => call.cmd === 'update_settings')
    .map((call) => call.args.settings as { gr?: { embeddingModel?: string } })
    .filter((settings) => settings.gr?.embeddingModel === 'local:embeddinggemma-2');
}

test.beforeEach(async ({ page }) => {
  await bypassOnboarding(page);
  await installTauriMock(page, {
    defaults: {
      list_projects: () => [{
        id: 'native-gr', name: 'Embedding research', workingDirectory: '/tmp/native-gr',
        additionalDirectories: [], pinned: false, sortOrder: 0, collapsed: false,
        permissionLevel: 'standard', projectType: 'workroom',
        createdAt: '2026-01-01T00:00:00Z', lastActivityAt: '2026-01-01T00:00:00Z',
      }],
      native_embedding_status: () => {
        const target = window as NativeMockWindow;
        target.__NATIVE_STATUS__ ??= {
          modelId: 'embeddinggemma-2', state: 'not_installed', installed: false,
          supported: true, engineAvailable: true, downloadedBytes: 0, totalBytes: 309855456,
          message: 'Download the model to use private retrieval.',
        };
        return [target.__NATIVE_STATUS__];
      },
      native_embedding_install: () => {
        const target = window as NativeMockWindow;
        const current = target.__NATIVE_STATUS__!;
        target.__NATIVE_STATUS__ = { ...current, state: 'installing', downloadedBytes: 123942182, message: 'Downloading model…' };
        // Immediate emission proves the listener exists before install starts.
        target.__TAURI_MOCK_EMIT__('native-embedding:progress', {
          modelId: current.modelId, status: 'downloading', progress: 0.4,
          downloadedBytes: 123942182, totalBytes: current.totalBytes, message: 'Downloading model…',
        });
        return new Promise((resolve, reject) => {
          target.__NATIVE_REJECT__ = reject;
          target.__NATIVE_FINISH__ = () => {
            const ready = { ...current, state: 'ready' as const, installed: true, downloadedBytes: current.totalBytes, message: 'Ready for private retrieval.' };
            target.__NATIVE_STATUS__ = ready;
            target.__TAURI_MOCK_EMIT__('native-embedding:progress', {
              modelId: current.modelId, status: 'completed', progress: 1,
              downloadedBytes: current.totalBytes, totalBytes: current.totalBytes, message: ready.message,
            });
            resolve(ready);
          };
        });
      },
      native_embedding_install_cancel: () => {
        const target = window as NativeMockWindow;
        const current = target.__NATIVE_STATUS__!;
        target.__NATIVE_STATUS__ = { ...current, state: 'not_installed', downloadedBytes: 0, message: 'Download the model to use private retrieval.' };
        target.__TAURI_MOCK_EMIT__('native-embedding:progress', {
          modelId: current.modelId, status: 'cancelled', progress: 0.4,
          downloadedBytes: current.downloadedBytes, totalBytes: current.totalBytes, message: 'Download cancelled.',
        });
        target.__NATIVE_REJECT__?.({ code: 'cancelled', message: 'Download cancelled.' });
      },
    },
  });
  await page.goto('/');
});

for (const state of ['unsupported_platform', 'runtime_missing'] as const) {
  test(`explains ${state} and prevents selecting or downloading`, async ({ page }) => {
    await page.evaluate((kind) => {
      (window as NativeMockWindow).__NATIVE_STATUS__ = {
        modelId: 'embeddinggemma-2', state: kind, installed: false,
        supported: kind !== 'unsupported_platform', engineAvailable: false,
        downloadedBytes: 0, totalBytes: 309855456,
        message: kind === 'unsupported_platform'
          ? 'Available on Apple Silicon Macs running macOS 13.3 or later.'
          : 'This build does not include the local embedding engine. Install a supported GlassWork build.',
      };
    }, state);
    await openEmbedderPicker(page);
    const row = page.getByTestId('native-embedder-embeddinggemma-2');
    await expect(row.getByRole('menuitem', { name: 'EmbeddingGemma 2', exact: true })).toBeDisabled();
    await expect(row.getByRole('button', { name: 'Download EmbeddingGemma 2' })).toHaveCount(0);
    await expect(row.getByRole('status')).toContainText(state === 'unsupported_platform' ? 'Apple Silicon' : 'Install a supported GlassWork build');
    expect(await nativeSelections(page)).toHaveLength(0);
  });
}

test('shows progress and cancellation without changing the global embedder', async ({ page }, testInfo) => {
  await openEmbedderPicker(page);
  const row = page.getByTestId('native-embedder-embeddinggemma-2');
  await expect(row.getByRole('menuitem', { name: 'EmbeddingGemma 2', exact: true })).toBeDisabled();
  const download = row.getByRole('button', { name: 'Download EmbeddingGemma 2' });
  await expect(download).toContainText('~310 MB');
  await download.click();
  await expect(row.getByRole('progressbar')).toHaveAttribute('aria-valuenow', '40');
  await page.screenshot({ path: testInfo.outputPath('native-download-progress.png') });
  await row.getByRole('button', { name: 'Cancel EmbeddingGemma 2 download' }).click();
  await expect(row.getByRole('status')).toHaveText('Download cancelled.');
  await expect(download).toBeEnabled();
  await expect(row.getByRole('progressbar')).toHaveCount(0);
  expect(await nativeSelections(page)).toHaveLength(0);
  const calls = await getTauriCalls(page);
  expect(calls.findIndex((call) => call.cmd === 'plugin:event|listen' && call.args.event === 'native-embedding:progress'))
    .toBeLessThan(calls.findIndex((call) => call.cmd === 'native_embedding_install'));
});

test('names the weights license beside the download and opens it without selecting', async ({ page }) => {
  await openEmbedderPicker(page);
  const row = page.getByTestId('native-embedder-embeddinggemma-2');
  await row.getByRole('button', { name: 'License: Apache-2.0' }).click();
  await expect
    .poll(async () => JSON.stringify((await getTauriCalls(page)).find((call) => call.cmd === 'plugin:shell|open')?.args ?? null))
    .toContain('https://huggingface.co/google/embeddinggemma-2');
  await expect(page.getByText('Retrieval embedder', { exact: true })).toBeVisible();
  expect(await nativeSelections(page)).toHaveLength(0);
});

// The Ollama row's license link sits inside the menu item that selects the
// embedder, so only its own stopPropagation keeps a click from selecting.
test('opens the Gemma Terms of Use from the EmbeddingGemma 300M row without selecting it', async ({ page }) => {
  await openEmbedderPicker(page);
  const row = page.getByRole('menuitem', { name: /^EmbeddingGemma 300M/ });
  await row.getByRole('button', { name: 'License: Gemma Terms of Use' }).click();
  await expect
    .poll(async () => JSON.stringify((await getTauriCalls(page)).find((call) => call.cmd === 'plugin:shell|open')?.args ?? null))
    .toContain('https://ai.google.dev/gemma/terms');
  await expect(page.getByText('Retrieval embedder', { exact: true })).toBeVisible();
  await expect(page.getByRole('dialog', { name: /for retrieval\?$/ })).toHaveCount(0);
  const selections = (await getTauriCalls(page)).filter((call) => call.cmd === 'update_settings')
    .map((call) => call.args.settings as { gr?: { embeddingModel?: string } })
    .filter((settings) => settings.gr?.embeddingModel === 'ollama:embeddinggemma:300m');
  expect(selections).toHaveLength(0);
});

test('failed download stays unselected and cancellation errors refresh runtime state', async ({ page }) => {
  await openEmbedderPicker(page);
  const row = page.getByTestId('native-embedder-embeddinggemma-2');
  await row.getByRole('button', { name: 'Download EmbeddingGemma 2' }).click();
  await mockTauriCommand(page, 'native_embedding_install_cancel', () => {
    throw { code: 'runtime_failed', message: 'Cancellation request could not reach the installer.' };
  });
  const statusesBefore = (await getTauriCalls(page)).filter((call) => call.cmd === 'native_embedding_status').length;
  await row.getByRole('button', { name: 'Cancel EmbeddingGemma 2 download' }).click();
  await expect.poll(async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'native_embedding_status').length).toBeGreaterThan(statusesBefore);
  await expect(row.getByRole('button', { name: 'Cancel EmbeddingGemma 2 download' })).toBeEnabled();
  await page.evaluate(() => {
    const target = window as NativeMockWindow;
    target.__NATIVE_STATUS__ = { ...target.__NATIVE_STATUS__!, state: 'not_installed', downloadedBytes: 0 };
    target.__NATIVE_REJECT__?.({ code: 'download_failed', message: 'Connection interrupted. Try downloading again.' });
  });
  await expect(row.getByRole('status')).toHaveText('Connection interrupted. Try downloading again.');
  await expect(row.getByRole('button', { name: 'Download EmbeddingGemma 2' })).toBeEnabled();
  expect(await nativeSelections(page)).toHaveLength(0);
});

test('download completion requires an explicit global switch confirmation', async ({ page }, testInfo) => {
  await openEmbedderPicker(page);
  const row = page.getByTestId('native-embedder-embeddinggemma-2');
  await row.getByRole('button', { name: 'Download EmbeddingGemma 2' }).click();
  await page.evaluate(() => (window as NativeMockWindow).__NATIVE_FINISH__?.());
  const select = row.getByRole('menuitem', { name: 'EmbeddingGemma 2', exact: true });
  await expect(select).toBeEnabled();
  expect(await nativeSelections(page)).toHaveLength(0);
  await select.click();
  const dialog = page.getByRole('dialog', { name: 'Use EmbeddingGemma 2 for retrieval?' });
  await expect(dialog).toContainText('all projects');
  await expect(dialog).toContainText('next refresh');
  await expect(dialog).toContainText('best-covered available index');
  await page.screenshot({ path: testInfo.outputPath('native-global-switch-confirmation.png') });
  expect(await nativeSelections(page)).toHaveLength(0);
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
  expect(await nativeSelections(page)).toHaveLength(0);
  const picker = page.locator('main').getByRole('button', { name: /^Model:/ });
  await expect(picker).toBeFocused();
  await picker.click();
  await page.getByTestId('native-embedder-embeddinggemma-2').getByRole('menuitem', { name: 'EmbeddingGemma 2', exact: true }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Use embedder' }).click();
  await expect.poll(() => nativeSelections(page)).toHaveLength(1);
});
