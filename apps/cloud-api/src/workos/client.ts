import { WorkOS } from '@workos-inc/node';

export interface WorkOsConfig {
  apiKey: string;
  clientId: string;
  redirectUri: string;
  appUrl: string;
  webUrl: string;
}

let cachedClient: WorkOS | null = null;

export function workOsConfigured(): boolean {
  return Boolean(process.env.WORKOS_API_KEY && process.env.WORKOS_CLIENT_ID);
}

export function workOsConfig(): WorkOsConfig {
  const apiKey = process.env.WORKOS_API_KEY;
  const clientId = process.env.WORKOS_CLIENT_ID;
  if (!apiKey || !clientId) {
    throw new Error('WORKOS_API_KEY and WORKOS_CLIENT_ID are required.');
  }

  return {
    apiKey,
    clientId,
    redirectUri: process.env.WORKOS_REDIRECT_URI || `${apiBaseUrl()}/auth/workos/callback`,
    appUrl: apiBaseUrl(),
    webUrl: (process.env.GLASSWORK_WEB_URL || 'https://www.glasswork.app').replace(/\/$/, ''),
  };
}

export function getWorkOsClient(): WorkOS {
  if (!cachedClient) {
    cachedClient = new WorkOS(workOsConfig().apiKey);
  }
  return cachedClient;
}

export function apiBaseUrl(): string {
  return (process.env.APP_URL || 'https://api.glasswork.app').replace(/\/$/, '');
}
