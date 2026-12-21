import { decodeJwt, createRemoteJWKSet, jwtVerify, type JWTPayload } from 'jose';
import type { AuthenticationResponse, Organization, OrganizationMembership, User } from '@workos-inc/node';
import { getWorkOsClient, workOsConfig, workOsConfigured } from './client.js';

export type WorkOsPlan = 'free' | 'pro' | 'enterprise';

export interface WorkOsAccessClaims extends JWTPayload {
  email?: string;
  org_id?: string;
  role?: string;
  roles?: string[];
  permissions?: string[];
  entitlements?: string[];
  feature_flags?: string[];
}

export interface WorkOsSessionIdentity {
  user: User;
  organizationId?: string;
  claims: WorkOsAccessClaims;
  entitlements: string[];
  plan: WorkOsPlan;
}

let cachedJwks: ReturnType<typeof createRemoteJWKSet> | null = null;

export async function verifyWorkOsAccessToken(token: string): Promise<WorkOsAccessClaims | null> {
  if (!workOsConfigured()) return null;
  const config = workOsConfig();
  cachedJwks ??= createRemoteJWKSet(new URL(getWorkOsClient().userManagement.getJwksUrl(config.clientId)));
  const verified = await jwtVerify(token, cachedJwks, {
    clockTolerance: 30,
  }).catch(() => null);
  if (!verified?.payload.sub) return null;
  return verified.payload as WorkOsAccessClaims;
}

export function decodeWorkOsAccessToken(token: string): WorkOsAccessClaims {
  return decodeJwt(token) as WorkOsAccessClaims;
}

export function normalizeAuthentication(response: AuthenticationResponse): WorkOsSessionIdentity {
  const claims = decodeWorkOsAccessToken(response.accessToken);
  const entitlements = normalizeEntitlements(claims.entitlements);
  return {
    user: response.user,
    organizationId: response.organizationId || claims.org_id,
    claims,
    entitlements,
    plan: planFromEntitlements(entitlements),
  };
}

export function normalizeEntitlements(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value.filter((item): item is string => typeof item === 'string' && item.trim().length > 0);
}

export function planFromEntitlements(entitlements: readonly string[]): WorkOsPlan {
  if (entitlements.includes('enterprise') || entitlements.includes('enterprise_sso')) return 'enterprise';
  if (
    entitlements.includes('pro') ||
    entitlements.includes('glasswork_pro') ||
    entitlements.includes('glassrouter_routing')
  ) {
    return 'pro';
  }
  return 'free';
}

export function rolesFromClaims(claims: WorkOsAccessClaims): string[] {
  if (Array.isArray(claims.roles)) return claims.roles.filter((role): role is string => typeof role === 'string');
  return typeof claims.role === 'string' ? [claims.role] : [];
}

export function organizationDomains(organization: Organization): Array<{ domain: string; state?: string }> {
  return organization.domains.map((domain) => ({
    domain: domain.domain,
    state: 'state' in domain && typeof domain.state === 'string' ? domain.state : undefined,
  }));
}

export function membershipRoles(membership: OrganizationMembership): string[] {
  if (Array.isArray(membership.roles)) {
    return membership.roles.map((role) => role.slug).filter(Boolean);
  }
  return membership.role?.slug ? [membership.role.slug] : [];
}
