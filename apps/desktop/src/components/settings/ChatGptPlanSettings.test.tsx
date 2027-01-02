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
vi.mock('@/lib/chatgptPlan', () => ({ openChatGptUsage: () => {}, openPrivacyPolicy: () => {} }));
vi.mock('@/lib/confirmAction', () => ({ confirmAction: async () => false }));

import { ChatGptPlanSettings } from './ChatGptPlanSettings';

const signedOut: ChatGptStatus = { state: 'signed_out', email: null, planEnabled: false, ended: false, models: [] };
const row = (status: ChatGptStatus | null, problem: string | null = null) => {
  mocks.state = { status, problem };
  return renderToStaticMarkup(<ChatGptPlanSettings />);
};

describe('the ChatGPT plan row', () => {
  it('offers a sign-in while signed out, and says when the last one ended', () => {
    for (const status of [null, signedOut]) {
      const markup = row(status);
      expect(markup).toContain('Use your ChatGPT Plus or Pro plan in GlassWork. No API key needed.');
      expect(markup).toContain('Continue with ChatGPT');
      expect(markup).not.toContain('Sign out');
    }
    expect(row({ ...signedOut, ended: true })).toContain('Your ChatGPT sign-in has ended.');
  });

  it('waits with Cancel alone', () => {
    const markup = row({ ...signedOut, state: 'signing_in' });
    expect(markup).toContain('Waiting for sign-in');
    expect(markup).toContain('Cancel');
    expect(markup).not.toContain('Continue with ChatGPT');
  });

  it('shows the email, Manage usage and Sign out, and a way to turn plan use on', () => {
    const signedIn: ChatGptStatus = { ...signedOut, state: 'signed_in', email: 'ana@example.com', planEnabled: true };
    const markup = row(signedIn);
    for (const text of ['ana@example.com', 'Manage usage', 'Sign out']) expect(markup).toContain(text);
    expect(markup).not.toContain('Turn on plan use');
    const off = row({ ...signedIn, planEnabled: false });
    expect(off).toContain('Plan use is off');
    expect(off).toContain('Turn on plan use');
  });

  it('links the privacy policy before a sign-in, and only then', () => {
    for (const status of [null, signedOut]) expect(row(status)).toMatch(/<button[^>]*>privacy policy<\/button>/);
    expect(row({ ...signedOut, state: 'signing_in' })).not.toContain('privacy policy');
    expect(row({ ...signedOut, state: 'signed_in', planEnabled: true })).not.toContain('privacy policy');
  });

  it('announces a problem', () => {
    expect(row(signedOut, 'ChatGPT sign-in was declined, so nothing changed.')).toMatch(
      /role="alert"[^>]*>ChatGPT sign-in was declined/
    );
  });
});
