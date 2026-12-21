import { z } from 'zod';
import type {
  ChatGateway,
  ChatGatewayResult,
  ChatGatewayStreamResult,
  GatewayIdentity,
} from './types.js';
import {
  GLASSROUTER_TENANT,
  glassRouterServiceKey,
  glassRouterV1BaseUrl,
} from '../glassrouterTenant.js';

const chatCompletionRequestSchema = z
  .object({
    model: z.string().optional(),
    messages: z.array(z.unknown()),
    stream: z.boolean().optional(),
    userApiKey: z.string().optional(),
    byokProvider: z.string().optional(),
  })
  .passthrough();

export async function proxyChatCompletionToGlassRouter(
  payload: unknown,
  identity: GatewayIdentity
): Promise<ChatGatewayResult> {
  const parsed = chatCompletionRequestSchema.parse(payload);
  if (parsed.stream) {
    throw new Error('Use streamChat for streaming chat completions.');
  }
  assertManagedOnly(parsed);

  const model = resolveModel(parsed.model);
  const { userApiKey, byokProvider, ...upstreamPayload } = stripClientIdentity(parsed);
  void userApiKey;
  void byokProvider;

  const upstream = await fetchGlassRouter('/chat/completions', {
    method: 'POST',
    body: JSON.stringify({
      ...upstreamPayload,
      model,
      stream: false,
    }),
  }, identity);

  const text = await upstream.text();
  let body: unknown;
  try {
    body = JSON.parse(text);
  } catch {
    body = { raw: text };
  }

  const usage =
    body && typeof body === 'object' && 'usage' in body
      ? (body as { usage?: ChatGatewayResult['usage'] }).usage
      : undefined;
  const responseModel =
    body && typeof body === 'object' && 'model' in body
      ? String((body as { model?: unknown }).model)
      : model;

  return {
    status: upstream.status,
    body,
    headers: glassRouterResponseHeaders(upstream),
    usage,
    model: responseModel,
  };
}

export async function streamChatCompletionFromGlassRouter(
  payload: unknown,
  identity: GatewayIdentity
): Promise<ChatGatewayStreamResult> {
  const parsed = chatCompletionRequestSchema.parse(payload);
  assertManagedOnly(parsed);

  const model = resolveModel(parsed.model);
  const streamOptions =
    parsed.stream_options && typeof parsed.stream_options === 'object' && !Array.isArray(parsed.stream_options)
      ? parsed.stream_options
      : {};
  const { userApiKey, byokProvider, ...upstreamPayload } = stripClientIdentity(parsed);
  void userApiKey;
  void byokProvider;

  const upstream = await fetchGlassRouter('/chat/completions', {
    method: 'POST',
    body: JSON.stringify({
      ...upstreamPayload,
      model,
      stream: true,
      stream_options: {
        ...streamOptions,
        include_usage: true,
      },
    }),
  }, identity);

  if (!upstream.body) {
    throw new Error('GlassRouter returned an empty streaming response.');
  }

  return {
    status: upstream.status,
    body: upstream.body,
    model,
    headers: {
      'content-type': upstream.headers.get('content-type') || 'text/event-stream; charset=utf-8',
      'cache-control': 'no-cache, no-transform',
      connection: 'keep-alive',
      'x-accel-buffering': 'no',
      ...glassRouterResponseHeaders(upstream),
    },
  };
}

export async function listGlassRouterModels(): Promise<unknown> {
  const response = await fetch(`${glassRouterV1BaseUrl()}/models`, {
    method: 'GET',
    headers: {
      Authorization: `Bearer ${glassRouterServiceKey()}`,
      Accept: 'application/json',
      'X-GlassRouter-Tenant-Id': GLASSROUTER_TENANT,
    },
  });
  const text = await response.text();
  try {
    return JSON.parse(text);
  } catch {
    return { raw: text };
  }
}

export async function listGlassRouterCatalog(): Promise<unknown> {
  const response = await fetch(`${glassRouterV1BaseUrl()}/catalog`, {
    method: 'GET',
    headers: {
      Accept: 'application/json',
      'X-GlassRouter-Tenant-Id': GLASSROUTER_TENANT,
    },
  });
  const text = await response.text();
  try {
    return JSON.parse(text);
  } catch {
    return { raw: text };
  }
}

function resolveModel(model: string | undefined): string {
  const requested = model?.trim();
  if (!requested || requested === 'auto' || requested === 'openrouter/auto') {
    return process.env.GLASSROUTER_DEFAULT_MODEL || process.env.GLASSWORK_DEFAULT_MODEL || 'glassrouter/auto';
  }
  return requested;
}

function assertManagedOnly(parsed: { userApiKey?: string; byokProvider?: string }): void {
  if (parsed.userApiKey || parsed.byokProvider) {
    throw new Error('GlassWork Pro requests must not include connected provider-key payloads.');
  }
}

/**
 * Drop any identity fields a client tried to set in the request body. Identity
 * is authenticated server-side and passed as an explicit argument, so a client
 * can never spoof another customer's id by putting it in the payload.
 */
function stripClientIdentity<T extends Record<string, unknown>>(parsed: T): T {
  const { glassworkCustomerId, glassworkTask, glassworkRequestId, ...rest } = parsed;
  void glassworkCustomerId;
  void glassworkTask;
  void glassworkRequestId;
  return rest as unknown as T;
}

async function fetchGlassRouter(
  path: string,
  init: RequestInit,
  identity: GatewayIdentity
): Promise<Response> {
  if (!identity.customerId) {
    throw new Error('GlassRouter request missing GlassWork customer id.');
  }
  if (!identity.requestId) {
    throw new Error('GlassRouter request missing GlassWork request id.');
  }
  return fetch(`${glassRouterV1BaseUrl()}${path}`, {
    ...init,
    headers: {
      Authorization: `Bearer ${glassRouterServiceKey()}`,
      'Content-Type': 'application/json',
      'X-GlassRouter-Tenant-Id': GLASSROUTER_TENANT,
      'X-GlassRouter-Customer-Id': identity.customerId,
      'X-GlassRouter-Task': identity.task || 'chat',
      'X-GlassRouter-Client-Request-Id': identity.requestId,
      ...init.headers,
    },
  });
}

function glassRouterResponseHeaders(response: Response): Record<string, string> {
  const headers: Record<string, string> = {};
  for (const name of [
    'x-glassrouter-request-id',
    'x-glassrouter-client-request-id',
    'x-glassrouter-tenant-id',
    'x-glassrouter-customer-id',
    'x-glassrouter-resolved-model',
    'x-glassrouter-provider',
    'x-glassrouter-route-policy',
    'x-glassrouter-charge-usd',
  ]) {
    const value = response.headers.get(name);
    if (value) headers[name] = value;
  }
  return headers;
}

export const glassRouterGateway: ChatGateway = {
  completeChat: proxyChatCompletionToGlassRouter,
  streamChat: streamChatCompletionFromGlassRouter,
  listModels: listGlassRouterModels,
  listCatalog: listGlassRouterCatalog,
};
