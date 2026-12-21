import assert from 'node:assert/strict';
import { afterEach, beforeEach, describe, it, mock } from 'node:test';
import { createApp } from '../src/app.js';
import { hashApiToken } from '../src/auth.js';
import { BaseFakeCloudDatabase, fakeApiTokenUser } from './helpers/fakeCloudDatabase.js';
import type {
  AccountSummary,
  ApiTokenRecord,
  ApiTokenUser,
  ClerkUserInput,
  CloudDatabase,
  CreateApiTokenInput,
} from '../src/db/client.js';

class FakeDatabase extends BaseFakeCloudDatabase {
  tokenUser: ApiTokenUser | null = fakeApiTokenUser({
    clerkId: 'clerk-user-1',
    tokenHash: hashApiToken('valid-token'),
  });
  users = new Map<string, { id: string; email: string }>([
    ['clerk-user-1', { id: 'user-1', email: 'test@example.com' }],
  ]);

  async ready(): Promise<void> {}
  async findUserByApiTokenHash(hash: string): Promise<ApiTokenUser | null> {
    return this.tokenUser?.tokenHash === hash ? this.tokenUser : null;
  }
  async markApiTokenUsed(): Promise<void> {}
  async recordProductEvents() {}
  async recordDownloadEvent() {}
  async getAdminAnalyticsSummary(): Promise<never> { throw new Error('not used'); }
  async upsertClerkUser(_input: ClerkUserInput): Promise<void> {}
  async markClerkUserDeleted(): Promise<void> {}
  async close(): Promise<void> {}
  async getAccountSummary(_userId: string): Promise<AccountSummary | null> { return null; }
  async findUserByClerkId(clerkId: string) {
    return this.users.get(clerkId) ?? null;
  }
  async listApiTokens(): Promise<ApiTokenRecord[]> { return []; }
  async createApiToken(_input: CreateApiTokenInput): Promise<ApiTokenRecord> {
    return { id: 'new-token', label: null, lastUsedAt: null, createdAt: new Date() };
  }
  async createDesktopAuthCode(): Promise<void> {}
  async consumeDesktopAuthCode(): Promise<null> { return null; }
  async deleteExpiredDesktopAuthCodes(): Promise<void> {}
  async createAlphaRequest(): Promise<void> {}
  async revokeApiToken(): Promise<boolean> { return true; }
  async deleteUserAccount(): Promise<void> {}
}

interface FetchCall {
  url: string;
  init: RequestInit;
  body: Record<string, unknown>;
}

