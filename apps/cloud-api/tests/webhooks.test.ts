import assert from 'node:assert/strict';
import { createHmac } from 'node:crypto';
import { afterEach, beforeEach, describe, it } from 'node:test';
import { createApp } from '../src/app.js';
import { BaseFakeCloudDatabase } from './helpers/fakeCloudDatabase.js';

class FakeDatabase extends BaseFakeCloudDatabase {}

function jsonRequest(path: string, body: string, headers: Record<string, string>): Request {
  return new Request(`http://localhost${path}`, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      ...headers,
    },
    body,
  });
}

function workOsRequest(path: string, payload: unknown, secret: string): Request {
  const body = JSON.stringify(payload);
  const timestamp = Date.now().toString();
  const signature = createHmac('sha256', secret)
    .update(`${timestamp}.${body}`)
    .digest('hex');

  return jsonRequest(path, body, {
    'workos-signature': `t=${timestamp},v1=${signature}`,
  });
}

function workOsUser(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    object: 'user',
    id: 'user_workos_123',
    email: 'ada@example.com',
    email_verified: true,
    name: 'Ada Lovelace',
    first_name: 'Ada',
    last_name: 'Lovelace',
    profile_picture_url: null,
    last_sign_in_at: '2026-06-07T12:00:00.000Z',
    locale: 'en',
    created_at: '2026-06-01T12:00:00.000Z',
    updated_at: '2026-06-07T12:00:00.000Z',
    external_id: null,
    metadata: { plan: 'pro' },
    ...overrides,
  };
}

function workOsOrganization(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    object: 'organization',
    id: 'org_workos_123',
    name: 'Acme Glass',
    allow_profiles_outside_organization: false,
    domains: [{
      object: 'organization_domain',
      id: 'domain_1',
      domain: 'acme.example',
      organization_id: 'org_workos_123',
      state: 'verified',
      verification_strategy: 'dns',
      created_at: '2026-06-01T12:00:00.000Z',
      updated_at: '2026-06-07T12:00:00.000Z',
    }],
    stripe_customer_id: 'cus_123',
    created_at: '2026-06-01T12:00:00.000Z',
    updated_at: '2026-06-07T12:00:00.000Z',
    external_id: null,
    metadata: {
      plan: 'enterprise',
      entitlements: 'enterprise,enterprise_sso,directory_sync',
    },
    ...overrides,
  };
}

