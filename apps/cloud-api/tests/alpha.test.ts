import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { createApp } from '../src/app.js';
import { BaseFakeCloudDatabase } from './helpers/fakeCloudDatabase.js';
import type {
  AccountSummary,
  AlphaRequestInput,
  ApiTokenRecord,
  ApiTokenUser,
  ClerkUserInput,
  CloudDatabase,
  CreateApiTokenInput,
} from '../src/db/client.js';

class FakeDatabase extends BaseFakeCloudDatabase {
  alphaRequests: AlphaRequestInput[] = [];

  async ready(): Promise<void> {}
  async upsertClerkUser(_input: ClerkUserInput): Promise<void> {}
  async markClerkUserDeleted(): Promise<void> {}
  async findUserByApiTokenHash(): Promise<ApiTokenUser | null> { return null; }
  async markApiTokenUsed(): Promise<void> {}
  async recordProductEvents() {}
  async recordDownloadEvent() {}
  async getAdminAnalyticsSummary(): Promise<never> { throw new Error('not used'); }
  async getAccountSummary(): Promise<AccountSummary | null> { return null; }
  async findUserByClerkId(): Promise<{ id: string; email: string } | null> { return null; }
  async listApiTokens(): Promise<ApiTokenRecord[]> { return []; }
  async createApiToken(_input: CreateApiTokenInput): Promise<ApiTokenRecord> {
    return { id: 'token', label: null, lastUsedAt: null, createdAt: new Date() };
  }
  async createDesktopAuthCode(): Promise<void> {}
  async consumeDesktopAuthCode(): Promise<null> { return null; }
  async deleteExpiredDesktopAuthCodes(): Promise<void> {}
  async createAlphaRequest(input: AlphaRequestInput): Promise<void> {
    this.alphaRequests.push(input);
  }
  async revokeApiToken(): Promise<boolean> { return false; }
  async deleteUserAccount(): Promise<void> {}
  async close(): Promise<void> {}
}

describe('alpha request routes', () => {
  it('stores a valid alpha request', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });

    const res = await app.fetch(new Request('http://localhost/api/alpha-requests', {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        'user-agent': 'test-agent',
        'x-forwarded-for': '203.0.113.10',
      },
      body: JSON.stringify({
        firstName: 'Ada',
        lastName: 'Lovelace',
        email: 'ada@example.com',
        jobTitle: 'Researcher',
        country: 'United States',
        companySize: 'Just me',
        productInterest: 'Research and citations',
        useCase: 'I want to test recurring research and citation workflows.',
        marketingOptIn: 'yes',
      }),
    }));

    assert.equal(res.status, 201);
    assert.equal(database.alphaRequests.length, 1);
    assert.equal(database.alphaRequests[0]?.email, 'ada@example.com');
    assert.equal(database.alphaRequests[0]?.marketingOptIn, true);
    assert.equal(database.alphaRequests[0]?.userAgent, 'test-agent');
    assert.ok(database.alphaRequests[0]?.ipHash);
  });

  it('rejects incomplete alpha requests', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });

    const res = await app.fetch(new Request('http://localhost/api/alpha-requests', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ email: 'not-enough@example.com' }),
    }));

    assert.equal(res.status, 400);
    assert.equal(database.alphaRequests.length, 0);
  });
});
