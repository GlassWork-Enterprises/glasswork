import { expect, test } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

test.describe('Project-independent Chat', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page);
  });

  test('persists one Chat popup and ledger thread across Workroom and Workbench', async ({ page }) => {
    await page.goto('/');

    const header = page.locator('header');
    const surfaceNav = header.getByRole('navigation', { name: 'Surfaces' });
    const launcher = header.getByTestId('general-chat-launcher');
    await expect(launcher).toHaveCount(1);
    const workbenchBox = await surfaceNav.getByRole('button', { name: /^Workbench$/ }).boundingBox();
    const launcherBox = await launcher.boundingBox();
    if (!workbenchBox || !launcherBox) throw new Error('Title bar controls were not measurable');
    expect(launcherBox.x).toBeGreaterThanOrEqual(workbenchBox.x + workbenchBox.width);
    await launcher.click();
    const popup = page.getByTestId('general-chat-popup');
    await expect(popup).toBeVisible();

    const initialBox = await popup.boundingBox();
    const dragHandle = page.getByTestId('general-chat-drag-handle');
    const handleBox = await dragHandle.boundingBox();
    if (!initialBox || !handleBox) throw new Error('Chat popup was not measurable');
    await page.mouse.move(handleBox.x + handleBox.width / 2, handleBox.y + handleBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(handleBox.x + handleBox.width / 2 - 120, handleBox.y + 12, { steps: 8 });
    await page.mouse.up();
    const draggedBox = await popup.boundingBox();
    expect(draggedBox).not.toBeNull();
    expect(draggedBox!.x).toBeLessThan(initialBox.x - 60);
    expect(draggedBox!.x).toBeGreaterThanOrEqual(0);
    expect(draggedBox!.y).toBeGreaterThanOrEqual(0);

    const popupSurface = popup.locator('..');
    const surfaceBox = await popupSurface.boundingBox();
    const resizeHandle = popup.getByTestId('general-chat-resize-se');
    const resizeHandleBox = await resizeHandle.boundingBox();
    if (!surfaceBox || !resizeHandleBox) throw new Error('Chat resize surface was not measurable');
    await page.mouse.move(
      resizeHandleBox.x + resizeHandleBox.width / 2,
      resizeHandleBox.y + resizeHandleBox.height / 2,
    );
    await page.mouse.down();
    await page.mouse.move(resizeHandleBox.x + 100, resizeHandleBox.y + 70, { steps: 8 });
    await page.mouse.up();
    const resizedBox = await popup.boundingBox();
    expect(resizedBox).not.toBeNull();
    expect(resizedBox!.width).toBeGreaterThan(draggedBox!.width + 50);
    expect(resizedBox!.height).toBeGreaterThan(draggedBox!.height + 20);
    expect(resizedBox!.x + resizedBox!.width).toBeLessThanOrEqual(
      surfaceBox.x + surfaceBox.width + 1,
    );
    expect(resizedBox!.y + resizedBox!.height).toBeLessThanOrEqual(
      surfaceBox.y + surfaceBox.height + 1,
    );

    await popup.getByPlaceholder('Message GlassWork Chat').fill('What changed today?');
    await popup.getByRole('button', { name: 'Send message' }).click();
    const transcript = popup.getByTestId('general-chat-transcript');
    await expect(transcript.getByText('What changed today?', { exact: true })).toBeVisible();
    await expect(transcript.getByText('This is a mock Chat response', { exact: false })).toBeVisible();
    const runSummary = transcript.getByRole('button', {
      name: /^OpenAI GPT-4o Mini: Answered directly · \d+s$/,
    });
    await expect(runSummary).toBeVisible();
    await runSummary.click();
    await transcript.getByRole('button', { name: 'Details for Answered directly' }).click();
    await expect(transcript.getByText('No external tools', { exact: true })).toBeVisible();
    const resultTable = transcript.getByRole('table');
    await expect(resultTable).toBeVisible();
    await expect(resultTable.getByRole('columnheader', { name: 'Team' })).toBeVisible();
    await expect(resultTable.getByRole('cell', { name: 'Argentina' })).toBeVisible();
    const repeatedCitationChips = transcript.getByRole('button', { name: '1', exact: true });
    await expect(repeatedCitationChips).toHaveCount(2);
    await repeatedCitationChips.first().click();
    const citationInspector = popup.getByTestId('citation-inspector');
    await expect(citationInspector).toBeVisible();
    await expect(citationInspector.getByText('Mock Chat source', { exact: true })).toBeVisible();
    await expect(
      citationInspector.getByText('This passage was captured when the tool ran.', { exact: false }),
    ).toBeVisible();
    await expect(citationInspector.getByTestId('citation-passage-highlight')).toHaveText(
      'Mock evidence from the source.',
    );
    await repeatedCitationChips.last().click();
    await expect(citationInspector.getByTestId('citation-passage-highlight')).toHaveText(
      'Mock evidence from the source.',
    );
    await expect(citationInspector.getByText('https://example.com/mock-chat-source', { exact: true })).toHaveCount(1);
    await expect(citationInspector.getByText(/^Captured /)).toHaveCount(0);
    await expect(citationInspector.getByText(/^Snapshot /)).toHaveCount(0);
    await citationInspector.getByRole('button', { name: 'Open source URL' }).click();

    await popup.getByRole('button', { name: 'Chat actions for What changed today?' }).click();
    await page.getByRole('menuitem', { name: 'Rename chat' }).click();
    const activeRenameDialog = page.getByRole('dialog', { name: 'Rename chat' });
    await activeRenameDialog
      .getByRole('textbox', { name: 'New chat name' })
      .fill('Daily briefing');
    await activeRenameDialog.getByRole('button', { name: 'Rename' }).click();
    await expect(popup.getByText('Daily briefing', { exact: true })).toBeVisible();

    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await expect(page.getByTestId('general-chat-popup')).toBeVisible();
    await expect(page.getByTestId('citation-inspector')).toBeVisible();
    const workbenchPopupBox = await page.getByTestId('general-chat-popup').boundingBox();
    expect(workbenchPopupBox).not.toBeNull();
    expect(Math.abs(workbenchPopupBox!.width - resizedBox!.width)).toBeLessThan(2);
    await expect(
      page.getByTestId('general-chat-popup').getByText('This is a mock Chat response', { exact: false }),
    ).toBeVisible();
    await expect(
      page.getByTestId('general-chat-popup').getByText('Daily briefing', { exact: true }),
    ).toBeVisible();

    await page.getByTestId('general-chat-popup').getByRole('button', { name: 'Minimize Chat' }).click();
    await expect(page.getByTestId('general-chat-popup')).toHaveCount(0);
    await expect(header.getByTestId('general-chat-launcher')).toHaveCount(1);
    await header.getByTestId('general-chat-launcher').click();
    await expect(
      page.getByTestId('general-chat-popup').getByText('This is a mock Chat response', { exact: false }),
    ).toBeVisible();

    const reopenedPopup = page.getByTestId('general-chat-popup');
    await reopenedPopup.getByRole('button', { name: 'Recent chats' }).click();
    const chatRow = reopenedPopup.getByText('Daily briefing', { exact: true }).locator('..');
    await chatRow.hover();
    await reopenedPopup
      .getByRole('button', { name: 'Chat actions for Daily briefing' })
      .click();
    await page.getByRole('menuitem', { name: 'Rename chat' }).click();
    const renameDialog = page.getByRole('dialog', { name: 'Rename chat' });
    await renameDialog.getByRole('textbox', { name: 'New chat name' }).fill('Daily changes');
    await renameDialog.getByRole('button', { name: 'Rename' }).click();
    await expect(reopenedPopup.getByText('Daily changes', { exact: true })).toBeVisible();

    const renamedChatRow = reopenedPopup.getByText('Daily changes', { exact: true }).locator('..');
    await renamedChatRow.hover();
    await reopenedPopup.getByRole('button', { name: 'Chat actions for Daily changes' }).click();
    page.once('dialog', (dialog) => dialog.accept());
    await page.getByRole('menuitem', { name: 'Delete chat…' }).click();
    await expect(reopenedPopup.getByText('Daily changes', { exact: true })).toHaveCount(0);
    await expect(reopenedPopup.getByText('No chats yet.')).toBeVisible();

    const calls = await getTauriCalls(page);
    // One request starts the run. What it writes and how it configures the run
    // are the engine's (commands/general_chat_tests.rs).
    const starts = calls.filter((call) => call.cmd === 'general_chat_start');
    expect(starts.map((call) => call.args.request)).toEqual([
      expect.objectContaining({
        threadId: expect.stringMatching(/^thread_/),
        newThread: true,
        content: 'What changed today?',
        editOfMessageId: null,
      }),
    ]);
    const sourceOpen = calls.find((call) => call.cmd === 'plugin:shell|open');
    expect(JSON.stringify(sourceOpen?.args)).toContain('https://example.com/mock-chat-source');
    expect(
      calls
        .filter((call) => call.cmd === 'conversation_rename_thread')
        .map((call) => (call.args.request as { title?: string })?.title),
    ).toEqual(['Daily briefing', 'Daily changes']);
    expect(calls.some((call) => call.cmd === 'conversation_delete_thread')).toBe(true);
  });

  test('the managed default asks for a model before Chat writes a thread or starts a run', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        get_settings: () => ({
          defaultProvider: { providerType: 'glasswork_pro', model: 'glassrouter/auto' },
          agent: {},
          extensions: { runTree: true },
        }),
      },
    });
    await page.goto('/');
    await page.getByTestId('general-chat-launcher').click();
    const popup = page.getByTestId('general-chat-popup');
    const composer = popup.getByPlaceholder('Message GlassWork Chat');
    await composer.fill('What changed today?');
    await popup.getByRole('button', { name: 'Send message' }).click();

    const setup = page.getByRole('dialog', { name: 'Connect a model to use AI' });
    await expect(setup.getByText(/No model provider is connected yet/)).toBeVisible();
    await expect(composer).toHaveValue('What changed today?');
    const commands = (await getTauriCalls(page)).map((call) => call.cmd);
    for (const cmd of ['general_chat_start', 'agent_start', 'conversation_append_user_message']) {
      expect(commands, cmd).not.toContain(cmd);
    }
  });

  test('supports dictation and manual read-aloud without changing Chat submission', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        voice_status: () => ({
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
          synthesisAvailable: true,
        }),
        voice_record_start: () => ({ sessionId: 'voice-chat', maxDurationSeconds: 300 }),
        voice_record_stop: () => ({
          text: 'spoken question.',
          durationMs: 800,
          modelId: 'whisper-small-en-q5-1',
          modelRevision: 'test-revision',
        }),
        voice_speak: () => null,
        voice_speak_stop: () => null,
      },
    });
    await page.goto('/');
    await page.getByTestId('general-chat-launcher').click();
    const popup = page.getByTestId('general-chat-popup');
    const composer = popup.getByPlaceholder('Message GlassWork Chat');

    await composer.focus();
    await page.keyboard.down('Space');
    await expect(popup.getByTestId('voice-waveform')).toBeVisible();
    await page.keyboard.up('Space');
    await expect(composer).toHaveValue('spoken question.');
    await composer.fill('');

    await popup.getByRole('button', { name: 'Dictate' }).click();
    await popup.getByRole('button', { name: 'Stop and transcribe' }).click();
    await expect(composer).toHaveValue('spoken question.');
    expect((await getTauriCalls(page)).some((call) => call.cmd === 'general_chat_start')).toBe(false);

    await popup.getByRole('button', { name: 'Send message' }).click();
    await expect(popup.getByText('This is a mock Chat response', { exact: false })).toBeVisible();
    await popup.getByRole('button', { name: 'Read response aloud' }).click();
    await expect(popup.getByRole('button', { name: 'Stop speaking' })).toBeVisible();

    const speakCall = (await getTauriCalls(page)).find((call) => call.cmd === 'voice_speak');
    const spokenText = String((speakCall?.args.request as { text?: string })?.text ?? '');
    expect(spokenText).toContain('This is a mock Chat response');
    expect(spokenText).not.toContain('https://');
    expect(spokenText).not.toMatch(/\[\d+]/);

    await popup.getByRole('button', { name: 'Stop speaking' }).click();
    expect((await getTauriCalls(page)).some((call) => call.cmd === 'voice_speak_stop')).toBe(true);
  });

  test('renames the active Chat from its title menu', async ({ page }) => {
    await page.goto('/');
    await page.getByTestId('general-chat-launcher').click();
    const popup = page.getByTestId('general-chat-popup');
    await popup.getByPlaceholder('Message GlassWork Chat').fill('Name this conversation');
    await popup.getByRole('button', { name: 'Send message' }).click();
    await expect(popup.getByText('This is a mock Chat response', { exact: false })).toBeVisible();

    await popup.getByRole('button', { name: 'Chat actions for Name this conversation' }).click();
    await page.getByRole('menuitem', { name: 'Rename chat' }).click();
    const dialog = page.getByRole('dialog', { name: 'Rename chat' });
    await dialog.getByRole('textbox', { name: 'New chat name' }).fill('Renamed conversation');
    await dialog.getByRole('button', { name: 'Rename' }).click();

    await expect(popup.getByText('Renamed conversation', { exact: true })).toBeVisible();
  });
});
