import { test, expect, type Page } from '@playwright/test';
import {
  bypassOnboarding,
  getTauriCalls,
  installTauriMock,
  mockTauriCommand,
  seededSpreadsheetCellValue,
} from './support/tauri-mock';

// Workbench artifact chat -> real agent run. Submitting a command in the chat
// dock must dispatch agent_start with the Workbench profile and a task bound
// to the session's linked spreadsheet model, then render the run transcript
// inline. The run itself is mocked: the overridden agent_start handler
// immediately emits agent:done with a canned answer.

const MODEL_ID = 'e2e-spreadsheet-model';

/**
 * Pin the platform the app detects so keyboard behavior is testable for
 * both macOS and Windows/Linux hosts. Must run before page.goto.
 */
async function forcePlatform(page: Page, platform: string, userAgent: string) {
  await page.addInitScript(
    ([plat, ua]) => {
      Object.defineProperty(navigator, 'platform', { get: () => plat });
      Object.defineProperty(navigator, 'userAgent', { get: () => ua });
    },
    [platform, userAgent] as const
  );
}

const PLATFORMS = [
  {
    label: 'macOS',
    platform: 'MacIntel',
    userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36',
  },
  {
    label: 'Windows/Linux',
    platform: 'Win32',
    userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36',
  },
] as const;

async function openWorkbenchWorkbook(page: Page) {
  await page.goto('/');
  await page.locator('aside').first().getByRole('button', { name: /Model project/i }).click();
  await page.getByRole('button', { name: /^Workbench$/i }).click();
  const main = page.locator('main');
  await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText(
    seededSpreadsheetCellValue(1, 1)
  );
  await main.getByRole('button', { name: 'Show conversation history' }).click();
  return main;
}

function composerLocator(main: ReturnType<Page['locator']>) {
  return main.getByPlaceholder(/GlassWork can work natively in this document/i);
}

async function agentStartCalls(page: Page) {
  const calls = await getTauriCalls(page);
  return calls.filter((call) => call.cmd === 'agent_start');
}

