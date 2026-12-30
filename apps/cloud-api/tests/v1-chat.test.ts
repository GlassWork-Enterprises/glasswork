import assert from 'node:assert/strict';
import { afterEach, describe, it, mock } from 'node:test';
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
import type {
  ChatGateway,
  ChatGatewayResult,
  ChatGatewayStreamResult,
  GatewayIdentity,
} from '../src/gateway/types.js';

interface JsonObject {
  [key: string]: unknown;
}

async function jsonObject(response: Response): Promise<JsonObject> {
  return (await response.json()) as JsonObject;
}

class FakeDatabase extends BaseFakeCloudDatabase {
  readyError: Error | null = null;
  tokenUser: ApiTokenUser | null = fakeApiTokenUser({
    clerkId: 'clerk-user-1',
    tokenHash: hashApiToken('valid-token'),
  });
  markedTokenIds: string[] = [];
  clerkUsers: ClerkUserInput[] = [];
  deletedClerkIds: string[] = [];

  async ready(): Promise<void> {
    if (this.readyError) throw this.readyError;
  }

  async findUserByApiTokenHash(tokenHash: string): Promise<ApiTokenUser | null> {
    if (this.tokenUser?.tokenHash === tokenHash) return this.tokenUser;
    return null;
  }

  async upsertClerkUser(input: ClerkUserInput): Promise<void> {
    this.clerkUsers.push(input);
  }

  async markClerkUserDeleted(clerkId: string): Promise<void> {
    this.deletedClerkIds.push(clerkId);
  }

  async markApiTokenUsed(tokenId: string): Promise<void> {
    this.markedTokenIds.push(tokenId);
  }

  productEvents: Array<{ userId: string; events: ProductAnalyticsEventInput[] }> = [];
  async recordProductEvents(userId: string, events: ProductAnalyticsEventInput[]) {
    this.productEvents.push({ userId, events });
  }
  async recordDownloadEvent() {}
  async getAdminAnalyticsSummary(): Promise<never> { throw new Error('not used'); }

  // ── Account + token stubs (unused by v1-chat tests; default to empty). ──

  accountSummary: AccountSummary | null = null;
  tokens: ApiTokenRecord[] = [];

  async getAccountSummary(): Promise<AccountSummary | null> {
    return this.accountSummary;
  }
  async findUserByClerkId(): Promise<{ id: string; email: string } | null> {
    if (!this.tokenUser) return null;
    return {
      id: this.tokenUser.id,
      email: this.tokenUser.email,
    };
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
    const before = this.tokens.length;
    this.tokens = this.tokens.filter((t) => t.id !== tokenId);
    return this.tokens.length < before;
  }
  async deleteUserAccount(): Promise<void> {}

  async close(): Promise<void> {}
}

class FakeGateway implements ChatGateway {
  calls: unknown[] = [];
  streamCalls: unknown[] = [];
  catalog: unknown = {
    object: 'glassrouter.catalog',
    default_model: 'glm-5.2',
    models: [
      { id: 'glm-5.2', display_name: 'GLM-5.2', supports_tools: true, supports_embeddings: false },
      { id: 'kimi-k2.6', display_name: 'Kimi K2.6', supports_tools: true, supports_embeddings: false },
    ],
    routes: [],
    tenants: [{ id: 'glasswork', free_tier: { grant_usd: '2', models: ['glm-5.2', 'kimi-k2.6'] } }],
  };
  result: ChatGatewayResult = {
    status: 200,
    model: 'anthropic/claude-sonnet-4.5',
    usage: {
      prompt_tokens: 12,
      completion_tokens: 5,
      total_tokens: 17,
    },
    body: {
      id: 'chatcmpl_test',
      object: 'chat.completion',
      choices: [
        {
          index: 0,
          message: {
            role: 'assistant',
            content: 'hello from pro',
          },
          finish_reason: 'stop',
        },
      ],
    },
  };
  streamResult: ChatGatewayStreamResult = {
    status: 200,
    model: 'anthropic/claude-sonnet-4.5',
    body: new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(
          new TextEncoder().encode('data: {"choices":[{"delta":{"content":"hello"}}]}\n\n')
        );
        controller.enqueue(
          new TextEncoder().encode(
            'data: {"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":5,"total_tokens":17}}\n\n'
          )
        );
        controller.enqueue(new TextEncoder().encode('data: [DONE]\n\n'));
        controller.close();
      },
    }),
    headers: {
      'content-type': 'text/event-stream; charset=utf-8',
    },
  };

  async completeChat(payload: unknown, identity: GatewayIdentity): Promise<ChatGatewayResult> {
    this.calls.push({ payload, identity });
    return this.result;
  }

  async streamChat(payload: unknown, identity: GatewayIdentity): Promise<ChatGatewayStreamResult> {
    this.streamCalls.push({ payload, identity });
    return this.streamResult;
  }

  async listCatalog(): Promise<unknown> {
    return this.catalog;
  }
}

