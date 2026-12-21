import { createHmac, randomBytes } from 'node:crypto';

/**
 * Server-side broker for connectors routed through **WorkOS Pipes**.
 *
 * Why this lives in cloud-api and not the desktop: Pipes is a server-side
 * OAuth token vault. Fetching a provider token (or reaching the self-hosted
 * Pipes MCP server on the user's behalf) requires the WorkOS secret key, which
 * must never ship in the desktop binary. So the desktop stays a thin MCP
 * client and cloud-api brokers two things:
 *
 *   1. `createConnectSession` — hands the user a URL to authorize a provider
 *      (e.g. Slack) into the Pipes vault.
 *   2. `mintMcpAccess` — hands the desktop a short-lived, per-user credential
 *      for the self-hosted Pipes MCP server, which the desktop then adds as an
 *      ordinary remote MCP connector.
 *
 * The exact Pipes Widget / MCP-auth specifics are operator-configured via env
 * (see below), so this module carries **no guessed WorkOS API calls** — it is
 * config-driven glue. If you later prefer WorkOS's SDK to create sessions
 * dynamically, implement a second `PipesGateway` and inject it; the routes and
 * the desktop contract stay unchanged.
 *
 * Config-gated: with `PIPES_MCP_URL` unset the gateway is absent and the
 * `/connectors/pipes/*` routes 404, so this is inert on deployments that don't
 * use Pipes.
 */

/** Providers GlassWork exposes through Pipes. Order is display order. */
export const PIPES_PROVIDER_IDS = [
  'slack',
  'gmail',
  'google-drive',
  'google-calendar',
  'outlook',
  'github',
] as const;

export type PipesProviderId = (typeof PIPES_PROVIDER_IDS)[number];

export function isPipesProviderId(value: string): value is PipesProviderId {
  return (PIPES_PROVIDER_IDS as readonly string[]).includes(value);
}

export interface PipesConnectSession {
  /** URL to open in the browser so the user authorizes the provider. */
  authorizationUrl: string;
  /** Opaque id correlating the browser return with this request. */
  sessionId: string;
}

export interface PipesMcpAccess {
  /** Endpoint of the self-hosted Pipes MCP server the desktop connects to. */
  url: string;
  /** Short-lived, per-user bearer the Pipes MCP server trusts. */
  bearer: string;
  /** ISO-8601 expiry, so the desktop knows when to re-mint. */
  expiresAt: string;
}

export interface PipesGateway {
  /** Providers this deployment is configured to offer. */
  providers(): PipesProviderId[];
  /** Start authorizing `provider` for `userId`; returns a URL to open. */
  createConnectSession(input: {
    userId: string;
    provider: PipesProviderId;
    returnUrl: string;
  }): Promise<PipesConnectSession>;
  /** Mint a per-user credential for the self-hosted Pipes MCP server. */
  mintMcpAccess(input: { userId: string }): Promise<PipesMcpAccess>;
}

export interface PipesConfig {
  /** Self-hosted Pipes MCP server endpoint (required to enable Pipes). */
  mcpUrl: string;
  /** HS256 secret the Pipes MCP server (or its auth proxy) verifies. */
  signingSecret: string;
  /** Base URL of the hosted Pipes connect/Widget page. */
  connectUrl: string | null;
  /** Enabled providers. */
  providers: PipesProviderId[];
  /** Lifetime of a minted MCP session credential, in seconds. */
  sessionTtlSeconds: number;
}

/** True when this deployment is wired for Pipes. */
export function pipesConfigured(): boolean {
  return Boolean(process.env.PIPES_MCP_URL && process.env.PIPES_MCP_SIGNING_SECRET);
}

function parseProviders(raw: string | undefined): PipesProviderId[] {
  if (!raw) return [...PIPES_PROVIDER_IDS];
  const ids = raw
    .split(',')
    .map((s) => s.trim().toLowerCase())
    .filter(isPipesProviderId);
  return ids.length ? Array.from(new Set(ids)) : [...PIPES_PROVIDER_IDS];
}

