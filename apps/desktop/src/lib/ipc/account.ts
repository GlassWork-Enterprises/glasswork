// GlassWork account shapes.

export interface CloudAccount {
  userId: string;
  email: string;
  name?: string | null;
  plan?: string | null;
  planSource?: string | null;
  primaryOrganization?: CloudOrganization | null;
  entitlements?: string[];
}

export interface CloudOrganization {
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
