import { Hono } from 'hono';
import { z } from 'zod';
import { createCloudAuthMiddleware, type AppVariables } from '../auth.js';
import type { CloudDatabase } from '../db/client.js';
import {
  GLASSROUTER_TENANT,
  createGlassWorkRequestId,
  glassRouterServiceKey,
  glassRouterV1BaseUrl,
} from '../glassrouterTenant.js';

/** GlassRouter AI-credit broker. WorkOS/Stripe own account plan entitlements;
 * GlassRouter owns routed model credits, usage metering, provider
 * reconciliation, and AI-credit checkout.
 */

export interface BillingDeps {
  database: CloudDatabase;
}

const billingSessionBodySchema = z
  .object({
    creditPackId: z.string().min(1).optional(),
    returnUrl: z.string().url().optional(),
  })
  .partial()
  .optional();

const usageSettingsBodySchema = z.object({
  monthlySpendLimitCents: z.number().int().min(0).optional(),
  autoReloadEnabled: z.boolean().optional(),
  autoReloadThresholdCents: z.number().int().min(0).optional(),
  autoReloadTopUpCents: z.number().int().min(0).optional(),
});

interface GlassRouterSessionResponse {
  url: string;
  sessionId: string;
  expiresAt: string;
}

interface GlassRouterWalletResponse {
  tenant?: string;
  customerId?: string;
  subscriptionStatus?: string;
  creditStatus?: string;
  planId?: string | null;
  planName?: string | null;
  subscriptionPriceCents?: number | null;
  platformFeeBps?: number | null;
  balanceCents?: number;
  balanceMicroUsd?: number | null;
  currency?: string;
  openingBalanceCents?: number | null;
  purchasedCents?: number | null;
  grantedCents?: number | null;
  usedCents?: number | null;
  expiredCents?: number | null;
  refundedCents?: number | null;
  totalAvailableCents?: number | null;
  percentUsed?: number | null;
  lowBalance?: boolean | null;
  insufficientCredits?: boolean | null;
  recommendedCreditPackId?: string | null;
  freeTier?: {
    locked?: boolean;
    grantUsd?: string;
    models?: unknown;
  } | null;
  updatedAt?: string | null;
  [key: string]: unknown;
}

export function createBillingRoutes(deps: BillingDeps): Hono<{ Variables: AppVariables }> {
  const app = new Hono<{ Variables: AppVariables }>();
  const auth = createCloudAuthMiddleware(deps.database);

  app.use('*', auth);

  app.post('/glassrouter-session', async (c) => {
    const body = await parseBillingBody(c.req.raw);
    if (!body.ok) {
      return c.json({ error: { message: body.message } }, 400);
    }

    try {
      const session = await createGlassRouterBillingSession(deps.database, c.get('user'), body.value);
      return c.json(session);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      return c.json({ error: { message } }, message.includes('not found') ? 404 : 502);
    }
  });

  app.get('/wallet', async (c) => {
    const user = c.get('user');
    const existing = await findCurrentUser(deps.database, user);
    if (!existing) {
      return c.json({ error: { message: 'Sign in to GlassWork before reading AI credits.' } }, 401);
    }

    try {
      const requestId = createGlassWorkRequestId();
      const response = await fetch(
        `${glassRouterV1BaseUrl()}/billing/customers/${encodeURIComponent(existing.id)}/credits?tenant_id=${encodeURIComponent(GLASSROUTER_TENANT)}`,
        {
          method: 'GET',
          headers: {
            Authorization: `Bearer ${glassRouterServiceKey()}`,
            Accept: 'application/json',
            'X-GlassRouter-Tenant-Id': GLASSROUTER_TENANT,
            'X-GlassRouter-Client-Request-Id': requestId,
          },
        }
      );
      const parsed = await readJson(response);
      if (!response.ok) {
        return c.json(
          { error: { message: extractGlassRouterError(parsed, 'GlassRouter wallet request failed.') } },
          response.status === 402 ? 402 : 502
        );
      }

      const wallet = normalizeWallet(existing.id, parsed);
      return c.json(wallet);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      return c.json({ error: { message } }, 502);
    }
  });

  app.get('/usage', async (c) => {
    const user = c.get('user');
    const existing = await findCurrentUser(deps.database, user);
    if (!existing) {
      return c.json({ error: { message: 'Sign in to GlassWork before reading usage.' } }, 401);
    }

    try {
      const parsed = await fetchGlassRouterCustomerResource(existing.id, 'usage-summary', 'GET');
      return c.json(parsed);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      return c.json({ error: { message } }, 502);
    }
  });

  app.post('/usage-settings', async (c) => {
    const user = c.get('user');
    const existing = await findCurrentUser(deps.database, user);
    if (!existing) {
      return c.json({ error: { message: 'Sign in to GlassWork before updating usage settings.' } }, 401);
    }

    let raw: unknown = {};
    try {
      raw = await c.req.json();
    } catch {
      raw = {};
    }
    const body = usageSettingsBodySchema.safeParse(raw);
    if (!body.success) {
      return c.json({ error: { message: body.error.issues[0]?.message || 'Invalid usage settings.' } }, 400);
    }

    try {
      const parsed = await fetchGlassRouterCustomerResource(existing.id, 'settings', 'POST', body.data);
      return c.json(parsed);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      return c.json({ error: { message } }, 502);
    }
  });

  return app;
}

