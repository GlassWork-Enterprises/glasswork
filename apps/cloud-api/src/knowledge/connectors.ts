import { createCipheriv, createDecipheriv, createHash, randomBytes, randomUUID } from 'node:crypto';
import { Pool } from 'pg';
import { resolveDatabaseUrl } from '../db/client.js';

export const connectorProviders = ['google_drive', 'dropbox', 'box', 'sharepoint'] as const;
export type ConnectorProvider = (typeof connectorProviders)[number];

export interface ConnectorAuthRequest {
  state: string;
  userId: string;
  provider: ConnectorProvider;
  projectId: string;
  redirectUri: string;
}

export interface ConnectorAccountInput {
  userId: string;
  projectId: string;
  provider: ConnectorProvider;
  externalAccountId: string;
  accountLabel: string;
  accessToken: string;
  refreshToken?: string | null;
  scopes: string[];
  expiresAt?: Date | null;
}

export interface ConnectorAccount {
  id: string;
  userId: string;
  projectId: string;
  provider: ConnectorProvider;
  externalAccountId: string;
  accountLabel: string;
  scopes: string[];
  expiresAt: string | null;
  status: string;
  connectedAt: string;
  updatedAt: string;
}

export interface ConnectorAccountSecret extends ConnectorAccount {
  accessToken: string;
}

let pool: Pool | null = null;
let tablesReady = false;

export function connectorPersistenceConfigured(): boolean {
  return Boolean(resolveDatabaseUrl());
}

export async function createConnectorAuthRequest(input: ConnectorAuthRequest): Promise<void> {
  const db = await getConnectorPool();
  await ensureConnectorTables(db);
  await db.query(
    `
      INSERT INTO knowledge_connector_auth_requests (state, user_id, provider, project_id, redirect_uri)
      VALUES ($1, $2, $3, $4, $5)
      ON CONFLICT (state) DO UPDATE SET
        user_id = EXCLUDED.user_id,
        provider = EXCLUDED.provider,
        project_id = EXCLUDED.project_id,
        redirect_uri = EXCLUDED.redirect_uri,
        created_at = now(),
        consumed_at = NULL
    `,
    [input.state, input.userId, input.provider, input.projectId, input.redirectUri]
  );
}

export async function consumeConnectorAuthRequest(state: string): Promise<ConnectorAuthRequest | null> {
  const db = await getConnectorPool();
  await ensureConnectorTables(db);
  const result = await db.query<{
    state: string;
    user_id: string;
    provider: ConnectorProvider;
    project_id: string;
    redirect_uri: string;
  }>(
    `
      UPDATE knowledge_connector_auth_requests
      SET consumed_at = now()
      WHERE state = $1 AND consumed_at IS NULL AND created_at > now() - interval '15 minutes'
      RETURNING state, user_id, provider, project_id, redirect_uri
    `,
    [state]
  );
  const row = result.rows[0];
  if (!row) return null;
  return {
    state: row.state,
    userId: row.user_id,
    provider: row.provider,
    projectId: row.project_id,
    redirectUri: row.redirect_uri,
  };
}

export async function listConnectorAccounts(projectId: string, userId: string): Promise<ConnectorAccount[]> {
  const db = await getConnectorPool();
  await ensureConnectorTables(db);
  const result = await db.query<{
    id: string;
    user_id: string;
    project_id: string;
    provider: ConnectorProvider;
    external_account_id: string;
    account_label: string;
    scopes_json: string;
    expires_at: Date | null;
    status: string;
    connected_at: Date;
    updated_at: Date;
  }>(
    `
      SELECT id, user_id, project_id, provider, external_account_id, account_label, scopes_json,
             expires_at, status, connected_at, updated_at
      FROM knowledge_connector_accounts
      WHERE project_id = $1 AND user_id = $2
      ORDER BY connected_at DESC
    `,
    [projectId, userId]
  );

  return result.rows.map((row) => ({
    id: row.id,
    userId: row.user_id,
    projectId: row.project_id,
    provider: row.provider,
    externalAccountId: row.external_account_id,
    accountLabel: row.account_label,
    scopes: parseScopes(row.scopes_json),
    expiresAt: row.expires_at?.toISOString() ?? null,
    status: row.status,
    connectedAt: row.connected_at.toISOString(),
    updatedAt: row.updated_at.toISOString(),
  }));
}

