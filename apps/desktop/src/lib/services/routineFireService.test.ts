import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AppSettings } from '@/lib/ipc/settings';
import { api, tauriListen, type RoutineDuePayload } from '@/lib/tauri';
import { showError } from '@/lib/toast';
import { submitWorkroomTask } from '@/lib/services/workroomSubmitService';
import { useNavigationStore } from '@/stores/navigationStore';
import { useSettingsStore } from '@/stores/settingsStore';
import { initRoutineListener } from './routineFireService';

vi.mock('@/lib/tauri', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/lib/tauri')>()),
  tauriListen: vi.fn(),
}));
vi.mock('@/lib/toast', () => ({ showError: vi.fn(), showSuccess: vi.fn() }));
vi.mock('@/lib/services/workroomSubmitService', () => ({ submitWorkroomTask: vi.fn() }));

const PAYLOAD: RoutineDuePayload = {
  runId: 'run-1',
  routineId: 'routine-1',
  name: 'Morning sheet check',
  prompt: 'Check the sheet',
  mode: 'work',
  projectId: null,
  catchUp: false,
};

/** Fire one `routines:due` event and wait for its report. */
async function fire(defaultProvider: { providerType: string; model: string }, keys: Record<string, string>) {
  useSettingsStore.setState({ settings: { defaultProvider } as AppSettings, _apiKeyStored: new Map() });
  vi.spyOn(api, 'llmProviderCatalog').mockRejectedValue(new Error('no host'));
  vi.spyOn(api, 'hasApiKey').mockImplementation(async (provider) => provider in keys);
  const update = vi.spyOn(api, 'routineRunUpdate').mockResolvedValue(undefined);
  vi.mocked(tauriListen).mockClear().mockImplementation(async () => () => undefined);
  const stop = initRoutineListener();
  await vi.waitFor(() => expect(tauriListen).toHaveBeenCalledWith('routines:due', expect.any(Function)));
  const onDue = vi.mocked(tauriListen).mock.calls.find(([event]) => event === 'routines:due')![1];
  onDue(PAYLOAD);
  await vi.waitFor(() => expect(update).toHaveBeenCalled());
  stop();
  return update;
}

afterEach(() => {
  vi.restoreAllMocks();
  useNavigationStore.getState().setShowSettings(false);
});

describe('routine with a default that cannot run', () => {
  it('records the run as failed, says why, and starts nothing', async () => {
    for (const defaultProvider of [
      { providerType: 'anthropic', model: 'claude-opus-5' },
      { providerType: 'glasswork_pro', model: 'glassrouter/auto' },
      { providerType: '', model: '' },
    ]) {
      const update = await fire(defaultProvider, {});
      const [report] = update.mock.calls.at(-1)!;
      expect(report, defaultProvider.providerType).toMatchObject({ runId: 'run-1', status: 'failed' });
      expect(report.detail).toMatch(defaultProvider.providerType === 'anthropic' ? /no Anthropic API key/ : /No model provider/);
      expect(submitWorkroomTask).not.toHaveBeenCalled();
      // A routine fires in the background: no Settings over the user's work.
      expect(useNavigationStore.getState().showSettings).toBe(false);
      expect(showError).toHaveBeenLastCalledWith(expect.any(Error), 'Routine "Morning sheet check" could not run');
    }
  });
});
