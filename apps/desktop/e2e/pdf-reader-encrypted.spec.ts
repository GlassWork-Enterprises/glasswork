import { expect, test, type Page } from '@playwright/test';
import {
  bypassOnboarding,
  getTauriCalls,
  installTauriMock,
  mockTauriCommand,
} from './support/tauri-mock';

// The PDF reader's password path at the UI/IPC boundary. The default mock
// host (support/tauri-mock.ts) treats a path containing 'encrypted' as a
// file with the user password 'mock-pdf-password': no password is
// `password_required`, another is `password_incorrect`, the right one opens
// with print and change denied. Every assertion reads what the reader sent
// or what it shows, and that the password went nowhere else.

const SOURCE = '/tmp/pdf-project/encrypted-statement.pdf';
const RIGHT = 'mock-pdf-password';
const WRONG = 'not-the-password-4417';

/** Handlers are serialized, so the spec hands its source path over here. */
type SpecWindow = typeof window & { __pdfSpecSourcePath: string };

/** Opens `path` as a Workbench PDF session from Workbench Home, without
 *  waiting for pages: an encrypted file answers with the password prompt. */
async function openPdfSession(page: Page, path: string) {
  await bypassOnboarding(page);
  await page.addInitScript((sourcePath) => {
    (window as SpecWindow).__pdfSpecSourcePath = sourcePath;
  }, path);
  await installTauriMock(page, {
    defaults: {
      list_projects: () => [
        {
          id: 'pdf-project',
          name: 'PDF project',
          workingDirectory: '/tmp/pdf-project',
          additionalDirectories: [],
          pinned: false,
          sortOrder: 0,
          collapsed: false,
          permissionLevel: 'standard',
          projectType: 'workroom',
          createdAt: '2026-01-01T00:00:00Z',
          lastActivityAt: '2026-01-01T00:00:00Z',
        },
      ],
      workbench_list_sessions: () => {
        const sourcePath = (window as SpecWindow).__pdfSpecSourcePath;
        const title = sourcePath.split('/').pop();
        return [
          {
            id: 'pdf-session',
            projectId: 'pdf-project',
            kind: 'word',
            title,
            sourcePath,
            importModel: {
              format: 'pdf',
              summary: 'Imported PDF',
              textPreview: '',
              spreadsheet: null,
              document: null,
              slides: null,
            },
            createdAt: '2026-01-01T00:00:00Z',
            updatedAt: '2026-01-02T00:00:00Z',
            currentVersionId: 'pdf-session:v1',
            versions: [
              {
                id: 'pdf-session:v1',
                label: 'v1',
                path: sourcePath,
                title,
                createdAt: '2026-01-01T00:00:00Z',
                author: 'user',
                summary: 'Imported source',
              },
            ],
            patches: [],
            comments: [],
            links: [],
            provenance: [],
            commands: [],
          },
        ];
      },
    },
  });
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /PDF project/i }).click();
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  const fileName = path.split('/').pop() ?? path;
  await page.getByTestId('workbench-home-session').filter({ hasText: fileName }).click();
}

/** Every `glass_pdf_open` request the reader sent, in order. */
async function openRequests(page: Page): Promise<Array<{ path: string; password?: string }>> {
  return (await getTauriCalls(page))
    .filter((call) => call.cmd === 'glass_pdf_open')
    .map((call) => call.args.request as { path: string; password?: string });
}

/** Everything the page could have persisted the password into. */
async function persistedText(page: Page): Promise<string> {
  return page.evaluate(() => {
    const dump = (storage: Storage) =>
      Array.from({ length: storage.length }, (_, index) => {
        const key = storage.key(index) ?? '';
        return `${key}=${storage.getItem(key)}`;
      }).join('\n');
    return [window.location.href, document.cookie, dump(localStorage), dump(sessionStorage)].join('\n');
  });
}

