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
  return JSON.parse(Buffer.from(state, 'base64url').toString('utf8')) as Record<string, unknown>;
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
    assert.equal(database.tokensCreated.length, 1);
    assert.equal(database.tokensCreated[0]?.tokenHash, hashApiToken('gw_test_abc123def456'));
    assert.equal(database.tokensCreated[0]?.label, 'Desktop');
    assert.equal(database.tokensCreated[0]?.userId, 'user-1');

    const exchange = await app.fetch(new Request('http://localhost/auth/desktop-token', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ code, state: 'xyz' }),
    }));
    assert.equal(exchange.status, 200);
    assert.deepEqual(await exchange.json(), { token: 'gw_test_abc123def456' });

    const replay = await app.fetch(new Request('http://localhost/auth/desktop-token', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ code, state: 'xyz' }),
    }));
    assert.equal(replay.status, 400);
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

    const callback = await app.fetch(new Request(`http://localhost/auth/workos/callback?code=real&state=${state}`));
    assert.equal(callback.status, 302);
    const location = new URL(callback.headers.get('location')!);
    assert.equal(location.origin + location.pathname, 'https://buy.stripe.com/test_123');
    assert.equal(location.searchParams.get('client_reference_id'), 'workos-user-1');
    assert.equal(location.searchParams.get('prefilled_email'), 'user@example.com');
    assert.equal(database.tokensCreated.length, 0);
  });

  it('POST /auth/desktop-token rejects state mismatches', async () => {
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
    assert.equal(database.tokensCreated.length, 1);
  });
});