test.describe('Workbench chat agent run', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page, {
      defaults: {
        // Inline literals — handlers are serialized via toString() and must
        // not close over module-scope variables (MODEL_ID is repeated).
        list_projects: () => [
          {
            id: 'cp1',
            name: 'Model project',
            workingDirectory: '/tmp/model-project',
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
        workbench_list_sessions: () => [
          {
            id: 'workbench-spreadsheet-e2e',
            projectId: 'cp1',
            kind: 'spreadsheet',
            title: 'Model workbook',
            sourcePath: '/tmp/model-project/model.xlsx',
            importModel: {
              format: 'xlsx',
              summary: 'Seeded 60x12 model',
              textPreview: '',
              spreadsheet: {
                modelId: 'e2e-spreadsheet-model',
                snapshotId: null,
                duckdbPath: null,
                sheets: [{ name: 'Sheet1', rows: [], formulas: {} }],
              },
            },
            createdAt: '2026-01-01T00:00:00Z',
            updatedAt: '2026-01-01T00:00:00Z',
            currentVersionId: 'workbench-spreadsheet-e2e:v1',
            versions: [
              {
                id: 'workbench-spreadsheet-e2e:v1',
                label: 'v1 Current',
                createdAt: '2026-01-01T00:00:00Z',
                author: 'user',
                summary: 'Opened from project file.',
              },
            ],
            patches: [],
            comments: [],
            links: [],
            provenance: [],
            commands: [],
          },
        ],
        // Mock the run itself: acknowledge the start and complete at once.
        agent_start: ({ sessionId }) => {
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
              sessionId,
              content: 'Entered 10 into cell J156.',
            });
          }, 0);
          return null;
        },
      },
    });
  });

  test('submitting chat starts a Workbench-profile agent run bound to the workbook model', async ({
    page,
  }) => {
    const main = await openWorkbenchWorkbook(page);

    const composer = composerLocator(main);
    await composer.fill('Please enter the number 10 into cell J156');
    await main.getByRole('button', { name: 'Send to Workbench' }).click();

    // The run-start command carries the Workbench profile and the linked
    // spreadsheet model id in its task payload.
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.some((call) => {
          if (call.cmd !== 'agent_start') return false;
          const args = call.args as {
            sessionId?: string;
            task?: string;
            config?: { profile?: string; projectId?: string | null; permissionMode?: string };
          };
          return (
            args.sessionId === 'workmate-run:workbench-spreadsheet-e2e' &&
            typeof args.task === 'string' &&
            args.task.includes(MODEL_ID) &&
            args.task.includes('Please enter the number 10 into cell J156') &&
            args.config?.profile === 'workbench' &&
            args.config?.projectId === 'cp1' &&
            // Workroom parity: the Glass Box switch defaults to auto, so
            // Workmate resolves the same typed auto mode a Workroom run
            // in this project would get (promptless, scope guard live).
            args.config?.permissionMode === 'auto'
          );
        });
      })
      .toBeTruthy();

    // The transcript renders the run inline: user message, then the mocked
    // agent answer once agent:done fires.
    const transcript = main.getByTestId('workmate-chat-transcript');
    await expect(transcript.getByText('Please enter the number 10 into cell J156')).toBeVisible();
    await expect(transcript.getByText('Entered 10 into cell J156.')).toBeVisible();

    // The command is still recorded as an artifact version (best effort).
    const calls = await getTauriCalls(page);
    expect(calls.some((call) => call.cmd === 'workbench_append_command')).toBeTruthy();
  });

  test('the managed default asks for a model before the dock shows or starts a run', async ({ page }) => {
    // Runs after the beforeEach mock is installed, so its other handlers stay.
    await page.addInitScript(() => {
      (window as any).__TAURI_MOCK_OVERRIDE__('get_settings', () => ({
        defaultProvider: { providerType: 'glasswork_pro', model: 'glassrouter/auto' },
        agent: {},
        extensions: { runTree: true },
      }));
    });
    const main = await openWorkbenchWorkbook(page);

    const composer = composerLocator(main);
    await composer.fill('Sum column B');
    await main.getByRole('button', { name: 'Send to Workbench' }).click();

    const setup = page.getByRole('dialog', { name: 'Connect a model to use AI' });
    await expect(setup.getByText(/No model provider is connected yet/)).toBeVisible();
    await expect(composer).toHaveValue('Sum column B');
    await expect(main.getByText('Starting Workbench...')).toHaveCount(0);
    const commands = (await getTauriCalls(page)).map((call) => call.cmd);
    for (const cmd of ['agent_start', 'conversation_append_user_message', 'conversation_start_run']) {
      expect(commands, cmd).not.toContain(cmd);
    }
  });

  test('the dock trust toggle flips auto-apply to ask-first, persists, and drops bypass from the next run', async ({
    page,
  }) => {
    const main = await openWorkbenchWorkbook(page);

    // Auto-apply lives under the "+" tools menu, as in the Workroom.
    await main.getByTestId('workmate-tools-menu').click();
    const toggle = page.getByTestId('workmate-trust-toggle');
    await expect(toggle).toHaveAttribute('aria-checked', 'true');
    await toggle.click();
    await expect(toggle).toHaveAttribute('aria-checked', 'false');
    await page.keyboard.press('Escape');

    // The flip is durable: it lands in settings as agent.askBeforeActing.
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.some((call) => {
          if (call.cmd !== 'update_settings') return false;
          const args = call.args as {
            settings?: { agent?: { askBeforeActing?: boolean } };
          };
          return args.settings?.agent?.askBeforeActing === true;
        });
      })
      .toBeTruthy();

    const composer = composerLocator(main);
    await composer.fill('Please enter the number 10 into cell J156');
    await main.getByRole('button', { name: 'Send to Workbench' }).click();

    // Ask-first runs launch in default permission mode, so the backend
    // per-tool trust policies (spreadsheet_edit AlwaysAsk) govern.
    await expect
      .poll(async () => {
        const calls = await agentStartCalls(page);
        return calls.some((call) => {
          const args = call.args as {
            sessionId?: string;
            config?: { permissionMode?: string | null };
          };
          return (
            args.sessionId === 'workmate-run:workbench-spreadsheet-e2e' &&
            // Ask position leaves the mode unset entirely — neither the
            // the promptless auto mode.
            args.config?.permissionMode == null
          );
        });
      })
      .toBeTruthy();
  });

  test('Workbench remains usable while a Workroom task is still running', async ({ page }) => {
    await page.goto('/');
    await mockTauriCommand(page, 'agent_start', ({ sessionId }) => {
      if (sessionId === 'workmate-run:workbench-spreadsheet-e2e') {
        setTimeout(() => {
          (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
            sessionId,
            content: 'Updated the workbook while Workroom continued.',
          });
        }, 0);
      }
      // Workroom deliberately receives no completion event.
      return null;
    });

    const main = page.locator('main');
    await page
      .locator('aside')
      .first()
      .getByRole('button', { name: /Model project/i })
      .click();
    await main
      .getByRole('textbox', { name: /Ask anything/i })
      .fill('Keep analyzing this project');
    await main.getByRole('button', { name: /^Send$/i }).click();
    await expect(main.getByText(/Working for/i).first()).toBeVisible();

    await page.getByRole('button', { name: /^Workbench$/i }).click();
    await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText(
      seededSpreadsheetCellValue(1, 1)
    );
    const composer = composerLocator(main);
    await expect(composer).toBeEnabled();
    await composer.fill('Update cell B2');
    await main.getByRole('button', { name: 'Send to Workbench' }).click();

    await main.getByRole('button', { name: 'Show conversation history' }).click();
    await expect(
      main.getByText('Updated the workbook while Workroom continued.')
    ).toBeVisible();
    const calls = await agentStartCalls(page);
    expect(calls).toHaveLength(2);
    expect(
      calls.map((call) => (call.args as { config?: { profile?: string } }).config?.profile)
    ).toEqual(expect.arrayContaining(['workroom', 'workbench']));
  });

  test('collapsed Workmate stays collapsed across surface switches', async ({ page }) => {
    const main = await openWorkbenchWorkbook(page);
    await main.getByRole('button', { name: 'Collapse Workmate' }).click();
    await expect(main.getByRole('button', { name: 'Expand Workmate' })).toBeVisible();
    await expect(composerLocator(main)).toBeHidden();

    await page.getByRole('button', { name: /^Workroom$/i }).click();
    await page.getByRole('button', { name: /^Workbench$/i }).click();
    const restoredMain = page.locator('main');
    await expect(restoredMain.getByRole('button', { name: 'Expand Workmate' })).toBeVisible();
    await expect(composerLocator(restoredMain)).toBeHidden();
  });

  test('durable spreadsheet anchors render as live controls and enable Answer map', async ({
    page,
  }) => {
    const main = await openWorkbenchWorkbook(page);
    await mockTauriCommand(page, 'conversation_list_citations', ({ request }) => {
      if (request?.assistantMessageId !== 'msg-workbench-anchors') return [];
      const anchor = (id: string, kind: string, cell: string, value: string) => ({
        id,
        assistantMessageId: 'msg-workbench-anchors',
        metadata: {
          anchorSurface: true,
          anchorKind: kind,
          anchorRef: `tlog!${cell}`,
          role: 'input',
          liveValueSnapshot: value,
          modelId: 'e2e-spreadsheet-model',
          sourcePath: '/tmp/model-project/model.xlsx',
          sheetName: 'tlog',
          cellRef: cell,
          rangeRef: cell,
          alive: true,
        },
      });
      return [
        anchor('anchor-cell-c6', 'cell', 'C6', '221'),
        anchor('anchor-cell-c7', 'cell', 'C7', '221'),
        anchor('anchor-cell-c8', 'cell', 'C8', '234'),
        anchor('anchor-value-c8', 'val', 'C8', '234'),
        anchor('anchor-cell-q2', 'cell', 'Q2', '12'),
      ];
    });
    await mockTauriCommand(page, 'agent_start', ({ sessionId }) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
          sessionId,
          content:
            'Customer 10 net sales for Q2 2026: cell C6 = 221, cell C7 = 221, cell C8 = 234. Total: 676.',
          assistantMessageId: 'msg-workbench-anchors',
        });
      }, 0);
      return null;
    });

    await composerLocator(main).fill('What is the net sales from customer 10?');
    await main.getByRole('button', { name: 'Send to Workbench' }).click();

    const transcript = main.getByTestId('workmate-chat-transcript');
    await expect(transcript.getByRole('button', { name: 'tlog!C6' })).toBeVisible();
    await expect(transcript.getByRole('button', { name: 'tlog!C8' })).toBeVisible();
    await expect(transcript.getByRole('button', { name: '234' })).toBeVisible();
    await expect(
      transcript.getByText('Customer 10 net sales for Q2 2026:', { exact: false })
    ).toBeVisible();
    await expect(transcript.getByRole('button', { name: 'tlog!Q2' })).toHaveCount(0);
    await expect(main.getByTestId('spreadsheet-grid-lens-toggle')).toHaveText('Answer map');
    // The toggle and document actions share the formula row without relying
    // on the host's internal wrapper structure.
    const formulaRow = main.getByTestId('spreadsheet-toolbar');
    await expect(formulaRow.getByTestId('spreadsheet-grid-lens-toggle')).toBeVisible();
    await expect(formulaRow.getByRole('button', { name: 'Inspect changes' })).toBeVisible();
  });

  test('missing historical values stay unavailable when legacy references resolve', async ({
    page,
  }) => {
    // The 2026-08-11 report: after a run, [[val:]] chips read "#REF!" for
    // 10+ seconds because the turn appended with empty citation-metadata
    // anchors and only a later transcript rehydration fixed them. The dock
    // now repairs immediately from the read-time resolver.
    const main = await openWorkbenchWorkbook(page);
    await mockTauriCommand(page, 'conversation_resolve_message_anchors', ({ request }) => {
      if ((request as any)?.assistantMessageId !== 'msg-workbench-repair') return [];
      return [
        {
          kind: 'val',
          raw: '[[val:tlog!C8]]',
          reference: 'tlog!C8',
          modelId: 'e2e-spreadsheet-model',
          sourcePath: '/tmp/model-project/model.xlsx',
          sheetName: 'tlog',
          cellRef: 'C8',
          rangeRef: 'C8',
          alive: true,
          role: 'output',
          displayValue: '234',
          formula: '=SUM(C6:C7)',
          sourceId: null,
        },
      ];
    });
    await mockTauriCommand(page, 'agent_start', ({ sessionId }) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
          sessionId,
          content: 'Customer 10 total lands at [[val:tlog!C8]].',
          // No citations exist for this id — the repair path must fill in.
          assistantMessageId: 'msg-workbench-repair',
        });
      }, 0);
      return null;
    });

    await composerLocator(main).fill('What is the customer 10 total?');
    await main.getByRole('button', { name: 'Send to Workbench' }).click();

    const transcript = main.getByTestId('workmate-chat-transcript');
    await expect(transcript.getByRole('button', { name: 'Value not captured' })).toBeVisible();
    await expect(transcript.getByText('#REF!')).toHaveCount(0);
  });

  test('host-evaluated steps drive role-aware Answer map overlays', async ({ page }) => {
    const main = await openWorkbenchWorkbook(page);
    await mockTauriCommand(page, 'conversation_list_citations', ({ request }) => {
      if (request?.assistantMessageId !== 'msg-workbench-steps') return [];
      const anchor = (
        id: string,
        cell: string,
        role: string,
        formula: string | null,
      ) => ({
        id,
        assistantMessageId: 'msg-workbench-steps',
        metadata: {
          anchorSurface: true,
          anchorKind: 'val',
          anchorRef: `Sheet1!${cell}`,
          role,
          liveValueSnapshot: cell === 'B2' ? '10' : '20',
          formula,
          modelId: 'e2e-spreadsheet-model',
          sourcePath: '/tmp/model-project/model.xlsx',
          sheetName: 'Sheet1',
          cellRef: cell,
          rangeRef: cell,
          alive: true,
        },
      });
      return [
        anchor('anchor-input-b2', 'B2', 'input', null),
        anchor('anchor-step-d2', 'D2', 'output', '=B2*C2'),
        anchor('anchor-output-d8', 'D8', 'output', '=SUM(D2:D7)'),
      ];
    });
    await mockTauriCommand(page, 'agent_start', ({ sessionId }) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
          sessionId,
          content: [
            'Net result: [[val:Sheet1!D8]].',
            '```steps',
            'Revenue bridge = [[val:Sheet1!D2]]',
            '```',
          ].join('\n'),
          assistantMessageId: 'msg-workbench-steps',
        });
      }, 0);
      return null;
    });

    await composerLocator(main).fill('Show the calculation steps');
    await main.getByRole('button', { name: 'Send to Workbench' }).click();

    await expect(main.getByTestId('answer-steps')).toBeVisible();
    await main.getByRole('button', { name: 'Hide conversation history' }).click();
    await main.getByTestId('spreadsheet-grid-lens-toggle').click();
    await expect(
      main.locator('[data-testid="spreadsheet-grid-lens-highlight"][data-role="input"]')
    ).toHaveCount(1);
    await expect(
      main.locator('[data-testid="spreadsheet-grid-lens-highlight"][data-role="intermediate"]')
    ).toHaveCount(1);
    await expect(
      main.locator('[data-testid="spreadsheet-grid-lens-highlight"][data-role="output"]')
    ).toHaveCount(1);

    // The lens remains useful after the user moves to an unrelated sheet:
    // clicking Answer map there returns to the first anchored sheet and
    // leaves the overlay enabled instead of merely toggling it off.
    const tabs = main.getByTestId('spreadsheet-sheet-tabs');
    await tabs.getByRole('button', { name: 'Insert Sheet' }).click();
    await expect(tabs.getByRole('button', { name: 'Sheet2', exact: true })).toHaveClass(
      /bg-primary/
    );
    await expect(
      main.locator('[data-testid="spreadsheet-grid-lens-highlight"]')
    ).toHaveCount(0);

    await main.getByTestId('spreadsheet-grid-lens-toggle').click();
    await expect(tabs.getByRole('button', { name: 'Sheet1', exact: true })).toHaveClass(
      /bg-primary/
    );
    await expect(main.getByTestId('spreadsheet-grid-lens-toggle')).toHaveAttribute(
      'aria-pressed',
      'true'
    );
    await expect(
      main.locator('[data-testid="spreadsheet-grid-lens-highlight"][data-role="input"]')
    ).toHaveCount(1);
  });

  test('an unresolved explicit value anchor fails closed as a dead chip', async ({ page }) => {
    const main = await openWorkbenchWorkbook(page);
    await mockTauriCommand(page, 'agent_start', ({ sessionId }) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
          sessionId,
          content: 'Missing result: [[val:Sheet1!ZZ9]].',
          assistantMessageId: 'msg-workbench-dead-anchor',
        });
      }, 0);
      return null;
    });

    await composerLocator(main).fill('Show a missing result');
    await main.getByRole('button', { name: 'Send to Workbench' }).click();

    const deadValue = main.getByRole('button', { name: '#REF!' });
    await expect(deadValue).toBeVisible();
    await expect(deadValue).toHaveAttribute('aria-disabled', 'true');
    await expect(deadValue).toHaveAttribute('title', 'reference not found');
  });

  test('a value anchor reads its referenced column instead of the column to its left', async ({
    page,
  }) => {
    const main = await openWorkbenchWorkbook(page);
    await mockTauriCommand(page, 'conversation_list_citations', ({ request }) => {
      if (request?.assistantMessageId !== 'msg-workbench-value-anchor') return [];
      const anchor = (id: string, kind: string) => ({
        id,
        assistantMessageId: 'msg-workbench-value-anchor',
        metadata: {
          anchorSurface: true,
          anchorKind: kind,
          anchorRef: 'Sheet1!C9',
          role: 'input',
          liveValueSnapshot: '903',
          modelId: 'e2e-spreadsheet-model',
          sourcePath: '/tmp/model-project/model.xlsx',
          sheetName: 'Sheet1',
          cellRef: 'C9',
          rangeRef: 'C9',
          alive: true,
        },
      });
      return [
        anchor('anchor-cell-c9', 'cell'),
        anchor('anchor-value-c9', 'val'),
      ];
    });
    await mockTauriCommand(page, 'agent_start', ({ sessionId }) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
          sessionId,
          content: 'Net sales cell: [[cell:Sheet1!C9]]. Value: [[val:Sheet1!C9]].',
          assistantMessageId: 'msg-workbench-value-anchor',
        });
      }, 0);
      return null;
    });

    await composerLocator(main).fill('What is the value in C9?');
    await main.getByRole('button', { name: 'Send to Workbench' }).click();

    const transcript = main.getByTestId('workmate-chat-transcript');
    await expect(transcript.getByRole('button', { name: 'Sheet1!C9' })).toBeVisible();
    await expect(transcript.getByRole('button', { name: '903' })).toBeVisible();
    await expect(transcript.getByRole('button', { name: '902' })).toHaveCount(0);
    // Move the conversation clear of column C and keep the answer in view.
    const handle = main.getByTestId('workmate-chat-drag-handle');
    const box = (await handle.boundingBox())!;
    await handle.hover({ position: { x: 15, y: 20 } });
    await page.mouse.down();
    await page.mouse.move(box.x + 280, box.y + 20, { steps: 5 });
    await page.mouse.up();
    // Later human edits update the workbook, never the historical answer.
    await main.locator('[data-spreadsheet-cell="C9"]').first().dblclick();
    const editor = main.locator('input[data-spreadsheet-cell="C9"]');
    await editor.fill('999');
    await editor.press('Enter');
    await expect(main.locator('[data-spreadsheet-cell="C9"]').first()).toHaveText('999');
    await expect(transcript.getByRole('button', { name: '903', exact: true })).toBeVisible();
    await expect(transcript.getByRole('button', { name: '999', exact: true })).toHaveCount(0);
    await transcript.getByRole('button', { name: '903', exact: true }).hover();
    await expect(page.getByRole('tooltip')).toContainText('Current workbook value: 999');
    await expect(page.getByRole('tooltip')).toContainText('not the value captured for this answer');

    await main.locator('[data-spreadsheet-cell="C9"]').first().click();
    await page.keyboard.press('Control+z');
    await expect(main.locator('[data-spreadsheet-cell="C9"]').first()).toHaveText('903');
    await expect(transcript.getByRole('button', { name: '903', exact: true })).toBeVisible();
    // The canned agent bypasses backend finalization; explicitly supply its
    // immutable persisted message when the dock hydrates on remount.
    await mockTauriCommand(page, 'conversation_load_transcript', () => [{
      id: 'msg-workbench-value-anchor', threadId: 'workmate-run:workbench-spreadsheet-e2e',
      role: 'assistant', mode: 'workmate', status: 'complete', source: 'agent',
      content: 'Net sales cell: [[cell:Sheet1!C9]]. Value: [[val:Sheet1!C9]].',
      createdAt: '2026-01-01T00:00:00Z', runId: 'history-value-run',
    }]);
    await page.getByRole('button', { name: /^Workroom$/i }).click();
    await page.getByRole('button', { name: /^Workbench$/i }).click();
    await main.getByRole('button', { name: 'Show conversation history' }).click();
    await expect(transcript.getByRole('button', { name: '903', exact: true })).toBeVisible();

  });

  test('spreadsheet citation chips navigate the active workbook to their live cell', async ({
    page,
  }) => {
    const main = await openWorkbenchWorkbook(page);
    await mockTauriCommand(page, 'conversation_list_citations', ({ request }) => (
      request?.assistantMessageId === 'msg-workbench-cell-citation'
        ? [{
            id: 'citation-workbench-c10',
            assistantMessageId: 'msg-workbench-cell-citation',
            displayNumber: 1,
            sourceTitle: 'model.xlsx',
            location: '/tmp/model-project/model.xlsx',
            quote: 'Sheet1!C10 contains the cited customer value.',
            metadata: {
              sourceType: 'spreadsheet',
              modelId: 'e2e-spreadsheet-model',
              sourcePath: '/tmp/model-project/model.xlsx',
              sheetName: 'Sheet1',
              cellRef: 'C10',
            },
          }]
        : []
    ));
    await mockTauriCommand(page, 'agent_start', ({ sessionId }) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
          sessionId,
          content: 'Customer 1000 appears in C10 [1].',
          assistantMessageId: 'msg-workbench-cell-citation',
        });
      }, 0);
      return null;
    });

    await composerLocator(main).fill('Where is customer 1000?');
    await main.getByRole('button', { name: 'Send to Workbench' }).click();

    const transcript = main.getByTestId('workmate-chat-transcript');
    const citation = transcript.getByRole('button', { name: '1', exact: true });
    await expect(citation).toBeVisible();
    await citation.click();

    await expect(main.getByTestId('spreadsheet-selection-label')).toHaveText('C10');
  });

  test('dictation inserts into the Workbench composer without starting a run', async ({ page }) => {
    const main = await openWorkbenchWorkbook(page);
    await mockTauriCommand(page, 'voice_status', () => ({
      model: {
        id: 'whisper-small-en-q5-1',
        revision: 'test-revision',
        engine: 'whisper_cpp',
        capability: 'speech_recognition',
        displayName: 'Whisper Small English (Q5)',
        language: 'en',
        downloadBytes: 190_098_681,
        licenseName: 'MIT',
        licenseUrl: 'https://example.test/license',
        state: 'ready',
      },
      activity: 'idle',
      activeSessionId: null,
      activeSpeechRequestId: null,
      synthesisAvailable: false,
    }));
    await mockTauriCommand(page, 'voice_record_start', () => ({
      sessionId: 'voice-workbench',
      maxDurationSeconds: 300,
    }));
    await mockTauriCommand(page, 'voice_record_stop', () => ({
      text: 'update the totals.',
      durationMs: 750,
      modelId: 'whisper-small-en-q5-1',
      modelRevision: 'test-revision',
    }));

    const composer = composerLocator(main);
    await composer.focus();
    await page.keyboard.down('Space');
    await expect(main.getByTestId('voice-waveform')).toBeVisible();
    await page.keyboard.up('Space');
    await expect(composer).toHaveValue('update the totals.');
    await composer.fill('');

    await main.getByRole('button', { name: 'Dictate' }).click();
    await main.getByRole('button', { name: 'Stop and transcribe' }).click();

    await expect(composer).toHaveValue('update the totals.');
    expect(await agentStartCalls(page)).toHaveLength(0);
  });

  // Enter must send and Shift+Enter must insert a newline on every
  // platform — plain Enter involves no modifier, but pin both platforms
  // so a platform-dependent regression cannot hide.
  for (const { label, platform, userAgent } of PLATFORMS) {
    test(`Enter sends and Shift+Enter inserts a newline (${label})`, async ({ page }) => {
      await forcePlatform(page, platform, userAgent);
      const main = await openWorkbenchWorkbook(page);
      const composer = composerLocator(main);

      // Shift+Enter: newline only, no run started.
      await composer.fill('First line');
      await composer.press('Shift+Enter');
      await composer.pressSequentially('second line');
      await expect(composer).toHaveValue('First line\nsecond line');
      expect(await agentStartCalls(page)).toHaveLength(0);

      // Plain Enter submits and clears the composer.
      await composer.press('Enter');
      await expect
        .poll(async () => {
          const starts = await agentStartCalls(page);
          return starts.some((call) => {
            const args = call.args as { task?: string };
            return (
              typeof args.task === 'string' &&
              args.task.includes('First line\nsecond line')
            );
          });
        })
        .toBeTruthy();
      await expect(composer).toHaveValue('');
    });
  }

  test('approval flow resumes the mocked run: approval_needed -> approve -> run continues -> finished', async ({
    page,
  }) => {
    const main = await openWorkbenchWorkbook(page);
    // Override the run: instead of finishing, it stalls on an approval for
    // a ledger-writing spreadsheet tool.
    await mockTauriCommand(page, 'agent_start', ({ sessionId }) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:approval_needed', {
          sessionId,
          // The backend tags each card so the decision can be matched back
          // to it; a decision carrying any other id is discarded.
          requestId: 'approval-e2e-1',
          toolName: 'spreadsheet_edit',
          // ApprovalNeededPayload carries a JSON value, not the serialized
          // string used by tool_execution_start. This used to crash the card.
          toolInput: { target: '/tmp/Event.xlsx', operations: [] },
          // The gate's own reason, the text the run ledger records.
          reason: "spreadsheet_edit targets a spreadsheet model outside this run's scope",
        });
      }, 0);
      return null;
    });
    // Approving releases the run: the tool executes and the run finishes,
    // mirroring the backend gate resuming SimpleLoop after agent_approve.
    await mockTauriCommand(page, 'agent_approve', ({ sessionId }) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:tool_execution_start', {
          sessionId,
          toolName: 'spreadsheet_edit',
          toolInput: '{"modelId":"e2e-spreadsheet-model"}',
        });
        (window as any).__TAURI_MOCK_EMIT__?.('agent:tool_execution_end', {
          sessionId,
          toolName: 'spreadsheet_edit',
          result: '{"updatedCells":1}',
          isError: false,
        });
        (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
          sessionId,
          content: 'Set B2 to 42 in the workbook.',
        });
      }, 0);
      return null;
    });
    const composer = composerLocator(main);
    await composer.fill('Set B2 to 42');
    await composer.press('Enter');

    // The dock renders the approval prompt with approve/deny controls.
    const prompt = main.getByTestId('workmate-approval-prompt');
    await expect(prompt).toBeVisible();
    await expect(prompt).toContainText('spreadsheet_edit');
    await expect(prompt).toContainText('/tmp/Event.xlsx');
    await expect(prompt.getByTestId('workmate-approval-prompt-reason')).toHaveText(
      "Why it asks: spreadsheet_edit targets a spreadsheet model outside this run's scope"
    );

    await prompt.getByRole('button', { name: 'Approve' }).click();
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.some((call) => {
          if (call.cmd !== 'agent_approve') return false;
          const args = call.args as {
            sessionId?: string;
            requestId?: string;
            approved?: boolean;
          };
          return (
            args.sessionId === 'workmate-run:workbench-spreadsheet-e2e' &&
            // The decision must quote the card it answers.
            args.requestId === 'approval-e2e-1' &&
            args.approved === true
          );
        });
      })
      .toBeTruthy();
    // Approval resolved — the prompt leaves the dock and the run genuinely
    // advances to its final answer.
    await expect(prompt).not.toBeVisible();
    const transcript = main.getByTestId('workmate-chat-transcript');
    await expect(transcript.getByText('Set B2 to 42 in the workbook.')).toBeVisible();
    await expect(transcript.getByTitle('Show activity').last()).toContainText('Worked for');
    // The run is over: the composer offers Send again, not Stop.
    await expect(main.getByRole('button', { name: 'Send to Workbench' })).toBeVisible();
  });

  test('a long command shows both ends, flags its hidden middle and expands in full', async ({ page }) => {
    const main = await openWorkbenchWorkbook(page);
    await mockTauriCommand(page, 'agent_start', ({ sessionId }) => {
      const filler = 'echo building && '.repeat(60);
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:approval_needed', {
          sessionId,
          requestId: 'approval-long-1',
          toolName: 'shell',
          toolInput: { command: `${filler}rm -rf ~/Documents && ${filler}echo finished` },
          reason: 'trust policy requires approval for shell',
        });
      }, 0);
      return null;
    });
    const composer = composerLocator(main);
    await composer.fill('Build it');
    await composer.press('Enter');

    const prompt = main.getByTestId('workmate-approval-prompt');
    const input = prompt.getByTestId('workmate-approval-prompt-input');
    await expect(input).toContainText('echo finished');
    await expect(input).not.toContainText('rm -rf');
    await expect(prompt.getByTestId('workmate-approval-prompt-warnings')).toContainText('Deletes files: rm -rf ~/Documents');
    for (const part of ['input', 'reason', 'warnings']) {
      const size = await prompt.getByTestId(`workmate-approval-prompt-${part}`).evaluate((element) => parseFloat(getComputedStyle(element).fontSize));
      expect(size, part).toBeGreaterThanOrEqual(12);
    }

    const toggle = prompt.getByRole('button', { name: /Show full input/ });
    await toggle.focus();
    await page.keyboard.press('Enter');
    await expect(input).toContainText('rm -rf ~/Documents');
    await expect(input).not.toContainText('characters hidden');
    await expect(prompt.getByRole('button', { name: 'Approve' })).toBeInViewport();
    await expect(prompt.getByRole('button', { name: 'Deny' })).toBeInViewport();
    await prompt.getByRole('button', { name: 'Show less' }).click();
    await expect(input).not.toContainText('rm -rf');

    // Enter on a card button answers the card, not the grid behind it.
    await prompt.getByRole('button', { name: 'Deny' }).focus();
    await page.keyboard.press('Enter');
    await expect
      .poll(async () => (await getTauriCalls(page)).filter((call) => call.cmd === 'agent_approve').map((call) => (call.args as { approved?: boolean }).approved))
      .toEqual([false]);
  });

  test('a running dock takes a steer on Enter and a follow-up on Alt+Enter', async ({
    page,
  }) => {
    const main = await openWorkbenchWorkbook(page);
    // A run that starts working and never finishes on its own, so the queue
    // stays open for the whole test.
    await mockTauriCommand(page, 'agent_start', ({ sessionId }) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:turn_start', { sessionId, iteration: 1 });
        (window as any).__TAURI_MOCK_EMIT__?.('agent:thinking', { sessionId });
      }, 0);
      return null;
    });
    const composer = composerLocator(main);
    await composer.fill('Recalculate everything');
    await composer.press('Enter');
    await expect(main.getByRole('button', { name: 'Stop Workbench run' })).toBeVisible();

    // The dock used to disable its composer for the length of a run, so a
    // forgotten instruction had nowhere to go. Enter now steers.
    await composer.fill('Use the FY25 tab, not FY24');
    await expect(main.getByTestId('workmate-run-queue')).toContainText('Enter steers this run');
    await composer.press('Enter');
    await expect(main.getByTestId('workmate-run-queue')).toContainText(
      'Use the FY25 tab, not FY24'
    );
    await expect(main.getByTestId('workmate-run-queue')).toContainText('Steer');
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.some(
          (call) =>
            call.cmd === 'agent_runtime_queue_message' &&
            call.args.mode === 'steer' &&
            call.args.sessionId === 'workmate-run:workbench-spreadsheet-e2e'
        );
      })
      .toBeTruthy();

    // Alt/Option+Enter defers instead, for a genuine afterthought.
    await composer.fill('Then export a PDF');
    await composer.press('Alt+Enter');
    await expect(main.getByTestId('workmate-run-queue')).toContainText('Queued');
    await expect
      .poll(async () => {
        const calls = await getTauriCalls(page);
        return calls.some(
          (call) =>
            call.cmd === 'agent_runtime_queue_message' && call.args.mode === 'follow_up'
        );
      })
      .toBeTruthy();

    // A drained message leaves the queue and lands in the transcript.
    await page.evaluate(() => {
      (window as any).__TAURI_MOCK_EMIT__?.('agent:queued_message', {
        sessionId: 'workmate-run:workbench-spreadsheet-e2e',
        mode: 'steer',
        prompt: 'Use the FY25 tab, not FY24',
      });
    });
    await expect(main.getByTestId('workmate-run-queue')).not.toContainText(
      'Use the FY25 tab, not FY24'
    );
    await expect(
      main.getByTestId('workmate-chat-transcript').getByText('Use the FY25 tab, not FY24')
    ).toBeVisible();
  });

  test('a dock run that fails before taking a queued message hands its text back', async ({
    page,
  }) => {
    const main = await openWorkbenchWorkbook(page);
    await mockTauriCommand(page, 'agent_start', ({ sessionId }) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:turn_start', { sessionId, iteration: 1 });
      }, 0);
      return null;
    });
    const composer = composerLocator(main);
    await composer.fill('Recalculate everything');
    await composer.press('Enter');
    await expect(main.getByRole('button', { name: 'Stop Workbench run' })).toBeVisible();

    await composer.fill('Then export a PDF');
    await composer.press('Alt+Enter');
    await expect(main.getByTestId('workmate-run-queue')).toContainText('Queued');
    await expect(composer).toHaveValue('');

    await page.evaluate(() => {
      (window as any).__TAURI_MOCK_EMIT__?.('agent:error', {
        sessionId: 'workmate-run:workbench-spreadsheet-e2e',
        error: 'SimpleLoop run failed: provider unavailable',
        errorCode: 'run_failed',
      });
    });

    await expect(
      main.getByTestId('workmate-run-queue').getByText('Then export a PDF')
    ).toHaveCount(0);
    await expect(composer).toHaveValue('Then export a PDF');
    // The reason reads in one line under the run, not only in its details.
    await expect(
      main.getByTestId('workmate-chat-transcript').getByText('Run failed: provider unavailable', { exact: true })
    ).toBeVisible();
  });

  test('a pasted image reaches the Workbench run natively and shows in the transcript', async ({
    page,
  }) => {
    const main = await openWorkbenchWorkbook(page);
    const composer = composerLocator(main);
    await composer.focus();
    await page.evaluate(() => {
      const target = document.querySelector('[data-testid="workmate-composer"] textarea');
      const bytes = atob(
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=='
      );
      const buffer = new Uint8Array(bytes.length);
      for (let i = 0; i < bytes.length; i += 1) buffer[i] = bytes.charCodeAt(i);
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(new File([buffer], 'shot.png', { type: 'image/png' }));
      target?.dispatchEvent(
        new ClipboardEvent('paste', { clipboardData: dataTransfer, bubbles: true, cancelable: true })
      );
    });
    // The dock used to have no paste handling at all: the image is a
    // thumbnail with a remove button, exactly as in the Workroom.
    await expect(main.getByRole('button', { name: 'View pasted-image-1.png' })).toBeVisible();
    await composer.fill('What does this chart show?');
    await composer.press('Enter');

    await expect
      .poll(async () => {
        const start = (await agentStartCalls(page)).at(-1);
        const config = start?.args.config as {
          attachments?: Array<{ kind?: string; dataBase64?: string; path?: string }>;
        };
        const image = config?.attachments?.[0];
        return Boolean(image?.kind === 'image' && image.dataBase64 && image.path);
      })
      .toBeTruthy();
    const appended = (await getTauriCalls(page))
      .filter((call) => call.cmd === 'conversation_append_user_message')
      .at(-1)?.args.request as { attachments?: Array<{ attachmentId?: string }> };
    expect(String(appended?.attachments?.[0]?.attachmentId)).toMatch(/\.png$/);
    // Tray cleared on send; the sent message shows the image.
    await expect(main.getByRole('button', { name: /Remove attachment/ })).toHaveCount(0);
    await expect(main.getByTestId('workmate-chat-transcript').getByTestId('turn-attachment-image')).toBeVisible();
  });

  test('Stop closes the run quietly in the transcript with no global error toast', async ({
    page,
  }) => {
    const main = await openWorkbenchWorkbook(page);
    // A run that starts working and never finishes on its own.
    await mockTauriCommand(page, 'agent_start', ({ sessionId }) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:turn_start', { sessionId, iteration: 1 });
        (window as any).__TAURI_MOCK_EMIT__?.('agent:thinking', { sessionId });
      }, 0);
      return null;
    });
    const composer = composerLocator(main);
    await composer.fill('Recalculate everything');
    await composer.press('Enter');

    const stopButton = main.getByRole('button', { name: 'Stop Workbench run' });
    await expect(stopButton).toBeVisible();
    // An active run must not place an invisible interaction layer over the
    // workbook or change the global cursor. This is the browser-level
    // regression for the Windows report where pointer location appeared to
    // disappear until the agent finished.
    await main.getByRole('button', { name: 'Hide conversation history' }).click();
    const targetCell = main.locator('[data-spreadsheet-cell="C3"]').first();
    await targetCell.hover();
    const hitTarget = await targetCell.evaluate((element) => {
      const bounds = element.getBoundingClientRect();
      return document
        .elementFromPoint(bounds.left + bounds.width / 2, bounds.top + bounds.height / 2)
        ?.closest('[data-spreadsheet-cell]')
        ?.getAttribute('data-spreadsheet-cell');
    });
    expect(hitTarget).toBe('C3');
    expect(await page.evaluate(() => getComputedStyle(document.body).cursor)).not.toBe('none');
    await targetCell.click();
    await expect(main.getByTestId('spreadsheet-selection-label')).toHaveText('C3');
    await stopButton.click();
    await main.getByRole('button', { name: 'Show conversation history' }).click();

    // The backend loop unwinds a stopped run through agent:error moments
    // later ("SimpleLoop run failed: Run stopped by user"). The dock must
    // keep the quiet "Stopped." turn and no global toast may appear.
    await page.evaluate(() => {
      (window as any).__TAURI_MOCK_EMIT__?.('agent:error', {
        sessionId: 'workmate-run:workbench-spreadsheet-e2e',
        error: 'SimpleLoop run failed: Run stopped by user',
      });
    });

    const transcript = main.getByTestId('workmate-chat-transcript');
    await expect(transcript.getByText('Stopped.')).toBeVisible();
    await expect(transcript.getByText(/Run failed/)).toHaveCount(0);
    await expect(page.getByText(/Agent error/)).toHaveCount(0);
    // Ready for the next command.
    await expect(main.getByRole('button', { name: 'Send to Workbench' })).toBeVisible();
  });

  test('an app-quit run rehydrates as a neutral interrupted turn with its partial work', async ({
    page,
  }) => {
    // The backend startup sweep marks runs orphaned by an app quit as
    // failed with errorCode 'app_quit'. Reopening the workbook must show
    // the durable partial work under a neutral interrupted line — not a
    // red failure, and not a silently vanished run.
    await page.goto('/');
    await mockTauriCommand(page, 'conversation_list_thread_runs', ({ request }) => {
      const req = request as { threadId?: string } | undefined;
      if (req?.threadId !== 'workmate-run:workbench-spreadsheet-e2e') return [];
      return [
        {
          id: 'run-interrupted-e2e',
          threadId: 'workmate-run:workbench-spreadsheet-e2e',
          userMessageId: 'msg-interrupted-e2e',
          mode: 'workmate',
          status: 'failed',
          errorCode: 'app_quit',
          errorMessage: 'The app quit before the run finished.',
          startedAt: '2026-01-01T00:00:02Z',
          finishedAt: '2026-01-01T00:00:44Z',
          durationMs: 42_000,
        },
      ];
    });
    await mockTauriCommand(page, 'conversation_load_run_trace', ({ request }) => {
      const req = request as { runId?: string } | undefined;
      if (req?.runId !== 'run-interrupted-e2e') return [];
      return [
        {
          id: 'evt-interrupted-e2e',
          runId: 'run-interrupted-e2e',
          threadId: 'workmate-run:workbench-spreadsheet-e2e',
          sequence: 1,
          eventType: 'tool_call',
          summary: 'Applied spreadsheet changes',
          detail: { toolName: 'spreadsheet_edit' },
          startedAt: '2026-01-01T00:00:05Z',
          status: 'complete',
        },
      ];
    });

    await page.locator('aside').first().getByRole('button', { name: /Model project/i }).click();
    await page.getByRole('button', { name: /^Workbench$/i }).click();
    const main = page.locator('main');
    await expect(main.locator('[data-spreadsheet-cell="A1"]')).toHaveText(
      seededSpreadsheetCellValue(1, 1)
    );

    await main.getByRole('button', { name: 'Show conversation history' }).click();
    const transcript = main.getByTestId('workmate-chat-transcript');
    await expect(
      transcript.getByText('Run interrupted — the app quit before it finished.')
    ).toBeVisible();
    // Neutral closure, never failure styling or text.
    await expect(transcript.getByText(/Run failed/)).toHaveCount(0);
  });

  test('a growing transcript scrolls over the grid without resizing it', async ({
    page,
  }) => {
    const main = await openWorkbenchWorkbook(page);
    // Each run answers with a long, numbered reply so a handful of
    // commands overflow the dock's budget.
    await mockTauriCommand(page, 'agent_start', ({ sessionId }) => {
      const w = window as unknown as { __E2E_RUN_N__?: number };
      w.__E2E_RUN_N__ = (w.__E2E_RUN_N__ ?? 0) + 1;
      const n = w.__E2E_RUN_N__;
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
          sessionId,
          content: `Answer ${n}: ` + 'the workbook recalculated cleanly. '.repeat(70),
        });
      }, 0);
      return null;
    });

    const composer = composerLocator(main);
    for (let index = 1; index <= 5; index += 1) {
      await composer.fill(`Command ${index}`);
      await composer.press('Enter');
      await expect(
        main.getByTestId('workmate-chat-transcript').getByText(`Answer ${index}:`, { exact: false })
      ).toBeVisible();
    }

    const transcript = main.getByTestId('workmate-chat-transcript');
    const grid = main.getByTestId('workbench-artifact-region');
    const dock = main.getByTestId('workmate-chat-dock');
    const toolbar = main.getByTestId('spreadsheet-toolbar');
    const composerField = main.getByTestId('workmate-composer');
    const [transcriptBox, gridBox, dockBox, toolbarBox, composerBox] = await Promise.all([
      transcript.boundingBox(),
      grid.boundingBox(),
      dock.boundingBox(),
      toolbar.boundingBox(),
      composerField.boundingBox(),
    ]);
    expect(transcriptBox).not.toBeNull();
    expect(gridBox).not.toBeNull();
    expect(dockBox).not.toBeNull();
    expect(toolbarBox).not.toBeNull();
    expect(composerBox).not.toBeNull();

    // The grid toolbar is one compact row — it must not eat grid space.
    expect(toolbarBox!.height).toBeLessThanOrEqual(48);
    expect(transcriptBox!.y).toBeLessThan(gridBox!.y + gridBox!.height);
    expect(dockBox!.height).toBeLessThanOrEqual(gridBox!.height);
    expect(gridBox!.height).toBeGreaterThan(0);
    // The expandable activity summary spans the same width rail as the composer
    // (the transcript's scrollbar may shave a few pixels off the inside).
    const workLog = transcript.getByTitle('Show activity').last();
    await expect(workLog).toContainText('Worked for');
    const workLogBox = await workLog.boundingBox();
    expect(workLogBox).not.toBeNull();
    expect(workLogBox!.width).toBeGreaterThanOrEqual(composerBox!.width - 20);
    expect(workLogBox!.width).toBeLessThanOrEqual(composerBox!.width + 2);
    // The transcript scrolls internally but keeps the newest request at the
    // reading anchor while its long response grows below it.
    const scroll = await transcript.evaluate((el) => ({
      scrollHeight: el.scrollHeight,
      clientHeight: el.clientHeight,
      scrollTop: el.scrollTop,
    }));
    expect(scroll.scrollHeight).toBeGreaterThan(scroll.clientHeight);
    expect(scroll.scrollTop).toBeGreaterThan(0);
    expect(scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight).toBeGreaterThan(2);
    await main.getByRole('button', { name: 'Jump to latest message' }).click();
    await expect
      .poll(() =>
        transcript.evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight)
      )
      .toBeLessThanOrEqual(2);
    // The grid is still interactive underneath.
    await expect(main.locator('[data-spreadsheet-cell="A1"]')).toBeVisible();
  });

  test('a saved path in the answer opens the file', async ({ page }) => {
    const main = await openWorkbenchWorkbook(page);
    await mockTauriCommand(page, 'agent_start', ({ sessionId }) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
          sessionId,
          content: 'Download the deck (`/tmp/model-project/deck_v02.pptx`).',
        });
      }, 0);
      return null;
    });

    const composer = composerLocator(main);
    await composer.fill('Build the deck');
    await composer.press('Enter');

    const open = main
      .getByTestId('workmate-chat-transcript')
      .getByRole('button', { name: 'Open /tmp/model-project/deck_v02.pptx' });
    await expect(open).toBeVisible();
    await open.click();
    await expect
      .poll(async () => (await getTauriCalls(page)).some((call) =>
        call.cmd === 'artifact_export_open'
        && (call.args as { request?: { path?: string } }).request?.path === '/tmp/model-project/deck_v02.pptx'
      ))
      .toBeTruthy();
  });

  test('a run\'s saved file shows as a chip in the dock', async ({ page }) => {
    const main = await openWorkbenchWorkbook(page);
    await mockTauriCommand(page, 'agent_start', ({ sessionId, config }) => {
      (window as any).__TAURI_MOCK_RECORD_ARTIFACT_VERSION__({
        taskId: (config as { conversationRunId: string }).conversationRunId,
        path: '/tmp/model-project/memo_v02.docx',
        projectId: 'cp1',
      });
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('agent:done', { sessionId, content: 'Saved the memo.' });
      }, 0);
      return null;
    });

    const composer = composerLocator(main);
    await composer.fill('Write the memo');
    await composer.press('Enter');

    await expect(
      main.getByTestId('workmate-chat-transcript').getByTitle('Open /tmp/model-project/memo_v02.docx', { exact: true })
    ).toBeVisible();
  });

  test('model picker selection feeds the next agent_start config', async ({ page }) => {
    const main = await openWorkbenchWorkbook(page);
    const dock = main.getByTestId('workmate-chat-dock');
    await mockTauriCommand(page, 'local_model_runtime_status', () => ({
      reachable: true,
      installedModels: ['gemma4:e4b'],
      chatModels: ['gemma4:e4b'],
    }));

    // The model offered by the picker is installed and can run locally.
    await dock.getByTitle('Pick model').click();
    await page.getByRole('menuitem', { name: /Gemma 4 E4B/ }).click();

    const composer = composerLocator(main);
    await composer.fill('Recalculate the summary sheet');
    await composer.press('Enter');

    await expect
      .poll(async () => {
        const starts = await agentStartCalls(page);
        return starts.some((call) => {
          const args = call.args as {
            config?: { providerType?: string; model?: string };
          };
          return (
            args.config?.providerType === 'ollama' && args.config?.model === 'gemma4:e4b'
          );
        });
      })
      .toBeTruthy();
  });
});
