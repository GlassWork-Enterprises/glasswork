import assert from 'node:assert/strict';
import { createHmac } from 'node:crypto';
import { describe, it } from 'node:test';
import { createApp } from '../src/app.js';
import { BaseFakeCloudDatabase } from './helpers/fakeCloudDatabase.js';
import {
  ConfigPipesGateway,
  PipesConnectUnavailableError,
  signMcpSessionToken,
  type PipesConfig,
  type PipesGateway,
  type PipesMcpAccess,
  type PipesProviderId,
} from '../src/connectors/pipes.js';

/** Configurable stand-in so route tests don't depend on env. */
class FakePipesGateway implements PipesGateway {
  connectCalls: Array<{ userId: string; provider: PipesProviderId; returnUrl: string }> = [];
  mcpCalls: Array<{ userId: string }> = [];
  constructor(
    private readonly enabledProviders: PipesProviderId[] = ['slack', 'github'],
    private readonly connectError: Error | null = null
  ) {}
  providers(): PipesProviderId[] {
    return this.enabledProviders;
  }
  async createConnectSession(input: { userId: string; provider: PipesProviderId; returnUrl: string }) {
    this.connectCalls.push(input);
    if (this.connectError) throw this.connectError;
    return { authorizationUrl: `https://connect.example/${input.provider}`, sessionId: 'sess-1' };
  }
  async mintMcpAccess(input: { userId: string }): Promise<PipesMcpAccess> {
    this.mcpCalls.push(input);
    return { url: 'https://pipes-mcp.example/mcp', bearer: 'tok-123', expiresAt: '2026-07-08T00:15:00.000Z' };
  }
}