describe('webhook routes', () => {
  const savedEnv: Record<string, string | undefined> = {};

  beforeEach(() => {
    for (const key of ['WORKOS_API_KEY', 'WORKOS_CLIENT_ID', 'WORKOS_WEBHOOK_SECRET']) {
      savedEnv[key] = process.env[key];
    }
    process.env.WORKOS_API_KEY = 'sk_test_workos';
    process.env.WORKOS_CLIENT_ID = 'client_test_123';
    process.env.WORKOS_WEBHOOK_SECRET = 'whsec_test_secret';
  });

  afterEach(() => {
    for (const [key, value] of Object.entries(savedEnv)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  });

  it('verifies WorkOS user events and upserts users', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });
    const payload = {
      id: 'event_user_created',
      event: 'user.created',
      created_at: '2026-06-07T12:00:00.000Z',
      data: workOsUser(),
    };

    const response = await app.request(
      workOsRequest('/webhooks/workos', payload, process.env.WORKOS_WEBHOOK_SECRET!)
    );

    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      received: true,
      handled: true,
      type: 'user.created',
    });
    assert.equal(database.identityUsers.length, 1);
    assert.equal(database.identityUsers[0]?.provider, 'workos');
    assert.equal(database.identityUsers[0]?.identityId, 'user_workos_123');
    assert.equal(database.identityUsers[0]?.email, 'ada@example.com');
    assert.equal(database.identityUsers[0]?.name, 'Ada Lovelace');
    assert.equal(database.identityUsers[0]?.plan, 'pro');
    assert.equal(database.workOsEvents.length, 1);
  });

  it('verifies WorkOS deleted-user events and marks users deleted', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });
    const payload = {
      id: 'event_user_deleted',
      event: 'user.deleted',
      created_at: '2026-06-07T12:00:00.000Z',
      data: workOsUser(),
    };

    const response = await app.request(
      workOsRequest('/webhooks/workos', payload, process.env.WORKOS_WEBHOOK_SECRET!)
    );

    assert.equal(response.status, 200);
    assert.deepEqual(database.deletedIdentities, [
      { provider: 'workos', identityId: 'user_workos_123' },
    ]);
  });

  it('syncs WorkOS organizations and entitlement metadata', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });
    const payload = {
      id: 'event_org_updated',
      event: 'organization.updated',
      created_at: '2026-06-07T12:00:00.000Z',
      data: workOsOrganization(),
    };

    const response = await app.request(
      workOsRequest('/webhooks/workos', payload, process.env.WORKOS_WEBHOOK_SECRET!)
    );

    assert.equal(response.status, 200);
    assert.equal(database.organizations.length, 1);
    assert.equal(database.organizations[0]?.workosOrganizationId, 'org_workos_123');
    assert.equal(database.organizations[0]?.plan, 'enterprise');
    assert.equal(database.organizations[0]?.stripeCustomerId, 'cus_123');
    assert.deepEqual(database.organizationEntitlements[0], {
      workosOrganizationId: 'org_workos_123',
      entitlements: ['enterprise', 'enterprise_sso', 'directory_sync'],
      source: 'workos',
    });
  });

  it('ignores duplicate WorkOS event ids after recording the first copy', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });
    const payload = {
      id: 'event_duplicate',
      event: 'user.created',
      created_at: '2026-06-07T12:00:00.000Z',
      data: workOsUser(),
    };

    const first = await app.request(workOsRequest('/webhooks/workos', payload, process.env.WORKOS_WEBHOOK_SECRET!));
    const second = await app.request(workOsRequest('/webhooks/workos', payload, process.env.WORKOS_WEBHOOK_SECRET!));

    assert.equal(first.status, 200);
    assert.equal(second.status, 200);
    assert.deepEqual(await second.json(), {
      received: true,
      handled: false,
      type: 'user.created',
    });
    assert.equal(database.identityUsers.length, 1);
  });

  it('runs an event again when its first delivery failed', async () => {
    class LateUserDatabase extends FakeDatabase {
      userArrived = false;
      override async upsertOrganizationMembership(
        ...args: Parameters<FakeDatabase['upsertOrganizationMembership']>
      ): Promise<void> {
        if (!this.userArrived) throw new Error('WorkOS membership references an unknown user or organization.');
        await super.upsertOrganizationMembership(...args);
      }
    }
    const database = new LateUserDatabase();
    const app = createApp({ database, enableLogger: false });
    const deliver = () => app.request(workOsRequest('/webhooks/workos', {
      id: 'event_membership',
      event: 'organization_membership.created',
      created_at: '2026-06-07T12:00:00.000Z',
      data: {
        object: 'organization_membership', id: 'om_1', user_id: 'user_workos_123', organization_id: 'org_workos_123',
        organization_name: 'Acme Glass', status: 'active', role: { slug: 'admin' }, directory_managed: false,
        created_at: '2026-06-07T12:00:00.000Z', updated_at: '2026-06-07T12:00:00.000Z', custom_attributes: {},
      },
    }, process.env.WORKOS_WEBHOOK_SECRET!));

    assert.equal((await deliver()).status, 500);
    assert.equal(database.workOsEvents.length, 0);

    database.userArrived = true;
    const retry = await deliver();
    assert.equal(retry.status, 200);
    assert.equal(((await retry.json()) as { handled: boolean }).handled, true);
    assert.equal(database.organizationMemberships.length, 1);
    assert.equal(((await (await deliver()).json()) as { handled: boolean }).handled, false);
  });

  it('leaves the plan and entitlements alone when metadata does not name them', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });
    const deliver = async (id: string, event: string, data: unknown) => {
      const response = await app.request(workOsRequest('/webhooks/workos', {
        id, event, created_at: '2026-06-07T12:00:00.000Z', data,
      }, process.env.WORKOS_WEBHOOK_SECRET!));
      assert.equal(response.status, 200);
    };
    await deliver('event_rename', 'organization.updated', workOsOrganization({ metadata: { region: 'eu' } }));
    await deliver('event_user', 'user.updated', workOsUser({ metadata: {} }));
    assert.equal(database.organizations[0]?.plan, null);
    assert.equal(database.organizationEntitlements.length, 0);
    assert.equal(database.identityUsers[0]?.plan, null);

    // Naming them, even as nothing, still takes them away.
    await deliver('event_downgrade', 'organization.updated', workOsOrganization({ metadata: { plan: 'free', entitlements: '' } }));
    assert.equal(database.organizations[1]?.plan, 'free');
    assert.deepEqual(database.organizationEntitlements[0]?.entitlements, []);
  });

  it('rejects WorkOS webhooks with invalid signatures', async () => {
    const database = new FakeDatabase();
    const app = createApp({ database, enableLogger: false });
    const response = await app.request(
      jsonRequest('/webhooks/workos', JSON.stringify({
        id: 'event_bad_signature',
        event: 'user.created',
        created_at: '2026-06-07T12:00:00.000Z',
        data: workOsUser(),
      }), {
        'workos-signature': `t=${Date.now()},v1=bad-signature`,
      })
    );

    assert.equal(response.status, 400);
    assert.equal(database.identityUsers.length, 0);
  });
});
