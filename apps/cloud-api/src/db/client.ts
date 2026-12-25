import { Pool, type QueryResultRow } from 'pg';

export interface ApiTokenUser {
  id: string;
  identityProvider: string;
  identityId: string;
  workosUserId?: string | null;
  clerkId?: string | null;
  email: string;
  tokenId: string;
  tokenHash: string;
}

export type IdentityProvider = 'workos' | 'clerk';

export interface IdentityUserInput {
  provider: IdentityProvider;
  identityId: string;
  email: string;
  name?: string | null;
  /** Absent or null: keep the stored plan (a new row starts `free`). */
  plan?: string | null;
  planSource?: string | null;
  stripeCustomerId?: string | null;
  lastSignedInAt?: Date | null;
}

export interface ClerkUserInput {
  clerkId: string;
  email: string;
}

export interface AccountSummary {
  userId: string;
  email: string;
  name?: string | null;
  plan: string;
  planSource: string;
  primaryOrganization?: OrganizationSummary | null;
  entitlements: string[];
}

export interface OrganizationInput {
  workosOrganizationId: string;
  name: string;
  /** Absent or null: keep the stored plan (a new row starts `free`). */
  plan?: string | null;
  planSource?: string | null;
  stripeCustomerId?: string | null;
  domains?: unknown;
  metadata?: Record<string, unknown> | null;
}

export interface OrganizationMembershipInput {
  workosMembershipId: string;
  workosUserId: string;
  workosOrganizationId: string;
  status: string;
  role?: string | null;
  roles?: string[] | null;
  directoryManaged?: boolean;
}

export interface OrganizationSummary {
  id: string;
  workosOrganizationId: string;
  name: string;
  plan: string;
  planSource: string;
  stripeCustomerId?: string | null;
  membershipStatus?: string | null;
  role?: string | null;
  roles: string[];
}

export interface WorkOsEventInput {
  id: string;
  eventName: string;
  payload: unknown;
}

export interface ApiTokenRecord {
  id: string;
  label: string | null;
  lastUsedAt: Date | null;
  createdAt: Date;
}

export interface CreateApiTokenInput {
  userId: string;
  tokenHash: string;
  label?: string | null;
}

export interface DesktopAuthCodeInput {
  codeHash: string;
  userId: string;
  state: string;
  expiresAt: Date;
}

export interface AlphaRequestInput {
  firstName: string;
  lastName: string;
  email: string;
  jobTitle?: string | null;
  country?: string | null;
  phone?: string | null;
  companySize?: string | null;
  productInterest?: string | null;
  useCase: string;
  marketingOptIn?: boolean;
  userAgent?: string | null;
  ipHash?: string | null;
}

export interface ProductAnalyticsEventInput {
  eventName: string;
  surface?: string | null;
  source?: string | null;
  appVersion?: string | null;
  platform?: string | null;
  properties?: Record<string, unknown>;
  occurredAt?: Date;
}

export interface AuthEventInput {
  kind: 'signin' | 'token_exchange';
  email?: string | null;
  ip?: string | null;
  deviceId?: string | null;
  userAgent?: string | null;
}

export interface AuthEventRecord {
  id: string;
  kind: string;
  email: string | null;
  ip: string | null;
  deviceId: string | null;
  userAgent: string | null;
  createdAt: Date;
}

export interface DownloadEventInput {
  platform: string;
  asset?: string | null;
  version?: string | null;
  source?: string | null;
  userAgent?: string | null;
}

export interface AdminMetric {
  label: string;
  value: number;
}

export interface AdminEventMetric {
  name: string;
  events: number;
  users: number;
}

export interface AdminCohortMetric {
  cohort: string;
  segment: string;
  users: number;
  retainedWeek1: number;
  retainedWeek4: number;
  week1Rate: number;
  week4Rate: number;
}

export interface GlassRouterAnalyticsCustomer {
  customerId: string;
  subscriptionStatus?: string | null;
  proActivatedAt?: string | null;
  proCancelledAt?: string | null;
  planId?: string | null;
  planName?: string | null;
  subscriptionPriceCents?: number | null;
  platformFeeBps?: number | null;
  currentBalanceCents?: number | null;
  currentBalanceMicroUsd?: number | null;
  currency?: string | null;
  creditStatus?: string | null;
  lowBalance?: boolean | null;
  insufficientCredits?: boolean | null;
  totalPurchasedCents?: number | null;
  totalGrantedCents?: number | null;
  totalUsedCents?: number | null;
  totalExpiredCents?: number | null;
  totalRefundedCents?: number | null;
  firstPurchaseAt?: string | null;
  lastPurchaseAt?: string | null;
  firstModelRequestAt?: string | null;
  lastModelRequestAt?: string | null;
  updatedAt?: string | null;
}

export interface GlassRouterDailyUsage {
  date: string;
  customerId: string;
  subscriptionStatus?: string | null;
  planId?: string | null;
  requestCount: number;
  successfulRequestCount: number;
  failedRequestCount: number;
  insufficientCreditCount: number;
  taskCounts: Record<string, number>;
  inputTokens: number;
  outputTokens: number;
  totalTokens: number;
  creditDebitedCents?: number | null;
  creditDebitedMicroUsd?: number | null;
  providerCostCents?: number | null;
  providerCostMicroUsd?: number | null;
  platformFeeCents?: number | null;
  platformFeeMicroUsd?: number | null;
  resolvedModelCounts: Record<string, number>;
  providerCounts: Record<string, number>;
  routePolicyCounts: Record<string, number>;
}

export interface GlassRouterCreditEvent {
  id: string;
  customerId: string;
  eventType: string;
  amountCents?: number | null;
  amountMicroUsd?: number | null;
  currency?: string | null;
  balanceAfterCents?: number | null;
  relatedCheckoutSessionId?: string | null;
  relatedModelRequestId?: string | null;
  createdAt?: string | null;
}