function req(method: string, path: string, body?: unknown, token = 'valid-token'): Request {
  return new Request(`http://localhost${path}`, {
    method,
    headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
}

const fakeConfig: PipesConfig = {
  mcpUrl: 'https://pipes-mcp.example/mcp',
  signingSecret: 'test-secret',
  connectUrl: 'https://connect.example/widget',
  providers: ['slack', 'github'],
  sessionTtlSeconds: 900,
};

describe('connector routes — disabled', () => {
  it('404s every /connectors/pipes route when Pipes is not configured', async () => {
    const database = new BaseFakeCloudDatabase();
    const app = createApp({ database, enableLogger: false, pipes: null });
    for (const [method, path] of [
      ['GET', '/connectors/pipes/providers'],
      ['POST', '/connectors/pipes/connect'],
      ['POST', '/connectors/pipes/mcp-session'],
    ] as const) {
      const res = await app.fetch(req(method, path, method === 'POST' ? {} : undefined));
      assert.equal(res.status, 404, `${method} ${path}`);
    }
  });

  it('still requires a bearer token even when disabled', async () => {
    const database = new BaseFakeCloudDatabase();
    const app = createApp({ database, enableLogger: false, pipes: null });
    const res = await app.fetch(new Request('http://localhost/connectors/pipes/providers'));
    assert.equal(res.status, 401);
  });
});

describe('connector routes — enabled', () => {
  it('GET /connectors/pipes/providers lists the enabled providers', async () => {
    const database = new BaseFakeCloudDatabase();
    const app = createApp({ database, enableLogger: false, pipes: new FakePipesGateway(['slack', 'gmail']) });
    const res = await app.fetch(req('GET', '/connectors/pipes/providers'));
    assert.equal(res.status, 200);
    const body = (await res.json()) as { providers: string[] };
    assert.deepEqual(body.providers, ['slack', 'gmail']);
  });

  it('POST /connectors/pipes/connect returns an authorization URL for a valid provider', async () => {
    const database = new BaseFakeCloudDatabase();
    const gateway = new FakePipesGateway();
    const app = createApp({ database, enableLogger: false, pipes: gateway });
    const res = await app.fetch(req('POST', '/connectors/pipes/connect', { provider: 'slack' }));
    assert.equal(res.status, 200);
    const body = (await res.json()) as { authorizationUrl: string; sessionId: string };
    assert.equal(body.authorizationUrl, 'https://connect.example/slack');
    assert.equal(body.sessionId, 'sess-1');
    // The durable GlassWork user id (not the raw token) reaches the gateway.
    assert.equal(gateway.connectCalls[0]?.userId, 'user-1');
    assert.equal(gateway.connectCalls[0]?.returnUrl, 'glasswork://connectors/pipes/return');
  });

  it('POST /connectors/pipes/connect honors a caller-supplied returnUrl', async () => {
    const database = new BaseFakeCloudDatabase();
    const gateway = new FakePipesGateway();
    const app = createApp({ database, enableLogger: false, pipes: gateway });
    await app.fetch(req('POST', '/connectors/pipes/connect', { provider: 'github', returnUrl: 'glasswork://x' }));
    assert.equal(gateway.connectCalls[0]?.returnUrl, 'glasswork://x');
  });

  it('POST /connectors/pipes/connect 400s an unknown provider', async () => {
    const database = new BaseFakeCloudDatabase();
    const app = createApp({ database, enableLogger: false, pipes: new FakePipesGateway() });
    const res = await app.fetch(req('POST', '/connectors/pipes/connect', { provider: 'dropbox' }));
    assert.equal(res.status, 400);
  });

  it('POST /connectors/pipes/connect 400s a known provider that is not enabled here', async () => {
    const database = new BaseFakeCloudDatabase();
    // 'gmail' is a valid id but not in this deployment's allowlist.
    const app = createApp({ database, enableLogger: false, pipes: new FakePipesGateway(['slack']) });
    const res = await app.fetch(req('POST', '/connectors/pipes/connect', { provider: 'gmail' }));
    assert.equal(res.status, 400);
  });

  it('POST /connectors/pipes/connect 501s when the Widget URL is not configured', async () => {
    const database = new BaseFakeCloudDatabase();
    const gateway = new FakePipesGateway(['slack'], new PipesConnectUnavailableError());
    const app = createApp({ database, enableLogger: false, pipes: gateway });
    const res = await app.fetch(req('POST', '/connectors/pipes/connect', { provider: 'slack' }));
    assert.equal(res.status, 501);
  });

  it('POST /connectors/pipes/mcp-session mints a per-user MCP credential', async () => {
    const database = new BaseFakeCloudDatabase();
    const gateway = new FakePipesGateway();
    const app = createApp({ database, enableLogger: false, pipes: gateway });
    const res = await app.fetch(req('POST', '/connectors/pipes/mcp-session'));
    assert.equal(res.status, 200);
    const body = (await res.json()) as { url: string; bearer: string; expiresAt: string };
    assert.equal(body.url, 'https://pipes-mcp.example/mcp');
    assert.equal(body.bearer, 'tok-123');
    assert.equal(gateway.mcpCalls[0]?.userId, 'user-1');
  });
});

describe('signMcpSessionToken', () => {
  it('signs a verifiable HS256 JWT carrying the user id and expiry', () => {
    const now = 1_000_000;
    const { token, expiresAt } = signMcpSessionToken('user-1', { signingSecret: 's3cret', sessionTtlSeconds: 900 }, now);
    const [header, payload, signature] = token.split('.');
    assert.ok(header && payload && signature);
    const expected = createHmac('sha256', 's3cret').update(`${header}.${payload}`).digest('base64url');
    assert.equal(signature, expected, 'signature must verify with the shared secret');
    const claims = JSON.parse(Buffer.from(payload, 'base64url').toString('utf8')) as Record<string, unknown>;
    assert.equal(claims.sub, 'user-1');
    assert.equal(claims.aud, 'glasswork-pipes-mcp');
    assert.equal(claims.exp, now + 900);
    assert.equal(expiresAt.getTime(), (now + 900) * 1000);
  });
});

describe('ConfigPipesGateway', () => {
  it('builds a connect URL carrying provider, user, session, and return params', async () => {
    const gateway = new ConfigPipesGateway(fakeConfig);
    const session = await gateway.createConnectSession({
      userId: 'user-1',
      provider: 'slack',
      returnUrl: 'glasswork://connectors/pipes/return',
    });
    const url = new URL(session.authorizationUrl);
    assert.equal(url.origin + url.pathname, 'https://connect.example/widget');
    assert.equal(url.searchParams.get('provider'), 'slack');
    assert.equal(url.searchParams.get('user'), 'user-1');
    assert.equal(url.searchParams.get('return'), 'glasswork://connectors/pipes/return');
    assert.equal(url.searchParams.get('session'), session.sessionId);
  });

  it('throws PipesConnectUnavailableError when no Widget URL is configured', async () => {
    const gateway = new ConfigPipesGateway({ ...fakeConfig, connectUrl: null });
    await assert.rejects(
      () => gateway.createConnectSession({ userId: 'user-1', provider: 'slack', returnUrl: 'x' }),
      PipesConnectUnavailableError
    );
  });

  it('mintMcpAccess returns the configured MCP url and a signed bearer', async () => {
    const gateway = new ConfigPipesGateway(fakeConfig);
    const access = await gateway.mintMcpAccess({ userId: 'user-1' });
    assert.equal(access.url, 'https://pipes-mcp.example/mcp');
    assert.equal(access.bearer.split('.').length, 3);
    assert.ok(new Date(access.expiresAt).getTime() > Date.now());
  });
});