async function createGlassRouterBillingSession(
  database: CloudDatabase,
  authUser: AppVariables['user'],
  input: z.infer<typeof billingSessionBodySchema>
): Promise<GlassRouterSessionResponse> {
  const existing = await findCurrentUser(database, authUser);
  if (!existing) {
    throw new Error('Sign in to GlassWork before adding AI credits.');
  }

  const requestId = createGlassWorkRequestId();
  const returnUrl = input?.returnUrl || 'glasswork://billing/return';

  const response = await fetch(`${glassRouterV1BaseUrl()}/billing/sessions`, {
    method: 'POST',
    headers: {
      Authorization: `Bearer ${glassRouterServiceKey()}`,
      'Content-Type': 'application/json',
      Accept: 'application/json',
      'X-GlassRouter-Tenant-Id': GLASSROUTER_TENANT,
      'X-GlassRouter-Client-Request-Id': requestId,
    },
    body: JSON.stringify({
      tenant: GLASSROUTER_TENANT,
      customerId: existing.id,
      requestId,
      returnUrl,
      ...(input?.creditPackId ? { creditPackId: input.creditPackId } : {}),
    }),
  });

  const parsed = await readJson(response);
  if (!response.ok) {
    throw new Error(extractGlassRouterError(parsed, 'GlassRouter billing session failed.'));
  }

  if (!parsed || typeof parsed !== 'object') {
    throw new Error('GlassRouter billing session returned an invalid response.');
  }
  const value = parsed as Partial<GlassRouterSessionResponse>;
  if (typeof value.url !== 'string' || typeof value.sessionId !== 'string') {
    throw new Error('GlassRouter billing session did not include a URL.');
  }

  return {
    url: value.url,
    sessionId: value.sessionId,
    expiresAt: typeof value.expiresAt === 'string' ? value.expiresAt : new Date(Date.now() + 5 * 60_000).toISOString(),
  };
}

async function fetchGlassRouterCustomerResource(
  customerId: string,
  resource: 'usage-summary' | 'settings',
  method: 'GET' | 'POST',
  body?: unknown
): Promise<unknown> {
  const requestId = createGlassWorkRequestId();
  const response = await fetch(
    `${glassRouterV1BaseUrl()}/billing/customers/${encodeURIComponent(customerId)}/${resource}?tenant_id=${encodeURIComponent(GLASSROUTER_TENANT)}`,
    {
      method,
      headers: {
        Authorization: `Bearer ${glassRouterServiceKey()}`,
        Accept: 'application/json',
        ...(method === 'POST' ? { 'Content-Type': 'application/json' } : {}),
        'X-GlassRouter-Tenant-Id': GLASSROUTER_TENANT,
        'X-GlassRouter-Client-Request-Id': requestId,
      },
      ...(method === 'POST' ? { body: JSON.stringify(body ?? {}) } : {}),
    }
  );
  const parsed = await readJson(response);
  if (!response.ok) {
    throw new Error(extractGlassRouterError(parsed, `GlassRouter ${resource} request failed.`));
  }
  return parsed;
}

