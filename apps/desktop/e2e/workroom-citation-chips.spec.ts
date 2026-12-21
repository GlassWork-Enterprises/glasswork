import { test, expect } from '@playwright/test';
import {
  bypassOnboarding,
  getTauriCalls,
  installTauriMock,
  mockTauriCommand,
  mockAgentAnswer,
  type MockConversationWindow,
} from './support/tauri-mock';

// Citation chips end to end against the Tauri mock: a Work-mode run whose
// web_research step yields a source shows (a) a Sources row when the answer
// has no inline [n] markers, and (b) hover-card chips — active for known
// citations, inert with an explanation for unknown ones — when it does.

async function openWorkroom(page: import('@playwright/test').Page) {
  await page.goto('/');
  const main = page.locator('main');
  await page.locator('aside').first().getByRole('button', { name: /Importer/i }).click();
  await expect(main.getByRole('button', { name: /^Agent mode: Work mode$/i })).toBeVisible();
  return main;
}

function mockDefaults() {
  return {
    list_projects: () => [
      {
        id: 'wp1',
        name: 'Importer',
        workingDirectory: '/tmp/importer',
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
    // Emit a web_research tool result, then the final answer. The answer
    // shape branches on the prompt so each test drives its own case.
    agent_start: ({ task, sessionId }: { task?: unknown; sessionId: string }) => {
      const text = String(task ?? '');
      if (text.includes('stream the answer')) {
        // Streaming shape: answer deltas trickle in before done, exactly as
        // the grounded loop's AnswerDelta events arrive.
        const parts = ['He grew up in **Sexten**', ', a village in South Tyrol', ', northern Italy.'];
        parts.forEach((part, index) => {
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:answer_delta', {
              sessionId,
              iteration: 1,
              delta: part,
            });
          }, 10 + index * 30);
        });
        setTimeout(() => {
          (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
            sessionId,
            content: 'He grew up in **Sexten**, a village in South Tyrol, northern Italy.',
          });
        }, 1200);
        return null;
      }
      const withMarkers = text.includes('cite inline');
      const toolResult = JSON.stringify({
        provider: 'duckduckgo',
        results: [
          {
            title: 'Jannik Sinner - Wikipedia',
            url: 'https://en.wikipedia.org/wiki/Jannik_Sinner',
            snippet: 'Sinner grew up in Sexten, in the German-speaking province of South Tyrol.',
          },
        ],
      });
      const content = withMarkers
        ? 'He grew up in Sexten, South Tyrol [1]. He now lives in Monte Carlo [2].'
        : 'He grew up in Sexten, in northern Italy, and moved away at fourteen.';
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:tool_execution_start', {
          sessionId,
          toolName: 'web_research',
          toolInput: JSON.stringify({ query: text }),
        });
      }, 5);
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:tool_execution_end', {
          sessionId,
          toolName: 'web_research',
          result: toolResult,
          isError: false,
          durationMs: 8,
        });
      }, 10);
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:done', { sessionId, content });
      }, 40);
      return null;
    },
  };
}