export function pipesConfigFromEnv(): PipesConfig {
  const mcpUrl = process.env.PIPES_MCP_URL;
  const signingSecret = process.env.PIPES_MCP_SIGNING_SECRET;
  if (!mcpUrl || !signingSecret) {
    throw new Error('PIPES_MCP_URL and PIPES_MCP_SIGNING_SECRET are required to enable Pipes.');
  }
  const ttl = Number(process.env.PIPES_MCP_SESSION_TTL_SECONDS || 900);
  return {
    mcpUrl: mcpUrl.replace(/\/$/, ''),
    signingSecret,
    connectUrl: process.env.PIPES_CONNECT_URL?.replace(/\/$/, '') || null,
    providers: parseProviders(process.env.PIPES_PROVIDERS),
    sessionTtlSeconds: Number.isFinite(ttl) && ttl > 0 ? ttl : 900,
  };
}

function base64url(input: string): string {
  return Buffer.from(input, 'utf8').toString('base64url');
}

/**
 * Sign a compact HS256 JWT. The Pipes MCP server (or a reverse proxy in front
 * of it) verifies the signature with the shared secret and reads `sub` as the
 * Pipes user id. Kept dependency-free — node's crypto is enough.
 */
export function signMcpSessionToken(
  userId: string,
  config: Pick<PipesConfig, 'signingSecret' | 'sessionTtlSeconds'>,
  nowSeconds: number
): { token: string; expiresAt: Date } {
  const exp = nowSeconds + config.sessionTtlSeconds;
  const header = base64url(JSON.stringify({ alg: 'HS256', typ: 'JWT' }));
  const payload = base64url(
    JSON.stringify({
      sub: userId,
      aud: 'glasswork-pipes-mcp',
      iss: 'glasswork-cloud-api',
      iat: nowSeconds,
      exp,
    })
  );
  const data = `${header}.${payload}`;
  const signature = createHmac('sha256', config.signingSecret).update(data).digest('base64url');
  return { token: `${data}.${signature}`, expiresAt: new Date(exp * 1000) };
}

/**
 * Default, config-driven gateway. Produces a connect URL from the operator's
 * hosted Pipes Widget page and a signed per-user MCP session — no private
 * WorkOS API calls, so nothing here can silently drift from an unverified
 * contract.
 */
export class ConfigPipesGateway implements PipesGateway {
  constructor(private readonly config: PipesConfig) {}

  providers(): PipesProviderId[] {
    return this.config.providers;
  }

  async createConnectSession(input: {
    userId: string;
    provider: PipesProviderId;
    returnUrl: string;
  }): Promise<PipesConnectSession> {
    if (!this.config.connectUrl) {
      throw new PipesConnectUnavailableError();
    }
    const sessionId = randomBytes(16).toString('hex');
    const url = new URL(this.config.connectUrl);
    url.searchParams.set('provider', input.provider);
    url.searchParams.set('user', input.userId);
    url.searchParams.set('session', sessionId);
    url.searchParams.set('return', input.returnUrl);
    return { authorizationUrl: url.toString(), sessionId };
  }

  async mintMcpAccess(input: { userId: string }): Promise<PipesMcpAccess> {
    const nowSeconds = Math.floor(Date.now() / 1000);
    const { token, expiresAt } = signMcpSessionToken(input.userId, this.config, nowSeconds);
    return { url: this.config.mcpUrl, bearer: token, expiresAt: expiresAt.toISOString() };
  }
}

/** Thrown when a connect is requested but no hosted Widget URL is configured. */
export class PipesConnectUnavailableError extends Error {
  constructor() {
    super('PIPES_CONNECT_URL is not configured, so account authorization is unavailable.');
    this.name = 'PipesConnectUnavailableError';
  }
}

/** Build the default gateway from env, or null when Pipes is not configured. */
export function pipesGatewayFromEnv(): PipesGateway | null {
  if (!pipesConfigured()) return null;
  return new ConfigPipesGateway(pipesConfigFromEnv());
}