export interface GlassRouterModelRequest {
  id: string;
  customerId: string;
  clientRequestId?: string | null;
  glassRouterRequestId?: string | null;
  task?: string | null;
  status?: string | null;
  errorType?: string | null;
  resolvedModel?: string | null;
  provider?: string | null;
  routePolicy?: string | null;
  inputTokens: number;
  outputTokens: number;
  totalTokens: number;
  creditDebitedCents?: number | null;
  creditDebitedMicroUsd?: number | null;
  providerCostCents?: number | null;
  providerCostMicroUsd?: number | null;
  createdAt?: string | null;
}

export interface GlassRouterAnalyticsSummary {
  status: 'connected' | 'not_configured' | 'error';
  error?: string;
  syncedAt?: string;
  window: {
    from: string;
    to: string;
    updatedSince: string;
  };
  metrics: {
    proCustomers: number;
    activeSubscriptions: number;
    lowBalanceCustomers: number;
    insufficientCreditCustomers: number;
    requestCount: number;
    successfulRequestCount: number;
    failedRequestCount: number;
    insufficientCreditCount: number;
    creditDebitedCents: number;
    providerCostCents: number;
    platformFeeCents: number;
    purchasedCents: number;
    grantedCents: number;
    usedCents: number;
    refundedCents: number;
    expiredCents: number;
  };
  customers: GlassRouterAnalyticsCustomer[];
  dailyUsage: GlassRouterDailyUsage[];
  creditEvents: GlassRouterCreditEvent[];
  modelRequests: GlassRouterModelRequest[];
  taskBreakdown: AdminMetric[];
  modelBreakdown: AdminMetric[];
  providerBreakdown: AdminMetric[];
  routeBreakdown: AdminMetric[];
}

export interface AdminAnalyticsSummary {
  generatedAt: string;
  windowDays: number;
  totals: {
    users: number;
    activeUsers7d: number;
    activeUsers30d: number;
    activeUsersWindow: number;
    downloads: number;
    downloadsWindow: number;
    alphaRequests: number;
  };
  segments: AdminMetric[];
  surfaces: AdminEventMetric[];
  taskCategories: AdminEventMetric[];
  events: AdminEventMetric[];
  downloadsByPlatform: AdminMetric[];
  retentionCohorts: AdminCohortMetric[];
  glassRouter: GlassRouterAnalyticsSummary;
}

export interface CloudDatabase {
  ready(): Promise<void>;
  upsertIdentityUser(input: IdentityUserInput): Promise<{ id: string; email: string }>;
  markIdentityUserDeleted(provider: IdentityProvider, identityId: string): Promise<void>;
  findUserByIdentity(provider: IdentityProvider, identityId: string): Promise<{ id: string; email: string } | null>;
  upsertClerkUser(input: ClerkUserInput): Promise<void>;
  markClerkUserDeleted(clerkId: string): Promise<void>;
  findUserByApiTokenHash(tokenHash: string): Promise<ApiTokenUser | null>;
  markApiTokenUsed(tokenId: string): Promise<void>;

  // Account + tokens.
  getAccountSummary(userId: string): Promise<AccountSummary | null>;
  findUserByWorkOsId(workosUserId: string): Promise<{ id: string; email: string } | null>;
  findUserByClerkId(clerkId: string): Promise<{ id: string; email: string } | null>;
  upsertOrganization(input: OrganizationInput): Promise<{ id: string; workosOrganizationId: string; name: string }>;
  markOrganizationDeleted(workosOrganizationId: string): Promise<void>;
  upsertOrganizationMembership(input: OrganizationMembershipInput): Promise<void>;
  markOrganizationMembershipDeleted(workosMembershipId: string): Promise<void>;
  setOrganizationEntitlements(workosOrganizationId: string, entitlements: readonly string[], source?: string): Promise<void>;
  hasWorkOsEvent(id: string): Promise<boolean>;
  recordWorkOsEvent(input: WorkOsEventInput): Promise<boolean>;
  listApiTokens(userId: string): Promise<ApiTokenRecord[]>;
  createApiToken(input: CreateApiTokenInput): Promise<ApiTokenRecord>;
  createDesktopAuthCode(input: DesktopAuthCodeInput): Promise<void>;
  /** Use up an unexpired code issued for `state` and name its user; any
   *  other code or state changes nothing and answers null. */
  consumeDesktopAuthCode(codeHash: string, state: string): Promise<string | null>;
  deleteExpiredDesktopAuthCodes(at?: Date): Promise<void>;
  createAlphaRequest(input: AlphaRequestInput): Promise<void>;
  recordProductEvents(userId: string, events: ProductAnalyticsEventInput[]): Promise<void>;
  recordDownloadEvent(input: DownloadEventInput): Promise<void>;
  recordAuthEvent(input: AuthEventInput): Promise<void>;
  listAuthEvents(limit: number): Promise<AuthEventRecord[]>;
  getAdminAnalyticsSummary(
    windowDays?: number,
    glassRouterProCustomerIds?: readonly string[] | null
  ): Promise<AdminAnalyticsSummary>;
  revokeApiToken(userId: string, tokenId: string): Promise<boolean>;
  deleteUserAccount(userId: string): Promise<void>;

  close(): Promise<void>;
}

interface ApiTokenUserRow extends QueryResultRow {
  id: string;
  identity_provider: string;
  workos_user_id: string | null;
  clerk_id: string;
  email: string;
  token_id: string;
  token_hash: string;
}

export class PostgresCloudDatabase implements CloudDatabase {
  private readonly pool: Pool;

  constructor(connectionString = resolveDatabaseUrl()) {
    if (!connectionString) {
      throw new Error('DATABASE_URL is not configured.');
    }

    this.pool = new Pool({
      connectionString,
      max: Number(process.env.DATABASE_POOL_MAX || 10),
      ssl: connectionString.includes('sslmode=require')
        ? { rejectUnauthorized: false }
        : undefined,
    });
  }

  async ready(): Promise<void> {
    await this.pool.query('SELECT 1');
  }

