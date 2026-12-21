import type { MiddlewareHandler } from 'hono';
import { createHash } from 'node:crypto';
import type { CloudDatabase } from './db/client.js';
import { verifyWorkOsAccessToken } from './workos/identity.js';

export interface AuthenticatedUser {
  id: string;
  identityProvider?: string;
  identityId?: string;
  workosUserId?: string;
  clerkId?: string;
  email?: string;
  tokenId?: string;
  tokenHash?: string;
}

export interface AppVariables {
  user: AuthenticatedUser;
}

function bearerToken(header: string | undefined): string | null {
  if (!header) return null;
  const match = header.match(/^Bearer\s+(.+)$/i);
  return match?.[1]?.trim() || null;
}

export function hashApiToken(token: string): string {
  return createHash('sha256').update(token).digest('hex');
}

async function resolveApiToken(
  database: CloudDatabase,
  token: string
): Promise<AuthenticatedUser | null> {
  const tokenHash = hashApiToken(token);
  const user = await database.findUserByApiTokenHash(tokenHash);
  if (!user) return null;

  await database.markApiTokenUsed(user.tokenId);

  return {
    id: user.id,
    identityProvider: user.identityProvider,
    identityId: user.identityId,
    workosUserId: user.workosUserId ?? undefined,
    clerkId: user.clerkId ?? undefined,
    email: user.email,
    tokenId: user.tokenId,
    tokenHash: user.tokenHash,
  };
}

async function resolveWorkOsJwt(
  database: CloudDatabase,
  token: string
): Promise<AuthenticatedUser | null> {
  const claims = await verifyWorkOsAccessToken(token);
  if (!claims?.sub) return null;

  const user = await database.findUserByWorkOsId(claims.sub);
  if (!user) return null;

  return {
    id: user.id,
    identityProvider: 'workos',
    identityId: claims.sub,
    workosUserId: claims.sub,
    email: typeof claims.email === 'string' ? claims.email : user.email,
  };
}

export function createCloudAuthMiddleware(
  database: CloudDatabase
): MiddlewareHandler<{ Variables: AppVariables }> {
  return async (c, next) => {
    const token = bearerToken(c.req.header('authorization'));
    if (!token) {
      return c.json({ error: { message: 'Missing bearer token.' } }, 401);
    }

    const user = (await resolveApiToken(database, token)) ?? (await resolveWorkOsJwt(database, token));
    if (!user) {
      return c.json({ error: { message: 'Invalid or revoked bearer token.' } }, 401);
    }

    c.set('user', user);
    await next();
  };
}
