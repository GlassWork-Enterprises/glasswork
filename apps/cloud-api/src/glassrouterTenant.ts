import { randomUUID } from 'node:crypto';

export const GLASSROUTER_TENANT = 'glasswork';

export function glassRouterBaseUrl(): string {
  const base = process.env.GLASSROUTER_BASE_URL || 'http://localhost:8787/v1';
  return base.replace(/\/$/, '');
}

export function glassRouterServiceKey(): string {
  const key = process.env.GLASSROUTER_TENANT_SERVICE_KEY;
  if (!key) {
    throw new Error('GLASSROUTER_TENANT_SERVICE_KEY is not configured.');
  }
  return key;
}

/**
 * Fail fast at startup if GlassRouter — the only gateway — is not configured.
 * Without this, a missing service key would surface only on the first model
 * call as a 500, long after a bad deploy went live. Skipped in test.
 */
export function assertGlassRouterConfigured(): void {
  if (process.env.NODE_ENV === 'test') {
    return;
  }
  if (!process.env.GLASSROUTER_TENANT_SERVICE_KEY) {
    throw new Error(
      'GLASSROUTER_TENANT_SERVICE_KEY is required: GlassRouter is the only model gateway. ' +
        'Set it to the GlassWork tenant service key before starting the service.'
    );
  }
}

export function glassRouterV1BaseUrl(): string {
  const base = glassRouterBaseUrl();
  return base.endsWith('/v1') ? base : `${base}/v1`;
}

export function createGlassWorkRequestId(): string {
  return `gw_req_${randomUUID()}`;
}