  async upsertIdentityUser(input: IdentityUserInput): Promise<{ id: string; email: string }> {
    const column = input.provider === 'workos' ? 'workos_user_id' : 'clerk_id';
    const result = await this.pool.query<{ id: string; email: string }>(
      `
        INSERT INTO users (
          identity_provider,
          ${column},
          email,
          name,
          plan,
          plan_source,
          stripe_customer_id,
          last_signed_in_at,
          deleted_at,
          updated_at
        )
        VALUES ($1, $2, lower($3), $4, COALESCE($5, 'free'), $6, $7, $8, NULL, now())
        ON CONFLICT (${column}) WHERE ${column} IS NOT NULL DO UPDATE SET
          identity_provider = EXCLUDED.identity_provider,
          email = EXCLUDED.email,
          name = COALESCE(EXCLUDED.name, users.name),
          plan = COALESCE($5, users.plan),
          plan_source = CASE WHEN $5::text IS NULL THEN users.plan_source ELSE EXCLUDED.plan_source END,
          stripe_customer_id = COALESCE(EXCLUDED.stripe_customer_id, users.stripe_customer_id),
          last_signed_in_at = COALESCE(EXCLUDED.last_signed_in_at, users.last_signed_in_at),
          deleted_at = NULL,
          updated_at = now()
        RETURNING id, email
      `,
      [
        input.provider,
        input.identityId,
        input.email,
        input.name ?? null,
        input.plan ?? null,
        input.planSource || 'workos',
        input.stripeCustomerId ?? null,
        input.lastSignedInAt?.toISOString() ?? null,
      ]
    );
    const row = result.rows[0];
    if (!row) throw new Error('Failed to upsert identity user.');
    return { id: row.id, email: row.email };
  }

  async markIdentityUserDeleted(provider: IdentityProvider, identityId: string): Promise<void> {
    const column = provider === 'workos' ? 'workos_user_id' : 'clerk_id';
    const client = await this.pool.connect();
    try {
      await client.query('BEGIN');
      await client.query(
        `
          UPDATE api_tokens
          SET revoked_at = COALESCE(revoked_at, now())
          WHERE user_id IN (SELECT id FROM users WHERE ${column} = $1)
        `,
        [identityId]
      );
      await client.query(
        `
          UPDATE users
          SET deleted_at = now(), updated_at = now()
          WHERE ${column} = $1
        `,
        [identityId]
      );
      await client.query('COMMIT');
    } catch (error) {
      await client.query('ROLLBACK');
      throw error;
    } finally {
      client.release();
    }
  }

  async findUserByIdentity(
    provider: IdentityProvider,
    identityId: string
  ): Promise<{ id: string; email: string } | null> {
    const column = provider === 'workos' ? 'workos_user_id' : 'clerk_id';
    const res = await this.pool.query<{
      id: string;
      email: string;
    }>(
      `SELECT id, email
       FROM users
       WHERE ${column} = $1 AND deleted_at IS NULL`,
      [identityId]
    );
    const row = res.rows[0];
    if (!row) return null;
    return { id: row.id, email: row.email };
  }

  async upsertClerkUser(input: ClerkUserInput): Promise<void> {
    await this.upsertIdentityUser({
      provider: 'clerk',
      identityId: input.clerkId,
      email: input.email,
      planSource: 'legacy_clerk',
    });
  }

  async markClerkUserDeleted(clerkId: string): Promise<void> {
    await this.markIdentityUserDeleted('clerk', clerkId);
  }

  async upsertLegacyClerkUser(input: ClerkUserInput): Promise<void> {
    await this.pool.query(
      `
        INSERT INTO users (clerk_id, email, deleted_at)
        VALUES ($1, $2, NULL)
        ON CONFLICT (clerk_id) DO UPDATE SET
          email = EXCLUDED.email,
          deleted_at = NULL
      `,
      [input.clerkId, input.email]
    );
  }

  async findUserByApiTokenHash(tokenHash: string): Promise<ApiTokenUser | null> {
    const result = await this.pool.query<ApiTokenUserRow>(
      `
        SELECT
          users.id,
          users.identity_provider,
          users.workos_user_id,
          users.clerk_id,
          users.email,
          api_tokens.id AS token_id,
          api_tokens.token_hash
        FROM api_tokens
        JOIN users ON users.id = api_tokens.user_id
        WHERE api_tokens.token_hash = $1
          AND api_tokens.revoked_at IS NULL
          AND users.deleted_at IS NULL
        LIMIT 1
      `,
      [tokenHash]
    );

    const row = result.rows[0];
    if (!row) return null;

    return {
      id: row.id,
      identityProvider: row.identity_provider,
      identityId: row.workos_user_id ?? row.clerk_id,
      workosUserId: row.workos_user_id,
      clerkId: row.clerk_id,
      email: row.email,
      tokenId: row.token_id,
      tokenHash: row.token_hash,
    };
  }

  async markApiTokenUsed(tokenId: string): Promise<void> {
    await this.pool.query('UPDATE api_tokens SET last_used_at = now() WHERE id = $1', [tokenId]);
  }

  async getAccountSummary(userId: string): Promise<AccountSummary | null> {
    const userRes = await this.pool.query<{
      email: string;
      name: string | null;
      plan: string;
      plan_source: string;
    }>(
      `SELECT email, name, plan, plan_source FROM users WHERE id = $1 AND deleted_at IS NULL`,
      [userId]
    );
    const userRow = userRes.rows[0];
    if (!userRow) return null;
    const organization = await this.getPrimaryOrganization(userId);
    const entitlements = organization
      ? await this.getOrganizationEntitlements(organization.id)
      : [];

    return {
      userId,
      email: userRow.email,
      name: userRow.name,
      plan: organization?.plan ?? userRow.plan,
      planSource: organization?.planSource ?? userRow.plan_source,
      primaryOrganization: organization,
      entitlements,
    };
  }

  async findUserByWorkOsId(
    workosUserId: string
  ): Promise<{ id: string; email: string } | null> {
    return this.findUserByIdentity('workos', workosUserId);
  }

  async findUserByClerkId(
    clerkId: string
  ): Promise<{ id: string; email: string } | null> {
    return this.findUserByIdentity('clerk', clerkId);
  }

