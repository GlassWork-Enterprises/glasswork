import assert from 'node:assert/strict';
import { afterEach, beforeEach, describe, it, mock } from 'node:test';
import { createApp } from '../src/app.js';
import { hashApiToken } from '../src/auth.js';
import type { ApiTokenUser } from '../src/db/client.js';
import { BaseFakeCloudDatabase, fakeApiTokenUser } from './helpers/fakeCloudDatabase.js';

class SignedInDatabase extends BaseFakeCloudDatabase {
  override async findUserByApiTokenHash(hash: string): Promise<ApiTokenUser | null> {
    return hash === hashApiToken('valid-token') ? fakeApiTokenUser({ tokenHash: hash }) : null;
  }
}

describe('knowledge routes', () => {
  const savedEnv: Record<string, string | undefined> = {};
  const openAi: Array<{ model: string }> = [];

  beforeEach(() => {
    for (const key of ['GLASSWORK_ENABLE_KNOWLEDGE', 'KNOWLEDGE_OPENAI_API_KEY']) savedEnv[key] = process.env[key];
    process.env.GLASSWORK_ENABLE_KNOWLEDGE = 'true';
    process.env.KNOWLEDGE_OPENAI_API_KEY = 'sk-test';
    openAi.length = 0;
    mock.method(globalThis, 'fetch', async (_url: string, init: RequestInit) => {
      const body = JSON.parse(String(init.body)) as { model: string; input: string[] };
      openAi.push(body);
      return Response.json({ model: body.model, data: body.input.map((_, index) => ({ index, embedding: [index] })) });
    });
  });

  afterEach(() => {
    mock.restoreAll();
    for (const [key, value] of Object.entries(savedEnv)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  });

  const makeApp = () => createApp({ database: new SignedInDatabase(), enableLogger: false });
  const embed = (app: ReturnType<typeof makeApp>, body: unknown, token = 'valid-token') =>
    app.request('/knowledge/embed', {
      method: 'POST',
      headers: { 'content-type': 'application/json', authorization: `Bearer ${token}` },
      body: JSON.stringify(body),
    });

  it('is not served unless it is enabled', async () => {
    delete process.env.GLASSWORK_ENABLE_KNOWLEDGE;
    assert.equal((await embed(makeApp(), { input: ['text'] })).status, 404);
    assert.equal(openAi.length, 0);
  });

  it('embeds only with an allowed model and a bounded amount of text', async () => {
    const app = makeApp();
    assert.equal((await embed(app, { input: ['text'] }, 'wrong')).status, 401);
    for (const body of [
      { model: 'gpt-5', input: ['text'] },
      { input: ['x'.repeat(32_001)] },
      { input: Array.from({ length: 7 }, () => 'x'.repeat(30_000)) },
      { input: Array.from({ length: 49 }, () => 'x') },
    ]) {
      assert.equal((await embed(app, body)).status, 400);
    }
    assert.equal(openAi.length, 0);

    const ok = await embed(app, { input: ['a', 'b'] });
    assert.equal(ok.status, 200);
    assert.deepEqual(await ok.json(), { model: 'text-embedding-3-small', embeddings: [[0], [1]] });
  });

  it('limits how often one account spends the server key', async () => {
    const app = makeApp();
    for (let index = 0; index < 60; index += 1) assert.equal((await embed(app, { input: ['a'] })).status, 200);
    const limited = await embed(app, { input: ['a'] });
    assert.equal(limited.status, 429);
    assert.ok(Number(limited.headers.get('retry-after')) > 0);
    assert.equal(openAi.length, 60);
  });
});
