import assert from 'node:assert/strict';
import { afterEach, beforeEach, describe, it, mock } from 'node:test';
import { createApp } from '../src/app.js';
import { BaseFakeCloudDatabase } from './helpers/fakeCloudDatabase.js';
import type {
  AccountSummary,
  AdminAnalyticsSummary,
  AlphaRequestInput,
  ApiTokenRecord,
  ApiTokenUser,
  ClerkUserInput,
  CloudDatabase,
  CreateApiTokenInput,
  DownloadEventInput,
  ProductAnalyticsEventInput,
} from '../src/db/client.js';

class FakeDatabase extends BaseFakeCloudDatabase {
  downloads: DownloadEventInput[] = [];
  summaryWindowDays: number | undefined;
  summaryGlassRouterCustomerIds: readonly string[] | null = null;

  async ready(): Promise<void> {}
  async upsertClerkUser(_input: ClerkUserInput): Promise<void> {}
  async markClerkUserDeleted(): Promise<void> {}
  async findUserByApiTokenHash(): Promise<ApiTokenUser | null> { return null; }
  async markApiTokenUsed(): Promise<void> {}
  async getAccountSummary(): Promise<AccountSummary | null> { return null; }
  async findUserByClerkId(): Promise<{ id: string; email: string } | null> { return null; }
  async listApiTokens(): Promise<ApiTokenRecord[]> { return []; }
  async createApiToken(_input: CreateApiTokenInput): Promise<ApiTokenRecord> {
    return { id: 'token', label: null, lastUsedAt: null, createdAt: new Date() };
  }
  async createDesktopAuthCode(): Promise<void> {}
  async consumeDesktopAuthCode(): Promise<null> { return null; }
  async deleteExpiredDesktopAuthCodes(): Promise<void> {}
  async createAlphaRequest(_input: AlphaRequestInput): Promise<void> {}
  async recordProductEvents(_userId: string, _events: ProductAnalyticsEventInput[]): Promise<void> {}
  async recordDownloadEvent(input: DownloadEventInput): Promise<void> {
    this.downloads.push(input);
  }
  async getAdminAnalyticsSummary(
    windowDays?: number,
    glassRouterProCustomerIds: readonly string[] | null = null
  ): Promise<AdminAnalyticsSummary> {
    this.summaryWindowDays = windowDays;
    this.summaryGlassRouterCustomerIds = glassRouterProCustomerIds;
    return {
      generatedAt: '2026-06-07T12:00:00.000Z',
      windowDays: windowDays ?? 90,
      totals: {
        users: 10,
        activeUsers7d: 4,
        activeUsers30d: 6,
        activeUsersWindow: 7,
        downloads: 20,
        downloadsWindow: 8,
        alphaRequests: 3,
      },
      segments: [{ label: 'pro_likely', value: 2 }],
      surfaces: [{ name: 'workroom', events: 12, users: 5 }],
      taskCategories: [{ name: 'spreadsheet', events: 3, users: 2 }],
      events: [{ name: 'workroom_task_created', events: 12, users: 5 }],
      downloadsByPlatform: [{ label: 'macOS', value: 4 }],
      retentionCohorts: [],
      glassRouter: {
        status: 'not_configured',
        window: {
          from: '2026-06-01',
          to: '2026-06-07',
          updatedSince: '2026-06-01T00:00:00.000Z',
        },
        metrics: {
          proCustomers: 0,
          activeSubscriptions: 0,
          lowBalanceCustomers: 0,
          insufficientCreditCustomers: 0,
          requestCount: 0,
          successfulRequestCount: 0,
          failedRequestCount: 0,
          insufficientCreditCount: 0,
          creditDebitedCents: 0,
          providerCostCents: 0,
          platformFeeCents: 0,
          purchasedCents: 0,
          grantedCents: 0,
          usedCents: 0,
          refundedCents: 0,
          expiredCents: 0,
        },
        customers: [],
        dailyUsage: [],
        creditEvents: [],
        modelRequests: [],
        taskBreakdown: [],
        modelBreakdown: [],
        providerBreakdown: [],
        routeBreakdown: [],
      },
    };
  }
  async revokeApiToken(): Promise<boolean> { return false; }
  async deleteUserAccount(): Promise<void> {}
  async close(): Promise<void> {}
}

