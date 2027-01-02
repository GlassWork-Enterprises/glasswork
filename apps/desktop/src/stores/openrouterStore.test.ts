import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  api: { hasApiKey: vi.fn(), openrouterConnect: vi.fn(), openrouterCancelConnect: vi.fn() },
  adopt: vi.fn(),
  confirm: vi.fn(),
  noteApiKeySaved: vi.fn(),
  showSuccess: vi.fn(),
  showError: vi.fn(),
}));

vi.mock('@/lib/tauri', () => ({ api: mocks.api }));
vi.mock('@/lib/firstRun', () => ({ adoptSavedKeyAsDefault: mocks.adopt }));
vi.mock('@/lib/confirmAction', () => ({ confirmAction: mocks.confirm }));
vi.mock('@/lib/toast', () => ({ showSuccess: mocks.showSuccess, showError: mocks.showError }));
vi.mock('@/stores/settingsStore', () => ({
  useSettingsStore: { getState: () => ({ noteApiKeySaved: mocks.noteApiKeySaved }) },
}));

import { useOpenRouterStore } from './openrouterStore';

const store = () => useOpenRouterStore.getState();

describe('Connect OpenRouter', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useOpenRouterStore.setState({ waiting: false, problem: null, connections: 0 });
    mocks.api.hasApiKey.mockResolvedValue(false);
    mocks.api.openrouterConnect.mockResolvedValue(true);
    mocks.api.openrouterCancelConnect.mockResolvedValue(undefined);
    mocks.adopt.mockResolvedValue(null);
  });

  it('waits for the browser once, then notes the key, without asking anything', async () => {
    let finish: (connected: boolean) => void = () => {};
    mocks.api.openrouterConnect.mockReturnValue(new Promise<boolean>((resolve) => { finish = resolve; }));
    const connecting = store().connect();
    await vi.waitFor(() => expect(store().waiting).toBe(true));
    await store().connect();
    expect(mocks.api.openrouterConnect).toHaveBeenCalledTimes(1);
    expect(mocks.noteApiKeySaved).not.toHaveBeenCalled();
    finish(true);
    await connecting;
    expect(store()).toMatchObject({ waiting: false, problem: null, connections: 1 });
    expect(mocks.noteApiKeySaved).toHaveBeenCalledWith('openrouter');
    expect(mocks.confirm).not.toHaveBeenCalled();
    expect(mocks.showSuccess).toHaveBeenCalledWith('Connected OpenRouter', undefined, { force: true });
  });

  it('says so when it also set the default model', async () => {
    mocks.adopt.mockResolvedValue({ providerType: 'openrouter', providerName: 'OpenRouter', model: 'maker/model' });
    await store().connect();
    expect(mocks.adopt).toHaveBeenCalledWith(['openrouter']);
    expect(mocks.showSuccess).toHaveBeenCalledWith(
      'Connected OpenRouter', 'maker/model from OpenRouter is now your default model.', { force: true }
    );
  });

  it('asks before it replaces a saved key, and opens no browser on a no', async () => {
    mocks.api.hasApiKey.mockResolvedValue(true);
    mocks.confirm.mockResolvedValue(false);
    await store().connect();
    expect(mocks.confirm).toHaveBeenCalledWith(expect.stringContaining('Replace the OpenRouter API key'), 'Replace');
    expect(mocks.api.openrouterConnect).not.toHaveBeenCalled();
    expect(store()).toMatchObject({ waiting: false, problem: null, connections: 0 });

    mocks.confirm.mockResolvedValue(true);
    await store().connect();
    expect(store().connections).toBe(1);
  });

  it('opens no browser while the vault cannot say whether a key is saved', async () => {
    mocks.api.hasApiKey.mockRejectedValue('The vault is locked.');
    await store().connect();
    expect(mocks.api.openrouterConnect).not.toHaveBeenCalled();
    expect(store()).toMatchObject({ waiting: false, problem: 'The vault is locked.' });
  });

  it('notes no key after a cancel or a refusal, and only the refusal says why', async () => {
    mocks.api.openrouterConnect.mockResolvedValue(false);
    await store().connect();
    expect(store()).toMatchObject({ waiting: false, problem: null, connections: 0 });

    mocks.api.openrouterConnect.mockRejectedValue('OpenRouter did not approve GlassWork.');
    await store().connect();
    expect(store()).toMatchObject({ waiting: false, problem: 'OpenRouter did not approve GlassWork.', connections: 0 });
    expect(mocks.noteApiKeySaved).not.toHaveBeenCalled();
    expect(mocks.adopt).not.toHaveBeenCalled();
  });

  it('stays connected when the default model could not be changed', async () => {
    mocks.adopt.mockRejectedValue(new Error('disk full'));
    await store().connect();
    expect(mocks.showError).toHaveBeenCalledWith(
      expect.any(Error), 'OpenRouter is connected, but the default model could not be updated', { force: true }
    );
    expect(store()).toMatchObject({ problem: null, connections: 1 });
  });
});