  async upsertOrganization(
    input: OrganizationInput
  ): Promise<{ id: string; workosOrganizationId: string; name: string }> {
    const res = await this.pool.query<{
      id: string;
      workos_organization_id: string;
      name: string;
    }>(
      `
        INSERT INTO organizations (
          workos_organization_id,
          name,
          plan,
          plan_source,
          stripe_customer_id,
          domains,
          metadata,
          deleted_at,
          updated_at
        )
        VALUES ($1, $2, COALESCE($3, 'free'), $4, $5, $6::jsonb, $7::jsonb, NULL, now())
        ON CONFLICT (workos_organization_id) DO UPDATE SET
          name = EXCLUDED.name,
          plan = COALESCE($3, organizations.plan),
          plan_source = CASE WHEN $3::text IS NULL THEN organizations.plan_source ELSE EXCLUDED.plan_source END,
          stripe_customer_id = COALESCE(EXCLUDED.stripe_customer_id, organizations.stripe_customer_id),
          domains = EXCLUDED.domains,
          metadata = EXCLUDED.metadata,
          deleted_at = NULL,
          updated_at = now()
        RETURNING id, workos_organization_id, name
      `,
      [
        input.workosOrganizationId,
        input.name,
        input.plan ?? null,
        input.planSource || 'workos',
        input.stripeCustomerId ?? null,
        JSON.stringify(input.domains ?? []),
        JSON.stringify(input.metadata ?? {}),
      ]
    );
    const row = res.rows[0];
    if (!row) throw new Error('Failed to upsert organization.');
    return {
      id: row.id,
      workosOrganizationId: row.workos_organization_id,
      name: row.name,
    };
  }

  async markOrganizationDeleted(workosOrganizationId: string): Promise<void> {
    await this.pool.query(
      `
        UPDATE organizations
        SET deleted_at = now(), updated_at = now()
        WHERE workos_organization_id = $1
      `,
      [workosOrganizationId]
    );
  }

  async upsertOrganizationMembership(input: OrganizationMembershipInput): Promise<void> {
    const user = await this.findUserByWorkOsId(input.workosUserId);
    if (!user) throw new Error(`WorkOS user ${input.workosUserId} is not known.`);
    const organization = await this.pool.query<{ id: string }>(
      `
        SELECT id
        FROM organizations
        WHERE workos_organization_id = $1 AND deleted_at IS NULL
      `,
      [input.workosOrganizationId]
    );
    const organizationId = organization.rows[0]?.id;
    if (!organizationId) {
      throw new Error(`WorkOS organization ${input.workosOrganizationId} is not known.`);
    }

    await this.pool.query(
      `
        INSERT INTO organization_memberships (
          workos_membership_id,
          user_id,
          organization_id,
          workos_user_id,
          workos_organization_id,
          status,
          role,
          roles,
          directory_managed,
          deleted_at,
          updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8::jsonb, $9, NULL, now())
        ON CONFLICT (workos_membership_id) DO UPDATE SET
          user_id = EXCLUDED.user_id,
          organization_id = EXCLUDED.organization_id,
          workos_user_id = EXCLUDED.workos_user_id,
          workos_organization_id = EXCLUDED.workos_organization_id,
          status = EXCLUDED.status,
          role = EXCLUDED.role,
          roles = EXCLUDED.roles,
          directory_managed = EXCLUDED.directory_managed,
          deleted_at = NULL,
          updated_at = now()
      `,
      [
        input.workosMembershipId,
        user.id,
        organizationId,
        input.workosUserId,
        input.workosOrganizationId,
        input.status,
        input.role ?? null,
        JSON.stringify(input.roles ?? []),
        input.directoryManaged ?? false,
      ]
    );
  }

  async markOrganizationMembershipDeleted(workosMembershipId: string): Promise<void> {
    await this.pool.query(
      `
        UPDATE organization_memberships
        SET deleted_at = now(), status = 'inactive', updated_at = now()
        WHERE workos_membership_id = $1
      `,
      [workosMembershipId]
    );
  }

  async setOrganizationEntitlements(
    workosOrganizationId: string,
    entitlements: readonly string[],
    source = 'workos'
  ): Promise<void> {
    const organization = await this.pool.query<{ id: string }>(
      `
        SELECT id
        FROM organizations
        WHERE workos_organization_id = $1 AND deleted_at IS NULL
      `,
      [workosOrganizationId]
    );
    const organizationId = organization.rows[0]?.id;
    if (!organizationId) return;

    const client = await this.pool.connect();
    try {
      await client.query('BEGIN');
      await client.query(
        `
          UPDATE organization_entitlements
          SET active = false, updated_at = now()
          WHERE organization_id = $1 AND source = $2
        `,
        [organizationId, source]
      );
      for (const entitlement of entitlements) {
        await client.query(
          `
            INSERT INTO organization_entitlements (organization_id, entitlement, source, active, updated_at)
            VALUES ($1, $2, $3, true, now())
            ON CONFLICT (organization_id, entitlement) DO UPDATE SET
              source = EXCLUDED.source,
              active = true,
              updated_at = now()
          `,
          [organizationId, entitlement, source]
        );
      }
      await client.query('COMMIT');
    } catch (error) {
      await client.query('ROLLBACK');
      throw error;
    } finally {
      client.release();
    }
  }

  async hasWorkOsEvent(id: string): Promise<boolean> {
    const result = await this.pool.query('SELECT 1 FROM workos_events WHERE id = $1', [id]);
    return (result.rowCount || 0) > 0;
  }

  async recordWorkOsEvent(input: WorkOsEventInput): Promise<boolean> {
    const result = await this.pool.query(
      `
        INSERT INTO workos_events (id, event_name, payload)
        VALUES ($1, $2, $3::jsonb)
        ON CONFLICT (id) DO NOTHING
      `,
      [input.id, input.eventName, JSON.stringify(input.payload)]
    );
    return (result.rowCount || 0) > 0;
  }