export async function saveConnectorAccount(input: ConnectorAccountInput): Promise<ConnectorAccount> {
  const db = await getConnectorPool();
  await ensureConnectorTables(db);
  const result = await db.query<{
    id: string;
    user_id: string;
    project_id: string;
    provider: ConnectorProvider;
    external_account_id: string;
    account_label: string;
    scopes_json: string;
    expires_at: Date | null;
    status: string;
    connected_at: Date;
    updated_at: Date;
  }>(
    `
      INSERT INTO knowledge_connector_accounts (
        id, user_id, project_id, provider, external_account_id, account_label,
        access_token_ciphertext, refresh_token_ciphertext, scopes_json, expires_at
      )
      VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
      ON CONFLICT (user_id, project_id, provider, external_account_id) DO UPDATE SET
        account_label = EXCLUDED.account_label,
        access_token_ciphertext = EXCLUDED.access_token_ciphertext,
        refresh_token_ciphertext = COALESCE(EXCLUDED.refresh_token_ciphertext, knowledge_connector_accounts.refresh_token_ciphertext),
        scopes_json = EXCLUDED.scopes_json,
        expires_at = EXCLUDED.expires_at,
        status = 'connected',
        updated_at = now()
      RETURNING id, user_id, project_id, provider, external_account_id, account_label, scopes_json,
                expires_at, status, connected_at, updated_at
    `,
    [
      randomUUID(),
      input.userId,
      input.projectId,
      input.provider,
      input.externalAccountId,
      input.accountLabel,
      encryptSecret(input.accessToken),
      input.refreshToken ? encryptSecret(input.refreshToken) : null,
      JSON.stringify(input.scopes),
      input.expiresAt ?? null,
    ]
  );

  const row = result.rows[0];
  return {
    id: row.id,
    userId: row.user_id,
    projectId: row.project_id,
    provider: row.provider,
    externalAccountId: row.external_account_id,
    accountLabel: row.account_label,
    scopes: parseScopes(row.scopes_json),
    expiresAt: row.expires_at?.toISOString() ?? null,
    status: row.status,
    connectedAt: row.connected_at.toISOString(),
    updatedAt: row.updated_at.toISOString(),
  };
}

export async function getConnectorAccountSecret(
  accountId: string,
  projectId: string,
  userId: string
): Promise<ConnectorAccountSecret | null> {
  const db = await getConnectorPool();
  await ensureConnectorTables(db);
  const result = await db.query<{
    id: string;
    user_id: string;
    project_id: string;
    provider: ConnectorProvider;
    external_account_id: string;
    account_label: string;
    access_token_ciphertext: string;
    scopes_json: string;
    expires_at: Date | null;
    status: string;
    connected_at: Date;
    updated_at: Date;
  }>(
    `
      SELECT id, user_id, project_id, provider, external_account_id, account_label,
             access_token_ciphertext, scopes_json, expires_at, status, connected_at, updated_at
      FROM knowledge_connector_accounts
      WHERE id = $1 AND project_id = $2 AND user_id = $3 AND status = 'connected'
      LIMIT 1
    `,
    [accountId, projectId, userId]
  );
  const row = result.rows[0];
  if (!row) return null;
  return {
    id: row.id,
    userId: row.user_id,
    projectId: row.project_id,
    provider: row.provider,
    externalAccountId: row.external_account_id,
    accountLabel: row.account_label,
    scopes: parseScopes(row.scopes_json),
    expiresAt: row.expires_at?.toISOString() ?? null,
    status: row.status,
    connectedAt: row.connected_at.toISOString(),
    updatedAt: row.updated_at.toISOString(),
    accessToken: decryptSecret(row.access_token_ciphertext),
  };
}