function chatRequest(token?: string, body?: Record<string, unknown>): Request {
  return new Request('http://localhost/v1/chat/completions', {
    method: 'POST',
    headers: {
      ...(token ? { authorization: `Bearer ${token}` } : {}),
      'content-type': 'application/json',
    },
    body: JSON.stringify(body || {
      model: 'anthropic/claude-sonnet-4.5',
      messages: [{ role: 'user', content: 'hello' }],
    }),
  });
}

describe('GlassWork Pro app', () => {
  afterEach(() => {
    delete process.env.GLASSWORK_MODEL_PRICING_JSON;
    delete process.env.GLASSWORK_MODEL_MARKUP_BPS;
    delete process.env.GLASSWORK_FALLBACK_INPUT_CENTS_PER_1M;
    delete process.env.GLASSWORK_FALLBACK_OUTPUT_CENTS_PER_1M;
  });

  it('returns health and readiness when the database is reachable', async () => {
    const app = createApp({
      database: new FakeDatabase(),
      gateway: new FakeGateway(),
      enableLogger: false,
    });

    const root = await app.request('/');
    assert.equal(root.status, 200);
    assert.deepEqual(await root.json(), {
      ok: true,
      service: 'glasswork-account-service',
      health: '/health',
      ready: '/ready',
      website: 'https://www.glasswork.app',
    });

    const health = await app.request('/health');
    assert.equal(health.status, 200);
    assert.equal((await jsonObject(health)).ok, true);

    const ready = await app.request('/ready');
    assert.equal(ready.status, 200);
    assert.deepEqual(await ready.json(), { ok: true, database: 'ready' });
  });

  it('serves the public GlassRouter catalog without account auth', async () => {
    const gateway = new FakeGateway();
    const app = createApp({
      database: new FakeDatabase(),
      gateway,
      enableLogger: false,
    });

    const response = await app.request('/v1/catalog');
    const body = await jsonObject(response);

    assert.equal(response.status, 200);
    assert.equal(body.default_model, 'glm-5.2');
    assert.ok(Array.isArray(body.models));
  });

  it('reports an unreachable GlassRouter instead of serving a stale catalog', async () => {
    const gateway = new FakeGateway();
    gateway.listCatalog = async () => {
      throw new Error('GlassRouter is offline');
    };
    const app = createApp({ database: new FakeDatabase(), gateway, enableLogger: false });

    const response = await app.request('/v1/catalog');

    assert.equal(response.status, 502);
    assert.equal((await jsonObject(response)).models, undefined);
  });

  it('returns 503 readiness when the database is unavailable', async () => {
    const database = new FakeDatabase();
    database.readyError = new Error('database offline');
    const app = createApp({
      database,
      gateway: new FakeGateway(),
      enableLogger: false,
    });

    const response = await app.request('/ready');
    assert.equal(response.status, 503);
    assert.equal((await jsonObject(response)).database, 'unavailable');
  });

  it('rejects missing and invalid bearer tokens before gateway work starts', async () => {
    const database = new FakeDatabase();
    const gateway = new FakeGateway();
    const gatewaySpy = mock.method(gateway, 'completeChat');
    const app = createApp({ database, gateway, enableLogger: false });

    const missing = await app.request(chatRequest());
    assert.equal(missing.status, 401);

    const invalid = await app.request(chatRequest('wrong-token'));
    assert.equal(invalid.status, 401);
    assert.equal(gatewaySpy.mock.callCount(), 0);
  });

  it('validates api_tokens and proxies to the gateway with GlassRouter identity', async () => {
    const database = new FakeDatabase();
    const gateway = new FakeGateway();
    const app = createApp({ database, gateway, enableLogger: false });

    const response = await app.request(chatRequest('valid-token'));
    const body = (await response.json()) as {
      choices: Array<{ message: { content: string } }>;
    };

    assert.equal(response.status, 200);
    assert.equal(body.choices[0].message.content, 'hello from pro');
    assert.deepEqual(database.markedTokenIds, ['token-1']);
    assert.equal(gateway.calls.length, 1);
    const forwarded = gateway.calls[0] as { payload: Record<string, unknown>; identity: GatewayIdentity };
    assert.equal(forwarded.identity.customerId, 'user-1');
    assert.equal(forwarded.identity.task, 'chat');
    assert.match(String(forwarded.identity.requestId), /^gw_req_/);
    // Identity travels as an explicit argument, never smuggled in the payload.
    assert.equal('glassworkCustomerId' in forwarded.payload, false);
    assert.equal('glassworkClerkId' in forwarded.payload, false);
    assert.equal('glassworkUserEmail' in forwarded.payload, false);
    assert.equal(database.productEvents[0]?.events[0]?.eventName, 'glasswork_pro_model_request_completed');
  });

  it('streams chat completions through the gateway without buffering', async () => {
    const database = new FakeDatabase();
    const gateway = new FakeGateway();
    const app = createApp({ database, gateway, enableLogger: false });

    const response = await app.request(chatRequest('valid-token', {
      model: 'anthropic/claude-sonnet-4.5',
      messages: [{ role: 'user', content: 'hello' }],
      stream: true,
    }));
    const text = await response.text();

    assert.equal(response.status, 200);
    assert.equal(response.headers.get('content-type'), 'text/event-stream; charset=utf-8');
    assert.match(text, /data: .*hello/);
    assert.match(text, /data: \[DONE\]/);
    assert.equal(gateway.calls.length, 0);
    assert.equal(gateway.streamCalls.length, 1);
    const forwarded = gateway.streamCalls[0] as { payload: Record<string, unknown>; identity: GatewayIdentity };
    assert.equal(forwarded.identity.customerId, 'user-1');
    assert.equal(forwarded.identity.task, 'chat');
    assert.match(String(forwarded.identity.requestId), /^gw_req_/);
  });

  it('passes streaming responses through without local usage handling', async () => {
    const database = new FakeDatabase();
    const gateway = new FakeGateway();
    gateway.streamResult = {
      ...gateway.streamResult,
      body: new ReadableStream<Uint8Array>({
        start(controller) {
          controller.enqueue(
            new TextEncoder().encode('data: {"choices":[{"delta":{"content":"fallback text"}}]}\n\n')
          );
          controller.enqueue(new TextEncoder().encode('data: [DONE]\n\n'));
          controller.close();
        },
      }),
    };
    const app = createApp({ database, gateway, enableLogger: false });

    const response = await app.request(chatRequest('valid-token', {
      model: 'anthropic/claude-sonnet-4.5',
      messages: [{ role: 'user', content: 'hello' }],
      stream: true,
    }));

    assert.equal(response.status, 200);
    assert.match(await response.text(), /fallback text/);
  });

  it('does not block locally when Pro state is unknown to GlassWork', async () => {
    const database = new FakeDatabase();
    const gateway = new FakeGateway();
    const app = createApp({ database, gateway, enableLogger: false });

    const response = await app.request(chatRequest('valid-token'));

    assert.equal(response.status, 200);
    assert.equal(gateway.calls.length, 1);
  });

  it('passes insufficient-credit responses through from GlassRouter', async () => {
    const database = new FakeDatabase();
    const gateway = new FakeGateway();
    gateway.result = {
      status: 402,
      model: 'auto',
      body: {
        error: {
          type: 'insufficient_credits',
          message: 'Insufficient AI credits.',
        },
      },
    };
    const app = createApp({ database, gateway, enableLogger: false });

    const response = await app.request(chatRequest('valid-token'));
    const body = (await response.json()) as { error: { type: string; message: string } };

    assert.equal(response.status, 402);
    assert.equal(body.error.type, 'insufficient_credits');
    assert.match(body.error.message, /insufficient/i);
    assert.equal(gateway.calls.length, 1);
    assert.equal(database.productEvents[0]?.events[0]?.eventName, 'glasswork_pro_model_request_failed');
    assert.deepEqual(database.productEvents[0]?.events[0]?.properties, {
      httpStatus: 402,
      insufficientCredits: true,
    });
  });
});