  private async getPrimaryOrganization(userId: string): Promise<OrganizationSummary | null> {
    const res = await this.pool.query<{
      id: string;
      workos_organization_id: string;
      name: string;
      plan: string;
      plan_source: string;
      stripe_customer_id: string | null;
      membership_status: string | null;
      role: string | null;
      roles: unknown;
    }>(
      `
        SELECT
          organizations.id,
          organizations.workos_organization_id,
          organizations.name,
          organizations.plan,
          organizations.plan_source,
          organizations.stripe_customer_id,
          organization_memberships.status AS membership_status,
          organization_memberships.role,
          organization_memberships.roles
        FROM organization_memberships
        JOIN organizations ON organizations.id = organization_memberships.organization_id
        WHERE organization_memberships.user_id = $1
          AND organization_memberships.deleted_at IS NULL
          AND organization_memberships.status = 'active'
          AND organizations.deleted_at IS NULL
        ORDER BY
          CASE organizations.plan
            WHEN 'enterprise' THEN 1
            WHEN 'pro' THEN 2
            ELSE 3
          END,
          organization_memberships.updated_at DESC
        LIMIT 1
      `,
      [userId]
    );
    const row = res.rows[0];
    if (!row) return null;
    return {
      id: row.id,
      workosOrganizationId: row.workos_organization_id,
      name: row.name,
      plan: row.plan,
      planSource: row.plan_source,
      stripeCustomerId: row.stripe_customer_id,
      membershipStatus: row.membership_status,
      role: row.role,
      roles: Array.isArray(row.roles) ? row.roles.filter((role): role is string => typeof role === 'string') : [],
    };
  }

  private async getOrganizationEntitlements(organizationId: string): Promise<string[]> {
    const res = await this.pool.query<{ entitlement: string }>(
      `
        SELECT entitlement
        FROM organization_entitlements
        WHERE organization_id = $1 AND active = true
        ORDER BY entitlement ASC
      `,
      [organizationId]
    );
    return res.rows.map((row) => row.entitlement);
  }

  async listApiTokens(userId: string): Promise<ApiTokenRecord[]> {
    const res = await this.pool.query<{
      id: string;
      label: string | null;
      last_used_at: string | null;
      created_at: string;
    }>(
      `SELECT id, label, last_used_at, created_at
       FROM api_tokens
       WHERE user_id = $1 AND revoked_at IS NULL
       ORDER BY created_at DESC`,
      [userId]
    );
    return res.rows.map((row) => ({
      id: row.id,
      label: row.label,
      lastUsedAt: row.last_used_at ? new Date(row.last_used_at) : null,
      createdAt: new Date(row.created_at),
    }));
  }

  async createApiToken(input: CreateApiTokenInput): Promise<ApiTokenRecord> {
    const res = await this.pool.query<{
      id: string;
      label: string | null;
      last_used_at: string | null;
      created_at: string;
    }>(
      `INSERT INTO api_tokens (user_id, token_hash, label)
       VALUES ($1, $2, $3)
       RETURNING id, label, last_used_at, created_at`,
      [input.userId, input.tokenHash, input.label ?? null]
    );
    const row = res.rows[0];
    if (!row) throw new Error('Failed to create API token');
    return {
      id: row.id,
      label: row.label,
      lastUsedAt: row.last_used_at ? new Date(row.last_used_at) : null,
      createdAt: new Date(row.created_at),
    };
  }

  async createDesktopAuthCode(input: DesktopAuthCodeInput): Promise<void> {
    await this.pool.query(
      `
        INSERT INTO desktop_auth_codes (code_hash, user_id, state, expires_at)
        VALUES ($1, $2, $3, $4)
      `,
      [
        input.codeHash,
        input.userId,
        input.state,
        input.expiresAt.toISOString(),
      ]
    );
  }

  async consumeDesktopAuthCode(codeHash: string, state: string): Promise<string | null> {
    const res = await this.pool.query<{ user_id: string }>(
      `
        DELETE FROM desktop_auth_codes
        WHERE code_hash = $1 AND state = $2 AND expires_at > now()
        RETURNING user_id
      `,
      [codeHash, state]
    );
    return res.rows[0]?.user_id ?? null;
  }

  async deleteExpiredDesktopAuthCodes(at = new Date()): Promise<void> {
    await this.pool.query(
      `
        DELETE FROM desktop_auth_codes
        WHERE expires_at <= $1::timestamptz
      `,
      [at.toISOString()]
    );
  }

  async createAlphaRequest(input: AlphaRequestInput): Promise<void> {
    await this.pool.query(
      `
        INSERT INTO alpha_requests (
          first_name,
          last_name,
          email,
          job_title,
          country,
          phone,
          company_size,
          product_interest,
          use_case,
          marketing_opt_in,
          user_agent,
          ip_hash
        )
        VALUES ($1, $2, lower($3), $4, $5, $6, $7, $8, $9, $10, $11, $12)
      `,
      [
        input.firstName,
        input.lastName,
        input.email,
        input.jobTitle || null,
        input.country || null,
        input.phone || null,
        input.companySize || null,
        input.productInterest || null,
        input.useCase,
        input.marketingOptIn ?? false,
        input.userAgent || null,
        input.ipHash || null,
      ]
    );
  }

  async recordProductEvents(userId: string, events: ProductAnalyticsEventInput[]): Promise<void> {
    if (events.length === 0) return;
    const values: unknown[] = [];
    const placeholders = events.map((event, index) => {
      const offset = index * 8;
      values.push(
        userId,
        event.eventName,
        event.surface ?? null,
        event.source ?? 'desktop',
        event.appVersion ?? null,
        event.platform ?? null,
        JSON.stringify(event.properties ?? {}),
        (event.occurredAt ?? new Date()).toISOString()
      );
      return `($${offset + 1}, $${offset + 2}, $${offset + 3}, $${offset + 4}, $${offset + 5}, $${offset + 6}, $${offset + 7}::jsonb, $${offset + 8}::timestamptz)`;
    });

    await this.pool.query(
      `INSERT INTO product_events (
         user_id,
         event_name,
         surface,
         source,
         app_version,
         platform,
         properties,
         occurred_at
       )
       VALUES ${placeholders.join(', ')}`,
      values
    );
  }

  async recordDownloadEvent(input: DownloadEventInput): Promise<void> {
    await this.pool.query(
      `INSERT INTO download_events (platform, asset, version, source, user_agent)
       VALUES ($1, $2, $3, $4, $5)`,
      [
        input.platform,
        input.asset ?? null,
        input.version ?? null,
        input.source ?? null,
        input.userAgent ?? null,
      ]
    );
  }

