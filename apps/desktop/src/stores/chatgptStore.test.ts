import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ChatGptStatus } from '@/lib/ipc/chatgpt';

const mocks = vi.hoisted(() => ({
  api: {
    chatgptStatus: vi.fn(),
    chatgptSignIn: vi.fn(),
    chatgptCancelSignIn: vi.fn(),
    chatgptSignOut: vi.fn(),
    chatgptModels: vi.fn(),
  },
  adopt: vi.fn(),
  showSuccess: vi.fn(),
}));

vi.mock('@/lib/tauri', () => ({ api: mocks.api }));
vi.mock('@/lib/firstRun', () => ({ adoptChatGptModelAsDefault: mocks.adopt }));
vi.mock('@/lib/toast', () => ({ showSuccess: mocks.showSuccess }));

import { chatGptPlanReady, useChatGptStore } from './chatgptStore';

const MODEL = { slug: 'gpt-5.6-sol', displayName: 'GPT-5.6 Sol' };
const signedOut: ChatGptStatus = { state: 'signed_out', email: null, planEnabled: false, ended: false, planStopped: false, models: [] };
const signedIn: ChatGptStatus = {
  state: 'signed_in', email: 'ana@example.com', planEnabled: true, ended: false, planStopped: false, models: [],
};
const store = () => useChatGptStore.getState();

describe('the ChatGPT plan sign-in', () => {
  beforeEach(() => {
    useChatGptStore.setState({ status: signedOut, models: [], modelsError: null, problem: null, planStillOff: false });
    mocks.api.chatgptStatus.mockResolvedValue(signedOut);
    mocks.api.chatgptModels.mockResolvedValue({ models: [MODEL], error: null });
    mocks.adopt.mockResolvedValue(null);
  });

  it('is ready only while signed in with plan use on', () => {
    expect(chatGptPlanReady(null)).toBe(false);
    expect(chatGptPlanReady(signedOut)).toBe(false);
    expect(chatGptPlanReady({ ...signedIn, state: 'signing_in' })).toBe(false);
    expect(chatGptPlanReady({ ...signedIn, planEnabled: false })).toBe(false);
    expect(chatGptPlanReady(signedIn)).toBe(true);
  });

  it('waits, then signs in, loads the models, and keeps a default that works without a word', async () => {
    let finish: (status: ChatGptStatus) => void = () => {};
    mocks.api.chatgptSignIn.mockReturnValue(new Promise<ChatGptStatus>((resolve) => { finish = resolve; }));
    const signingIn = store().signIn();
    expect(store().status?.state).toBe('signing_in');
    finish(signedIn);
    await signingIn;
    expect(store()).toMatchObject({ status: signedIn, models: [MODEL], problem: null });
    expect(mocks.adopt).toHaveBeenCalledWith([MODEL]);
    expect(mocks.showSuccess).not.toHaveBeenCalled();
  });

  it('says so when the sign-in also set the default model', async () => {
    mocks.api.chatgptSignIn.mockResolvedValue(signedIn);
    mocks.adopt.mockResolvedValue(MODEL);
    await store().signIn();
    expect(mocks.showSuccess).toHaveBeenCalledWith(
      'Signed in to ChatGPT',
      'GPT-5.6 Sol on your ChatGPT plan is now your default model.',
      { force: true }
    );
  });

  it('asks for no models after a cancelled sign-in or one without plan use', async () => {
    for (const status of [signedOut, { ...signedIn, planEnabled: false }]) {
      mocks.api.chatgptSignIn.mockResolvedValue(status);
      await store().signIn();
      expect(store()).toMatchObject({ status, problem: null });
    }
    expect(mocks.api.chatgptModels).not.toHaveBeenCalled();
    expect(mocks.adopt).not.toHaveBeenCalled();
  });

  it('knows when plan use stayed off though it was asked for, and not after a first sign-in or a cancel', async () => {
    const off = { ...signedIn, planEnabled: false };
    mocks.api.chatgptSignIn.mockResolvedValue(off);
    await store().signIn();
    expect(store().planStillOff).toBe(false);
    await store().signIn();
    expect(store().planStillOff).toBe(true);

    mocks.api.chatgptCancelSignIn.mockResolvedValue(undefined);
    mocks.api.chatgptSignIn.mockImplementation(async () => {
      await store().cancelSignIn();
      return off;
    });
    await store().signIn();
    expect(store().planStillOff).toBe(false);
  });

  it('shows why a sign-in failed over what the host still holds', async () => {
    mocks.api.chatgptSignIn.mockRejectedValue('ChatGPT sign-in was declined.');
    await store().signIn();
    expect(store()).toMatchObject({
      status: signedOut,
      problem: 'ChatGPT sign-in was declined.',
    });
  });

  it('says when OpenAI did not confirm a sign-out', async () => {
    useChatGptStore.setState({ status: signedIn });
    mocks.api.chatgptSignOut.mockResolvedValue({ confirmed: true });
    await store().signOut();
    expect(store()).toMatchObject({ status: signedOut, problem: null });

    mocks.api.chatgptSignOut.mockResolvedValue({ confirmed: false });
    await store().signOut();
    expect(store().status).toEqual(signedOut);
    expect(store().problem).toMatch(/OpenAI did not confirm it.*disconnect GlassWork in ChatGPT's settings/);
  });

  it('keeps the last good model list when it cannot be renewed', async () => {
    useChatGptStore.setState({ status: signedIn, models: [MODEL] });
    mocks.api.chatgptModels.mockResolvedValue({ models: [MODEL], error: 'offline' });
    await store().loadModels();
    expect(store()).toMatchObject({ models: [MODEL], modelsError: 'offline' });
    mocks.api.chatgptModels.mockRejectedValue(new Error('ipc down'));
    await store().loadModels();
    expect(store()).toMatchObject({ models: [MODEL], modelsError: 'ipc down' });
  });
});
