import assert from 'node:assert/strict';
import { afterEach, beforeEach, describe, it } from 'node:test';
import { createApp } from '../src/app.js';
import { hashApiToken } from '../src/auth.js';
import type { ApiTokenRecord, CreateApiTokenInput } from '../src/db/client.js';
import {
  BaseFakeCloudDatabase,
  fakeWorkOsIdentity,
} from './helpers/fakeCloudDatabase.js';

class AuthFakeDb extends BaseFakeCloudDatabase {
  tokensCreated: CreateApiTokenInput[] = [];

  async createApiToken(input: CreateApiTokenInput): Promise<ApiTokenRecord> {
    this.tokensCreated.push(input);
    return {
      id: `token-${this.tokensCreated.length}`,
      label: input.label ?? null,
      lastUsedAt: null,
      createdAt: new Date(),
    };
  }
}

async function extractHandoffCallbackUrl(res: Response): Promise<URL> {
  assert.equal(res.status, 200);
  const html = await res.text();
  assert.match(html, /Authentication successful/);
  const match = html.match(/id="open-glasswork" href="([^"]+)"/);
  assert.ok(match?.[1], 'handoff link should be present');
  return new URL(match[1].replace(/&amp;/g, '&'));
}

function decodeState(state: string): Record<string, unknown> {
  return JSON.parse(Buffer.from(state.split('.')[1]!, 'base64url').toString('utf8')) as Record<string, unknown>;
}

