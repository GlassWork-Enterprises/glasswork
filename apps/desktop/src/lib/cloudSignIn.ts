import { appProtocol } from './buildIdentity';
import type { CloudAccount } from '@/lib/ipc/account';
/**
 * Account sign-in helper. Coordinates the browser-redirect dance:
 *
 *   1. Generate a random `state` string (CSRF nonce; stored in
 *      sessionStorage).
 *   2. Open `<cloudApiBase>/auth/desktop-start?state=<state>` in the system
 *      browser.
 *   3. User completes WorkOS AuthKit sign-in.
 *   4. Account service redirects to `glasswork://auth/callback?code=…&state=…`.
 *   5. Tauri's deep-link plugin fires an event; listener verifies `state`
 *      matches, exchanges the one-time code for a token over HTTPS, calls
 *      `cloud_save_token`, and resolves.
 *
 * Includes a timeout so the UI can bail out if the user closes the browser
 * without completing sign-in.
 */

import { onOpenUrl } from '@tauri-apps/plugin-deep-link';
import { openInBrowser } from './shell';import { api } from './tauri';

const STATE_STORAGE_KEY = 'glasswork-cloud-signin-state';

interface CallbackPayload {
  token?: string;
  code?: string;
  state: string;
}

export interface GrCapturePayload {
  projectId: string;
  title: string;
  url: string;
  content: string;
}

/** Parse a `glasswork://auth/callback?code=…&state=…` URL into its parts.
 *  Older cloud builds used `token=…`; keep accepting it so old alpha links do
 *  not fail abruptly while deployments roll forward. */
export function parseAuthCallback(rawUrl: string): CallbackPayload | null {
  let url: URL;
  try {
    url = new URL(rawUrl);
  } catch {
    return null;
  }
  if (url.protocol !== appProtocol()) return null;
  const path = (url.hostname + url.pathname).replace(/\/+$/, '');
  if (path !== 'auth/callback' && path !== 'auth/callback/') return null;
  const token = url.searchParams.get('token');
  const code = url.searchParams.get('code');
  const state = url.searchParams.get('state') ?? '';
  if (!token && !code) return null;
  return {
    ...(token ? { token } : {}),
    ...(code ? { code } : {}),
    state,
  };
}

/**
 * Stable per-install id sent with the token exchange as an abuse signal
 * (the account service rate-limits and reviews signups per device/IP).
 * Random UUID, no hardware identifiers — carries nothing about the user.
 */
function installDeviceId(): string {
  const key = 'glasswork.deviceId';
  try {
    const existing = localStorage.getItem(key);
    if (existing) return existing;
    const created = crypto.randomUUID();
    localStorage.setItem(key, created);
    return created;
  } catch {
    return 'unavailable';
  }
}

async function exchangeDesktopAuthCode(base: string, code: string, state: string): Promise<string> {
  const response = await fetch(`${base}/auth/desktop-token`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ code, state, deviceId: installDeviceId() }),
  });
  const body = await response.json().catch(() => null) as { token?: string; error?: { message?: string } } | null;
  if (!response.ok || !body?.token) {
    throw new Error(body?.error?.message ?? 'Could not complete sign-in.');
  }
  return body.token;
}

/** Parse a `glasswork://auth/error?reason=…` URL. */
export function parseAuthError(rawUrl: string): { reason: string; state: string } | null {
  let url: URL;
  try {
    url = new URL(rawUrl);
  } catch {
    return null;
  }
  if (url.protocol !== appProtocol()) return null;
  const path = (url.hostname + url.pathname).replace(/\/+$/, '');
  if (path !== 'auth/error' && path !== 'auth/error/') return null;
  return {
    reason: url.searchParams.get('reason') ?? 'unknown',
    state: url.searchParams.get('state') ?? '',
  };
}

export function parseGrCapture(rawUrl: string): GrCapturePayload | null {
  let url: URL;
  try {
    url = new URL(rawUrl);
  } catch {
    return null;
  }
  if (url.protocol !== appProtocol()) return null;
  const path = (url.hostname + url.pathname).replace(/\/+$/, '');
  // `gr/capture` is the current deep-link path. The old `knowledge/capture`
  // path is kept so links minted before the Grounded Research rename keep
  // working.
  if (path !== 'gr/capture' && path !== 'knowledge/capture') return null;
  const projectId = url.searchParams.get('projectId') ?? '';
  const title = url.searchParams.get('title') ?? 'Captured web page';
  const sourceUrl = url.searchParams.get('url') ?? '';
  const content = url.searchParams.get('content') ?? url.searchParams.get('selection') ?? sourceUrl;
  if (!projectId || !content.trim()) return null;
  return { projectId, title, url: sourceUrl, content };
}

