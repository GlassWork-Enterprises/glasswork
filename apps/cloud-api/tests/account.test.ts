import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { createApp } from '../src/app.js';
import { hashApiToken } from '../src/auth.js';
import { BaseFakeCloudDatabase, fakeAccountSummary, fakeApiTokenUser } from './helpers/fakeCloudDatabase.js';
import type {
  AccountSummary,
  ApiTokenRecord,
  ApiTokenUser,
  ClerkUserInput,
  CloudDatabase,
  CreateApiTokenInput,
} from '../src/db/client.js';

/** CloudDatabase stub focused on the account + token endpoints. */
class FakeDatabase extends BaseFakeCloudDatabase {
  tokenUser: ApiTokenUser | null = fakeApiTokenUser({
    clerkId: 'clerk-user-1',
    tokenHash: hashApiToken('valid-token'),
  });
  accountSummary: AccountSummary = fakeAccountSummary();
  tokens: ApiTokenRecord[] = [
    { id: 'token-1', label: 'Ada\'s MacBook', lastUsedAt: null, createdAt: new Date('2026-04-01') },
  ];
  deletedUserIds: string[] = [];
  revokedTokenIds: string[] = [];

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

  async getAccountSummary(_userId: string): Promise<AccountSummary | null> {
    return this.accountSummary;
  }
  async findUserByClerkId(clerkId: string) {
    if (this.tokenUser && this.tokenUser.clerkId === clerkId) {
      return { id: this.tokenUser.id, email: this.tokenUser.email };
    }
    return null;
  }
  async listApiTokens(): Promise<ApiTokenRecord[]> {
    return this.tokens;
  }
  async createApiToken(input: CreateApiTokenInput): Promise<ApiTokenRecord> {
    const record: ApiTokenRecord = {
      id: `token-${this.tokens.length + 1}`,
      label: input.label ?? null,
      lastUsedAt: null,
      createdAt: new Date(),
    };
    this.tokens.push(record);
    return record;
  }
  async createDesktopAuthCode(): Promise<void> {}
  async consumeDesktopAuthCode(): Promise<null> { return null; }
  async deleteExpiredDesktopAuthCodes(): Promise<void> {}
  async createAlphaRequest(): Promise<void> {}
  async revokeApiToken(_userId: string, tokenId: string): Promise<boolean> {
    this.revokedTokenIds.push(tokenId);
    const before = this.tokens.length;
    this.tokens = this.tokens.filter((t) => t.id !== tokenId);
    return this.tokens.length < before;
  }
  async deleteUserAccount(userId: string): Promise<void> {
    this.deletedUserIds.push(userId);
  }
}

function req(method: string, path: string, body?: unknown, token = 'valid-token'): Request {
  return new Request(`http://localhost${path}`, {
    method,
    headers: {
      authorization: `Bearer ${token}`,
      'content-type': 'application/json',
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
}

describe('account routes', () => {
  it('GET /api/account returns account identity', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });
    const res = await app.fetch(req('GET', '/api/account'));
    assert.equal(res.status, 200);
    const body = (await res.json()) as {
      userId: string;
      email: string;
    };
    assert.equal(body.userId, 'user-1');
    assert.equal(body.email, 'test@example.com');
    assert.equal('subscription' in body, false);
    assert.equal('usage' in body, false);
    assert.equal('credits' in body, false);
  });

  it('GET /api/account returns 401 without token', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });
    const res = await app.fetch(new Request('http://localhost/api/account'));
    assert.equal(res.status, 401);
  });

  it('DELETE /api/account delegates account cleanup and returns 204', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });
    const res = await app.fetch(req('DELETE', '/api/account'));
    assert.equal(res.status, 204);
    assert.deepEqual(database.deletedUserIds, ['user-1']);
  });

  it('DELETE /api/account is idempotent — second call on an unknown user returns 204', async () => {
    const database = new FakeDatabase();
    // Simulate user already gone — findUserByClerkId returns null for unknown clerk ids.
    database.tokenUser = {
      ...database.tokenUser!,
      identityId: 'workos-unknown',
      workosUserId: 'workos-unknown',
      clerkId: 'clerk-unknown', // this token is valid but user lookup won't match
    };
    const app = createApp({ database, enableLogger: false });
    const res = await app.fetch(req('DELETE', '/api/account'));
    assert.equal(res.status, 204);
  });
});

describe('account token routes', () => {
  it('GET /api/account/tokens lists tokens without plaintext', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });
    const res = await app.fetch(req('GET', '/api/account/tokens'));
    assert.equal(res.status, 200);
    const body = (await res.json()) as { tokens: Array<{ id: string; label: string }> };
    assert.equal(body.tokens.length, 1);
    assert.equal(body.tokens[0]?.id, 'token-1');
    // No plaintext field should ever appear here.
    assert.equal((body.tokens[0] as Record<string, unknown>).token, undefined);
    assert.equal((body.tokens[0] as Record<string, unknown>).tokenHash, undefined);
  });

  it('POST /api/account/tokens mints a new token with the gw_ prefix', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });
    const res = await app.fetch(req('POST', '/api/account/tokens', { label: 'CI' }));
    assert.equal(res.status, 201);
    const body = (await res.json()) as {
      token: string;
      id: string;
      label: string;
      warning: string;
    };
    assert.match(body.token, /^gw_(live|test)_[A-Za-z0-9_-]+$/);
    assert.equal(body.label, 'CI');
    assert.ok(body.warning.includes('not be shown again'));
    assert.equal(database.tokens.length, 2);
  });

  it('POST /api/account/tokens works without a label', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });
    const res = await app.fetch(req('POST', '/api/account/tokens'));
    assert.equal(res.status, 201);
    const body = (await res.json()) as { label: string | null };
    assert.equal(body.label, null);
  });

  it('DELETE /api/account/tokens/:id revokes and returns 204', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });
    const res = await app.fetch(req('DELETE', '/api/account/tokens/token-1'));
    assert.equal(res.status, 204);
    assert.deepEqual(database.revokedTokenIds, ['token-1']);
    assert.equal(database.tokens.length, 0);
  });

  it('DELETE /api/account/tokens/:id returns 404 for unknown token', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });
    const res = await app.fetch(req('DELETE', '/api/account/tokens/does-not-exist'));
    assert.equal(res.status, 404);
  });
});