  async recordAuthEvent(input: AuthEventInput): Promise<void> {
    await this.pool.query(
      `INSERT INTO auth_events (kind, email, ip, device_id, user_agent)
       VALUES ($1, $2, $3, $4, $5)`,
      [
        input.kind,
        input.email ?? null,
        input.ip ?? null,
        input.deviceId ?? null,
        input.userAgent ?? null,
      ]
    );
  }

  async listAuthEvents(limit: number): Promise<AuthEventRecord[]> {
    const result = await this.pool.query<{
      id: string;
      kind: string;
      email: string | null;
      ip: string | null;
      device_id: string | null;
      user_agent: string | null;
      created_at: Date;
    }>(
      `SELECT id, kind, email, ip, device_id, user_agent, created_at
       FROM auth_events ORDER BY created_at DESC LIMIT $1`,
      [Math.max(1, Math.min(500, limit))]
    );
    return result.rows.map((row) => ({
      id: row.id,
      kind: row.kind,
      email: row.email,
      ip: row.ip,
      deviceId: row.device_id,
      userAgent: row.user_agent,
      createdAt: row.created_at,
    }));
  }

  async getAdminAnalyticsSummary(
    windowDays = 90,
    glassRouterProCustomerIds: readonly string[] | null = null
  ): Promise<AdminAnalyticsSummary> {
    const days = Math.max(1, Math.min(365, Math.round(windowDays)));
    const [
      totals,
      segments,
      surfaces,
      taskCategories,
      events,
      downloadsByPlatform,
      retentionCohorts,
    ] = await Promise.all([
      this.adminTotals(days),
      this.adminSegments(days, glassRouterProCustomerIds),
      this.adminEventMetrics(
        `SELECT COALESCE(NULLIF(surface, ''), 'unknown') AS name,
                COUNT(*)::int AS events,
                COUNT(DISTINCT user_id)::int AS users
         FROM product_events
         WHERE occurred_at >= now() - $1::int * interval '1 day'
         GROUP BY 1
         ORDER BY events DESC
         LIMIT 12`,
        days
      ),
      this.adminEventMetrics(
        `SELECT COALESCE(NULLIF(properties->>'taskCategory', ''), 'unknown') AS name,
                COUNT(*)::int AS events,
                COUNT(DISTINCT user_id)::int AS users
         FROM product_events
         WHERE event_name = 'workroom_task_created'
           AND occurred_at >= now() - $1::int * interval '1 day'
         GROUP BY 1
         ORDER BY events DESC
         LIMIT 12`,
        days
      ),
      this.adminEventMetrics(
        `SELECT event_name AS name,
                COUNT(*)::int AS events,
                COUNT(DISTINCT user_id)::int AS users
         FROM product_events
         WHERE occurred_at >= now() - $1::int * interval '1 day'
         GROUP BY 1
         ORDER BY events DESC
         LIMIT 16`,
        days
      ),
      this.adminDownloadMetrics(days),
      this.adminRetentionCohorts(glassRouterProCustomerIds),
    ]);

    return {
      generatedAt: new Date().toISOString(),
      windowDays: days,
      totals,
      segments,
      surfaces,
      taskCategories,
      events,
      downloadsByPlatform,
      retentionCohorts,
      glassRouter: {
        status: 'not_configured',
        window: adminAnalyticsWindow(days),
        metrics: emptyGlassRouterMetrics(),
        customers: [],
        dailyUsage: [],
        creditEvents: [],
        modelRequests: [],
        taskBreakdown: [],
        modelBreakdown: [],
        providerBreakdown: [],
        routeBreakdown: [],
      },
    };
  }

  private async adminTotals(days: number): Promise<AdminAnalyticsSummary['totals']> {
    const result = await this.pool.query<{
      users: number;
      active_users_7d: number;
      active_users_30d: number;
      active_users_window: number;
      downloads: number;
      downloads_window: number;
      alpha_requests: number;
    }>(
      `SELECT
         (SELECT COUNT(*)::int FROM users WHERE deleted_at IS NULL) AS users,
         (SELECT COUNT(DISTINCT user_id)::int FROM product_events WHERE occurred_at >= now() - interval '7 days') AS active_users_7d,
         (SELECT COUNT(DISTINCT user_id)::int FROM product_events WHERE occurred_at >= now() - interval '30 days') AS active_users_30d,
         (SELECT COUNT(DISTINCT user_id)::int FROM product_events WHERE occurred_at >= now() - $1::int * interval '1 day') AS active_users_window,
         (SELECT COUNT(*)::int FROM download_events) AS downloads,
         (SELECT COUNT(*)::int FROM download_events WHERE created_at >= now() - $1::int * interval '1 day') AS downloads_window,
         (SELECT COUNT(*)::int FROM alpha_requests) AS alpha_requests`,
      [days]
    );
    const row = result.rows[0];
    return {
      users: Number(row?.users ?? 0),
      activeUsers7d: Number(row?.active_users_7d ?? 0),
      activeUsers30d: Number(row?.active_users_30d ?? 0),
      activeUsersWindow: Number(row?.active_users_window ?? 0),
      downloads: Number(row?.downloads ?? 0),
      downloadsWindow: Number(row?.downloads_window ?? 0),
      alphaRequests: Number(row?.alpha_requests ?? 0),
    };
  }