test.describe('Workroom citation chips', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page, { defaults: mockDefaults() });
  });

  test('shows a Sources row with hover card when the answer has no inline markers', async ({
    page,
  }) => {
    const main = await openWorkroom(page);

    await main
      .getByRole('textbox', { name: /Ask anything/i })
      .fill('Where did Jannik Sinner grow up?');
    await main.getByRole('button', { name: /^Send$/i }).click();

    await expect(main.getByText('He grew up in Sexten', { exact: false })).toBeVisible();
    await expect(main.getByTitle('Show activity').last()).toContainText('Worked for');

    // The web source surfaces as a Sources pill even without [n] markers.
    const sourcesRow = main.getByLabel('Citation sources');
    await expect(sourcesRow).toBeVisible();
    const sourcePill = sourcesRow.getByRole('button', { name: /Jannik Sinner - Wikipedia/i });
    await expect(sourcePill).toBeVisible();

    // Hovering shows the citation hover card with title, host, and passage.
    await sourcePill.hover();
    const tooltip = page.getByRole('tooltip').filter({ hasText: 'Jannik Sinner - Wikipedia' });
    await expect(tooltip.first()).toBeVisible();
    await expect(tooltip.first()).toContainText('en.wikipedia.org');
    await expect(tooltip.first()).toContainText('Sinner grew up in Sexten');
  });

  test('streams the answer into a live preview before the final turn lands', async ({ page }) => {
    const main = await openWorkroom(page);

    await main
      .getByRole('textbox', { name: /Ask anything/i })
      .fill('Where did he grow up? Please stream the answer.');
    await main.getByRole('button', { name: /^Send$/i }).click();

    // Deltas render as a live preview well before done fires at 1.2s.
    await expect(main.getByText('a village in South Tyrol', { exact: false })).toBeVisible({
      timeout: 1000,
    });

    // The authoritative turn replaces the preview — the text appears once.
    await expect(main.getByText('northern Italy', { exact: false })).toBeVisible();
    await expect
      .poll(async () =>
        main.getByText('He grew up in', { exact: false }).count()
      )
      .toBe(1);
  });

  test('renders inline chips only for markers backed by citation records', async ({
    page,
  }) => {
    const main = await openWorkroom(page);

    await main
      .getByRole('textbox', { name: /Ask anything/i })
      .fill('Where did Jannik Sinner grow up? Please cite inline.');
    await main.getByRole('button', { name: /^Send$/i }).click();

    await expect(main.getByText('He grew up in Sexten', { exact: false })).toBeVisible();

    // Chip [1] maps to the web_research source and shows its hover card.
    const activeChip = main.getByRole('button', { name: '1', exact: true }).first();
    await expect(activeChip).toBeVisible();
    await activeChip.hover();
    const activeTooltip = page
      .getByRole('tooltip')
      .filter({ hasText: 'Jannik Sinner - Wikipedia' });
    await expect(activeTooltip.first()).toBeVisible();
    await expect(activeTooltip.first()).toContainText('Sinner grew up in Sexten');

    // Marker [2] has no matching citation record: it is stripped from prose —
    // no chip, and no metadata-unavailable placeholder anywhere.
    await expect(main.getByText('He now lives in Monte Carlo.', { exact: false })).toBeVisible();
    await expect(main.getByRole('button', { name: '2', exact: true })).toHaveCount(0);
    await expect(
      page.getByText('Citation source metadata is not available', { exact: false })
    ).toHaveCount(0);
  });

  test('opens a spreadsheet citation directly in Workbench at its live cell', async ({ page }) => {
    const main = await openWorkroom(page);
    await mockAgentAnswer(page, 'The country population is 68 million.');
    await mockTauriCommand(page, 'conversation_list_citations', ({ request }) => (
      Object.values((window as MockConversationWindow).__TAURI_MOCK_CONVERSATION_STATE__().messages)
        .flat().some((message) => message.role === 'assistant'
          && message.id === (request as { assistantMessageId?: string })?.assistantMessageId)
        ? [{
            id: 'citation-spreadsheet-live',
            assistantMessageId: (request as { assistantMessageId: string }).assistantMessageId,
            displayNumber: 1,
            sourceTitle: 'Banana_Business_Plan.xlsx',
            location: '/tmp/importer/Banana_Business_Plan.xlsx',
            quote: 'Sheet1!D4 is 68 million.',
            metadata: {
              sourceType: 'spreadsheet',
              modelId: 'banana-model-live',
              sheetName: 'Sheet1',
              cellRef: 'D4',
            },
          }]
        : []
    ));
    await mockTauriCommand(page, 'workbench_list_sessions', () => [{
      id: 'workbench-banana-live',
      projectId: 'wp1',
      kind: 'spreadsheet',
      title: 'Banana Business Plan',
      sourcePath: '/tmp/importer/Banana_Business_Plan_v02.xlsx',
      importModel: {
        format: 'xlsx',
        summary: 'Live banana model',
        textPreview: '',
        spreadsheet: {
          modelId: 'banana-model-live',
          snapshotId: null,
          duckdbPath: null,
          sheets: [{ name: 'Sheet1', rows: [], formulas: {} }],
        },
      },
      createdAt: '2026-07-20T00:00:00Z',
      updatedAt: '2026-07-20T00:00:01Z',
      currentVersionId: 'workbench-banana-live:v2',
      versions: [{
        id: 'workbench-banana-live:v2',
        label: 'v2 Current',
        createdAt: '2026-07-20T00:00:01Z',
        author: 'user',
        summary: 'Exported current version.',
      }],
      patches: [],
      comments: [],
      links: [],
      provenance: [],
      commands: [],
    }]);

    await main
      .getByRole('textbox', { name: /Ask anything/i })
      .fill('Check the current spreadsheet citation.');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect(main.getByText('The country population is 68 million')).toBeVisible();

    const sourcesRow = main.getByLabel('Citation sources');
    await expect(sourcesRow).toBeVisible();
    // Spreadsheet chips label by their live cell anchor; the workbook
    // title lives in the hover card.
    await sourcesRow.getByRole('button', { name: /Sheet1!D4/i }).click();

    await expect(
      page
        .locator('header')
        .getByTestId('workbench-title-tab')
        .filter({ hasText: 'Banana Business Plan' })
    ).toBeVisible();
    await expect(page.getByTestId('spreadsheet-selection-label')).toHaveText('D4');
    const calls = await getTauriCalls(page);
    expect(calls.filter((call) => call.cmd === 'conversation_inspect_citation')).toHaveLength(0);
    expect(calls.filter((call) => call.cmd === 'artifact_mode_import')).toHaveLength(0);
  });

  test('opens a local document citation in the source sidebar before Workbench', async ({
    page,
  }) => {
    const main = await openWorkroom(page);
    await mockAgentAnswer(page, 'The agreement renews for twelve months [1].');
    await mockTauriCommand(page, 'conversation_list_citations', ({ request }) => (
      Object.values((window as MockConversationWindow).__TAURI_MOCK_CONVERSATION_STATE__().messages)
        .flat().some((message) => message.role === 'assistant'
          && message.id === (request as { assistantMessageId?: string })?.assistantMessageId)
        ? [{
            id: 'citation-document-local',
            assistantMessageId: (request as { assistantMessageId: string }).assistantMessageId,
            displayNumber: 1,
            sourceTitle: 'Sponsorship Agreement.docx',
            location: '/tmp/importer/Sponsorship Agreement.docx',
            quote: 'The renewal term is twelve months.',
            sourceOffsetStart: 34,
            sourceOffsetEnd: 47,
            metadata: {
              sourceType: 'doc',
              sourcePath: '/tmp/importer/Sponsorship Agreement.docx',
              passageText: 'The initial term is one year. The renewal term is twelve months.',
            },
          }]
        : []
    ));
    await mockTauriCommand(page, 'artifact_mode_import', () => ({
      kind: 'word',
      path: '/tmp/importer/Sponsorship Agreement.docx',
      title: 'Sponsorship Agreement.docx',
      format: 'docx',
      summary: 'Imported document.',
      textPreview: 'The renewal term is twelve months.',
      document: { paragraphs: ['The renewal term is twelve months.'], pageCount: 1 },
      spreadsheet: null,
      slides: null,
    }));

    await main
      .getByRole('textbox', { name: /Ask anything/i })
      .fill('Check the renewal term.');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect(main.getByText('The agreement renews for twelve months')).toBeVisible();
    await main.getByRole('button', { name: '1', exact: true }).click();

    await expect(page.getByText('Sponsorship Agreement.docx', { exact: true }).last()).toBeVisible();
    await expect(page.getByText('The renewal term is twelve months.', { exact: false })).toBeVisible();
    let calls = await getTauriCalls(page);
    expect(calls.filter((call) => call.cmd === 'artifact_mode_import')).toHaveLength(0);

    await page.getByRole('button', { name: 'Source actions' }).click();
    await expect(page.getByRole('menuitem', { name: 'Open in Workbench' })).toBeVisible();
    await expect(page.getByRole('menuitem', { name: 'Open Source' })).toBeVisible();
    await expect(page.getByRole('menuitem', { name: 'Reveal in Finder' })).toBeVisible();
    await page.getByRole('menuitem', { name: 'Open in Workbench' }).click();

    await expect(page.getByText('Sponsorship Agreement.docx', { exact: true }).last()).toBeVisible();
    calls = await getTauriCalls(page);
    expect(calls.filter((call) => call.cmd === 'artifact_mode_import')).toHaveLength(1);
  });

  test('opens a PDF citation on its real page and highlights the cited region', async ({
    page,
  }) => {
    const main = await openWorkroom(page);
    await mockAgentAnswer(page, 'The forecast rises in the second period [1].');
    await mockTauriCommand(page, 'conversation_list_citations', ({ request }) => (
      Object.values((window as MockConversationWindow).__TAURI_MOCK_CONVERSATION_STATE__().messages)
        .flat().some((message) => message.role === 'assistant'
          && message.id === (request as { assistantMessageId?: string })?.assistantMessageId)
        ? [{
            id: 'citation-pdf-local',
            assistantMessageId: (request as { assistantMessageId: string }).assistantMessageId,
            displayNumber: 1,
            sourceTitle: 'Forecast.pdf',
            location: '/tmp/importer/Forecast.pdf',
            pageNumber: 2,
            bbox: [72, 680, 240, 696],
            passageText: 'The forecast rises in the second period.',
          }]
        : []
    ));
    await mockTauriCommand(page, 'artifact_mode_import', () => ({
      kind: 'word',
      path: '/tmp/importer/Forecast.pdf',
      title: 'Forecast.pdf',
      format: 'pdf',
      summary: 'Imported PDF.',
      textPreview: 'The forecast rises in the second period.',
      document: { paragraphs: ['The forecast rises in the second period.'], pageCount: 2 },
      spreadsheet: null,
      slides: null,
    }));

    await main.getByRole('textbox', { name: /Ask anything/i }).fill('Check the forecast.');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect(main.getByText('The forecast rises in the second period')).toBeVisible();
    await main.getByRole('button', { name: '1', exact: true }).click();

    const workbench = page.locator('main');
    await expect(workbench.getByTestId('glass-pdf-reader')).toBeVisible();
    await expect(workbench.getByLabel('Page number')).toHaveValue('2');
    await expect(workbench.getByTestId('document-anchor-highlight')).toBeVisible();
    await expect(workbench.getByTestId('document-anchor-highlight')).toBeInViewport();
  });

  test('opens a DOCX citation on its rendered paragraph and highlights it', async ({ page }) => {
    const main = await openWorkroom(page);
    await mockAgentAnswer(page, 'Cash generation remained strong [1].');
    await mockTauriCommand(page, 'conversation_list_citations', ({ request }) => (
      Object.values((window as MockConversationWindow).__TAURI_MOCK_CONVERSATION_STATE__().messages)
        .flat().some((message) => message.role === 'assistant'
          && message.id === (request as { assistantMessageId?: string })?.assistantMessageId)
        ? [{
            id: 'citation-docx-local',
            assistantMessageId: (request as { assistantMessageId: string }).assistantMessageId,
            displayNumber: 1,
            sourceTitle: 'Quarterly memo.docx',
            location: '/tmp/importer/Quarterly memo.docx',
            passageText: 'Cash generation remained strong.',
            metadata: {
              documentPart: 'word/document.xml',
              paragraphId: 'AAAA0003',
              runStart: 0,
              runEnd: 1,
            },
          }]
        : []
    ));
    await mockTauriCommand(page, 'artifact_mode_import', () => ({
      kind: 'word',
      path: '/tmp/importer/Quarterly memo.docx',
      title: 'Quarterly memo.docx',
      format: 'docx',
      summary: 'Imported DOCX.',
      textPreview: 'Cash generation remained strong.',
      document: { paragraphs: ['Cash generation remained strong.'], pageCount: 2 },
      spreadsheet: null,
      slides: null,
    }));

    await main.getByRole('textbox', { name: /Ask anything/i }).fill('Check cash generation.');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect(main.getByText('Cash generation remained strong')).toBeVisible();
    await main.getByRole('button', { name: '1', exact: true }).click();

    const workbench = page.locator('main');
    await expect(workbench.getByTestId('glass-docx-reader')).toBeVisible();
    await expect(workbench.getByLabel('Page number')).toHaveValue('2');
    await expect(workbench.locator('.glass-docx-anchor-highlight')).toContainText(
      'Cash generation remained strong.'
    );
  });
});