function authed(path: string, body?: unknown, method = 'POST'): Request {
  return new Request(`http://localhost${path}`, {
    method,
    headers: {
      authorization: 'Bearer valid-token',
      'content-type': 'application/json',
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
}

describe('GlassRouter billing routes', () => {
  let originalServiceKey: string | undefined;
  let originalBase: string | undefined;

  beforeEach(() => {
    originalServiceKey = process.env.GLASSROUTER_TENANT_SERVICE_KEY;
    originalBase = process.env.GLASSROUTER_BASE_URL;
    process.env.GLASSROUTER_TENANT_SERVICE_KEY = 'tenant-service-key';
    process.env.GLASSROUTER_BASE_URL = 'https://router.test';
  });

  afterEach(() => {
    mock.restoreAll();
    if (originalServiceKey === undefined) delete process.env.GLASSROUTER_TENANT_SERVICE_KEY;
    else process.env.GLASSROUTER_TENANT_SERVICE_KEY = originalServiceKey;
    if (originalBase === undefined) delete process.env.GLASSROUTER_BASE_URL;
    else process.env.GLASSROUTER_BASE_URL = originalBase;
  });

  it('requires a bearer token', async () => {
    const app = createApp({ database: new FakeDatabase(), enableLogger: false });
    const res = await app.fetch(new Request('http://localhost/api/billing/glassrouter-session', {
      method: 'POST',
    }));
    assert.equal(res.status, 401);
  });

  it('creates a GlassRouter billing session request', async () => {
    const calls: FetchCall[] = [];
    mock.method(globalThis, 'fetch', async (url: string | URL | Request, init?: RequestInit) => {
      const body = JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown>;
      calls.push({ url: String(url), init: init ?? {}, body });
      return Response.json({
        url: 'https://billing.glassrouter.test/s/grs_123',
        sessionId: 'grs_123',
        expiresAt: '2026-06-07T12:05:00.000Z',
      });
    });

    const app = createApp({ database: new FakeDatabase(), enableLogger: false });
    const res = await app.fetch(authed('/api/billing/glassrouter-session', {
      creditPackId: 'starter_500',
      returnUrl: 'glasswork://billing/return',
    }));

    assert.equal(res.status, 200);
    assert.deepEqual(await res.json(), {
      url: 'https://billing.glassrouter.test/s/grs_123',
      sessionId: 'grs_123',
      expiresAt: '2026-06-07T12:05:00.000Z',
    });
    assert.equal(calls.length, 1);
    assert.equal(calls[0].url, 'https://router.test/v1/billing/sessions');
    assert.equal(calls[0].init.method, 'POST');
    assert.equal((calls[0].init.headers as Record<string, string>).Authorization, 'Bearer tenant-service-key');
    assert.equal(calls[0].body.tenant, 'glasswork');
    assert.equal(calls[0].body.customerId, 'user-1');
    assert.equal(calls[0].body.returnUrl, 'glasswork://billing/return');
    assert.equal(typeof calls[0].body.requestId, 'string');
    assert.equal(calls[0].body.creditPackId, 'starter_500');
  });

  it('reads Pro wallet state from GlassRouter', async () => {
    const calls: FetchCall[] = [];
    mock.method(globalThis, 'fetch', async (url: string | URL | Request, init?: RequestInit) => {
      calls.push({ url: String(url), init: init ?? {}, body: {} });
      return Response.json({
        tenant: 'glasswork',
        customerId: 'user-1',
        subscriptionStatus: 'active',
        creditStatus: 'ok',
        planId: 'pro',
        planName: 'GlassWork Pro',
        subscriptionPriceCents: 500,
        platformFeeBps: 500,
        balanceCents: 5000,
        balanceMicroUsd: 50000000,
        currency: 'usd',
        openingBalanceCents: 1000,
        purchasedCents: 9000,
        usedCents: 5000,
        totalAvailableCents: 10000,
        percentUsed: 50,
        lowBalance: false,
        insufficientCredits: false,
        recommendedCreditPackId: 'pro-25',
        freeTier: {
          locked: true,
          grantUsd: '2',
          models: ['glm-5.2', 'kimi-k2.6', 'gpt-oss-120b'],
        },
        updatedAt: '2026-06-07T12:00:00.000Z',
      });
    });

    const app = createApp({ database: new FakeDatabase(), enableLogger: false });
    const res = await app.fetch(authed('/api/billing/wallet', undefined, 'GET'));

    assert.equal(res.status, 200);
    assert.deepEqual(await res.json(), {
      tenant: 'glasswork',
      customerId: 'user-1',
      subscriptionStatus: 'active',
      creditStatus: 'ok',
      planId: 'pro',
      planName: 'GlassWork Pro',
      subscriptionPriceCents: 500,
      platformFeeBps: 500,
      balanceCents: 5000,
      balanceMicroUsd: 50000000,
      currency: 'usd',
      openingBalanceCents: 1000,
      purchasedCents: 9000,
      grantedCents: null,
      usedCents: 5000,
      expiredCents: null,
      refundedCents: null,
      totalAvailableCents: 10000,
      percentUsed: 50,
      lowBalance: false,
      insufficientCredits: false,
      recommendedCreditPackId: 'pro-25',
      freeTier: {
        locked: true,
        grantUsd: '2',
        models: ['glm-5.2', 'kimi-k2.6', 'gpt-oss-120b'],
      },
      updatedAt: '2026-06-07T12:00:00.000Z',
    });
    assert.equal(calls[0].url, 'https://router.test/v1/billing/customers/user-1/credits?tenant_id=glasswork');
    const authorization = (calls[0].init.headers as Record<string, string>).Authorization;
    assert.equal(authorization, 'Bearer tenant-service-key');
    assert.match((calls[0].init.headers as Record<string, string>)['X-GlassRouter-Client-Request-Id'], /^gw_req_/);
  });

  it('reads customer usage summary from GlassRouter', async () => {
    const calls: FetchCall[] = [];
    const usage = {
      tenant: 'glasswork',
      customerId: 'user-1',
      wallet: { balanceCents: 5000 },
      settings: { monthlySpendLimitCents: 15000, autoReloadEnabled: false },
      currentMonth: { spentCents: 7500, spendLimitCents: 15000, percentUsed: 50 },
      routeSpend: [],
      updatedAt: '2026-06-07T12:00:00.000Z',
    };
    mock.method(globalThis, 'fetch', async (url: string | URL | Request, init?: RequestInit) => {
      calls.push({ url: String(url), init: init ?? {}, body: {} });
      return Response.json(usage);
    });

    const app = createApp({ database: new FakeDatabase(), enableLogger: false });
    const res = await app.fetch(authed('/api/billing/usage', undefined, 'GET'));

    assert.equal(res.status, 200);
    assert.deepEqual(await res.json(), usage);
    assert.equal(calls[0].url, 'https://router.test/v1/billing/customers/user-1/usage-summary?tenant_id=glasswork');
    assert.equal(calls[0].init.method, 'GET');
    assert.equal((calls[0].init.headers as Record<string, string>).Authorization, 'Bearer tenant-service-key');
  });

  it('updates customer usage settings in GlassRouter', async () => {
    const calls: FetchCall[] = [];
    const settings = {
      monthlySpendLimitCents: 20000,
      autoReloadEnabled: true,
      autoReloadThresholdCents: 500,
      autoReloadTopUpCents: 2500,
      updatedAt: '2026-06-07T12:00:00.000Z',
    };
    mock.method(globalThis, 'fetch', async (url: string | URL | Request, init?: RequestInit) => {
      const body = JSON.parse(String(init?.body ?? '{}')) as Record<string, unknown>;
      calls.push({ url: String(url), init: init ?? {}, body });
      return Response.json(settings);
    });

    const app = createApp({ database: new FakeDatabase(), enableLogger: false });
    const res = await app.fetch(authed('/api/billing/usage-settings', {
      monthlySpendLimitCents: 20000,
      autoReloadEnabled: true,
      autoReloadThresholdCents: 500,
      autoReloadTopUpCents: 2500,
    }));

    assert.equal(res.status, 200);
    assert.deepEqual(await res.json(), settings);
    assert.equal(calls[0].url, 'https://router.test/v1/billing/customers/user-1/settings?tenant_id=glasswork');
    assert.equal(calls[0].init.method, 'POST');
    assert.equal(calls[0].body.monthlySpendLimitCents, 20000);
    assert.equal(calls[0].body.autoReloadEnabled, true);
    assert.equal(calls[0].body.autoReloadThresholdCents, 500);
    assert.equal(calls[0].body.autoReloadTopUpCents, 2500);
  });
});
