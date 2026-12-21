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

const FALLBACK_FREE_TIER_MODEL_IDS = [
  'glm-5.2',
  'gemma-4-26b-a4b-it',
  'kimi-k2.6',
  'qwen3-next-80b-a3b-instruct',
  'gpt-oss-120b',
  'minimax-m2.7',
  'nvidia/nemotron-3-nano-30b-a3b',
];

const FALLBACK_CATALOG = {
  object: 'glassrouter.catalog',
  default_model: 'glm-5.2',
  models: [
    { id: 'auto', display_name: 'Auto', supports_tools: true, supports_embeddings: false },
    {
      id: 'glm-5.2',
      display_name: 'GLM-5.2',
      supports_tools: false,
      supports_embeddings: false,
      provider_id: 'deepinfra',
      backend_model: 'zai-org/GLM-5.2',
      owned_by: 'z.ai',
      quality_tier: 'frontier-open',
      context_window_tokens: 1000000,
    },
    {
      id: 'deepseek-v4-pro',
      display_name: 'DeepSeek V4 Pro',
      supports_tools: true,
      supports_embeddings: false,
      provider_id: 'qwen',
      backend_model: 'deepseek-v4-pro',
      owned_by: 'deepseek',
      quality_tier: 'frontier-open',
      context_window_tokens: 1000000,
    },
    {
      id: 'deepseek-v4-flash',
      display_name: 'DeepSeek V4 Flash',
      supports_tools: true,
      supports_embeddings: false,
      provider_id: 'qwen',
      backend_model: 'deepseek-v4-flash',
      owned_by: 'deepseek',
      quality_tier: 'frontier-open',
      context_window_tokens: 1000000,
    },
    {
      id: 'xai/grok-4.5',
      display_name: 'Grok 4.5',
      supports_tools: true,
      supports_embeddings: false,
      provider_id: 'xai',
      backend_model: 'grok-4.5',
      owned_by: 'xai',
      quality_tier: 'frontier-closed',
      context_window_tokens: 500000,
    },
    {
      id: 'meta/muse-spark-1.1',
      display_name: 'Muse Spark 1.1',
      supports_tools: true,
      supports_embeddings: false,
      provider_id: 'meta',
      backend_model: 'muse-spark-1.1',
      owned_by: 'meta',
      quality_tier: 'frontier-closed',
      context_window_tokens: 1048576,
    },
    {
      id: 'qwen3.7-max',
      display_name: 'Qwen3.7 Max',
      supports_tools: true,
      supports_embeddings: false,
      provider_id: 'qwen',
      backend_model: 'qwen3.7-max-us',
      owned_by: 'alibaba-qwen',
      quality_tier: 'frontier-closed',
      context_window_tokens: 1000000,
    },
    {
      id: 'qwen3.7-plus',
      display_name: 'Qwen3.7 Plus',
      supports_tools: true,
      supports_embeddings: false,
      provider_id: 'qwen',
      backend_model: 'qwen3.7-plus-us',
      owned_by: 'alibaba-qwen',
      quality_tier: 'frontier-closed',
      context_window_tokens: 1000000,
    },
    {
      id: 'gemma-4-26b-a4b-it',
      display_name: 'Gemma 4 26B A4B IT',
      supports_tools: true,
      supports_embeddings: false,
      provider_id: 'deepinfra',
      backend_model: 'google/gemma-4-26B-A4B-it',
      owned_by: 'google',
      quality_tier: 'balanced',
      context_window_tokens: 262144,
    },
    { id: 'kimi-k2.6', display_name: 'Kimi K2.6', supports_tools: true, supports_embeddings: false },
    {
      id: 'kimi-k3',
      display_name: 'Kimi K3',
      supports_tools: true,
      supports_embeddings: false,
      provider_id: 'moonshot',
      backend_model: 'kimi-k3',
      owned_by: 'moonshot-ai',
      quality_tier: 'frontier-open',
      context_window_tokens: 512000,
    },
    {
      id: 'qwen3-next-80b-a3b-instruct',
      display_name: 'Qwen3 Next 80B',
      supports_tools: true,
      supports_embeddings: false,
    },
    { id: 'gpt-oss-120b', display_name: 'GPT-OSS 120B', supports_tools: true, supports_embeddings: false },
    { id: 'minimax-m2.7', display_name: 'MiniMax M2.7', supports_tools: true, supports_embeddings: false },
    {
      id: 'nvidia/nemotron-3-nano-30b-a3b',
      display_name: 'Nemotron 3 Nano',
      supports_tools: true,
      supports_embeddings: false,
    },
    {
      id: 'openai/gpt-5.6-sol',
      display_name: 'OpenAI GPT-5.6 Sol',
      supports_tools: false,
      supports_embeddings: false,
      provider_id: 'openai',
      backend_model: 'gpt-5.6-sol',
      owned_by: 'openai',
      quality_tier: 'frontier-closed',
      context_window_tokens: 1000000,
    },
    {
      id: 'openai/gpt-5.6-terra',
      display_name: 'OpenAI GPT-5.6 Terra',
      supports_tools: false,
      supports_embeddings: false,
      provider_id: 'openai',
      backend_model: 'gpt-5.6-terra',
      owned_by: 'openai',
      quality_tier: 'frontier-closed',
      context_window_tokens: 1000000,
    },
    {
      id: 'openai/gpt-5.6-luna',
      display_name: 'OpenAI GPT-5.6 Luna',
      supports_tools: false,
      supports_embeddings: false,
      provider_id: 'openai',
      backend_model: 'gpt-5.6-luna',
      owned_by: 'openai',
      quality_tier: 'frontier-closed',
      context_window_tokens: 1000000,
    },
    {
      id: 'openai/gpt-5.5',
      display_name: 'OpenAI GPT-5.5',
      supports_tools: true,
      supports_embeddings: false,
      provider_id: 'openai',
      backend_model: 'gpt-5.5',
      owned_by: 'openai',
      quality_tier: 'frontier-closed',
      context_window_tokens: 1000000,
    },
    {
      id: 'openai/gpt-5.4',
      display_name: 'OpenAI GPT-5.4',
      supports_tools: true,
      supports_embeddings: false,
      provider_id: 'openai',
      backend_model: 'gpt-5.4',
      owned_by: 'openai',
      quality_tier: 'frontier-closed',
      context_window_tokens: 1000000,
    },
    {
      id: 'openai/gpt-5.4-mini',
      display_name: 'OpenAI GPT-5.4 Mini',
      supports_tools: true,
      supports_embeddings: false,
      provider_id: 'openai',
      backend_model: 'gpt-5.4-mini',
      owned_by: 'openai',
      quality_tier: 'balanced',
      context_window_tokens: 400000,
    },
    {
      id: 'anthropic/claude-fable-5',
      display_name: 'Claude Fable 5',
      supports_tools: true,
      supports_embeddings: false,
      provider_id: 'anthropic',
      backend_model: 'claude-fable-5',
      owned_by: 'anthropic',
      quality_tier: 'frontier-closed',
      context_window_tokens: 1000000,
    },
    {
      id: 'anthropic/claude-opus-4.8',
      display_name: 'Claude Opus 4.8',
      supports_tools: true,
      supports_embeddings: false,
      provider_id: 'anthropic',
      backend_model: 'claude-opus-4-8',
      owned_by: 'anthropic',
      quality_tier: 'frontier-closed',
      context_window_tokens: 1000000,
    },
    {
      id: 'anthropic/claude-sonnet-4.6',
      display_name: 'Claude Sonnet 4.6',
      supports_tools: true,
      supports_embeddings: false,
      provider_id: 'anthropic',
      backend_model: 'claude-sonnet-4-6',
      owned_by: 'anthropic',
      quality_tier: 'frontier-closed',
      context_window_tokens: 1000000,
    },
    {
      id: 'anthropic/claude-haiku-4.5',
      display_name: 'Claude Haiku 4.5',
      supports_tools: true,
      supports_embeddings: false,
      provider_id: 'anthropic',
      backend_model: 'claude-haiku-4-5-20251001',
      owned_by: 'anthropic',
      quality_tier: 'balanced',
      context_window_tokens: 200000,
    },
  ],
  routes: [
    { id: 'glassrouter/auto' },
    { id: 'glassrouter/ultra' },
    { id: 'glassrouter/embedding' },
  ],
  tenants: [
    {
      id: 'glasswork',
      free_tier: {
        grant_usd: '2',
        models: FALLBACK_FREE_TIER_MODEL_IDS,
      },
    },
  ],
};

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
    if (!gateway.listCatalog) {
      c.header('X-GlassWork-Catalog-Source', 'fallback');
      return c.json(FALLBACK_CATALOG);
    }

    try {
      return c.json(await gateway.listCatalog());
    } catch {
      c.header('X-GlassWork-Catalog-Source', 'fallback');
      return c.json(FALLBACK_CATALOG);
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
