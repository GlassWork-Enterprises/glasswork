import { hashApiToken } from '../../src/auth.js';
import type {
  AccountSummary,
  AuthEventInput,
  AuthEventRecord,
  AdminAnalyticsSummary,
  AlphaRequestInput,
  ApiTokenRecord,
  ApiTokenUser,
  ClerkUserInput,
  CloudDatabase,
  CreateApiTokenInput,
  DesktopAuthCodeInput,
  DownloadEventInput,
  IdentityProvider,
  IdentityUserInput,
  OrganizationInput,
  OrganizationMembershipInput,
  OrganizationSummary,
  ProductAnalyticsEventInput,
  WorkOsEventInput,
} from '../../src/db/client.js';
import type { WorkOsSessionIdentity } from '../../src/workos/identity.js';

export function fakeApiTokenUser(overrides: Partial<ApiTokenUser> = {}): ApiTokenUser {
  return {
    id: 'user-1',
    identityProvider: 'workos',
    identityId: 'workos-user-1',
    workosUserId: 'workos-user-1',
    clerkId: null,
    email: 'test@example.com',
    tokenId: 'token-1',
    tokenHash: hashApiToken('valid-token'),
    ...overrides,
  };
}

export function fakeAccountSummary(overrides: Partial<AccountSummary> = {}): AccountSummary {
  return {
    userId: 'user-1',
    email: 'test@example.com',
    name: null,
    plan: 'free',
    planSource: 'workos',
    primaryOrganization: null,
    entitlements: [],
    ...overrides,
  };
}

export function fakeWorkOsIdentity(
  overrides: Omit<Partial<WorkOsSessionIdentity>, 'user'> & {
    user?: Partial<WorkOsSessionIdentity['user']>;
  } = {}
): WorkOsSessionIdentity {
  const user = {
    object: 'user',
    id: 'workos-user-1',
    email: 'user@example.com',
    emailVerified: true,
    profilePictureUrl: null,
    firstName: null,
    lastName: null,
    name: null,
    lastSignInAt: null,
    locale: null,
    createdAt: '2026-06-01T00:00:00.000Z',
    updatedAt: '2026-06-01T00:00:00.000Z',
    externalId: null,
    metadata: {},
    ...overrides.user,
  };

  return {
    claims: { sub: user.id },
    entitlements: [],
    plan: 'free',
    ...overrides,
    user,
  } as WorkOsSessionIdentity;
}

export class BaseFakeCloudDatabase implements CloudDatabase {
  readyError: Error | null = null;
  tokenUser: ApiTokenUser | null = fakeApiTokenUser();
  accountSummary: AccountSummary | null = fakeAccountSummary();
  tokens: ApiTokenRecord[] = [];
  identityUsers: IdentityUserInput[] = [];
  deletedIdentities: Array<{ provider: IdentityProvider; identityId: string }> = [];
  organizations: OrganizationInput[] = [];
  organizationMemberships: OrganizationMembershipInput[] = [];
  deletedOrganizationIds: string[] = [];
  deletedMembershipIds: string[] = [];
  organizationEntitlements: Array<{ workosOrganizationId: string; entitlements: readonly string[]; source: string }> = [];
  workOsEvents: WorkOsEventInput[] = [];
  markedTokenIds: string[] = [];
  alphaRequests: AlphaRequestInput[] = [];
  productEvents: Array<{ userId: string; events: ProductAnalyticsEventInput[] }> = [];
  downloads: DownloadEventInput[] = [];
  revokedTokenIds: string[] = [];
  deletedUserIds: string[] = [];
  usersByIdentity = new Map<string, { id: string; email: string }>([
    ['workos:workos-user-1', { id: 'user-1', email: 'test@example.com' }],
    ['clerk:clerk-user-1', { id: 'user-1', email: 'test@example.com' }],
  ]);
  desktopAuthCodes = new Map<string, Omit<DesktopAuthCodeInput, 'codeHash'>>();

  async ready(): Promise<void> {
    if (this.readyError) throw this.readyError;
  }

  async upsertIdentityUser(input: IdentityUserInput): Promise<{ id: string; email: string }> {
    this.identityUsers.push(input);
    const key = `${input.provider}:${input.identityId}`;
    const existing = this.usersByIdentity.get(key);
    const user = existing ?? { id: `user-${this.usersByIdentity.size + 1}`, email: input.email };
    user.email = input.email;
    this.usersByIdentity.set(key, user);
    return user;
  }

  async markIdentityUserDeleted(provider: IdentityProvider, identityId: string): Promise<void> {
    this.deletedIdentities.push({ provider, identityId });
    this.usersByIdentity.delete(`${provider}:${identityId}`);
  }