describe('admin and download routes', () => {
  const glassWorkUserId = '018f8558-8f10-4f9c-9d7d-9f3f34c8e018';
  const originalAdminToken = process.env.GLASSWORK_ADMIN_TOKEN;
  const originalGlassRouterKey = process.env.GLASSROUTER_TENANT_SERVICE_KEY;
  const originalGlassRouterBase = process.env.GLASSROUTER_BASE_URL;

  beforeEach(() => {
    process.env.GLASSWORK_ADMIN_TOKEN = 'admin-secret';
    delete process.env.GLASSROUTER_TENANT_SERVICE_KEY;
    process.env.GLASSROUTER_BASE_URL = 'https://router.test';
  });

  afterEach(() => {
    mock.restoreAll();
    if (originalAdminToken === undefined) delete process.env.GLASSWORK_ADMIN_TOKEN;
    else process.env.GLASSWORK_ADMIN_TOKEN = originalAdminToken;
    if (originalGlassRouterKey === undefined) delete process.env.GLASSROUTER_TENANT_SERVICE_KEY;
    else process.env.GLASSROUTER_TENANT_SERVICE_KEY = originalGlassRouterKey;
    if (originalGlassRouterBase === undefined) delete process.env.GLASSROUTER_BASE_URL;
    else process.env.GLASSROUTER_BASE_URL = originalGlassRouterBase;
  });

  it('protects and returns admin analytics summaries', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });

    const denied = await app.request('/api/admin/analytics/summary');
    assert.equal(denied.status, 401);

    const response = await app.request('/api/admin/analytics/summary?windowDays=30', {
      headers: { authorization: 'Bearer admin-secret' },
    });
    const body = await response.json() as AdminAnalyticsSummary;

    assert.equal(response.status, 200);
    assert.equal(database.summaryWindowDays, 30);
    assert.equal(database.summaryGlassRouterCustomerIds, null);
    assert.equal(body.totals.users, 10);
    assert.equal(body.taskCategories[0].name, 'spreadsheet');
    assert.equal(body.glassRouter.status, 'not_configured');
  });

  it('merges GlassRouter tenant analytics into the admin summary', async () => {
    process.env.GLASSROUTER_TENANT_SERVICE_KEY = 'tenant-service-key';
    const requestedUrls: string[] = [];
    mock.method(globalThis, 'fetch', async (url: string | URL | Request, init?: RequestInit) => {
      requestedUrls.push(String(url));
      assert.equal((init?.headers as Record<string, string>).Authorization, 'Bearer tenant-service-key');
      const requestUrl = new URL(String(url));
      assert.equal(requestUrl.searchParams.get('tenant_id'), 'glasswork');

      if (requestUrl.pathname.endsWith('/customers')) {
        return Response.json({
          customers: [{
            customerId: glassWorkUserId,
            subscriptionStatus: 'active',
            currentBalanceCents: 1234,
            lowBalance: false,
            insufficientCredits: false,
            totalPurchasedCents: 2000,
            totalUsedCents: 766,
          }],
        });
      }
      if (requestUrl.pathname.endsWith('/daily-usage')) {
        return Response.json({
          dailyUsage: [{
            date: '2026-06-07',
            customerId: glassWorkUserId,
            subscriptionStatus: 'active',
            requestCount: 3,
            successfulRequestCount: 2,
            failedRequestCount: 1,
            insufficientCreditCount: 1,
            taskCounts: { code: 2, spreadsheet: 1 },
            inputTokens: 10,
            outputTokens: 20,
            totalTokens: 30,
            creditDebitedCents: 10,
            providerCostCents: 8,
            platformFeeCents: 2,
            resolvedModelCounts: { 'glassrouter/auto': 3 },
            providerCounts: { openai: 3 },
            routePolicyCounts: { quality: 3 },
          }],
        });
      }
      if (requestUrl.pathname.endsWith('/credit-events')) {
        return Response.json({
          items: [{
            id: 'ce_1',
            customerId: glassWorkUserId,
            eventType: 'purchase',
            amountCents: 2000,
            balanceAfterCents: 2000,
            createdAt: '2026-06-07T12:00:00.000Z',
          }],
          hasMore: false,
        });
      }
      if (requestUrl.pathname.endsWith('/model-requests')) {
        return Response.json({
          items: [{
            id: 'mr_1',
            customerId: glassWorkUserId,
            clientRequestId: 'gw_req_1',
            glassRouterRequestId: 'gr_1',
            task: 'code',
            status: 'success',
            resolvedModel: 'glassrouter/auto',
            provider: 'openai',
            routePolicy: 'quality',
            inputTokens: 10,
            outputTokens: 20,
            totalTokens: 30,
            creditDebitedCents: 10,
            providerCostCents: 8,
            createdAt: '2026-06-07T12:00:00.000Z',
          }],
          hasMore: false,
        });
      }
      return Response.json({ error: { message: 'unexpected endpoint' } }, { status: 404 });
    });

    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });
    const response = await app.request('/api/admin/analytics/summary?windowDays=30', {
      headers: { authorization: 'Bearer admin-secret' },
    });
    const body = await response.json() as AdminAnalyticsSummary;

    assert.equal(response.status, 200);
    assert.equal(body.glassRouter.status, 'connected');
    assert.equal(body.glassRouter.metrics.proCustomers, 1);
    assert.equal(body.glassRouter.metrics.requestCount, 3);
    assert.deepEqual(database.summaryGlassRouterCustomerIds, [glassWorkUserId]);
    assert.equal(body.glassRouter.customers[0].customerId, glassWorkUserId);
    assert.equal(body.glassRouter.dailyUsage[0].requestCount, 3);
    assert.equal(body.glassRouter.creditEvents[0].id, 'ce_1');
    assert.equal(body.glassRouter.modelRequests[0].clientRequestId, 'gw_req_1');
    assert.equal(body.glassRouter.taskBreakdown[0].label, 'code');
    assert.equal(requestedUrls.length, 4);
  });

  it('records public download events', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });

    const response = await app.request('/api/downloads/events', {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        'user-agent': 'test-browser',
      },
      body: JSON.stringify({
        platform: 'macOS',
        asset: 'https://github.com/test.dmg',
        version: 'v1.0.0',
        source: 'download_grid',
      }),
    });

    assert.equal(response.status, 200);
    assert.equal(database.downloads.length, 1);
    assert.equal(database.downloads[0].platform, 'macOS');
    assert.equal(database.downloads[0].userAgent, 'test-browser');
  });
});
