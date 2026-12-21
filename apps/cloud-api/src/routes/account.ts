import { Hono } from 'hono';
import { randomBytes } from 'node:crypto';
import { createCloudAuthMiddleware, hashApiToken, type AppVariables } from '../auth.js';
import type { CloudDatabase } from '../db/client.js';

/** Account + API-token endpoints used by the desktop client's Settings → Account
 * panel and by the onboarding handshake after WorkOS AuthKit sign-in.
 *
 * Token shape: `gw_live_<24-byte base64url>`. 24 random bytes → ~192 bits of
 * entropy, fits within URL-safe chars, and the prefix makes it obvious what
 * kind of credential it is in logs and git blame.
 *
 * Tokens are stored as sha256 hashes; the plain token is returned exactly once
 * when it's created. If a user loses it they must generate a new one.
 */

interface AccountRoutesDeps {
  database: CloudDatabase;
}

interface CreateTokenBody {
  label?: string | null;
}

function generatePlainToken(): string {
  // 24 bytes = 32 chars of base64url before padding removal.
  const rand = randomBytes(24).toString('base64url');
  const prefix = process.env.NODE_ENV === 'production' ? 'gw_live_' : 'gw_test_';
  return `${prefix}${rand}`;
}

export function createAccountRoutes(deps: AccountRoutesDeps): Hono<{ Variables: AppVariables }> {
  const app = new Hono<{ Variables: AppVariables }>();
  const auth = createCloudAuthMiddleware(deps.database);

  app.use('*', auth);

  // GET /api/account — authenticated GlassWork identity. Pro billing state lives in GlassRouter.
  app.get('/', async (c) => {
    const user = c.get('user');
    const existing = await findCurrentUser(deps.database, user);
    if (!existing) {
      return c.json({ error: { message: 'GlassWork sign-in required.' } }, 401);
    }

    const summary = await deps.database.getAccountSummary(existing.id);
    if (!summary) {
      return c.json({ error: { message: 'Account not found.' } }, 404);
    }

    return c.json({
      userId: summary.userId,
      email: summary.email,
      name: summary.name ?? null,
      plan: summary.plan,
      planSource: summary.planSource,
      primaryOrganization: summary.primaryOrganization ?? null,
      entitlements: summary.entitlements,
    });
  });

  // DELETE /api/account — limited account cleanup; see docs/legal/GDPR_DELETION.md
  app.delete('/', async (c) => {
    const user = c.get('user');
    const existing = await findCurrentUser(deps.database, user);
    if (!existing) {
      return c.body(null, 204);
    }
    await deps.database.deleteUserAccount(existing.id);
    return c.body(null, 204);
  });

  // GET /api/account/tokens — list (no plaintext)
  app.get('/tokens', async (c) => {
    const user = c.get('user');
    const existing = await findCurrentUser(deps.database, user);
    if (!existing) {
      return c.json({ error: { message: 'GlassWork sign-in required.' } }, 401);
    }
    const tokens = await deps.database.listApiTokens(existing.id);
    return c.json({
      tokens: tokens.map((t) => ({
        id: t.id,
        label: t.label,
        lastUsedAt: t.lastUsedAt?.toISOString() ?? null,
        createdAt: t.createdAt.toISOString(),
      })),
    });
  });

  // POST /api/account/tokens — create; returns plaintext exactly once
  app.post('/tokens', async (c) => {
    const user = c.get('user');
    const existing = await findCurrentUser(deps.database, user);
    if (!existing) {
      return c.json({ error: { message: 'GlassWork sign-in required.' } }, 401);
    }

    let body: CreateTokenBody = {};
    try {
      body = await c.req.json();
    } catch {
      // Body optional.
    }

    const plain = generatePlainToken();
    const tokenHash = hashApiToken(plain);
    const record = await deps.database.createApiToken({
      userId: existing.id,
      tokenHash,
      label: body.label?.trim() || null,
    });

    return c.json({
      token: plain,
      id: record.id,
      label: record.label,
      createdAt: record.createdAt.toISOString(),
      warning: 'Save this token now — it will not be shown again.',
    }, 201);
  });

  // DELETE /api/account/tokens/:id — revoke
  app.delete('/tokens/:id', async (c) => {
    const user = c.get('user');
    const existing = await findCurrentUser(deps.database, user);
    if (!existing) {
      return c.json({ error: { message: 'GlassWork sign-in required.' } }, 401);
    }

    const tokenId = c.req.param('id');
    const revoked = await deps.database.revokeApiToken(existing.id, tokenId);
    if (!revoked) {
      return c.json({ error: { message: 'Token not found or already revoked.' } }, 404);
    }
    return c.body(null, 204);
  });

  return app;
}

async function findCurrentUser(
  database: CloudDatabase,
  user: AppVariables['user']
): Promise<{ id: string; email: string } | null> {
  if (user.workosUserId) return database.findUserByWorkOsId(user.workosUserId);
  if (user.clerkId) return database.findUserByClerkId(user.clerkId);
  return { id: user.id, email: user.email ?? '' };
}