test.describe('PDF reader password', () => {
  test('asks for the password, says when it is wrong, opens with the right one and forgets it', async ({
    page,
  }) => {
    await openPdfSession(page, SOURCE);

    const prompt = page.getByTestId('glass-pdf-password-prompt');
    await expect(prompt).toBeVisible();
    await expect(prompt).toContainText('encrypted-statement.pdf');
    await expect(prompt).toContainText('This PDF is protected by a password.');
    const input = prompt.getByTestId('glass-pdf-password-input');
    await expect(input).toHaveAttribute('type', 'password');
    await expect(input).toHaveAttribute('autocomplete', 'off');
    await expect(page.getByTestId('document-page')).toHaveCount(0);

    await input.fill(WRONG);
    await prompt.getByTestId('glass-pdf-password-submit').click();
    const error = page.getByTestId('glass-pdf-password-error');
    await expect(error).toHaveText('Incorrect password.');
    // The field is empty again: the answer did not outlive its submit.
    await expect(page.getByTestId('glass-pdf-password-input')).toHaveValue('');

    await page.getByTestId('glass-pdf-password-input').fill(RIGHT);
    await page.getByTestId('glass-pdf-password-submit').click();
    const reader = page.getByTestId('glass-pdf-reader');
    await expect(reader.getByTestId('document-page').first()).toBeVisible();
    await expect(page.getByTestId('glass-pdf-password-prompt')).toHaveCount(0);

    // The badge says the file is encrypted and what this password allows.
    const badge = reader.getByTestId('glass-pdf-encrypted-badge');
    await expect(badge).toHaveText('Encrypted');
    const summary = await badge.getAttribute('title');
    expect(summary).toBe(
      'Encrypted. Allowed: copy text, add comments, fill forms, assemble pages. Not allowed: print, change contents.',
    );

    // Opens without a password first (React's development StrictMode runs
    // the mount twice), then each answer exactly once, in order.
    const opens = await openRequests(page);
    expect(opens[0]).toEqual({ path: SOURCE });
    expect(opens.filter((request) => 'password' in request)).toEqual([
      { path: SOURCE, password: WRONG },
      { path: SOURCE, password: RIGHT },
    ]);
    expect(opens.at(-1)).toEqual({ path: SOURCE, password: RIGHT });
    const persisted = await persistedText(page);
    expect(persisted).not.toContain(RIGHT);
    expect(persisted).not.toContain(WRONG);
  });

  test('a reload the user did not start never resends the password', async ({ page }) => {
    await openPdfSession(page, SOURCE);
    await page.getByTestId('glass-pdf-password-input').fill(RIGHT);
    await page.getByTestId('glass-pdf-password-submit').click();
    const reader = page.getByTestId('glass-pdf-reader');
    await expect(reader.getByTestId('document-page').first()).toBeVisible();

    // The host's leak guard forgot the id: the reader reloads once on its own.
    await mockTauriCommand(page, 'glass_pdf_search', () => {
      throw { kind: 'unknown_handle' };
    });
    await reader.getByLabel('Search document').fill('total');
    await reader.getByLabel('Search document').press('Enter');

    // That reopen carries no password, so the host asks for it again.
    const prompt = page.getByTestId('glass-pdf-password-prompt');
    await expect(prompt).toBeVisible();
    await expect(prompt).toContainText('This PDF is protected by a password.');
    const opens = await openRequests(page);
    expect(opens.at(-1)).toEqual({ path: SOURCE });
    expect(opens.filter((request) => 'password' in request)).toEqual([{ path: SOURCE, password: RIGHT }]);
  });

  test('a document the host released asks again and says why', async ({ page }) => {
    await openPdfSession(page, SOURCE);
    await page.getByTestId('glass-pdf-password-input').fill(RIGHT);
    await page.getByTestId('glass-pdf-password-submit').click();
    const reader = page.getByTestId('glass-pdf-reader');
    await expect(reader.getByTestId('document-page').first()).toBeVisible();

    // The host no longer holds the document (another password-protected PDF
    // needed its room): the next page call answers password_released.
    await mockTauriCommand(page, 'glass_pdf_search', () => {
      throw { kind: 'password_released' };
    });
    await reader.getByLabel('Search document').fill('total');
    await reader.getByLabel('Search document').press('Enter');

    const prompt = page.getByTestId('glass-pdf-password-prompt');
    await expect(prompt).toBeVisible();
    await expect(prompt).toContainText('released this password-protected PDF from memory');
    await page.getByTestId('glass-pdf-password-input').fill(RIGHT);
    await page.getByTestId('glass-pdf-password-submit').click();
    await expect(page.getByTestId('glass-pdf-reader').getByTestId('document-page').first()).toBeVisible();
    expect((await openRequests(page)).at(-1)).toEqual({ path: SOURCE, password: RIGHT });
  });
});

test('encrypted conversion discloses the unprotected copy before saving and respects print permission', async ({ page }) => {
  await openPdfSession(page, SOURCE);
  await page.getByTestId('glass-pdf-password-input').fill(RIGHT);
  await page.getByTestId('glass-pdf-password-submit').click();
  const reader = page.getByTestId('glass-pdf-reader');
  await expect(reader.getByTestId('document-page').first()).toBeVisible();
  await reader.getByRole('button', { name: 'Convert to DOCX', exact: true }).click();
  const menu = page.getByRole('dialog', { name: 'Convert to DOCX', exact: true });
  await expect(menu).toContainText('The Word copy will not be password-protected. The original PDF is unchanged.');
  await expect(menu.getByRole('button', { name: 'Preserve appearance', exact: true })).toBeDisabled();
  await expect(menu.getByRole('button', { name: 'Editable text', exact: true })).toBeEnabled();
  await expect(menu).toContainText('This PDF does not permit printing');
  expect((await getTauriCalls(page)).filter((call) => call.cmd === 'document_convert_pdf_to_docx')).toEqual([]);
});

test('conversion popover is opaque over document text', async ({ page }) => {
  await openPdfSession(page, SOURCE);
  await page.getByTestId('glass-pdf-password-input').fill(RIGHT);
  await page.getByTestId('glass-pdf-password-submit').click();
  await page.getByTestId('glass-pdf-reader').getByRole('button', { name: 'Convert to DOCX', exact: true }).click();
  const menu = page.getByRole('dialog', { name: 'Convert to DOCX', exact: true });
  await expect(menu).toBeVisible();
  expect(await menu.evaluate((node) => getComputedStyle(node).backgroundColor)).toMatch(/^rgb\(/);
});