async function findCurrentUser(
  database: CloudDatabase,
  user: AppVariables['user']
): Promise<{ id: string; email: string } | null> {
  if (user.workosUserId) return database.findUserByWorkOsId(user.workosUserId);
  if (user.clerkId) return database.findUserByClerkId(user.clerkId);
  return { id: user.id, email: user.email ?? '' };
}

async function parseBillingBody(request: Request): Promise<
  | { ok: true; value: z.infer<typeof billingSessionBodySchema> }
  | { ok: false; message: string }
> {
  let raw: unknown = undefined;
  try {
    raw = await request.json();
  } catch {
    raw = undefined;
  }
  const parsed = billingSessionBodySchema.safeParse(raw);
  if (!parsed.success) {
    return { ok: false, message: parsed.error.issues[0]?.message || 'Invalid billing request.' };
  }
  return { ok: true, value: parsed.data };
}

async function readJson(response: Response): Promise<unknown> {
  const text = await response.text();
  if (!text) return null;
  try {
    return JSON.parse(text);
  } catch {
    return { raw: text };
  }
}

function normalizeWallet(customerId: string, parsed: unknown): GlassRouterWalletResponse & {
  tenant: string;
  customerId: string;
  subscriptionStatus: string;
  creditStatus: string;
  balanceCents: number;
  currency: string;
  updatedAt: string | null;
} {
  const value = parsed && typeof parsed === 'object' ? (parsed as GlassRouterWalletResponse) : {};
  return {
    tenant: typeof value.tenant === 'string' ? value.tenant : GLASSROUTER_TENANT,
    customerId: typeof value.customerId === 'string' ? value.customerId : customerId,
    subscriptionStatus: typeof value.subscriptionStatus === 'string' ? value.subscriptionStatus : 'unknown',
    creditStatus: typeof value.creditStatus === 'string' ? value.creditStatus : 'ok',
    planId: typeof value.planId === 'string' ? value.planId : null,
    planName: typeof value.planName === 'string' ? value.planName : 'GlassWork Pro',
    subscriptionPriceCents: numberField(value.subscriptionPriceCents) ?? null,
    platformFeeBps: numberField(value.platformFeeBps) ?? null,
    balanceCents: typeof value.balanceCents === 'number' ? value.balanceCents : 0,
    balanceMicroUsd: numberField(value.balanceMicroUsd) ?? null,
    currency: typeof value.currency === 'string' ? value.currency : 'usd',
    openingBalanceCents: numberField(value.openingBalanceCents) ?? null,
    purchasedCents: numberField(value.purchasedCents) ?? null,
    grantedCents: numberField(value.grantedCents) ?? null,
    usedCents: numberField(value.usedCents) ?? null,
    expiredCents: numberField(value.expiredCents) ?? null,
    refundedCents: numberField(value.refundedCents) ?? null,
    totalAvailableCents: numberField(value.totalAvailableCents) ?? null,
    percentUsed: numberField(value.percentUsed) ?? null,
    lowBalance: typeof value.lowBalance === 'boolean' ? value.lowBalance : null,
    insufficientCredits: typeof value.insufficientCredits === 'boolean' ? value.insufficientCredits : null,
    recommendedCreditPackId:
      typeof value.recommendedCreditPackId === 'string' ? value.recommendedCreditPackId : null,
    freeTier: normalizeFreeTier(value.freeTier),
    updatedAt: typeof value.updatedAt === 'string' ? value.updatedAt : null,
  };
}

function normalizeFreeTier(value: GlassRouterWalletResponse['freeTier']) {
  if (!value || typeof value !== 'object') return null;
  return {
    locked: value.locked === true,
    grantUsd: typeof value.grantUsd === 'string' ? value.grantUsd : '2',
    models: Array.isArray(value.models) ? value.models.filter((id): id is string => typeof id === 'string') : [],
  };
}

function numberField(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) ? value : undefined;
}

function extractGlassRouterError(parsed: unknown, fallback: string): string {
  if (parsed && typeof parsed === 'object') {
    const value = parsed as {
      error?: { message?: unknown };
      message?: unknown;
      raw?: unknown;
    };
    if (typeof value.error?.message === 'string') return value.error.message;
    if (typeof value.message === 'string') return value.message;
    if (typeof value.raw === 'string') return value.raw;
  }
  return fallback;
}
