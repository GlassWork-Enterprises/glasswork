import { Hono } from 'hono';
import { createCloudAuthMiddleware, type AppVariables } from '../auth.js';
import type { CloudDatabase } from '../db/client.js';
import {
  isPipesProviderId,
  PipesConnectUnavailableError,
  type PipesGateway,
} from '../connectors/pipes.js';

/**
 * `/connectors/pipes/*` — brokers connectors routed through WorkOS Pipes.
 *
 * Every route is authenticated (the desktop sends its `gw_live_` token). The
 * gateway holds the WorkOS secret key server-side; the desktop only ever
 * receives a URL to open and a short-lived MCP session credential. When
 * `pipes` is null (deployment not configured for Pipes) the routes 404.
 *
 * Default return target for the connect browser flow. The desktop already
 * registers a `glasswork://` deep-link handler; Pipes redirects here after the
 * user authorizes a provider.
 */
const DEFAULT_RETURN_URL = 'glasswork://connectors/pipes/return';

interface ConnectorRoutesDeps {
  database: CloudDatabase;
  pipes: PipesGateway | null;
}

interface ConnectBody {
  provider?: string;
  returnUrl?: string;
}

export function createConnectorRoutes(deps: ConnectorRoutesDeps): Hono<{ Variables: AppVariables }> {
  const app = new Hono<{ Variables: AppVariables }>();
  const auth = createCloudAuthMiddleware(deps.database);

  app.use('*', auth);

  // Uniformly hide the whole surface when Pipes isn't configured, rather than
  // leak "configured but broken" states.
  app.use('*', async (c, next) => {
    if (!deps.pipes) {
      return c.json({ error: { message: 'Connectors are not enabled on this deployment.' } }, 404);
    }
    await next();
  });

  // GET /connectors/pipes/providers — which providers this deployment offers.
  app.get('/pipes/providers', (c) => {
    const pipes = deps.pipes!;
    return c.json({ providers: pipes.providers() });
  });

  // POST /connectors/pipes/connect — start authorizing a provider account.
  app.post('/pipes/connect', async (c) => {
    const pipes = deps.pipes!;
    const userId = await resolveUserId(deps.database, c.get('user'));
    if (!userId) {
      return c.json({ error: { message: 'GlassWork sign-in required.' } }, 401);
    }

    let body: ConnectBody = {};
    try {
      body = await c.req.json();
    } catch {
      // Body optional beyond `provider`, handled below.
    }

    const provider = (body.provider ?? '').trim().toLowerCase();
    if (!isPipesProviderId(provider)) {
      return c.json({ error: { message: `Unknown or unsupported provider '${body.provider ?? ''}'.` } }, 400);
    }
    if (!pipes.providers().includes(provider)) {
      return c.json({ error: { message: `Provider '${provider}' is not enabled on this deployment.` } }, 400);
    }

    const returnUrl = body.returnUrl?.trim() || DEFAULT_RETURN_URL;
    try {
      const session = await pipes.createConnectSession({ userId, provider, returnUrl });
      return c.json({ authorizationUrl: session.authorizationUrl, sessionId: session.sessionId });
    } catch (error) {
      if (error instanceof PipesConnectUnavailableError) {
        return c.json({ error: { message: error.message } }, 501);
      }
      throw error;
    }
  });

  // POST /connectors/pipes/mcp-session — mint a per-user credential for the
  // self-hosted Pipes MCP server. The desktop adds { url, bearer } as a remote
  // MCP connector and re-mints when `expiresAt` passes.
  app.post('/pipes/mcp-session', async (c) => {
    const pipes = deps.pipes!;
    const userId = await resolveUserId(deps.database, c.get('user'));
    if (!userId) {
      return c.json({ error: { message: 'GlassWork sign-in required.' } }, 401);
    }
    const access = await pipes.mintMcpAccess({ userId });
    return c.json({ url: access.url, bearer: access.bearer, expiresAt: access.expiresAt });
  });

  return app;
}

/** Resolve the durable GlassWork user id behind the authenticated bearer. */
async function resolveUserId(
  database: CloudDatabase,
  user: AppVariables['user']
): Promise<string | null> {
  if (user.workosUserId) {
    const found = await database.findUserByWorkOsId(user.workosUserId);
    return found?.id ?? null;
  }
  if (user.clerkId) {
    const found = await database.findUserByClerkId(user.clerkId);
    return found?.id ?? null;
  }
  return user.id;
}
