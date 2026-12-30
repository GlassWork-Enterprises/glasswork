import { Hono } from 'hono';
import {
  createCloudAuthMiddleware,
  type AppVariables,
  type AuthenticatedUser,
} from '../auth.js';
import type { CloudDatabase } from '../db/client.js';
import type { ChatGateway, ChatGatewayStreamResult, GatewayIdentity } from '../gateway/types.js';
import { createGlassWorkRequestId } from '../glassrouterTenant.js';

interface V1ChatDeps {
  database: CloudDatabase;
  gateway: ChatGateway;
}

function wantsStreaming(payload: unknown): boolean {
  return Boolean(
    payload &&
      typeof payload === 'object' &&
      !Array.isArray(payload) &&
      (payload as { stream?: unknown }).stream
  );
}

function streamResponse(result: ChatGatewayStreamResult): Response {
  return new Response(result.body, {
    status: result.status,
    headers: {
      'content-type': 'text/event-stream; charset=utf-8',
      'cache-control': 'no-cache, no-transform',
      connection: 'keep-alive',
      ...result.headers,
    },
  });
}

const GLASSROUTER_TASKS = new Set([
  'chat',
  'code',
  'research',
  'document',
  'spreadsheet',
  'pdf',
  'background',
  'embedding',
]);

function glassRouterIdentity(
  payload: unknown,
  user: AuthenticatedUser,
  requestId: string
): GatewayIdentity {
  return {
    customerId: user.id,
    task: resolveGlassRouterTask(payload),
    requestId,
  };
}

export function createV1ChatRoutes({ database, gateway }: V1ChatDeps): Hono<{
  Variables: AppVariables;
}> {
  const routes = new Hono<{ Variables: AppVariables }>();

  routes.get('/catalog', async (c) => {
    // GlassRouter alone describes its models. When it cannot answer, say so:
    // clients keep their last good catalog, which beats a stale copy here.
    const unavailable = () =>
      c.json({ error: { message: 'The model catalog is unavailable.', type: 'gateway_error' } }, 502);
    if (!gateway.listCatalog) return unavailable();
    try {
      return c.json(await gateway.listCatalog());
    } catch {
      return unavailable();
    }
  });

  routes.get('/models', createCloudAuthMiddleware(database), async (c) => {
    if (!gateway.listModels) {
      return c.json({
        object: 'list',
        data: [],
      });
    }

    try {
      return c.json(await gateway.listModels());
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      return c.json(
        {
          error: {
            message,
            type: 'gateway_error',
          },
        },
        502
      );
    }
  });

  routes.post('/chat/completions', createCloudAuthMiddleware(database), async (c) => {
    const user = c.get('user');
    const payload = await c.req.json();
    const requestId = createGlassWorkRequestId();
    const identity = glassRouterIdentity(payload, user, requestId);

    try {
      if (wantsStreaming(payload)) {
        if (!gateway.streamChat) {
          return c.json(
            {
              error: {
                message: 'This GlassWork Pro gateway does not support streaming.',
                type: 'gateway_error',
              },
            },
            400
          );
        }

        const result = await gateway.streamChat(payload, identity);
        logGlassRouterIds(result.headers);
        await recordModelRequestEvent(database, user.id, result.status);
        return streamResponse(result);
      }

      const result = await gateway.completeChat(payload, identity);
      logGlassRouterIds(result.headers);
      await recordModelRequestEvent(database, user.id, result.status);
      return new Response(JSON.stringify(result.body), {
        status: result.status,
        headers: {
          'content-type': 'application/json; charset=utf-8',
          ...(result.headers ?? {}),
        },
      });
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      await recordModelRequestEvent(database, user.id, 502);

      return c.json(
        {
          error: {
            message,
            type: 'gateway_error',
          },
        },
        502
      );
    }
  });

  return routes;
}

function resolveGlassRouterTask(payload: unknown): string {
  if (!payload || typeof payload !== 'object' || Array.isArray(payload)) return 'chat';
  const task = (payload as { task?: unknown; glassworkTask?: unknown }).glassworkTask ?? (payload as { task?: unknown }).task;
  if (typeof task === 'string' && GLASSROUTER_TASKS.has(task)) return task;
  return 'chat';
}

function logGlassRouterIds(headers: Record<string, string> | undefined): void {
  if (!headers) return;
  const requestId = headers['x-glassrouter-request-id'];
  const clientRequestId = headers['x-glassrouter-client-request-id'];
  if (!requestId && !clientRequestId) return;
  console.info(JSON.stringify({
    level: 'info',
    msg: 'GlassRouter model response',
    glassRouterRequestId: requestId,
    glassRouterClientRequestId: clientRequestId,
  }));
}

async function recordModelRequestEvent(
  database: CloudDatabase,
  userId: string,
  status: number
): Promise<void> {
  const failed = status < 200 || status >= 300;
  await database
    .recordProductEvents(userId, [
      {
        eventName: failed ? 'glasswork_pro_model_request_failed' : 'glasswork_pro_model_request_completed',
        surface: 'workroom',
        source: 'account_service',
        properties: {
          httpStatus: status,
          insufficientCredits: status === 402,
        },
        occurredAt: new Date(),
      },
    ])
    .catch(() => undefined);
}
