import { timingSafeEqual } from 'node:crypto';
import { Hono } from 'hono';
import { DomainDataState, GenerateLinkIntent } from '@workos-inc/node';
import { z } from 'zod';
import type { CloudDatabase } from '../db/client.js';
import { getWorkOsClient, workOsConfigured } from '../workos/client.js';
import { organizationDomains } from '../workos/identity.js';

export interface EnterpriseDeps {
  database: CloudDatabase;
}

const createOrganizationSchema = z.object({
  name: z.string().min(1).max(160),
  domains: z.array(z.string().min(1).max(255)).default([]),
  stripeCustomerId: z.string().min(1).max(120).optional(),
  plan: z.enum(['enterprise', 'pro', 'free']).default('enterprise'),
  externalId: z.string().min(1).max(160).optional(),
});

const portalLinkSchema = z.object({
  organizationId: z.string().min(1),
  intent: z
    .enum(['sso', 'dsync', 'domain_verification', 'audit_logs', 'log_streams'])
    .default('domain_verification'),
  returnUrl: z.string().url().optional(),
  successUrl: z.string().url().optional(),
  adminEmails: z.array(z.string().email()).max(20).optional(),
});

export function createEnterpriseRoutes(deps: EnterpriseDeps): Hono {
  const app = new Hono();

  app.use('*', async (c, next) => {
    const token = process.env.GLASSWORK_ADMIN_TOKEN;
    if (!token) {
      return c.json({ error: { message: 'Enterprise admin routes are not configured.' } }, 503);
    }
    const header = c.req.header('authorization') || '';
    const candidate = header.replace(/^Bearer\s+/i, '');
    if (!candidate || !constantTimeEqual(candidate, token)) {
      return c.json({ error: { message: 'Unauthorized.' } }, 401);
    }
    if (!workOsConfigured()) {
      return c.json({ error: { message: 'WorkOS is not configured.' } }, 503);
    }
    await next();
  });

  app.post('/organizations', async (c) => {
    const parsed = createOrganizationSchema.safeParse(await c.req.json().catch(() => null));
    if (!parsed.success) {
      return c.json({ error: { message: parsed.error.issues[0]?.message || 'Invalid organization.' } }, 400);
    }

    const organization = await getWorkOsClient().organizations.createOrganization({
      name: parsed.data.name,
      externalId: parsed.data.externalId,
      domainData: parsed.data.domains.map((domain) => ({ domain, state: DomainDataState.Pending })),
      metadata: {
        plan: parsed.data.plan,
        entitlements:
          parsed.data.plan === 'enterprise'
            ? 'enterprise,enterprise_sso,directory_sync,audit_logs,glassrouter_routing'
            : parsed.data.plan === 'pro'
              ? 'glasswork_pro,glassrouter_routing'
              : '',
      },
    });

    const updated = parsed.data.stripeCustomerId
      ? await getWorkOsClient().organizations.updateOrganization({
          organization: organization.id,
          stripeCustomerId: parsed.data.stripeCustomerId,
        })
      : organization;

    await deps.database.upsertOrganization({
      workosOrganizationId: updated.id,
      name: updated.name,
      plan: parsed.data.plan,
      planSource: 'workos',
      stripeCustomerId: updated.stripeCustomerId ?? parsed.data.stripeCustomerId ?? null,
      domains: organizationDomains(updated),
      metadata: updated.metadata,
    });
    await deps.database.setOrganizationEntitlements(
      updated.id,
      updated.metadata.entitlements?.split(',').map((item) => item.trim()).filter(Boolean) ?? []
    );

    return c.json({
      organizationId: updated.id,
      name: updated.name,
      stripeCustomerId: updated.stripeCustomerId ?? null,
      domains: organizationDomains(updated),
    }, 201);
  });

  app.post('/portal-link', async (c) => {
    const parsed = portalLinkSchema.safeParse(await c.req.json().catch(() => null));
    if (!parsed.success) {
      return c.json({ error: { message: parsed.error.issues[0]?.message || 'Invalid portal-link request.' } }, 400);
    }

    const response = await getWorkOsClient().adminPortal.generateLink({
      organization: parsed.data.organizationId,
      intent: parsed.data.intent as GenerateLinkIntent,
      returnUrl: parsed.data.returnUrl,
      successUrl: parsed.data.successUrl,
      adminEmails: parsed.data.adminEmails,
    });

    return c.json({
      link: response.link,
      expiresInMinutes: 5,
    });
  });

  return app;
}

function constantTimeEqual(a: string, b: string): boolean {
  const left = Buffer.from(a);
  const right = Buffer.from(b);
  if (left.length !== right.length) return false;
  return timingSafeEqual(left, right);
}
