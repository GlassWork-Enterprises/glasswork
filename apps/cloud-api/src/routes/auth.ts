import { Hono } from 'hono';
import { deleteCookie, getCookie, setCookie } from 'hono/cookie';
import { createHash, createHmac, randomBytes, timingSafeEqual } from 'node:crypto';
import { hashApiToken } from '../auth.js';
import type { CloudDatabase } from '../db/client.js';
import { clientIp, ipRateLimit } from '../rateLimit.js';
import { apiBaseUrl, getWorkOsClient, workOsConfig, workOsConfigured } from '../workos/client.js';
import {
  membershipRoles,
  normalizeAuthentication,
  organizationDomains,
  planFromEntitlements,
  rolesFromClaims,
  type WorkOsSessionIdentity,
} from '../workos/identity.js';

/** Desktop + web AuthKit sign-in.
 *
 * WorkOS owns hosted auth, users, organizations, SSO, directory sync, and
 * entitlement claims. GlassWork still mints its own `gw_live_...` desktop token
 * after AuthKit succeeds so the desktop app does not need to store WorkOS
 * refresh tokens or know provider-specific auth details.
 */

export interface DesktopAuthDeps {
  database: CloudDatabase;
  /** Test hook for deterministic WorkOS callback results. */
  authenticateWorkOsCode?: (code: string, request: Request) => Promise<WorkOsSessionIdentity | null>;
  /** Test hook for deterministic token generation. */
  generateToken?: () => string;
}

const DESKTOP_AUTH_CODE_TTL_MS = 5 * 60 * 1000;
const WORKOS_PROVIDER = 'authkit';
/** Marks a state `/web-start` issued; any other state is a desktop's own. */
const WEB_STATE_PREFIX = 'web.';
const WEB_SIGNUP_COOKIE = 'gw_web_signup';
const WEB_SIGNUP_COOKIE_TTL_SECONDS = 60 * 60;

type DesktopAuthProvider = 'google' | 'apple' | 'github' | 'slack' | 'account';
type DesktopAuthIntent = 'signup' | 'signin';
type SignupPlan = 'free' | 'pro' | 'enterprise';

interface WebSignupState {
  nonce: string;
  plan: SignupPlan;
  returnTo?: string;
}

function defaultDesktopScheme(): string {
  return process.env.DESKTOP_AUTH_REDIRECT || 'glasswork://auth/callback';
}

function defaultErrorRedirect(): string {
  return process.env.DESKTOP_AUTH_ERROR_REDIRECT || 'glasswork://auth/error';
}

function generatePlainToken(): string {
  const rand = randomBytes(24).toString('base64url');
  const prefix = process.env.NODE_ENV === 'production' ? 'gw_live_' : 'gw_test_';
  return `${prefix}${rand}`;
}

function hashDesktopAuthCode(code: string): string {
  return createHash('sha256').update(code).digest('hex');
}

function normalizeDesktopAuthProvider(provider: string | undefined): DesktopAuthProvider {
  if (provider === 'google' || provider === 'apple' || provider === 'github' || provider === 'slack') return provider;
  return 'account';
}

function normalizeDesktopAuthIntent(intent: string | undefined): DesktopAuthIntent {
  return intent === 'signin' ? 'signin' : 'signup';
}

function normalizeSignupPlan(plan: string | undefined): SignupPlan {
  if (plan === 'pro' || plan === 'enterprise') return plan;
  return 'free';
}

function buildWorkOsAuthorizationUrl(options: {
  state: string;
  intent: DesktopAuthIntent;
  provider?: DesktopAuthProvider;
  organizationId?: string | null;
  invitationToken?: string | null;
  loginHint?: string | null;
  domainHint?: string | null;
}): string {
  const config = workOsConfig();
  const provider = options.provider ? normalizeDesktopAuthProvider(options.provider) : 'account';
  return getWorkOsClient().userManagement.getAuthorizationUrl({
    clientId: config.clientId,
    redirectUri: config.redirectUri,
    provider: WORKOS_PROVIDER,
    state: options.state,
    screenHint: options.intent === 'signin' ? 'sign-in' : 'sign-up',
    organizationId: options.organizationId || undefined,
    invitationToken: options.invitationToken || undefined,
    loginHint: options.loginHint || undefined,
    domainHint: options.domainHint || undefined,
    providerQueryParams: provider === 'account' ? undefined : { glasswork_provider_hint: provider },
  });
}