describe('desktop auth routes', () => {
  const savedEnv: Record<string, string | undefined> = {};

  beforeEach(() => {
    for (const key of [
      'WORKOS_API_KEY',
      'WORKOS_CLIENT_ID',
      'WORKOS_REDIRECT_URI',
      'APP_URL',
      'GLASSWORK_WEB_URL',
      'STRIPE_PRO_CHECKOUT_URL',
      'WORKOS_PRO_CHECKOUT_URL',
    ]) {
      savedEnv[key] = process.env[key];
    }
    process.env.WORKOS_API_KEY = 'sk_test_workos';
    process.env.WORKOS_CLIENT_ID = 'client_test_123';
    process.env.APP_URL = 'https://api.glasswork.app';
    delete process.env.WORKOS_REDIRECT_URI;
    delete process.env.STRIPE_PRO_CHECKOUT_URL;
    delete process.env.WORKOS_PRO_CHECKOUT_URL;
  });

  afterEach(() => {
    for (const [key, value] of Object.entries(savedEnv)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  });

  it('GET /auth/desktop-start returns 503 when WorkOS is unset', async () => {
    delete process.env.WORKOS_API_KEY;
    delete process.env.WORKOS_CLIENT_ID;
    const database = new AuthFakeDb();
    const app = createApp({ database, enableLogger: false });
    const res = await app.fetch(new Request('http://localhost/auth/desktop-start'));
    assert.equal(res.status, 503);
  });

  it('GET /auth/desktop-start redirects to WorkOS AuthKit with our callback URL embedded', async () => {
    const database = new AuthFakeDb();
    const app = createApp({ database, enableLogger: false });
    const res = await app.fetch(new Request('http://localhost/auth/desktop-start?state=abc123'));
    assert.equal(res.status, 302);
    const location = res.headers.get('location')!;
    const url = new URL(location);

    assert.match(url.origin + url.pathname, /workos\.com\/user_management\/authorize$/);
    assert.equal(url.searchParams.get('client_id'), 'client_test_123');
    assert.equal(url.searchParams.get('provider'), 'authkit');
    assert.equal(url.searchParams.get('redirect_uri'), 'https://api.glasswork.app/auth/workos/callback');
    assert.equal(url.searchParams.get('screen_hint'), 'sign-up');
    assert.equal(url.searchParams.get('state'), 'abc123');
  });

  it('GET /auth/desktop-start can prefer the hosted sign-in surface for returning users', async () => {
    const database = new AuthFakeDb();
    const app = createApp({ database, enableLogger: false });
    const res = await app.fetch(new Request('http://localhost/auth/desktop-start?state=abc123&intent=signin'));
    assert.equal(res.status, 302);
    const url = new URL(res.headers.get('location')!);
    assert.equal(url.searchParams.get('screen_hint'), 'sign-in');
  });

  it('GET /auth/desktop-start generates a state if none provided', async () => {
    const database = new AuthFakeDb();
    const app = createApp({ database, enableLogger: false });
    const res = await app.fetch(new Request('http://localhost/auth/desktop-start'));
    const url = new URL(res.headers.get('location')!);
    const state = url.searchParams.get('state');
    assert.ok(state && state.length > 0, 'state should be auto-generated');
  });

  it('GET /auth/web-start encodes plan state for website signups', async () => {
    const database = new AuthFakeDb();
    const app = createApp({ database, enableLogger: false });
    const res = await app.fetch(new Request('http://localhost/auth/web-start?plan=pro'));
    assert.equal(res.status, 302);
    const url = new URL(res.headers.get('location')!);
    const state = url.searchParams.get('state');
    assert.ok(state, 'state should be set');
    assert.equal(decodeState(state!).plan, 'pro');
    assert.equal(url.searchParams.get('screen_hint'), 'sign-up');
  });

  it('GET /auth/workos/callback redirects to error URL if no code is present', async () => {
    const database = new AuthFakeDb();
    const app = createApp({ database, enableLogger: false });
    const res = await app.fetch(new Request('http://localhost/auth/workos/callback?state=xyz'));
    assert.equal(res.status, 302);
    const location = res.headers.get('location')!;
    assert.ok(location.startsWith('glasswork://auth/error'));
    assert.ok(location.includes('reason=no_code'));
    assert.ok(location.includes('state=xyz'));
  });

  it('GET /auth/workos/callback redirects to error if WorkOS rejects the code', async () => {
    const database = new AuthFakeDb();
    const app = createApp({
      database,
      enableLogger: false,
      authenticateWorkOsCode: async () => null,
    });
    const res = await app.fetch(new Request('http://localhost/auth/workos/callback?code=bad&state=xyz'));
    assert.equal(res.status, 302);
    const location = res.headers.get('location')!;
    assert.ok(location.includes('reason=invalid_code'));
  });

  it('GET /auth/workos/callback rejects an unverified email without creating a user or token', async () => {
    const database = new AuthFakeDb();
    const app = createApp({
      database,
      enableLogger: false,
      authenticateWorkOsCode: async () => fakeWorkOsIdentity({ user: { emailVerified: false } }),
      generateDesktopToken: () => 'gw_test_should_not_be_used',
    });
    const res = await app.fetch(new Request('http://localhost/auth/workos/callback?code=real&state=xyz'));
    assert.equal(res.status, 302);
    assert.ok(res.headers.get('location')!.includes('reason=email_not_verified'));
    // No user synced and no desktop token minted for an unverified email.
    assert.equal(database.identityUsers.length, 0);
    assert.equal(database.tokensCreated.length, 0);
  });

  it('GET /auth/workos/callback returns a handoff page with a one-time code and exchanges it for a token', async () => {
    const database = new AuthFakeDb();
    const app = createApp({
      database,
      enableLogger: false,
      authenticateWorkOsCode: async () => fakeWorkOsIdentity(),
      generateDesktopToken: () => 'gw_test_abc123def456',
    });
    const res = await app.fetch(new Request('http://localhost/auth/workos/callback?code=real&state=xyz'));
    const url = await extractHandoffCallbackUrl(res);
    assert.equal(url.protocol, 'glasswork:');
    assert.equal(url.hostname + url.pathname, 'auth/callback');
    assert.equal(url.searchParams.get('token'), null);
    const code = url.searchParams.get('code');
    assert.ok(code);
    assert.equal(url.searchParams.get('state'), 'xyz');

    assert.equal(database.identityUsers.length, 1);
    assert.equal(database.identityUsers[0]?.provider, 'workos');
    assert.equal(database.identityUsers[0]?.identityId, 'workos-user-1');
    // No token exists until the desktop exchanges the code.
    assert.equal(database.tokensCreated.length, 0);
    assert.deepEqual([...database.desktopAuthCodes.values()].map(({ userId, state }) => ({ userId, state })), [{ userId: 'user-1', state: 'xyz' }]);

    const exchange = await app.fetch(new Request('http://localhost/auth/desktop-token', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ code, state: 'xyz' }),
    }));
    assert.equal(exchange.status, 200);
    assert.deepEqual(await exchange.json(), { token: 'gw_test_abc123def456' });
    assert.deepEqual(database.tokensCreated, [
      { userId: 'user-1', tokenHash: hashApiToken('gw_test_abc123def456'), label: 'Desktop' },
    ]);

    const replay = await app.fetch(new Request('http://localhost/auth/desktop-token', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ code, state: 'xyz' }),
    }));
    assert.equal(replay.status, 400);
    assert.equal(database.tokensCreated.length, 1);
  });

  it('GET /auth/workos/callback redirects web Pro signups to Stripe checkout', async () => {
    process.env.STRIPE_PRO_CHECKOUT_URL = 'https://buy.stripe.com/test_123';
    const database = new AuthFakeDb();
    const app = createApp({
      database,
      enableLogger: false,
      authenticateWorkOsCode: async () => fakeWorkOsIdentity(),
    });
    const start = await app.fetch(new Request('http://localhost/auth/web-start?plan=pro'));
    const state = new URL(start.headers.get('location')!).searchParams.get('state');
    assert.ok(state);

    const cookie = start.headers.get('set-cookie')!;
    assert.match(cookie, /^gw_web_signup=[0-9a-f]{32};.*HttpOnly; Secure; SameSite=Lax/);
    const callback = await app.fetch(new Request(`http://localhost/auth/workos/callback?code=real&state=${state}`, {
      headers: { cookie: cookie.split(';')[0]! },
    }));
    assert.equal(callback.status, 302);
    const location = new URL(callback.headers.get('location')!);
    assert.equal(location.origin + location.pathname, 'https://buy.stripe.com/test_123');
    assert.equal(location.searchParams.get('client_reference_id'), 'workos-user-1');
    assert.equal(location.searchParams.get('prefilled_email'), 'user@example.com');
    assert.equal(database.tokensCreated.length, 0);
  });

  it('GET /auth/workos/callback returns a web signup to the page it came from', async () => {
    const app = createApp({ database: new AuthFakeDb(), enableLogger: false, authenticateWorkOsCode: async () => fakeWorkOsIdentity() });
    const follow = async (returnTo: string) => {
      const start = await app.fetch(new Request(`http://localhost/auth/web-start?returnTo=${encodeURIComponent(returnTo)}`));
      const state = new URL(start.headers.get('location')!).searchParams.get('state');
      const callback = await app.fetch(new Request(`http://localhost/auth/workos/callback?code=real&state=${state}`, {
        headers: { cookie: start.headers.get('set-cookie')!.split(';')[0]! },
      }));
      return callback.headers.get('location');
    };
    assert.equal(await follow('/download?from=signup'), 'https://www.glasswork.app/download?from=signup');
    assert.equal(await follow('https://evil.example/'), 'https://www.glasswork.app/pricing?signup=complete');
  });

  it('GET /auth/workos/callback refuses a web state it did not sign or issue to this browser', async () => {
    const database = new AuthFakeDb();
    let authenticated = 0;
    const app = createApp({
      database,
      enableLogger: false,
      authenticateWorkOsCode: async () => {
        authenticated += 1;
        return fakeWorkOsIdentity();
      },
    });
    const start = await app.fetch(new Request('http://localhost/auth/web-start'));
    const issued = new URL(start.headers.get('location')!).searchParams.get('state')!;
    const cookie = start.headers.get('set-cookie')!.split(';')[0]!;
    const { nonce } = decodeState(issued);
    const payload = Buffer.from(JSON.stringify({ nonce, plan: 'free', returnTo: 'https://evil.example/' })).toString('base64url');
    for (const [name, state, headers] of [
      ['rewritten payload', `web.${payload}.${issued.split('.')[2]}`, { cookie }],
      ['no signature', `web.${payload}`, { cookie }],
      ['another browser', issued, {}],
      ['another sign-up', issued, { cookie: 'gw_web_signup=0123456789abcdef0123456789abcdef' }],
    ] as Array<[string, string, Record<string, string>]>) {
      const res = await app.fetch(new Request(`http://localhost/auth/workos/callback?code=real&state=${state}`, { headers }));
      assert.equal(res.headers.get('location'), 'https://www.glasswork.app/pricing?signup=expired', name);
    }
    assert.equal(authenticated, 0);

    // The unsigned state this service used to issue is no web state now: it
    // can only end at the desktop, never at the page it names.
    const unsigned = Buffer.from(JSON.stringify({ flow: 'web', nonce, plan: 'free', returnTo: 'https://evil.example/' })).toString('base64url');
    const old = await app.fetch(new Request(`http://localhost/auth/workos/callback?code=real&state=${unsigned}`, { headers: { cookie } }));
    assert.equal((await extractHandoffCallbackUrl(old)).protocol, 'glasswork:');
  });

  it('POST /auth/desktop-token rejects a wrong state without using up the code', async () => {
    const database = new AuthFakeDb();
    const app = createApp({
      database,
      enableLogger: false,
      authenticateWorkOsCode: async () => fakeWorkOsIdentity(),
      generateDesktopToken: () => 'gw_test_state',
    });
    const res = await app.fetch(new Request('http://localhost/auth/workos/callback?code=real&state=right'));
    const code = (await extractHandoffCallbackUrl(res)).searchParams.get('code');

    const exchange = await app.fetch(new Request('http://localhost/auth/desktop-token', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ code, state: 'wrong' }),
    }));
    assert.equal(exchange.status, 400);
    assert.equal(database.tokensCreated.length, 0);

    const rightful = await app.fetch(new Request('http://localhost/auth/desktop-token', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ code, state: 'right' }),
    }));
    assert.equal(rightful.status, 200);
    assert.deepEqual(await rightful.json(), { token: 'gw_test_state' });
  });

  it('OPTIONS /auth/desktop-token allows desktop webview exchange requests', async () => {
    const app = createApp({
      database: new AuthFakeDb(),
      enableLogger: false,
    });

    const res = await app.fetch(new Request('http://localhost/auth/desktop-token', {
      method: 'OPTIONS',
    }));

    assert.equal(res.status, 204);
    assert.equal(res.headers.get('access-control-allow-origin'), '*');
    assert.match(res.headers.get('access-control-allow-methods') ?? '', /POST/);
  });

  it('GET /auth/desktop-complete redirects old completion links to the WorkOS callback', async () => {
    const app = createApp({
      database: new AuthFakeDb(),
      enableLogger: false,
    });

    const res = await app.fetch(new Request('http://localhost/auth/desktop-complete?code=real&state=s'));
    assert.equal(res.status, 302);
    assert.equal(
      res.headers.get('location'),
      'https://api.glasswork.app/auth/workos/callback?code=real&state=s'
    );
  });

  it('GET /auth/workos/callback upserts the user if the WorkOS webhook has not created the row yet', async () => {
    const database = new AuthFakeDb();
    const app = createApp({
      database,
      enableLogger: false,
      authenticateWorkOsCode: async () => fakeWorkOsIdentity({
        user: {
          id: 'workos-new',
          email: 'new@example.com',
        },
      }),
      generateDesktopToken: () => 'gw_test_race',
    });
    const res = await app.fetch(new Request('http://localhost/auth/workos/callback?code=real&state=s'));
    const callbackUrl = await extractHandoffCallbackUrl(res);
    assert.equal(callbackUrl.protocol, 'glasswork:');
    assert.equal(callbackUrl.hostname + callbackUrl.pathname, 'auth/callback');
    assert.equal(database.identityUsers.length, 1);
    assert.equal(database.identityUsers[0]?.identityId, 'workos-new');
    assert.equal(database.desktopAuthCodes.size, 1);
  });
});
