import { test, expect } from '@playwright/test';
import { bypassOnboarding, getTauriCalls, installTauriMock } from './support/tauri-mock';

// The Effort menu beside the model picker (components/agent/EffortPicker.tsx).

test('effort is chosen per model, saved, and hidden where the model takes none', async ({ page }) => {
  await bypassOnboarding(page);
  await installTauriMock(page, {
    defaults: {
      get_settings: () =>
        (window as any).__EFFORT_SETTINGS__ ?? {
          defaultProvider: { providerType: 'anthropic', model: 'claude-opus-5-6' },
          agent: {},
          extensions: {},
        },
      update_settings: ({ settings }) => {
        (window as any).__EFFORT_SETTINGS__ = settings;
        return null;
      },
    },
  });
  await page.goto('/');

  const effort = page.getByTestId('workroom-composer').getByRole('button', { name: /^Effort:/ });
  await expect(effort).toHaveAccessibleName('Effort: Default');
  await effort.click();
  const levels = page.getByRole('menuitemradio');
  await expect(levels).toHaveText([/^Default\s*Medium$/, 'Low', 'Medium', 'High', 'Extra high', 'Max']);
  await expect(page.getByText('Higher effort is slower and costs more.')).toBeVisible();
  await page.getByRole('menuitemradio', { name: 'Extra high' }).click();
  await expect(effort).toHaveAccessibleName('Effort: Extra high');

  const saved = (await getTauriCalls(page)).filter((call) => call.cmd === 'update_settings').at(-1);
  expect((saved?.args.settings as any).agent.reasoningEfforts).toEqual({
    'anthropic/claude-opus-5-6': 'xhigh',
  });

  // A model with no levels shows no menu; the choice is still there after.
  const model = page.getByTestId('workroom-composer').getByRole('button', { name: /^Model:/ });
  const pick = async (name: string) => {
    await model.click();
    await page.getByPlaceholder('Search models...').fill(name);
    await page.getByRole('menuitem', { name, exact: true }).first().click();
  };
  await pick('Claude Haiku 4.5');
  await expect(model).toHaveAccessibleName('Model: Claude Haiku 4.5');
  await expect(effort).toHaveCount(0);
  // The default named is the level GlassWork sends, not the provider's own.
  await pick('OpenAI GPT-5.6 Sol');
  await effort.click();
  await expect(levels.first()).toHaveText(/^Default\s*High$/);
  await page.keyboard.press('Escape');
  await pick('Claude Opus 5.6');
  await expect(effort).toHaveAccessibleName('Effort: Extra high');
});
