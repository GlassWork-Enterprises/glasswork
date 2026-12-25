CREATE EXTENSION IF NOT EXISTS pgcrypto;

CREATE TABLE IF NOT EXISTS users (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    identity_provider TEXT NOT NULL DEFAULT 'workos',
    workos_user_id TEXT,
    clerk_id TEXT,
    email TEXT NOT NULL,
    name TEXT,
    plan TEXT NOT NULL DEFAULT 'free',
    plan_source TEXT NOT NULL DEFAULT 'workos',
    stripe_customer_id TEXT,
    last_signed_in_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at TIMESTAMPTZ
);

ALTER TABLE users ADD COLUMN IF NOT EXISTS identity_provider TEXT NOT NULL DEFAULT 'workos';
ALTER TABLE users ADD COLUMN IF NOT EXISTS workos_user_id TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS name TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS plan TEXT NOT NULL DEFAULT 'free';
ALTER TABLE users ADD COLUMN IF NOT EXISTS plan_source TEXT NOT NULL DEFAULT 'workos';
ALTER TABLE users ADD COLUMN IF NOT EXISTS stripe_customer_id TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS last_signed_in_at TIMESTAMPTZ;
ALTER TABLE users ADD COLUMN IF NOT EXISTS updated_at TIMESTAMPTZ NOT NULL DEFAULT now();
ALTER TABLE users ALTER COLUMN clerk_id DROP NOT NULL;

CREATE TABLE IF NOT EXISTS organizations (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workos_organization_id TEXT UNIQUE NOT NULL,
    name TEXT NOT NULL,
    plan TEXT NOT NULL DEFAULT 'free',
    plan_source TEXT NOT NULL DEFAULT 'workos',
    stripe_customer_id TEXT,
    domains JSONB NOT NULL DEFAULT '[]'::jsonb,
    metadata JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at TIMESTAMPTZ
);

CREATE TABLE IF NOT EXISTS organization_memberships (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workos_membership_id TEXT UNIQUE NOT NULL,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    organization_id UUID NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    workos_user_id TEXT NOT NULL,
    workos_organization_id TEXT NOT NULL,
    status TEXT NOT NULL,
    role TEXT,
    roles JSONB NOT NULL DEFAULT '[]'::jsonb,
    directory_managed BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at TIMESTAMPTZ
);

CREATE TABLE IF NOT EXISTS organization_entitlements (
    organization_id UUID NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    entitlement TEXT NOT NULL,
    source TEXT NOT NULL DEFAULT 'workos',
    active BOOLEAN NOT NULL DEFAULT true,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (organization_id, entitlement)
);

CREATE TABLE IF NOT EXISTS workos_events (
    id TEXT PRIMARY KEY,
    event_name TEXT NOT NULL,
    payload JSONB NOT NULL,
    received_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS api_tokens (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash TEXT UNIQUE NOT NULL,
    label TEXT,
    last_used_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    revoked_at TIMESTAMPTZ
);

CREATE TABLE IF NOT EXISTS desktop_auth_codes (
    code_hash TEXT PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    state TEXT NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- A code used to hold the live token it was exchanged for. Codes last five
-- minutes, so the old rows go with that column.
DO $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = current_schema() AND table_name = 'desktop_auth_codes' AND column_name = 'token'
    ) THEN
        DELETE FROM desktop_auth_codes;
        ALTER TABLE desktop_auth_codes
            DROP COLUMN token,
            ADD COLUMN user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE;
    END IF;
END
$$;

CREATE TABLE IF NOT EXISTS alpha_requests (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    first_name TEXT NOT NULL,
    last_name TEXT NOT NULL,
    email TEXT NOT NULL,
    job_title TEXT,
    country TEXT,
    phone TEXT,
    company_size TEXT,
    product_interest TEXT,
    use_case TEXT NOT NULL,
    marketing_opt_in BOOLEAN NOT NULL DEFAULT false,
    user_agent TEXT,
    ip_hash TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS product_events (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    event_name TEXT NOT NULL,
    surface TEXT,
    source TEXT NOT NULL DEFAULT 'desktop',
    app_version TEXT,
    platform TEXT,
    properties JSONB NOT NULL DEFAULT '{}'::jsonb,
    occurred_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS download_events (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    platform TEXT NOT NULL,
    asset TEXT,
    version TEXT,
    source TEXT,
    user_agent TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS cloud_jobs (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    surface TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued',
    prompt TEXT NOT NULL,
    payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    result JSONB,
    error TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 3,
    idempotency_key TEXT,
    scheduled_for TIMESTAMPTZ NOT NULL DEFAULT now(),
    locked_at TIMESTAMPTZ,
    locked_by TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_api_tokens_user_id ON api_tokens (user_id);
CREATE UNIQUE INDEX IF NOT EXISTS idx_users_workos_user_id
    ON users (workos_user_id)
    WHERE workos_user_id IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS idx_users_clerk_id
    ON users (clerk_id)
    WHERE clerk_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_users_identity_provider_id
    ON users (identity_provider, workos_user_id, clerk_id);
CREATE INDEX IF NOT EXISTS idx_organizations_workos_id
    ON organizations (workos_organization_id);
CREATE INDEX IF NOT EXISTS idx_memberships_user_id
    ON organization_memberships (user_id);
CREATE INDEX IF NOT EXISTS idx_memberships_org_id
    ON organization_memberships (organization_id);
CREATE INDEX IF NOT EXISTS idx_memberships_workos_user_id
    ON organization_memberships (workos_user_id);
CREATE INDEX IF NOT EXISTS idx_desktop_auth_codes_expires_at ON desktop_auth_codes (expires_at);
CREATE INDEX IF NOT EXISTS idx_alpha_requests_created_at ON alpha_requests (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_alpha_requests_email ON alpha_requests (lower(email));
CREATE INDEX IF NOT EXISTS idx_product_events_user_occurred_at ON product_events (user_id, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_product_events_event_occurred_at ON product_events (event_name, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_download_events_created_at ON download_events (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_download_events_platform_created_at ON download_events (platform, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_cloud_jobs_user_created_at ON cloud_jobs (user_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_cloud_jobs_claimable ON cloud_jobs (status, scheduled_for, created_at)
    WHERE status = 'queued';
CREATE UNIQUE INDEX IF NOT EXISTS idx_cloud_jobs_user_idempotency_key
    ON cloud_jobs (user_id, idempotency_key)
    WHERE idempotency_key IS NOT NULL;

-- Auth events: signup/sign-in/token-exchange signals (IP, device, user
-- agent) recorded for abuse review and rate-limit forensics. Values are
-- append-only; the admin API reads them newest-first.
CREATE TABLE IF NOT EXISTS auth_events (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    kind TEXT NOT NULL,
    email TEXT,
    ip TEXT,
    device_id TEXT,
    user_agent TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_auth_events_created_at ON auth_events (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_auth_events_ip ON auth_events (ip, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_auth_events_device ON auth_events (device_id, created_at DESC);