function randomState(): string {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  return Array.from(bytes).map((b) => b.toString(16).padStart(2, '0')).join('');
}

export interface SignInOptions {
  /** Override the base URL of the account service. Defaults to production. */
  cloudApiBase?: string;
  /** Optional provider hint for the hosted sign-in surface. */
  provider?: CloudSignInProvider;
  /** Whether the hosted surface should open sign-up or sign-in first. */
  intent?: CloudSignInIntent;
  /** How long to wait for the browser callback before rejecting. Default 5 min. */
  timeoutMs?: number;
}

export type CloudSignInProvider = 'google' | 'apple' | 'github' | 'slack' | 'account';
export type CloudSignInIntent = 'signup' | 'signin';

export interface SignInResult {
  account: CloudAccount;
  token: string;
}

/** Start the browser-based WorkOS AuthKit sign-in flow. Resolves when the deep link
 *  fires and the token has been saved locally; rejects on timeout, state
 *  mismatch, or a deep link with an error payload. */
export async function startCloudSignIn(options: SignInOptions = {}): Promise<SignInResult> {
  const state = randomState();
  sessionStorage.setItem(STATE_STORAGE_KEY, state);

  const base = (options.cloudApiBase || 'https://api.glasswork.app').replace(/\/+$/, '');
  const signInUrl = new URL(`${base}/auth/desktop-start`);
  signInUrl.searchParams.set('state', state);
  if (options.provider) {
    signInUrl.searchParams.set('provider', options.provider);
  }
  if (options.intent) {
    signInUrl.searchParams.set('intent', options.intent);
  }

  const timeoutMs = options.timeoutMs ?? 5 * 60 * 1000;

  return new Promise<SignInResult>((resolve, reject) => {
    let unlisten: (() => void) | null = null;
    let timer: ReturnType<typeof setTimeout> | null = null;

    const cleanup = () => {
      if (unlisten) {
        try { unlisten(); } catch { /* ignore */ }
        unlisten = null;
      }
      if (timer) {
        clearTimeout(timer);
        timer = null;
      }
      sessionStorage.removeItem(STATE_STORAGE_KEY);
    };

    const handleUrl = async (urls: string[] | string) => {
      const list = Array.isArray(urls) ? urls : [urls];
      for (const raw of list) {
        const err = parseAuthError(raw);
        if (err) {
          cleanup();
          reject(new Error(`Sign-in failed: ${err.reason}`));
          return;
        }
        const callback = parseAuthCallback(raw);
        if (!callback) continue;
        if (callback.state !== state) {
          cleanup();
          reject(new Error('Sign-in state mismatch — possible CSRF, ignoring.'));
          return;
        }
        try {
          const token = callback.token ?? await exchangeDesktopAuthCode(base, callback.code!, callback.state);
          const account = await api.cloudSaveToken(token);
          cleanup();
          resolve({ account, token });
        } catch (e) {
          cleanup();
          reject(e instanceof Error ? e : new Error(String(e)));
        }
        return;
      }
    };

    // Hook up the deep-link listener before opening the browser so we
    // don't miss a very-fast callback.
    onOpenUrl((urls) => {
      void handleUrl(urls);
    })
      .then((fn) => {
        unlisten = fn;
      })
      .catch((e) => {
        cleanup();
        reject(e);
      });

    // Open the browser after the listener is attached. Using a microtask
    // here is fine — Tauri's deep-link queues URLs received before the
    // listener attaches, so any race is safe.
    openInBrowser(signInUrl.toString()).catch((e) => {
      cleanup();
      reject(e);
    });

    timer = setTimeout(() => {
      cleanup();
      reject(new Error('Sign-in timed out. Please try again.'));
    }, timeoutMs);
  });
}

/** Permanent deep-link listener — wire this up in App.tsx on mount so that
 *  `glasswork://` URLs opened at any time (not just during a sign-in
 *  in progress) get routed sensibly. Returns the unlisten function. */
export async function registerPermanentDeepLinkListener(
  onAuthCallback: (payload: CallbackPayload) => void,
  onAuthError: (payload: { reason: string; state: string }) => void,
  onGrCapture?: (payload: GrCapturePayload) => void,
): Promise<() => void> {
  return onOpenUrl((urls) => {
    const list = Array.isArray(urls) ? urls : [urls];
    for (const raw of list) {
      const cb = parseAuthCallback(raw);
      if (cb) { onAuthCallback(cb); continue; }
      const err = parseAuthError(raw);
      if (err) { onAuthError(err); continue; }
      const capture = parseGrCapture(raw);
      if (capture && onGrCapture) { onGrCapture(capture); continue; }
    }
  });
}
