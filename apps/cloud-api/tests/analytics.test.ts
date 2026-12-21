import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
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
  ProductAnalyticsEventInput,
} from '../src/db/client.js';

class FakeDatabase extends BaseFakeCloudDatabase {
  tokenUser: ApiTokenUser | null = fakeApiTokenUser({
    clerkId: 'clerk-user-1',
    tokenHash: hashApiToken('valid-token'),
  });
  productEvents: Array<{ userId: string; events: ProductAnalyticsEventInput[] }> = [];

  async ready(): Promise<void> {}
  async upsertClerkUser(_input: ClerkUserInput): Promise<void> {}
  async markClerkUserDeleted(): Promise<void> {}
  async findUserByApiTokenHash(tokenHash: string): Promise<ApiTokenUser | null> {
    return this.tokenUser?.tokenHash === tokenHash ? this.tokenUser : null;
  }
  async markApiTokenUsed(): Promise<void> {}
  async getAccountSummary(): Promise<AccountSummary | null> { return null; }
  async findUserByClerkId(): Promise<{ id: string; email: string } | null> { return null; }
  async listApiTokens(): Promise<ApiTokenRecord[]> { return []; }
  async createApiToken(_input: CreateApiTokenInput): Promise<ApiTokenRecord> {
    return { id: 'token-2', label: null, lastUsedAt: null, createdAt: new Date() };
  }
  async createDesktopAuthCode(): Promise<void> {}
  async consumeDesktopAuthCode(): Promise<null> { return null; }
  async deleteExpiredDesktopAuthCodes(): Promise<void> {}
  async createAlphaRequest(): Promise<void> {}
  async recordProductEvents(userId: string, events: ProductAnalyticsEventInput[]): Promise<void> {
    this.productEvents.push({ userId, events });
  }
  async recordDownloadEvent(): Promise<void> {}
  async getAdminAnalyticsSummary(): Promise<never> { throw new Error('not used'); }
  async revokeApiToken(): Promise<boolean> { return false; }
  async deleteUserAccount(): Promise<void> {}
  async close(): Promise<void> {}
}

describe('product analytics routes', () => {
  it('records allowed privacy-safe events and strips content-like properties', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });

    const response = await app.request('/api/analytics/events', {
      method: 'POST',
      headers: {
        authorization: 'Bearer valid-token',
        'content-type': 'application/json',
      },
      body: JSON.stringify({
        events: [
          {
            eventName: 'workroom_task_created',
            surface: 'workroom',
            properties: {
              providerType: 'glasswork_pro',
              promptText: 'do not keep me',
              apiKey: 'sk-test',
            },
          },
        ],
      }),
    });

    assert.equal(response.status, 200);
    assert.equal(database.productEvents.length, 1);
    assert.equal(database.productEvents[0].userId, 'user-1');
    assert.equal(database.productEvents[0].events[0].eventName, 'workroom_task_created');
    assert.deepEqual(database.productEvents[0].events[0].properties, {
      providerType: 'glasswork_pro',
    });
  });

  it('rejects unknown event names', async () => {
    const app = createApp({ database: new FakeDatabase(), enableLogger: false });

    const response = await app.request('/api/analytics/events', {
      method: 'POST',
      headers: {
        authorization: 'Bearer valid-token',
        'content-type': 'application/json',
      },
      body: JSON.stringify({ events: [{ eventName: 'raw_prompt_saved' }] }),
    });

    assert.equal(response.status, 400);
  });
});
