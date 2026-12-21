import { test, expect } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

function listProjects() {
  return [
    {
      id: 'wp1',
      name: 'Research Project',
      workingDirectory: '/tmp/research',
      additionalDirectories: [],
      pinned: false,
      sortOrder: 0,
      collapsed: false,
      permissionLevel: 'standard',
      projectType: 'workroom',
      createdAt: '2026-01-01T00:00:00Z',
      lastActivityAt: '2026-01-01T00:00:00Z',
    },
  ];
}

test.describe('App chrome navigation', () => {
  test.beforeEach(async ({ page }) => {
    await bypassOnboarding(page);
    await installTauriMock(page);
  });

  test('title bar exposes Workroom, Workbench, and global Chat', async ({ page }) => {
    await page.goto('/');
    await expect(page.locator('header nav[aria-label="Surfaces"]')).toHaveCount(1);
    await expect(page.locator('header').getByAltText('GlassWork')).toBeVisible();
    await expect(page.locator('header').getByRole('button', { name: /^Workroom$/ })).toBeVisible();
    await expect(page.locator('header').getByRole('button', { name: /^Workbench$/ })).toBeVisible();
    const chatLauncher = page.locator('header').getByTestId('general-chat-launcher');
    await expect(chatLauncher).toBeVisible();
    await expect(chatLauncher).toContainText('Chat');
    await expect(
      page.locator('header').getByRole('button', { name: /^Collapse sources sidebar$/i })
    ).toBeVisible();
    await expect(
      page.locator('header').getByRole('button', { name: /^Expand output sidebar$/i })
    ).toBeVisible();
    await expect(
      page.locator('header nav[aria-label="Surfaces"]').getByTestId('general-chat-launcher'),
    ).toHaveCount(0);

    // The locked layout: sidebar toggle → logo → Workroom → Workbench share
    // one equal gap; Chat is pinned on the right, just left of Settings.
    const header = page.locator('header');
    const sourcesToggle = header.getByRole('button', { name: /^Collapse sources sidebar$/i });
    const logo = header.getByTestId('titlebar-logo');
    const workroom = header.getByRole('button', { name: /^Workroom$/ });
    const workbench = header.getByRole('button', { name: /^Workbench$/ });
    const feedback = header.getByTestId('feedback-button');
    const settings = header.getByRole('button', { name: /^Settings$/ });
    const boxes = await Promise.all([
      sourcesToggle.boundingBox(),
      logo.boundingBox(),
      workroom.boundingBox(),
      workbench.boundingBox(),
      chatLauncher.boundingBox(),
      feedback.boundingBox(),
      settings.boundingBox(),
    ]);
    if (boxes.some((box) => !box)) throw new Error('Title bar controls were not measurable');
    const [sourcesBox, logoBox, workroomBox, workbenchBox, chatBox, feedbackBox, settingsBox] =
      boxes as NonNullable<(typeof boxes)[number]>[];
    const gaps = [
      logoBox.x - (sourcesBox.x + sourcesBox.width),
      workroomBox.x - (logoBox.x + logoBox.width),
      workbenchBox.x - (workroomBox.x + workroomBox.width),
    ];
    expect(Math.max(...gaps) - Math.min(...gaps)).toBeLessThanOrEqual(1);
    // Chat sits right of the drag band, immediately left of the Feedback
    // button (a divider apart) which leads into Account, never adjacent to
    // the surface cluster.
    expect(chatBox.x).toBeGreaterThan(workbenchBox.x + workbenchBox.width + 100);
    const chatToFeedback = feedbackBox.x - (chatBox.x + chatBox.width);
    expect(chatToFeedback).toBeGreaterThan(0);
    expect(chatToFeedback).toBeLessThanOrEqual(32);
    const feedbackToSettings = settingsBox.x - (feedbackBox.x + feedbackBox.width);
    expect(feedbackToSettings).toBeGreaterThan(0);
    expect(feedbackToSettings).toBeLessThanOrEqual(32);
  });

  test('double-clicking blank title-bar chrome toggles maximize, but controls do not', async ({
    page,
  }) => {
    await page.goto('/');
    const header = page.locator('header');
    const headerBox = await header.boundingBox();
    const workbenchBox = await header.getByRole('button', { name: /^Workbench$/ }).boundingBox();
    const chatBox = await header.getByTestId('general-chat-launcher').boundingBox();
    if (!headerBox || !workbenchBox || !chatBox) {
      throw new Error('Title bar geometry was not measurable');
    }
    // Exercise the real middle-height blank band rather than dispatching a
    // synthetic event at the header element. The old immediate startDragging
    // call swallowed this physical double-click in the native webview. The
    // blank band now lives between the surface cluster and the pinned Chat.
    await page.mouse.dblclick(
      (workbenchBox.x + workbenchBox.width + chatBox.x) / 2,
      headerBox.y + headerBox.height / 2
    );
    await expect
      .poll(async () =>
        (await getTauriCalls(page)).filter(
          (call) => call.cmd === 'plugin:window|toggle_maximize'
        ).length
      )
      .toBe(1);

    await header.getByRole('button', { name: /^Workbench$/ }).dblclick();
    const calls = await getTauriCalls(page);
    expect(
      calls.filter((call) => call.cmd === 'plugin:window|toggle_maximize')
    ).toHaveLength(1);
  });

  test('macOS delegates blank title-bar double-click to the native drag region', async ({ page }) => {
    await page.addInitScript(() => {
      Object.defineProperty(navigator, 'platform', { get: () => 'MacIntel' });
      Object.defineProperty(navigator, 'userAgent', {
        get: () => 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)',
      });
    });
    await page.goto('/');
    const header = page.locator('header');
    const box = await header.boundingBox();
    if (!box) throw new Error('Title bar geometry was not measurable');
    await page.mouse.dblclick(box.x + box.width / 2, box.y + box.height / 2);
    expect(
      (await getTauriCalls(page)).filter(
        (call) => call.cmd === 'plugin:window|toggle_maximize'
      )
    ).toHaveLength(0);
  });

  test('workspace is active by default', async ({ page }) => {
    await page.goto('/');
    await expect(page.getByRole('button', { name: /New Project/i })).toBeVisible();
    await expect(page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i })).toBeVisible();
  });

  test('Workroom composer restores its focus and caret after a Workbench round trip', async ({
    page,
  }) => {
    await page.goto('/');
    const textarea = page.locator('main').getByRole('textbox', { name: /Ask anything/i });
    await textarea.fill('Alpha omega');
    await textarea.evaluate((element: HTMLTextAreaElement) => {
      element.focus();
      element.setSelectionRange(6, 6);
    });

    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await page.locator('header').getByRole('button', { name: /^Workroom$/ }).click();

    await expect(textarea).toBeFocused();
    await expect
      .poll(() => textarea.evaluate((element: HTMLTextAreaElement) => element.selectionStart))
      .toBe(6);
  });

  test('Workbench surface renders without the extension registry', async ({ page }) => {
    await page.goto('/');
    await page.locator('header').getByRole('button', { name: /^Workbench$/ }).click();
    await expect(
      page.locator('header').getByRole('button', { name: /sources sidebar/i })
    ).toHaveCount(0);
    await expect(
      page.locator('header').getByRole('button', { name: /output sidebar/i })
    ).toHaveCount(0);
    await expect(page.getByText('Workbench artifact modes are disabled.')).toHaveCount(0);
    await expect(page.locator('main').getByRole('button', { name: 'Add Sources' })).toBeVisible();
    await expect(
      page.locator('main').getByText('Workbench will choose the right document workspace', { exact: false })
    ).toBeVisible();
  });

  test('Grounded Research is available from the Workroom mode selector', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listProjects,
      },
    });
    await page.goto('/');
    await page.locator('aside').getByRole('button', { name: 'Research Project' }).click();
    await page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i }).click();
    await page.getByRole('menuitem', { name: /^Grounded Research$/i }).click();
    await expect(page.locator('main').getByRole('button', { name: /^Agent mode: Grounded Research$/i })).toBeVisible();
    await expect(page.locator('main').getByText('What should we research?')).toBeVisible();
    for (const label of [
      'Briefing',
      'Study guide / FAQ / Timeline',
      'Mind map',
      'Flashcards',
    ]) {
      await expect(page.locator('main').getByRole('button', { name: label })).toBeVisible();
    }

    await page.locator('main').getByRole('button', { name: 'Briefing' }).click();
    const outputRail = page.locator('main aside').last();
    await expect(outputRail.getByText('Briefing', { exact: true }).first()).toBeVisible();
    await expect(outputRail.getByText(/Generated briefing from/i)).toBeVisible();
    const calls = await getTauriCalls(page);
    expect(
      calls.some((call) => call.cmd === 'gr_generate_artifact' && call.args.artifactType === 'briefing')
    ).toBeTruthy();

    await expect(page.locator('main').getByRole('tab', { name: /^Sources$/ })).toHaveCount(0);
    await expect(page.locator('main').getByRole('tab', { name: /^Evidence$/ })).toHaveCount(0);
    await expect(page.locator('main').getByRole('tab', { name: /^Studio$/ })).toHaveCount(0);
    await expect(page.locator('main').getByText('Research progress')).toHaveCount(0);
    await expect(page.locator('aside').first().getByText('Sources', { exact: true }).first()).toBeVisible();
    await expect(page.locator('aside').first().getByText('Grounded Sources')).toHaveCount(0);
  });

  test('header does not expose the removed Grounded Research side-panel toggle', async ({ page }) => {
    await page.goto('/');

    await expect(page.locator('header').getByRole('button', { name: /^Expand side panel$/i })).toHaveCount(0);
    await expect(page.locator('header').getByRole('button', { name: /^Collapse side panel$/i })).toHaveCount(0);
  });

  test('switching back to Work closes the Grounded Research side panel', async ({ page }) => {
    await installTauriMock(page, {
      defaults: {
        list_projects: listProjects,
      },
    });
    await page.goto('/');
    await page.locator('aside').getByRole('button', { name: 'Research Project' }).click();
    await page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i }).click();
    await page.getByRole('menuitem', { name: /^Grounded Research$/i }).click();
    await page.locator('main').getByRole('button', { name: /^Agent mode: Grounded Research$/i }).click();
    await page.getByRole('menuitem', { name: /^Work mode$/i }).click();

    await expect(
      page.locator('main aside').filter({ hasText: 'Grounded Research' })
    ).toHaveCount(0);
    await expect(page.locator('main').getByRole('button', { name: /^Agent mode: Work mode$/i })).toBeVisible();
  });
});