  async findUserByIdentity(
    provider: IdentityProvider,
    identityId: string
  ): Promise<{ id: string; email: string } | null> {
    return this.usersByIdentity.get(`${provider}:${identityId}`) ?? null;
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

  async findUserByApiTokenHash(tokenHash: string): Promise<ApiTokenUser | null> {
    return this.tokenUser?.tokenHash === tokenHash ? this.tokenUser : null;
  }

  async markApiTokenUsed(tokenId: string): Promise<void> {
    this.markedTokenIds.push(tokenId);
  }

  async getAccountSummary(_userId: string): Promise<AccountSummary | null> {
    return this.accountSummary;
  }

  async findUserByWorkOsId(workosUserId: string): Promise<{ id: string; email: string } | null> {
    return this.findUserByIdentity('workos', workosUserId);
  }

  async findUserByClerkId(clerkId: string): Promise<{ id: string; email: string } | null> {
    return this.findUserByIdentity('clerk', clerkId);
  }

  async upsertOrganization(
    input: OrganizationInput
  ): Promise<{ id: string; workosOrganizationId: string; name: string }> {
    this.organizations.push(input);
    return {
      id: `org-${this.organizations.length}`,
      workosOrganizationId: input.workosOrganizationId,
      name: input.name,
    };
  }

  async markOrganizationDeleted(workosOrganizationId: string): Promise<void> {
    this.deletedOrganizationIds.push(workosOrganizationId);
  }

  async upsertOrganizationMembership(input: OrganizationMembershipInput): Promise<void> {
    this.organizationMemberships.push(input);
  }

  async markOrganizationMembershipDeleted(workosMembershipId: string): Promise<void> {
    this.deletedMembershipIds.push(workosMembershipId);
  }

  async setOrganizationEntitlements(
    workosOrganizationId: string,
    entitlements: readonly string[],
    source = 'workos'
  ): Promise<void> {
    this.organizationEntitlements.push({ workosOrganizationId, entitlements, source });
  }

  async hasWorkOsEvent(id: string): Promise<boolean> {
    return this.workOsEvents.some((event) => event.id === id);
  }

  async recordWorkOsEvent(input: WorkOsEventInput): Promise<boolean> {
    if (this.workOsEvents.some((event) => event.id === input.id)) return false;
    this.workOsEvents.push(input);
    return true;
  }

  async listApiTokens(_userId: string): Promise<ApiTokenRecord[]> {
    return this.tokens;
  }

  async createApiToken(input: CreateApiTokenInput): Promise<ApiTokenRecord> {
    const record: ApiTokenRecord = {
      id: `token-${this.tokens.length + 1}`,
      label: input.label ?? null,
      lastUsedAt: null,
      createdAt: new Date(),
    };
    this.tokens.push(record);
    return record;
  }

  async createDesktopAuthCode(input: DesktopAuthCodeInput): Promise<void> {
    this.desktopAuthCodes.set(input.codeHash, {
      userId: input.userId,
      state: input.state,
      expiresAt: input.expiresAt,
    });
  }

  async consumeDesktopAuthCode(codeHash: string, state: string): Promise<string | null> {
    const record = this.desktopAuthCodes.get(codeHash);
    if (!record || record.state !== state || record.expiresAt <= new Date()) return null;
    this.desktopAuthCodes.delete(codeHash);
    return record.userId;
  }

  async deleteExpiredDesktopAuthCodes(at = new Date()): Promise<void> {
    for (const [codeHash, record] of this.desktopAuthCodes) {
      if (record.expiresAt <= at) this.desktopAuthCodes.delete(codeHash);
    }
  }

  async createAlphaRequest(input: AlphaRequestInput): Promise<void> {
    this.alphaRequests.push(input);
  }

  async recordProductEvents(userId: string, events: ProductAnalyticsEventInput[]): Promise<void> {
    this.productEvents.push({ userId, events });
  }

  async recordDownloadEvent(input: DownloadEventInput): Promise<void> {
    this.downloads.push(input);
  }

  authEvents: AuthEventInput[] = [];

  async recordAuthEvent(input: AuthEventInput): Promise<void> {
    this.authEvents.push(input);
  }

  async listAuthEvents(limit: number): Promise<AuthEventRecord[]> {
    return this.authEvents.slice(-limit).reverse().map((event, index) => ({
      id: `auth-event-${index}`,
      kind: event.kind,
      email: event.email ?? null,
      ip: event.ip ?? null,
      deviceId: event.deviceId ?? null,
      userAgent: event.userAgent ?? null,
      createdAt: new Date(),
    }));
  }

  async getAdminAnalyticsSummary(): Promise<AdminAnalyticsSummary> {
    throw new Error('not used');
  }

  async revokeApiToken(_userId: string, tokenId: string): Promise<boolean> {
    this.revokedTokenIds.push(tokenId);
    const before = this.tokens.length;
    this.tokens = this.tokens.filter((token) => token.id !== tokenId);
    return this.tokens.length < before;
  }

  async deleteUserAccount(userId: string): Promise<void> {
    this.deletedUserIds.push(userId);
  }

  async close(): Promise<void> {}
}

export function fakeOrganizationSummary(overrides: Partial<OrganizationSummary> = {}): OrganizationSummary {
  return {
    id: 'org-1',
    workosOrganizationId: 'org_workos_1',
    name: 'GlassWork Test',
    plan: 'enterprise',
    planSource: 'workos',
    stripeCustomerId: null,
    membershipStatus: 'active',
    role: 'admin',
    roles: ['admin'],
    ...overrides,
  };
}