  private async adminSegments(
    days: number,
    glassRouterProCustomerIds: readonly string[] | null
  ): Promise<AdminMetric[]> {
    if (glassRouterProCustomerIds !== null) {
      const result = await this.pool.query<{
        segment: string;
        users: number;
      }>(
        `WITH flags AS (
         SELECT
           users.id,
           BOOL_OR(users.id = ANY($2::uuid[])) AS pro,
           BOOL_OR(product_events.event_name IN (
             'provider_key_connected',
             'byok_model_request_completed',
             'byok_model_request_failed'
           )) AS byok,
           BOOL_OR(product_events.event_name = 'openai_subscription_connected') AS openai_subscription,
           MAX(product_events.occurred_at) AS last_active_at
           FROM users
           LEFT JOIN product_events ON product_events.user_id = users.id
           WHERE users.deleted_at IS NULL
           GROUP BY users.id
         )
         SELECT 'pro' AS segment, COUNT(*)::int AS users
         FROM flags
         WHERE pro AND last_active_at >= now() - $1::int * interval '1 day'
         UNION ALL
         SELECT 'non_pro', COUNT(*)::int
         FROM flags
         WHERE NOT pro AND last_active_at >= now() - $1::int * interval '1 day'
         UNION ALL
         SELECT 'byok', COUNT(*)::int
         FROM flags
         WHERE COALESCE(byok, false) AND last_active_at >= now() - $1::int * interval '1 day'
         UNION ALL
         SELECT 'openai_subscription', COUNT(*)::int
         FROM flags
         WHERE COALESCE(openai_subscription, false) AND last_active_at >= now() - $1::int * interval '1 day'
         ORDER BY users DESC`,
        [days, glassRouterProCustomerIds]
      );
      return result.rows.map((row) => ({
        label: row.segment,
        value: Number(row.users ?? 0),
      }));
    }

    const result = await this.pool.query<{
      segment: string;
      users: number;
    }>(
      `WITH flags AS (
         SELECT
           users.id,
           BOOL_OR(product_events.event_name IN (
             'glasswork_pro_model_request_completed',
             'glasswork_pro_model_request_failed',
             'checkout_started',
             'add_ai_credits_clicked',
             'insufficient_credits_shown'
           )) AS pro_likely,
           BOOL_OR(product_events.event_name IN (
             'provider_key_connected',
             'byok_model_request_completed',
             'byok_model_request_failed'
           )) AS byok,
           BOOL_OR(product_events.event_name = 'openai_subscription_connected') AS openai_subscription,
           MAX(product_events.occurred_at) AS last_active_at
         FROM users
         LEFT JOIN product_events ON product_events.user_id = users.id
         WHERE users.deleted_at IS NULL
         GROUP BY users.id
       )
       SELECT 'pro_likely' AS segment, COUNT(*)::int AS users
       FROM flags
       WHERE COALESCE(pro_likely, false) AND last_active_at >= now() - $1::int * interval '1 day'
       UNION ALL
       SELECT 'non_pro', COUNT(*)::int
       FROM flags
       WHERE NOT COALESCE(pro_likely, false) AND last_active_at >= now() - $1::int * interval '1 day'
       UNION ALL
       SELECT 'byok', COUNT(*)::int
       FROM flags
       WHERE COALESCE(byok, false) AND last_active_at >= now() - $1::int * interval '1 day'
       UNION ALL
       SELECT 'openai_subscription', COUNT(*)::int
       FROM flags
       WHERE COALESCE(openai_subscription, false) AND last_active_at >= now() - $1::int * interval '1 day'
       ORDER BY users DESC`,
      [days]
    );
    return result.rows.map((row) => ({
      label: row.segment,
      value: Number(row.users ?? 0),
    }));
  }

  private async adminEventMetrics(sql: string, days: number): Promise<AdminEventMetric[]> {
    const result = await this.pool.query<{
      name: string;
      events: number;
      users: number;
    }>(sql, [days]);
    return result.rows.map((row) => ({
      name: row.name,
      events: Number(row.events ?? 0),
      users: Number(row.users ?? 0),
    }));
  }

  private async adminDownloadMetrics(days: number): Promise<AdminMetric[]> {
    const result = await this.pool.query<{
      platform: string;
      downloads: number;
    }>(
      `SELECT platform, COUNT(*)::int AS downloads
       FROM download_events
       WHERE created_at >= now() - $1::int * interval '1 day'
       GROUP BY platform
       ORDER BY downloads DESC
       LIMIT 12`,
      [days]
    );
    return result.rows.map((row) => ({
      label: row.platform,
      value: Number(row.downloads ?? 0),
    }));
  }

  private async adminRetentionCohorts(
    glassRouterProCustomerIds: readonly string[] | null
  ): Promise<AdminCohortMetric[]> {
    if (glassRouterProCustomerIds !== null) {
      const result = await this.pool.query<{
        cohort: string;
        segment: string;
        users: number;
        retained_week_1: number;
        retained_week_4: number;
      }>(
        `WITH user_flags AS (
           SELECT
             users.id,
             users.created_at,
             date_trunc('month', users.created_at)::date AS cohort,
             users.id = ANY($1::uuid[]) AS pro
           FROM users
           WHERE users.deleted_at IS NULL
             AND users.created_at >= date_trunc('month', now()) - interval '12 months'
         ),
         activity AS (
           SELECT
             user_flags.*,
             EXISTS (
               SELECT 1 FROM product_events
               WHERE product_events.user_id = user_flags.id
                 AND product_events.occurred_at >= user_flags.created_at + interval '7 days'
                 AND product_events.occurred_at < user_flags.created_at + interval '14 days'
             ) AS retained_week_1,
             EXISTS (
               SELECT 1 FROM product_events
               WHERE product_events.user_id = user_flags.id
                 AND product_events.occurred_at >= user_flags.created_at + interval '28 days'
                 AND product_events.occurred_at < user_flags.created_at + interval '35 days'
             ) AS retained_week_4
           FROM user_flags
         )
         SELECT
           to_char(cohort, 'YYYY-MM') AS cohort,
           CASE WHEN pro THEN 'pro' ELSE 'non_pro' END AS segment,
           COUNT(*)::int AS users,
           COUNT(*) FILTER (WHERE retained_week_1)::int AS retained_week_1,
           COUNT(*) FILTER (WHERE retained_week_4)::int AS retained_week_4
         FROM activity
         GROUP BY 1, 2
         ORDER BY cohort DESC, segment ASC`,
        [glassRouterProCustomerIds]
      );
      return result.rows.map(cohortRowToMetric);
    }

    const result = await this.pool.query<{
      cohort: string;
      segment: string;
      users: number;
      retained_week_1: number;
      retained_week_4: number;
    }>(
      `WITH user_flags AS (
         SELECT
           users.id,
           users.created_at,
           date_trunc('month', users.created_at)::date AS cohort,
           EXISTS (
             SELECT 1 FROM product_events
             WHERE product_events.user_id = users.id
               AND product_events.event_name IN (
                 'glasswork_pro_model_request_completed',
                 'glasswork_pro_model_request_failed',
                 'checkout_started',
                 'add_ai_credits_clicked',
                 'insufficient_credits_shown'
               )
           ) AS pro_likely
         FROM users
         WHERE users.deleted_at IS NULL
           AND users.created_at >= date_trunc('month', now()) - interval '12 months'
       ),
       activity AS (
         SELECT
           user_flags.*,
           EXISTS (
             SELECT 1 FROM product_events
             WHERE product_events.user_id = user_flags.id
               AND product_events.occurred_at >= user_flags.created_at + interval '7 days'
               AND product_events.occurred_at < user_flags.created_at + interval '14 days'
           ) AS retained_week_1,
           EXISTS (
             SELECT 1 FROM product_events
             WHERE product_events.user_id = user_flags.id
               AND product_events.occurred_at >= user_flags.created_at + interval '28 days'
               AND product_events.occurred_at < user_flags.created_at + interval '35 days'
           ) AS retained_week_4
         FROM user_flags
       )
       SELECT
         to_char(cohort, 'YYYY-MM') AS cohort,
         CASE WHEN pro_likely THEN 'pro_likely' ELSE 'non_pro' END AS segment,
         COUNT(*)::int AS users,
         COUNT(*) FILTER (WHERE retained_week_1)::int AS retained_week_1,
         COUNT(*) FILTER (WHERE retained_week_4)::int AS retained_week_4
       FROM activity
       GROUP BY 1, 2
       ORDER BY cohort DESC, segment ASC`
    );
    return result.rows.map(cohortRowToMetric);
  }

