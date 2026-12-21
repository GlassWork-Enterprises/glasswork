import { Hono } from 'hono';
import type { Event, Organization, OrganizationDomain, OrganizationMembership, User } from '@workos-inc/node';
import type { CloudDatabase } from '../db/client.js';
import { getWorkOsClient } from '../workos/client.js';
import { membershipRoles, organizationDomains } from '../workos/identity.js';

interface WebhookDeps {
  database: CloudDatabase;
}

export async function verifyWorkOsWebhook(rawBody: string, headers: Headers): Promise<Event> {
  const secret = process.env.WORKOS_WEBHOOK_SECRET;
  if (!secret) {
    throw new Error('WORKOS_WEBHOOK_SECRET is not configured.');
  }

  const signature = headers.get('workos-signature');
  if (!signature) {
    throw new Error('Missing WorkOS signature header.');
  }

  return getWorkOsClient().webhooks.constructEvent({
    payload: rawBody,
    sigHeader: signature,
    secret,
  });
}

async function handleWorkOsEvent(database: CloudDatabase, event: Event): Promise<boolean> {
  const inserted = await database.recordWorkOsEvent({
    id: event.id,
    eventName: event.event,
    payload: event,
  });
  if (!inserted) return false;

  switch (event.event) {
    case 'user.created':
    case 'user.updated': {
      const user = event.data as User;
      await database.upsertIdentityUser({
        provider: 'workos',
        identityId: user.id,
        email: user.email,
        name: user.name,
        plan: metadataPlan(user.metadata),
        planSource: 'workos',
        lastSignedInAt: user.lastSignInAt ? new Date(user.lastSignInAt) : null,
      });
      return true;
    }
    case 'user.deleted': {
      const user = event.data as User;
      await database.markIdentityUserDeleted('workos', user.id);
      return true;
    }
    case 'organization.created':
    case 'organization.updated': {
      const organization = event.data as Organization;
      await database.upsertOrganization({
        workosOrganizationId: organization.id,
        name: organization.name,
        plan: metadataPlan(organization.metadata),
        planSource: 'workos',
        stripeCustomerId: organization.stripeCustomerId ?? null,
        domains: organizationDomains(organization),
        metadata: organization.metadata,
      });
      await database.setOrganizationEntitlements(
        organization.id,
        metadataEntitlements(organization.metadata),
        'workos'
      );
      return true;
    }
    case 'organization.deleted': {
      const organization = event.data as Organization;
      await database.markOrganizationDeleted(organization.id);
      return true;
    }
    case 'organization_domain.created':
    case 'organization_domain.updated':
    case 'organization_domain.verified':
    case 'organization_domain.verification_failed':
    case 'organization_domain.deleted': {
      const domain = event.data as OrganizationDomain;
      const organization = await getWorkOsClient().organizations
        .getOrganization(domain.organizationId)
        .catch(() => null);
      if (!organization) return true;
      await database.upsertOrganization({
        workosOrganizationId: organization.id,
        name: organization.name,
        plan: metadataPlan(organization.metadata),
        planSource: 'workos',
        stripeCustomerId: organization.stripeCustomerId ?? null,
        domains: organizationDomains(organization),
        metadata: organization.metadata,
      });
      await database.setOrganizationEntitlements(
        organization.id,
        metadataEntitlements(organization.metadata),
        'workos'
      );
      return true;
    }
    case 'organization_membership.created':
    case 'organization_membership.updated': {
      const membership = event.data as OrganizationMembership;
      await database.upsertOrganizationMembership({
        workosMembershipId: membership.id,
        workosUserId: membership.userId,
        workosOrganizationId: membership.organizationId,
        status: membership.status,
        role: membership.role?.slug ?? null,
        roles: membershipRoles(membership),
        directoryManaged: membership.directoryManaged,
      });
      return true;
    }
    case 'organization_membership.deleted': {
      const membership = event.data as OrganizationMembership;
      await database.markOrganizationMembershipDeleted(membership.id);
      return true;
    }
    default:
      return false;
  }
}

export function createWebhookRoutes({ database }: WebhookDeps): Hono {
  const webhookRoutes = new Hono();

  webhookRoutes.post('/workos', async (c) => {
    const rawBody = await c.req.text();
    let event: Event;
    try {
      event = await verifyWorkOsWebhook(rawBody, c.req.raw.headers);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      return c.json({ error: { message } }, 400);
    }

    const handled = await handleWorkOsEvent(database, event);
    return c.json({ received: true, handled, type: event.event });
  });

  return webhookRoutes;
}

function metadataPlan(metadata: Record<string, string> | undefined): string {
  const plan = metadata?.plan?.toLowerCase();
  return plan === 'enterprise' || plan === 'pro' ? plan : 'free';
}

function metadataEntitlements(metadata: Record<string, string> | undefined): string[] {
  const raw = metadata?.entitlements;
  if (!raw) return [];
  return raw
    .split(',')
    .map((item) => item.trim())
    .filter(Boolean);
}
