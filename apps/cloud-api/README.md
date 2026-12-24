# GlassWork Account Service

Hosted API for GlassWork account features, connector token storage, Grounded Research account-backed workflows, and the managed-model gateway broker.

The desktop app does not need this service. The first public release is BYOK and local models only: it hides account sign-in and offers no managed model access or credits.

## Stack

- TypeScript on Node 22.11+
- Hono HTTP framework
- Postgres-compatible database URL
- Railway deployment
- OpenAI for Grounded Research embedding/extraction helpers when configured
- WorkOS AuthKit for account auth, organizations, SSO, Directory Sync, and plan entitlements
- GlassRouter gateway for routed `/v1/chat/completions` traffic

## Local Development

```bash
cd apps/cloud-api
corepack pnpm install
cp .env.example .env
corepack pnpm db:migrate
corepack pnpm dev
```

Local health:

```bash
curl http://127.0.0.1:3000/health
curl http://127.0.0.1:3000/ready
```

Production smoke:

```bash
curl https://api.glasswork.app/health
curl https://api.glasswork.app/ready
```

## Required Environment

- `DATABASE_URL`
- `WORKOS_API_KEY`
- `WORKOS_CLIENT_ID`
- `WORKOS_WEBHOOK_SECRET`
- `APP_URL` for the public cloud API origin, e.g. `https://api.glasswork.app`
- `GLASSWORK_WEB_URL` for the public website origin, e.g. `https://www.glasswork.app`
- `GLASSWORK_ENABLE_KNOWLEDGE=true` only to serve the Grounded Research helpers under `/knowledge`. No client calls them; embeddings spend the server's OpenAI key
- `OPENAI_API_KEY` or `KNOWLEDGE_OPENAI_API_KEY` when those helpers are enabled
- `KNOWLEDGE_CONNECTOR_SECRET` before storing connector tokens
- Provider OAuth credentials as connectors become available:
  - `GOOGLE_CONNECTOR_CLIENT_ID`
  - `GOOGLE_CONNECTOR_CLIENT_SECRET`
  - `MICROSOFT_CONNECTOR_CLIENT_ID`
  - `MICROSOFT_CONNECTOR_CLIENT_SECRET`
  - `DROPBOX_CONNECTOR_CLIENT_ID`
  - `DROPBOX_CONNECTOR_CLIENT_SECRET`
  - `BOX_CONNECTOR_CLIENT_ID`
  - `BOX_CONNECTOR_CLIENT_SECRET`

## Managed-Model Gateway Environment

Dormant: the first public release offers no managed model access, and the
desktop never calls these routes. GlassRouter is the only model gateway; the service refuses to start without a
tenant service key (fail-fast, no silent fallback to any shared account).

- `GLASSROUTER_BASE_URL`
- `GLASSROUTER_TENANT_SERVICE_KEY` (required — startup fails if unset)
- `GLASSROUTER_DEFAULT_MODEL` (optional; otherwise `auto` resolves server-side)
- `GLASSWORK_ADMIN_TOKEN` for `/api/admin/analytics/summary`
- `WORKOS_PRO_CHECKOUT_URL` or `STRIPE_PRO_CHECKOUT_URL` when `/auth/web-start?plan=pro` should continue into hosted checkout

WorkOS + Stripe own account plans, organization seats, Enterprise SSO, Directory
Sync, and entitlement claims. GlassRouter owns usage metering, provider
billing reconciliation, and routing for tenant `glasswork`.

## WorkOS identity dedup (one wallet per person)

Dormant with the gateway. One human must map to one GlassWork user, so any
wallet grant mints once.
Two required settings:

1. **Account Linking** — enable it in the WorkOS AuthKit dashboard. WorkOS then
   returns the *same* user id when the same verified email signs in through
   different connections (Google, email, GitHub), so `syncWorkOsIdentity` lands
   on one user instead of minting a second wallet/grant.
2. **Email verification** — enable it in WorkOS. The callback also enforces it in
   code: `/auth/workos/callback` refuses to create a user (and therefore never
   provisions a wallet or grant) unless `identity.user.emailVerified` is true.

Optional hardening (not enabled here): add a canonical-email column (strip
`+tag`, collapse Gmail dots, fold `googlemail`→`gmail`) with a unique index and
link on conflict, to guarantee one wallet per human independent of WorkOS
config. GlassRouter already canonicalizes emails on its self-serve path.
GlassWork sends tenant, customer, request, task, and return-url metadata to
GlassRouter.

Desktop account auth uses the stable browser/deep-link endpoints:

- `GET /auth/desktop-start`
- `GET /auth/workos/callback`
- `POST /auth/desktop-token`

## Checks

```bash
corepack pnpm check
corepack pnpm test
corepack pnpm build
```

## License

This first-party source is licensed under Apache-2.0; see the repository-root `LICENSE` and `LICENSE.APACHE` files.