async function getConnectorPool(): Promise<Pool> {
  const connectionString = resolveDatabaseUrl();
  if (!connectionString) {
    throw new Error('DATABASE_URL is required for Grounded Research connector persistence.');
  }
  if (!pool) {
    pool = new Pool({
      connectionString,
      max: Number(process.env.DATABASE_POOL_MAX || 10),
      ssl: process.env.DATABASE_SSL === 'false' ? false : { rejectUnauthorized: false },
    });
  }
  return pool;
}

async function ensureConnectorTables(db: Pool): Promise<void> {
  if (tablesReady) return;
  await db.query(`
    CREATE TABLE IF NOT EXISTS knowledge_connector_auth_requests (
      state TEXT PRIMARY KEY,
      user_id TEXT NOT NULL,
      provider TEXT NOT NULL,
      project_id TEXT NOT NULL,
      redirect_uri TEXT NOT NULL,
      created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
      consumed_at TIMESTAMPTZ
    );

    CREATE TABLE IF NOT EXISTS knowledge_connector_accounts (
      id TEXT PRIMARY KEY,
      user_id TEXT NOT NULL,
      project_id TEXT NOT NULL,
      provider TEXT NOT NULL,
      external_account_id TEXT NOT NULL,
      account_label TEXT NOT NULL,
      access_token_ciphertext TEXT NOT NULL,
      refresh_token_ciphertext TEXT,
      scopes_json TEXT NOT NULL DEFAULT '[]',
      expires_at TIMESTAMPTZ,
      status TEXT NOT NULL DEFAULT 'connected',
      connected_at TIMESTAMPTZ NOT NULL DEFAULT now(),
      updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
      UNIQUE(user_id, project_id, provider, external_account_id)
    );

    ALTER TABLE knowledge_connector_auth_requests
      ADD COLUMN IF NOT EXISTS user_id TEXT;

    ALTER TABLE knowledge_connector_accounts
      ADD COLUMN IF NOT EXISTS user_id TEXT;

    CREATE UNIQUE INDEX IF NOT EXISTS knowledge_connector_accounts_user_project_provider_external_idx
      ON knowledge_connector_accounts (user_id, project_id, provider, external_account_id);
  `);
  tablesReady = true;
}

function encryptSecret(value: string): string {
  const rawKey = process.env.KNOWLEDGE_CONNECTOR_SECRET ?? process.env.CONNECTOR_SECRET_KEY;
  if (!rawKey) {
    throw new Error('KNOWLEDGE_CONNECTOR_SECRET is required before storing connector tokens.');
  }
  const key = createHash('sha256').update(rawKey).digest();
  const iv = randomBytes(12);
  const cipher = createCipheriv('aes-256-gcm', key, iv);
  const encrypted = Buffer.concat([cipher.update(value, 'utf8'), cipher.final()]);
  const tag = cipher.getAuthTag();
  return [
    'v1',
    iv.toString('base64url'),
    tag.toString('base64url'),
    encrypted.toString('base64url'),
  ].join(':');
}

function decryptSecret(value: string): string {
  const rawKey = process.env.KNOWLEDGE_CONNECTOR_SECRET ?? process.env.CONNECTOR_SECRET_KEY;
  if (!rawKey) {
    throw new Error('KNOWLEDGE_CONNECTOR_SECRET is required before reading connector tokens.');
  }
  const [version, ivText, tagText, encryptedText] = value.split(':');
  if (version !== 'v1' || !ivText || !tagText || !encryptedText) {
    throw new Error('Connector token ciphertext has an unsupported format.');
  }
  const key = createHash('sha256').update(rawKey).digest();
  const decipher = createDecipheriv('aes-256-gcm', key, Buffer.from(ivText, 'base64url'));
  decipher.setAuthTag(Buffer.from(tagText, 'base64url'));
  const decrypted = Buffer.concat([
    decipher.update(Buffer.from(encryptedText, 'base64url')),
    decipher.final(),
  ]);
  return decrypted.toString('utf8');
}

function parseScopes(value: string): string[] {
  try {
    const parsed = JSON.parse(value);
    return Array.isArray(parsed) ? parsed.filter((scope): scope is string => typeof scope === 'string') : [];
  } catch {
    return [];
  }
}
