import { timingSafeEqual } from 'node:crypto';
import { Hono } from 'hono';
import { z } from 'zod';
import type { CloudDatabase, GlassRouterAnalyticsSummary } from '../db/client.js';
import { fetchGlassRouterAdminAnalytics } from '../glassrouterAnalytics.js';

export interface AdminDeps {
  database: CloudDatabase;
}

const querySchema = z.object({
  windowDays: z.coerce.number().int().min(1).max(365).optional(),
});

export function createAdminRoutes(deps: AdminDeps): Hono {
  const app = new Hono();

  app.use('*', async (c, next) => {
    const token = adminToken();
    if (!token) {
      return c.json({ error: { message: 'Admin analytics are not configured.' } }, 503);
    }
    const header = c.req.header('authorization') || '';
    const candidate = header.replace(/^Bearer\s+/i, '');
    if (!candidate || !constantTimeEqual(candidate, token)) {
      return c.json({ error: { message: 'Unauthorized.' } }, 401);
    }
    await next();
  });

  // Newest-first auth events (sign-ins, token exchanges) with IP/device,
  // for abuse review: accounts-per-IP, device reuse, signup bursts.
  app.get('/auth-events', async (c) => {
    const limitRaw = Number(c.req.query('limit') ?? '100');
    const limit = Number.isFinite(limitRaw) ? limitRaw : 100;
    const events = await deps.database.listAuthEvents(limit);
    return c.json({ events });
  });

  app.get('/analytics/summary', async (c) => {
    const parsed = querySchema.safeParse(Object.fromEntries(new URL(c.req.url).searchParams));
    if (!parsed.success) {
      return c.json({ error: { message: 'Invalid analytics query.' } }, 400);
    }
    const glassRouter = await fetchGlassRouterAdminAnalytics(parsed.data.windowDays);
    const summary = await deps.database.getAdminAnalyticsSummary(
      parsed.data.windowDays,
      glassRouterCustomerIds(glassRouter)
    );
    return c.json({ ...summary, glassRouter });
  });

  return app;
}

function glassRouterCustomerIds(glassRouter: GlassRouterAnalyticsSummary): string[] | null {
  if (glassRouter.status !== 'connected') return null;
  const ids = new Set<string>();
  for (const customer of glassRouter.customers) {
    if (isUuid(customer.customerId)) ids.add(customer.customerId);
  }
  return [...ids];
}

function isUuid(value: string): boolean {
  return /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(value);
}

function adminToken(): string | undefined {
  return process.env.GLASSWORK_ADMIN_TOKEN;
}

function constantTimeEqual(a: string, b: string): boolean {
  const left = Buffer.from(a);
  const right = Buffer.from(b);
  if (left.length !== right.length) return false;
  return timingSafeEqual(left, right);
}
