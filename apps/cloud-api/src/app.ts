import { Hono } from 'hono';
import { logger } from 'hono/logger';
import { getDatabase, type CloudDatabase } from './db/client.js';
import { glassRouterGateway } from './gateway/glassrouter.js';
import type { ChatGateway } from './gateway/types.js';
import { createAccountRoutes } from './routes/account.js';
import { createAlphaRoutes } from './routes/alpha.js';
import { createAdminRoutes } from './routes/admin.js';
import { createAnalyticsRoutes } from './routes/analytics.js';
import { createDesktopAuthRoutes, type DesktopAuthDeps } from './routes/auth.js';
import { createBillingRoutes } from './routes/billing.js';
import { createConnectorRoutes } from './routes/connectors.js';
import { pipesGatewayFromEnv, type PipesGateway } from './connectors/pipes.js';
import { createCloudJobRoutes } from './routes/jobs.js';
import { createDownloadRoutes } from './routes/downloads.js';
import { createEnterpriseRoutes } from './routes/enterprise.js';
import { createKnowledgeRoutes } from './routes/knowledge.js';
import { createV1ChatRoutes } from './routes/v1-chat.js';
import { createWebhookRoutes } from './routes/webhooks.js';

export interface AppDeps {
  database?: CloudDatabase;
  gateway?: ChatGateway;
  enableLogger?: boolean;
  /** Override for tests — lets us skip real WorkOS code exchange in the auth flow. */
  authenticateWorkOsCode?: DesktopAuthDeps['authenticateWorkOsCode'];
  /** Override for tests — deterministic token minting in the desktop auth flow. */
  generateDesktopToken?: () => string;
  /** Override for tests — inject a fake Pipes connector gateway. */
  pipes?: PipesGateway | null;
}

export function createApp(deps: AppDeps = {}): Hono {
  const database = deps.database ?? getDatabase();
  // GlassRouter is the only gateway: it meters each GlassWork customer against
  // their own prepaid wallet. There is deliberately no shared-account fallback
  // (e.g. OpenRouter) to silently route to — a misconfigured GlassRouter must
  // fail loudly (see assertGlassRouterConfigured), never bill the wrong party.
  const gateway = deps.gateway ?? glassRouterGateway;
  // `undefined` -> read env; explicit `null` lets tests force Pipes off.
  const pipes = deps.pipes === undefined ? pipesGatewayFromEnv() : deps.pipes;
  const app = new Hono();

  if (deps.enableLogger ?? process.env.NODE_ENV !== 'test') {
    app.use('*', logger());
  }

  app.get('/', (c) =>
    c.json({
      ok: true,
      service: 'glasswork-account-service',
      health: '/health',
      ready: '/ready',
      website: 'https://www.glasswork.app',
    })
  );

  app.get('/health', (c) =>
    c.json({
      ok: true,
      service: 'glasswork-account-service',
      phase: 'phase-a',
      version: process.env.RAILWAY_GIT_COMMIT_SHA || process.env.npm_package_version || 'dev',
    })
  );

  app.get('/ready', async (c) => {
    try {
      await database.ready();
      return c.json({
        ok: true,
        database: 'ready',
      });
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      return c.json(
        {
          ok: false,
          database: 'unavailable',
          error: message,
        },
        503
      );
    }
  });

  app.route('/v1', createV1ChatRoutes({ database, gateway }));
  app.route('/webhooks', createWebhookRoutes({ database }));
  app.route('/api/alpha-requests', createAlphaRoutes({ database }));
  app.route('/api/admin', createAdminRoutes({ database }));
  app.route('/api/account', createAccountRoutes({ database }));
  app.route('/api/analytics', createAnalyticsRoutes({ database }));
  app.route('/api/billing', createBillingRoutes({ database }));
  app.route('/api/downloads', createDownloadRoutes({ database }));
  app.route('/api/enterprise', createEnterpriseRoutes({ database }));
  if (process.env.GLASSWORK_ENABLE_BACKGROUND_JOBS === 'true') {
    app.route('/api/jobs', createCloudJobRoutes({ database }));
  }
  if (process.env.GLASSWORK_ENABLE_KNOWLEDGE === 'true') {
    app.route('/knowledge', createKnowledgeRoutes({ database }));
  }
  app.route('/connectors', createConnectorRoutes({ database, pipes }));
  app.route('/auth', createDesktopAuthRoutes({
    database,
    authenticateWorkOsCode: deps.authenticateWorkOsCode,
    generateToken: deps.generateDesktopToken,
  }));

  app.notFound((c) =>
    c.json(
      {
        error: {
          message: 'Not found',
        },
      },
      404
    )
  );

  app.onError((error, c) => {
    console.error(error);
    return c.json(
      {
        error: {
          message: 'Internal server error',
        },
      },
      500
    );
  });

  return app;
}
