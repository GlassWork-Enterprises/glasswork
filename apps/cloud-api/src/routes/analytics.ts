import { Hono } from 'hono';
import { z } from 'zod';
import { createCloudAuthMiddleware, type AppVariables } from '../auth.js';
import type { CloudDatabase, ProductAnalyticsEventInput } from '../db/client.js';

export interface AnalyticsDeps {
  database: CloudDatabase;
}

const PRODUCT_EVENT_NAMES = [
  'app_opened',
  'active_day',
  'active_week',
  'onboarding_completed',
  'provider_key_connected',
  'byok_model_request_completed',
  'byok_model_request_failed',
  'openai_subscription_connected',
  'workroom_task_created',
  'workroom_task_completed',
  'knowledge_source_imported',
  'artifact_created',
  'glasswork_pro_model_request_completed',
  'glasswork_pro_model_request_failed',
  'insufficient_credits_shown',
  'add_ai_credits_clicked',
  'checkout_started',
] as const;

const eventSchema = z.object({
  eventName: z.enum(PRODUCT_EVENT_NAMES),
  surface: z.string().min(1).max(80).optional(),
  source: z.string().min(1).max(80).optional(),
  appVersion: z.string().min(1).max(80).optional(),
  platform: z.string().min(1).max(80).optional(),
  properties: z.record(z.unknown()).optional(),
  occurredAt: z.string().datetime().optional(),
});

const bodySchema = z.object({
  events: z.array(eventSchema).min(1).max(25),
});

const FORBIDDEN_PROPERTY_KEYS = [
  /api[_-]?key/i,
  /authorization/i,
  /bearer/i,
  /body/i,
  /content/i,
  /credential/i,
  /document/i,
  /message/i,
  /password/i,
  /prompt/i,
  /secret/i,
  /text/i,
  /token/i,
];

const CONTENT_FREE_PROPERTY_KEYS = new Set([
  'async',
  'hasAttachments',
  'hasCreditPackId',
  'hasProject',
  'insufficientCredits',
  'kind',
  'permissionLevel',
  'provider',
  'providerType',
  'runMode',
  'selectedStarterTask',
  'sourceCount',
  'taskCategory',
]);

export function createAnalyticsRoutes(deps: AnalyticsDeps): Hono<{ Variables: AppVariables }> {
  const app = new Hono<{ Variables: AppVariables }>();
  const auth = createCloudAuthMiddleware(deps.database);

  app.use('*', auth);

  app.post('/events', async (c) => {
    const parsed = bodySchema.safeParse(await c.req.json().catch(() => null));
    if (!parsed.success) {
      return c.json(
        {
          error: {
            message: parsed.error.issues[0]?.message || 'Invalid analytics payload.',
          },
        },
        400
      );
    }

    const user = c.get('user');
    const events: ProductAnalyticsEventInput[] = parsed.data.events.map((event) => ({
      eventName: event.eventName,
      surface: event.surface ?? null,
      source: event.source ?? 'desktop',
      appVersion: event.appVersion ?? null,
      platform: event.platform ?? null,
      properties: sanitizeProperties(event.properties ?? {}),
      occurredAt: event.occurredAt ? new Date(event.occurredAt) : new Date(),
    }));

    await deps.database.recordProductEvents(user.id, events);
    return c.json({ ok: true });
  });

  return app;
}

function sanitizeProperties(properties: Record<string, unknown>): Record<string, unknown> {
  return sanitizeObject(properties, 0);
}

function sanitizeObject(value: Record<string, unknown>, depth: number): Record<string, unknown> {
  const output: Record<string, unknown> = {};
  for (const [rawKey, rawValue] of Object.entries(value).slice(0, 20)) {
    if (!CONTENT_FREE_PROPERTY_KEYS.has(rawKey)) continue;
    if (FORBIDDEN_PROPERTY_KEYS.some((pattern) => pattern.test(rawKey))) continue;
    const key = rawKey.slice(0, 80);
    const sanitized = sanitizeValue(rawValue, depth);
    if (sanitized !== undefined) output[key] = sanitized;
  }
  return output;
}

function sanitizeValue(value: unknown, depth: number): unknown {
  if (value == null || typeof value === 'boolean') return value;
  if (typeof value === 'number') return Number.isFinite(value) ? value : undefined;
  if (typeof value === 'string') return value.slice(0, 160);
  if (Array.isArray(value)) {
    if (depth >= 1) return undefined;
    return value.slice(0, 10).map((item) => sanitizeValue(item, depth + 1)).filter((item) => item !== undefined);
  }
  if (typeof value === 'object') {
    if (depth >= 1) return undefined;
    return sanitizeObject(value as Record<string, unknown>, depth + 1);
  }
  return undefined;
}