function escapeHtml(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/"/g, '&quot;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;');
}

function desktopAuthSuccessHtml(callbackUrl: string): string {
  const escapedCallback = escapeHtml(callbackUrl);
  const serializedCallback = JSON.stringify(callbackUrl);
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>GlassWork authentication successful</title>
  <style>
    :root { color-scheme: dark; }
    body {
      margin: 0;
      min-height: 100vh;
      display: grid;
      place-items: center;
      background: #030711;
      color: #e5eefb;
      font-family: Inter, ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
    }
    main {
      width: min(460px, calc(100vw - 48px));
      border: 1px solid rgba(255,255,255,0.12);
      border-radius: 14px;
      background: rgba(15,23,42,0.72);
      box-shadow: 0 28px 90px rgba(0,0,0,0.55);
      padding: 28px;
      text-align: center;
    }
    .mark {
      width: 44px;
      height: 44px;
      margin: 0 auto 16px;
      border-radius: 999px;
      display: grid;
      place-items: center;
      border: 1px solid rgba(34,197,94,0.45);
      background: rgba(34,197,94,0.14);
      color: #22c55e;
      font-weight: 800;
    }
    h1 { margin: 0; font-size: 22px; line-height: 1.2; }
    p { margin: 12px 0 0; color: #aab7cc; line-height: 1.55; }
    a {
      margin-top: 20px;
      display: inline-flex;
      align-items: center;
      justify-content: center;
      min-height: 38px;
      padding: 0 14px;
      border-radius: 8px;
      border: 1px solid rgba(56,189,248,0.45);
      color: #dff6ff;
      text-decoration: none;
      background: rgba(14,165,233,0.14);
      font-weight: 650;
    }
  </style>
</head>
<body>
  <main>
    <div class="mark">✓</div>
    <h1>Authentication successful</h1>
    <p>GlassWork has been authenticated. You can safely return to GlassWork.</p>
    <a id="open-glasswork" href="${escapedCallback}">Return to GlassWork</a>
  </main>
  <script>
    const callbackUrl = ${serializedCallback};
    window.location.href = callbackUrl;
    window.setTimeout(() => {
      try { window.close(); } catch (_) {}
    }, 600);
  </script>
</body>
</html>`;
}

async function defaultAuthenticateWorkOsCode(
  code: string,
  request: Request
): Promise<WorkOsSessionIdentity | null> {
  if (!workOsConfigured()) return null;
  const config = workOsConfig();
  const response = await getWorkOsClient().userManagement.authenticateWithCode({
    clientId: config.clientId,
    code,
    ipAddress: request.headers.get('x-forwarded-for')?.split(',')[0]?.trim(),
    userAgent: request.headers.get('user-agent') || undefined,
  });
  return normalizeAuthentication(response);
}

/** Keyed by the WorkOS API key, which only the server holds; rotating it
 *  only fails sign-ups in progress. */
function signWebState(payload: string): string {
  return createHmac('sha256', workOsConfig().apiKey).update(`web-signup-state:${payload}`).digest('base64url');
}

function sameSecret(left: string, right: string): boolean {
  const [a, b] = [Buffer.from(left), Buffer.from(right)];
  return a.length === b.length && timingSafeEqual(a, b);
}

/** `web.<payload>.<signature>`. */
function encodeWebSignupState(state: WebSignupState): string {
  const payload = Buffer.from(JSON.stringify(state), 'utf8').toString('base64url');
  return `${WEB_STATE_PREFIX}${payload}.${signWebState(payload)}`;
}

/** The state `/web-start` signed, if the browser presenting it is the one it
 *  was issued to: `nonce` is that browser's sign-up cookie. */
function decodeWebSignupState(state: string, nonce: string | undefined): WebSignupState | null {
  if (!workOsConfigured() || !nonce) return null;
  const [payload, signature, ...rest] = state.slice(WEB_STATE_PREFIX.length).split('.');
  if (!payload || !signature || rest.length > 0 || !sameSecret(signature, signWebState(payload))) return null;
  const parsed = JSON.parse(Buffer.from(payload, 'base64url').toString('utf8')) as WebSignupState;
  return sameSecret(parsed.nonce, nonce) ? parsed : null;
}

function safeReturnTo(raw: string | null | undefined): string | undefined {
  if (!raw) return undefined;
  const webUrl = workOsConfigured() ? workOsConfig().webUrl : 'https://www.glasswork.app';
  try {
    const parsed = new URL(raw, webUrl);
    const allowed = new URL(webUrl);
    if (parsed.origin !== allowed.origin) return undefined;
    return parsed.toString();
  } catch {
    return undefined;
  }
}

function postSignupRedirect(state: WebSignupState, identity: WorkOsSessionIdentity): string {
  const returnTo = safeReturnTo(state.returnTo);
  if (returnTo) return returnTo;
  const config = workOsConfig();
  if (state.plan === 'pro') {
    const checkoutUrl = process.env.WORKOS_PRO_CHECKOUT_URL || process.env.STRIPE_PRO_CHECKOUT_URL;
    if (checkoutUrl) {
      const url = new URL(checkoutUrl);
      url.searchParams.set('client_reference_id', identity.user.id);
      url.searchParams.set('prefilled_email', identity.user.email);
      return url.toString();
    }
  }
  if (state.plan === 'enterprise') {
    return `${config.webUrl}/pricing?signup=enterprise`;
  }
  return `${config.webUrl}/pricing?signup=complete`;
}

export function createDesktopAuthRoutes(deps: DesktopAuthDeps): Hono {
  const app = new Hono();
  const authenticate = deps.authenticateWorkOsCode ?? defaultAuthenticateWorkOsCode;
  const generate = deps.generateToken ?? generatePlainToken;

  // Abuse guardrails: sign-in starts and token exchanges are the account
  // (and free-credit) creation surface, so both are IP rate-limited.
  // Generous enough for a shared office NAT; tight enough to make
  // scripted mass-signup expensive from one address.
  app.use('/desktop-start', ipRateLimit({ max: 30, windowMs: 10 * 60_000 }));
  app.use('/web-start', ipRateLimit({ max: 30, windowMs: 10 * 60_000 }));
  app.use('/desktop-token', ipRateLimit({ max: 20, windowMs: 10 * 60_000 }));

  async function createDesktopAuthCode(userId: string, state: string): Promise<string> {
    const code = randomBytes(32).toString('base64url');
    await deps.database.deleteExpiredDesktopAuthCodes();
    await deps.database.createDesktopAuthCode({
      codeHash: hashDesktopAuthCode(code),
      userId,
      state,
      expiresAt: new Date(Date.now() + DESKTOP_AUTH_CODE_TTL_MS),
    });
    return code;
  }

  app.get('/desktop-start', (c) => {
    if (!workOsConfigured()) {
      return c.json(
        {
          error: {
            message: 'GlassWork sign-in is not yet configured. Set WORKOS_API_KEY and WORKOS_CLIENT_ID.',
          },
        },
        503
      );
    }
    const state = c.req.query('state') || randomBytes(16).toString('hex');
    const target = buildWorkOsAuthorizationUrl({
      state,
      provider: normalizeDesktopAuthProvider(c.req.query('provider')),
      intent: normalizeDesktopAuthIntent(c.req.query('intent')),
      organizationId: c.req.query('organizationId'),
      invitationToken: c.req.query('invitationToken'),
      loginHint: c.req.query('loginHint'),
      domainHint: c.req.query('domainHint'),
    });
    return c.redirect(target);
  });

  app.get('/web-start', (c) => {
    if (!workOsConfigured()) {
      return c.json(
        {
          error: {
            message: 'GlassWork sign-up is not yet configured. Set WORKOS_API_KEY and WORKOS_CLIENT_ID.',
          },
        },
        503
      );
    }
    const plan = normalizeSignupPlan(c.req.query('plan'));
    const nonce = randomBytes(16).toString('hex');
    const state = encodeWebSignupState({ nonce, plan, returnTo: safeReturnTo(c.req.query('returnTo')) });
    // Lax: WorkOS sends the browser back by a top-level GET.
    setCookie(c, WEB_SIGNUP_COOKIE, nonce, {
      path: '/auth/workos/callback',
      httpOnly: true,
      sameSite: 'Lax',
      secure: apiBaseUrl().startsWith('https:'),
      maxAge: WEB_SIGNUP_COOKIE_TTL_SECONDS,
    });
    const target = buildWorkOsAuthorizationUrl({
      state,
      intent: 'signup',
      organizationId: c.req.query('organizationId'),
      invitationToken: c.req.query('invitationToken'),
      loginHint: c.req.query('email'),
      domainHint: c.req.query('domain'),
    });
    return c.redirect(target);
  });

  app.get('/workos/callback', async (c) => {
    const code = c.req.query('code') || '';
    const state = c.req.query('state') || '';
    if (!code) {
      return c.redirect(`${defaultErrorRedirect()}?state=${encodeURIComponent(state)}&reason=no_code`);
    }

    // Checked before the code is used, so a state this browser was not given
    // signs nobody up.
    const isWeb = state.startsWith(WEB_STATE_PREFIX);
    const webState = isWeb ? decodeWebSignupState(state, getCookie(c, WEB_SIGNUP_COOKIE)) : null;
    if (isWeb) deleteCookie(c, WEB_SIGNUP_COOKIE, { path: '/auth/workos/callback' });
    if (isWeb && !webState) {
      const webUrl = workOsConfigured() ? workOsConfig().webUrl : 'https://www.glasswork.app';
      return c.redirect(`${webUrl}/pricing?signup=expired`);
    }

    const identity = await authenticate(code, c.req.raw).catch(() => null);
    if (!identity) {
      return c.redirect(`${defaultErrorRedirect()}?state=${encodeURIComponent(state)}&reason=invalid_code`);
    }

    // Gate the wallet grant on a verified email: never create a user (and
    // therefore never provision a GlassRouter wallet or mint the grant) for an
    // unverified address. With email verification enabled in WorkOS this is
    // belt-and-suspenders; it also stops fake-email grant-farming if that
    // setting is ever misconfigured.
    if (!identity.user.emailVerified) {
      return c.redirect(`${defaultErrorRedirect()}?state=${encodeURIComponent(state)}&reason=email_not_verified`);
    }

    let user: { id: string; email: string };
    try {
      user = await syncWorkOsIdentity(deps.database, identity);
      // Abuse signal: which IP signed this account in (best-effort).
      await deps.database
        .recordAuthEvent({
          kind: 'signin',
          email: identity.user.email,
          ip: clientIp(c),
          userAgent: c.req.header('user-agent') ?? null,
        })
        .catch(() => undefined);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      return c.redirect(
        `${defaultErrorRedirect()}?state=${encodeURIComponent(state)}&reason=user_sync_failed&detail=${encodeURIComponent(message)}`
      );
    }

    if (webState) {
      return c.redirect(postSignupRedirect(webState, identity));
    }

    let desktopCode: string;
    try {
      desktopCode = await createDesktopAuthCode(user.id, state);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      return c.redirect(
        `${defaultErrorRedirect()}?state=${encodeURIComponent(state)}&reason=code_failed&detail=${encodeURIComponent(message)}`
      );
    }

    const target = new URL(defaultDesktopScheme());
    target.searchParams.set('code', desktopCode);
    if (state) target.searchParams.set('state', state);
    return c.html(desktopAuthSuccessHtml(target.toString()));
  });

  app.get('/desktop-complete', (c) => {
    const query = c.req.url.includes('?') ? c.req.url.slice(c.req.url.indexOf('?')) : '';
    return c.redirect(`${apiBaseUrl()}/auth/workos/callback${query}`);
  });

  app.options('/desktop-token', (c) => {
    c.header('access-control-allow-origin', '*');
    c.header('access-control-allow-methods', 'POST, OPTIONS');
    c.header('access-control-allow-headers', 'content-type');
    return c.body(null, 204);
  });

  app.post('/desktop-token', async (c) => {
    c.header('access-control-allow-origin', '*');
    let body: { code?: unknown; state?: unknown };
    try {
      body = await c.req.json();
    } catch {
      return c.json({ error: { message: 'Invalid JSON body.' } }, 400);
    }

    const code = typeof body.code === 'string' ? body.code : '';
    const state = typeof body.state === 'string' ? body.state : '';
    const deviceId =
      typeof (body as { deviceId?: unknown }).deviceId === 'string'
        ? ((body as { deviceId?: string }).deviceId ?? '').slice(0, 64)
        : null;
    if (!code) {
      return c.json({ error: { message: 'Missing desktop auth code.' } }, 400);
    }

    // Only the sign-in that asked for this code can use it up; one that
    // presents another state leaves it for the desktop it belongs to.
    const userId = await deps.database.consumeDesktopAuthCode(hashDesktopAuthCode(code), state);
    if (!userId) {
      return c.json({ error: { message: 'Desktop auth code expired, was already used, or belongs to another sign-in.' } }, 400);
    }
    // Minted here, not before the redirect, so an abandoned sign-in leaves no
    // live token and the plaintext is never stored.
    const token = generate();
    await deps.database.createApiToken({ userId, tokenHash: hashApiToken(token), label: 'Desktop' });

    // Abuse signal, not auth: which IP/device completed this exchange.
    // Best-effort — bookkeeping must never block a valid sign-in.
    await deps.database
      .recordAuthEvent({
        kind: 'token_exchange',
        ip: clientIp(c),
        deviceId,
        userAgent: c.req.header('user-agent') ?? null,
      })
      .catch(() => undefined);

    return c.json({ token });
  });

  return app;
}

// One human must map to one GlassWork user (and one GlassRouter wallet/grant).
// This upsert keys on the WorkOS user id, so dedup depends on WorkOS **Account
// Linking** being enabled in the dashboard: it returns the same user id when the
// same verified email signs in through different connections (Google, email,
// GitHub). Without it, one person signing in two ways would create two wallets
// and two grants. See README "WorkOS identity dedup".
async function syncWorkOsIdentity(
  database: CloudDatabase,
  identity: WorkOsSessionIdentity
): Promise<{ id: string; email: string }> {
  const user = await database.upsertIdentityUser({
    provider: 'workos',
    identityId: identity.user.id,
    email: identity.user.email,
    name: identity.user.name,
    plan: identity.organizationId ? 'free' : identity.plan,
    planSource: 'workos',
    lastSignedInAt: new Date(),
  });

  if (!identity.organizationId) return user;

  const workos = getWorkOsClient();
  const organization = await workos.organizations
    .getOrganization(identity.organizationId)
    .catch(() => null);
  const orgPlan = planFromEntitlements(identity.entitlements);
  await database.upsertOrganization({
    workosOrganizationId: identity.organizationId,
    name: organization?.name || 'GlassWork organization',
    plan: orgPlan,
    planSource: 'workos',
    stripeCustomerId: organization?.stripeCustomerId ?? null,
    domains: organization ? organizationDomains(organization) : [],
    metadata: organization?.metadata ?? {},
  });
  await database.setOrganizationEntitlements(identity.organizationId, identity.entitlements);

  const membership = await workos.userManagement
    .listOrganizationMemberships({
      userId: identity.user.id,
      organizationId: identity.organizationId,
      limit: 1,
    })
    .then((memberships) => memberships.data[0] ?? null)
    .catch(() => null);
  const roles = membership ? membershipRoles(membership) : rolesFromClaims(identity.claims);
  await database.upsertOrganizationMembership({
    workosMembershipId: membership?.id || `session:${identity.user.id}:${identity.organizationId}`,
    workosUserId: identity.user.id,
    workosOrganizationId: identity.organizationId,
    status: membership?.status || 'active',
    role: roles[0] ?? null,
    roles,
    directoryManaged: membership?.directoryManaged ?? false,
  });

  return user;
}