  async revokeApiToken(userId: string, tokenId: string): Promise<boolean> {
    const res = await this.pool.query(
      `UPDATE api_tokens
       SET revoked_at = now()
       WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL
       RETURNING id`,
      [tokenId, userId]
    );
    return (res.rowCount || 0) > 0;
  }

  async deleteUserAccount(userId: string): Promise<void> {
    // Limited account cleanup; see docs/legal/GDPR_DELETION.md. The transaction
    // prevents a partial local update. It tombstones the user row and deletes
    // what this service stores under it, but does not orchestrate other
    // processors.
    const client = await this.pool.connect();
    try {
      await client.query('BEGIN');
      for (const table of ['api_tokens', 'desktop_auth_codes', 'product_events', 'cloud_jobs']) {
        await client.query(`DELETE FROM ${table} WHERE user_id = $1`, [userId]);
      }
      // The connector tables are created on their first use, with text ids.
      for (const table of ['knowledge_connector_accounts', 'knowledge_connector_auth_requests']) {
        const found = await client.query<{ found: boolean }>('SELECT to_regclass($1) IS NOT NULL AS found', [table]);
        if (found.rows[0]?.found) {
          await client.query(`DELETE FROM ${table} WHERE user_id = $1`, [userId]);
        }
      }
      // Keep each event's id, which stops a replay, and drop what it said.
      await client.query(
        `
          UPDATE workos_events
          SET payload = '{}'::jsonb
          FROM users
          WHERE users.id = $1
            AND users.workos_user_id IN (payload->'data'->>'id', payload->'data'->>'userId')
        `,
        [userId]
      );
      await client.query(
        `UPDATE users SET deleted_at = now(), email = 'deleted-' || id, name = NULL WHERE id = $1`,
        [userId]
      );
      await client.query('COMMIT');
    } catch (error) {
      await client.query('ROLLBACK');
      throw error;
    } finally {
      client.release();
    }
  }

  async close(): Promise<void> {
    await this.pool.end();
  }
}

export function resolveDatabaseUrl(): string | undefined {
  return process.env.DATABASE_URL;
}

function cohortRowToMetric(row: {
  cohort: string;
  segment: string;
  users: number;
  retained_week_1: number;
  retained_week_4: number;
}): AdminCohortMetric {
  const users = Number(row.users ?? 0);
  const retainedWeek1 = Number(row.retained_week_1 ?? 0);
  const retainedWeek4 = Number(row.retained_week_4 ?? 0);
  return {
    cohort: row.cohort,
    segment: row.segment,
    users,
    retainedWeek1,
    retainedWeek4,
    week1Rate: users > 0 ? retainedWeek1 / users : 0,
    week4Rate: users > 0 ? retainedWeek4 / users : 0,
  };
}

function adminAnalyticsWindow(days: number): GlassRouterAnalyticsSummary['window'] {
  const to = new Date();
  const from = new Date(to);
  from.setUTCDate(from.getUTCDate() - days + 1);
  return {
    from: from.toISOString().slice(0, 10),
    to: to.toISOString().slice(0, 10),
    updatedSince: from.toISOString(),
  };
}

function emptyGlassRouterMetrics(): GlassRouterAnalyticsSummary['metrics'] {
  return {
    proCustomers: 0,
    activeSubscriptions: 0,
    lowBalanceCustomers: 0,
    insufficientCreditCustomers: 0,
    requestCount: 0,
    successfulRequestCount: 0,
    failedRequestCount: 0,
    insufficientCreditCount: 0,
    creditDebitedCents: 0,
    providerCostCents: 0,
    platformFeeCents: 0,
    purchasedCents: 0,
    grantedCents: 0,
    usedCents: 0,
    refundedCents: 0,
    expiredCents: 0,
  };
}

let databaseOverride: CloudDatabase | null = null;
let defaultDatabase: CloudDatabase | null = null;

export function getDatabase(): CloudDatabase {
  if (databaseOverride) return databaseOverride;
  defaultDatabase ??= new PostgresCloudDatabase();
  return defaultDatabase;
}

export function setDatabaseForTests(database: CloudDatabase | null): void {
  databaseOverride = database;
}

export async function closeDefaultDatabase(): Promise<void> {
  await defaultDatabase?.close();
  defaultDatabase = null;
}
