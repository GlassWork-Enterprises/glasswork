import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { ChatGptStatus } from '@/lib/ipc/chatgpt';

// A static render runs no effects, so no IPC is made. The store is replaced
// because a server render reads a zustand store's first state only.
const mocks = vi.hoisted(() => ({ state: {} as Record<string, unknown> }));
vi.mock('@/stores/chatgptStore', () => ({
  chatGptPlanReady: () => false,
  useChatGptStore: () => mocks.state,
}));
vi.mock('@/lib/chatgptPlan', () => ({
  CHATGPT_CONNECTION_ENDED: 'CONNECTION ENDED',
  CHATGPT_PLAN_STOPPED_BY_OPENAI: 'PLAN STOPPED BY OPENAI',
  openChatGptUsage: () => {},
  openPrivacyPolicy: () => {},
}));
vi.mock('@/lib/confirmAction', () => ({ confirmAction: async () => false }));

import { ChatGptSignIn } from '@/components/chatgpt/ChatGptSignIn';
import { ChatGptPlanSettings } from './ChatGptPlanSettings';

const signedOut: ChatGptStatus = { state: 'signed_out', email: null, planEnabled: false, ended: false, planStopped: false, models: [] };
const signedIn: ChatGptStatus = { ...signedOut, state: 'signed_in', email: 'ana@example.com', planEnabled: true };
const planOff: ChatGptStatus = { ...signedIn, planEnabled: false };
const PLANS = 'Only ChatGPT Plus and Pro plans supported.';

const set = (status: ChatGptStatus | null, more: Record<string, unknown> = {}) => {
  mocks.state = { status, models: [], problem: null, modelsError: null, planStillOff: false, ...more };
};
const row = (status: ChatGptStatus | null, more?: Record<string, unknown>) => {
  set(status, more);
  return renderToStaticMarkup(<ChatGptPlanSettings />);
};

describe('the ChatGPT plan in Settings', () => {
  it('shows the first-run screen\'s own sign-in, word for word', () => {
    for (const status of [null, signedOut, { ...signedOut, state: 'signing_in' as const }]) {
      const settings = row(status);
      expect(settings).toContain(renderToStaticMarkup(<ChatGptSignIn onConnected={() => {}} />));
    }
  });

  it('offers a sign-in with the privacy policy and the plans it takes', () => {
    for (const status of [null, signedOut]) {
      const markup = row(status);
      expect(markup).toContain('Continue with ChatGPT');
      expect(markup).toMatch(/<button[^>]*>Privacy policy<\/button>/);
      expect(markup).toContain(PLANS);
      expect(markup).not.toContain('Sign out');
      expect(markup).not.toContain('CONNECTION ENDED');
    }
  });

  it('offers the plain sign-in again when OpenAI ended the last one, and no warning', () => {
    const markup = row({ ...signedOut, ended: true });
    expect(markup).toContain('CONNECTION ENDED');
    expect(markup).toContain('Continue with ChatGPT');
    expect(markup).not.toContain('role="alert"');
  });

  it('waits with Cancel alone', () => {
    const markup = row({ ...signedOut, state: 'signing_in' });
    expect(markup).toContain('Finish signing in to ChatGPT in your browser.');
    expect(markup).toContain('Cancel');
    expect(markup).not.toContain('Continue with ChatGPT');
    expect(markup).not.toContain('Privacy policy');
  });

  it('shows the account, Manage usage and Sign out, and nothing to sign in to, once the plan is in use', () => {
    const markup = row(signedIn, { models: [{ slug: 'm', displayName: 'M' }] });
    for (const text of ['ana@example.com', 'Manage usage', 'Sign out']) expect(markup).toContain(text);
    for (const text of ['Turn on plan use', 'Continue with ChatGPT', 'Try again']) expect(markup).not.toContain(text);
  });

  it('tells plan use never allowed, taken back by OpenAI, and refused again apart', () => {
    const never = row(planOff);
    expect(never).toContain('Plan use is off');
    expect(never).toContain('Turn on plan use');
    expect(never).toContain(PLANS);
    expect(never).not.toContain('role="alert"');
    expect(never).not.toContain('Manage usage');

    const stopped = row({ ...planOff, planStopped: true });
    expect(stopped).toContain('PLAN STOPPED BY OPENAI');
    expect(stopped).toContain('Turn on plan use');
    expect(stopped).not.toContain('Plan use is off');
    expect(stopped.match(/ana@example\.com/g)).toHaveLength(1);

    const again = row(planOff, { planStillOff: true });
    expect(again).toContain('ChatGPT only accepts Plus and Pro subscriptions in third party apps like GlassWork');
    expect(again).toContain('Try again');
    expect(again).not.toContain('Turn on plan use');

    // ChatGPT's own access list is the next place to look, but only after a try.
    const access = 'Settings &gt; Security and login &gt; Sign in with ChatGPT';
    const stoppedAgain = row({ ...planOff, planStopped: true }, { planStillOff: true });
    for (const markup of [again, stoppedAgain]) expect(markup).toContain(access);
    for (const markup of [never, stopped]) expect(markup).not.toContain(access);
  });

  it('gives OpenAI\'s reason when the plan lists no model', () => {
    const markup = row(signedIn, { modelsError: 'OpenAI said no.' });
    expect(markup).toContain('ChatGPT only accepts Plus and Pro subscriptions');
    expect(markup).toContain('OpenAI said no.');
    expect(markup).not.toContain('Manage usage');
  });

  it('announces a problem', () => {
    const markup = row(signedOut, { problem: 'ChatGPT sign-in was declined.' });
    expect(markup).toContain('role="alert"');
    expect(markup).toContain('ChatGPT sign-in was declined.');
  });
});
