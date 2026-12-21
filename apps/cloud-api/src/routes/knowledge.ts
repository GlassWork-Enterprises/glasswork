import { randomUUID } from 'node:crypto';
import { Hono } from 'hono';
import { z } from 'zod';
import { createCloudAuthMiddleware, type AppVariables } from '../auth.js';
import type { CloudDatabase } from '../db/client.js';
import {
  connectorPersistenceConfigured,
  connectorProviders,
  consumeConnectorAuthRequest,
  createConnectorAuthRequest,
  getConnectorAccountSecret,
  listConnectorAccounts,
  saveConnectorAccount,
  type ConnectorAccount,
  type ConnectorProvider,
} from '../knowledge/connectors.js';
import {
  checkKnowledgeReadiness,
  cloudErrorStatus,
  createEmbeddings,
  errorMessage,
} from '../knowledge/openai.js';
import {
  importRemoteFile,
  listRemoteFiles,
  type RemoteImportResult,
} from '../knowledge/remoteFiles.js';

interface OAuthProviderConfig {
  clientId: string;
  clientSecret: string;
  authorizeUrl: string;
  tokenUrl: string;
  scopes: string[];
}

const captureSchema = z.object({
  projectId: z.string().min(1),
  type: z.enum(['file', 'text', 'url', 'note']).default('text'),
  title: z.string().optional(),
  text: z.string().optional(),
  url: z.string().url().optional(),
});

const connectorStartSchema = z.object({
  provider: z.enum(connectorProviders),
  projectId: z.string().min(1),
  redirectUri: z.string().url(),
});

const analyzeSchema = z.object({
  projectId: z.string().min(1),
  query: z.string().default('What do these sources say?'),
  mode: z.enum(['ask', 'analyze', 'generate', 'monitor']).default('ask'),
});

const embedSchema = z.object({
  model: z.string().trim().min(1).default('text-embedding-3-small'),
  input: z.array(z.string().trim().min(1)).min(1).max(48),
});

const readinessSchema = z.object({
  checkOpenAI: z.boolean().default(false),
});

const connectorFilesSchema = z.object({
  projectId: z.string().min(1),
  accountId: z.string().min(1),
});

const connectorImportSchema = z.object({
  projectId: z.string().min(1),
  accountId: z.string().min(1),
  itemId: z.string().min(1),
  title: z.string().optional(),
  mimeType: z.string().optional(),
});

interface KnowledgeRoutesDeps {
  database: CloudDatabase;
}

export function createKnowledgeRoutes(deps: KnowledgeRoutesDeps): Hono<{ Variables: AppVariables }> {
  const app = new Hono<{ Variables: AppVariables }>();
  const auth = createCloudAuthMiddleware(deps.database);

  app.get('/session', (c) =>
    c.json({
      signedIn: false,
      provider: 'supabase',
      mode: 'desktop_optional',
    })
  );

  app.get('/workspace', (c) =>
    c.json({
      projectId: c.req.query('projectId') ?? null,
      sources: [],
      citations: [],
      claims: [],
      pages: [],
      memoDrafts: [],
      connectors: [
        { id: 'google-drive', provider: 'google_drive', name: 'Google Drive', status: 'not_configured' },
        { id: 'dropbox', provider: 'dropbox', name: 'Dropbox', status: 'not_configured' },
        { id: 'sharepoint', provider: 'sharepoint', name: 'SharePoint', status: 'not_configured' },
      ],
    })
  );

  app.post('/embed', auth, async (c) => {
    const body = embedSchema.parse(await c.req.json().catch(() => ({})));
    try {
      return c.json(await createEmbeddings(body.model, body.input));
    } catch (error) {
      return c.json({ error: { message: errorMessage(error) } }, cloudErrorStatus(error));
    }
  });

  app.post('/readiness', auth, async (c) => {
    const body = readinessSchema.parse(await c.req.json().catch(() => ({})));
    return c.json(await checkKnowledgeReadiness(body.checkOpenAI));
  });

  app.post('/upload', async (c) => {
    const body = await c.req.parseBody();
    return c.json({
      message: 'Hosted Grounded Research upload endpoint is scaffolded. Desktop local ingestion is active.',
      fileName: typeof body.file === 'object' && 'name' in body.file ? body.file.name : null,
    });
  });

  app.post('/capture', async (c) => {
    const body = captureSchema.parse(await c.req.json().catch(() => ({})));
    return c.json({
      message: 'Hosted Grounded Research capture endpoint is scaffolded.',
      capture: body,
    });
  });

  app.post('/analyze', async (c) => {
    const body = analyzeSchema.parse(await c.req.json().catch(() => ({})));
    return c.json({
      query: body.query,
      mode: body.mode,
      answer: 'Hosted analysis is scaffolded. Use Grounded Research mode in Workroom for local grounded analysis.',
      citations: [],
      claims: [],
      unsupported: true,
    });
  });

  app.post('/search', async (c) => {
    const body = z
      .object({ projectId: z.string().min(1), query: z.string().default('') })
      .parse(await c.req.json().catch(() => ({})));
    return c.json({ projectId: body.projectId, query: body.query, results: [] });
  });

  app.post('/memo', async (c) => {
    const body = analyzeSchema.parse(await c.req.json().catch(() => ({})));
    return c.json({
      id: `hosted_memo_${Date.now()}`,
      projectId: body.projectId,
      title: 'Hosted memo scaffold',
      body: 'Hosted memo generation is scaffolded for the alpha cloud API.',
      citationIds: [],
    });
  });

  app.post('/pages', async (c) => {
    const body = z
      .object({
        projectId: z.string().min(1),
        pageId: z.string().optional(),
        title: z.string().default('Untitled page'),
        body: z.string().default(''),
      })
      .parse(await c.req.json().catch(() => ({})));
    return c.json({ ...body, status: 'draft' });
  });

  app.get('/connectors', auth, async (c) => {
    const user = c.get('user');
    const projectId = c.req.query('projectId');
    let accounts: ConnectorAccount[] = [];

    if (projectId && connectorPersistenceConfigured()) {
      try {
        accounts = await listConnectorAccounts(projectId, user.id);
      } catch (error) {
        console.warn('Failed to list Grounded Research connector accounts', error);
      }
    }

    return c.json({
      connectors: [
        connectorSummary('google_drive'),
        connectorSummary('dropbox'),
        connectorSummary('box'),
        connectorSummary('sharepoint'),
      ],
      accounts,
      persistence: connectorPersistenceConfigured() ? 'enabled' : 'not_configured',
    });
  });

  app.get('/connectors/files', auth, async (c) => {
    const user = c.get('user');
    const query = connectorFilesSchema.parse({
      projectId: c.req.query('projectId'),
      accountId: c.req.query('accountId'),
    });
    const account = await getConnectorAccountSecret(query.accountId, query.projectId, user.id);
    if (!account) {
      return c.json({ message: 'Connector account not found for this project.' }, 404);
    }

    const files = await listRemoteFiles(account.provider, account.accessToken);
    return c.json({ accountId: account.id, provider: account.provider, files });
  });

  app.post('/connectors/import', auth, async (c) => {
    const user = c.get('user');
    const body = connectorImportSchema.parse(await c.req.json().catch(() => ({})));
    const account = await getConnectorAccountSecret(body.accountId, body.projectId, user.id);
    if (!account) {
      return c.json({ message: 'Connector account not found for this project.' }, 404);
    }

    let imported: RemoteImportResult;
    try {
      imported = await importRemoteFile(account.provider, account.accessToken, {
        id: body.itemId,
        title: body.title,
        mimeType: body.mimeType,
      });
    } catch (error) {
      return c.json(
        {
          message: error instanceof Error ? error.message : String(error),
          extractionStatus: 'failed',
        },
        422
      );
    }
    return c.json({
      projectId: body.projectId,
      accountId: account.id,
      provider: account.provider,
      ...imported,
    });
  });

  app.post('/connectors/start', auth, async (c) => {
    const user = c.get('user');
    const body = connectorStartSchema.parse(await c.req.json().catch(() => ({})));
    const config = configForProvider(body.provider);

    if (!config) {
      return c.json(
        {
          message: `${connectorLabel(body.provider)} OAuth is not configured on this server.`,
          provider: body.provider,
          configured: false,
        },
        400
      );
    }

    const state = Buffer.from(
      JSON.stringify({
        provider: body.provider,
        projectId: body.projectId,
        nonce: randomUUID(),
      })
    ).toString('base64url');

    try {
      await createConnectorAuthRequest({
        state,
        userId: user.id,
        provider: body.provider,
        projectId: body.projectId,
        redirectUri: body.redirectUri,
      });
    } catch (error) {
      return c.json(
        {
          message: 'Grounded Research connector persistence is not configured on this server.',
          detail: error instanceof Error ? error.message : String(error),
        },
        503
      );
    }

    return c.json({
      provider: body.provider,
      authorizationUrl: buildAuthorizeUrl(body.provider, config, body.redirectUri, state),
      state,
    });
  });

  app.get('/connectors/callback', async (c) => {
    const code = c.req.query('code');
    const state = c.req.query('state');
    const providerHint = c.req.query('provider') as ConnectorProvider | undefined;
    const provider = providerHint && connectorProviders.includes(providerHint) ? providerHint : undefined;
    const oauthError = c.req.query('error');

    if (oauthError) {
      return c.redirect(connectorDeepLink({ status: 'error', provider, message: oauthError }));
    }

    if (!code || !state) {
      return c.json({ message: 'Connector callback is missing code or state.' }, 400);
    }

    const request = await consumeConnectorAuthRequest(state).catch((error) => {
      console.warn('Failed to consume Grounded Research connector state', error);
      return null;
    });

    if (!request) {
      return c.redirect(connectorDeepLink({ status: 'error', provider, message: 'expired_state' }));
    }

    const config = configForProvider(request.provider);
    if (!config) {
      return c.redirect(
        connectorDeepLink({
          status: 'error',
          provider: request.provider,
          projectId: request.projectId,
          message: 'provider_not_configured',
        })
      );
    }

    try {
      const token = await exchangeConnectorCode(request.provider, config, request.redirectUri, code);
      const profile = await fetchConnectorProfile(request.provider, token.accessToken);
      await saveConnectorAccount({
        userId: request.userId,
        projectId: request.projectId,
        provider: request.provider,
        externalAccountId: profile.externalAccountId,
        accountLabel: profile.accountLabel,
        accessToken: token.accessToken,
        refreshToken: token.refreshToken,
        scopes: token.scopes.length > 0 ? token.scopes : config.scopes,
        expiresAt: token.expiresAt,
      });

      return c.redirect(
        connectorDeepLink({
          status: 'connected',
          provider: request.provider,
          projectId: request.projectId,
        })
      );
    } catch (error) {
      console.warn('Grounded Research connector callback failed', error);
      return c.redirect(
        connectorDeepLink({
          status: 'error',
          provider: request.provider,
          projectId: request.projectId,
          message: error instanceof Error ? error.message : 'connector_callback_failed',
        })
      );
    }
  });

  app.post('/exports', async (c) => {
    const body = z
      .object({
        format: z.enum(['markdown', 'json', 'html', 'email']).default('markdown'),
        content: z.string().default(''),
      })
      .parse(await c.req.json().catch(() => ({})));
    return c.json({ format: body.format, content: body.content });
  });

  return app;
}

function connectorSummary(provider: ConnectorProvider) {
  return {
    id: provider,
    provider,
    name: connectorLabel(provider),
    status: configForProvider(provider) ? 'ready' : 'not_configured',
    scopes: configForProvider(provider)?.scopes ?? [],
  };
}

function connectorLabel(provider: ConnectorProvider): string {
  if (provider === 'google_drive') return 'Google Drive';
  if (provider === 'dropbox') return 'Dropbox';
  if (provider === 'box') return 'Box';
  return 'SharePoint';
}

function configForProvider(provider: ConnectorProvider): OAuthProviderConfig | null {
  if (provider === 'google_drive') {
    return oauthConfig({
      clientId: process.env.GOOGLE_CONNECTOR_CLIENT_ID,
      clientSecret: process.env.GOOGLE_CONNECTOR_CLIENT_SECRET,
      authorizeUrl: 'https://accounts.google.com/o/oauth2/v2/auth',
      tokenUrl: 'https://oauth2.googleapis.com/token',
      scopes: ['https://www.googleapis.com/auth/drive.readonly'],
    });
  }

  if (provider === 'dropbox') {
    return oauthConfig({
      clientId: process.env.DROPBOX_CONNECTOR_CLIENT_ID,
      clientSecret: process.env.DROPBOX_CONNECTOR_CLIENT_SECRET,
      authorizeUrl: 'https://www.dropbox.com/oauth2/authorize',
      tokenUrl: 'https://api.dropboxapi.com/oauth2/token',
      scopes: ['files.metadata.read', 'files.content.read'],
    });
  }

  if (provider === 'box') {
    return oauthConfig({
      clientId: process.env.BOX_CONNECTOR_CLIENT_ID,
      clientSecret: process.env.BOX_CONNECTOR_CLIENT_SECRET,
      authorizeUrl: 'https://account.box.com/api/oauth2/authorize',
      tokenUrl: 'https://api.box.com/oauth2/token',
      scopes: [],
    });
  }

  return oauthConfig({
    clientId: process.env.MICROSOFT_CONNECTOR_CLIENT_ID,
    clientSecret: process.env.MICROSOFT_CONNECTOR_CLIENT_SECRET,
    authorizeUrl: `https://login.microsoftonline.com/${process.env.MICROSOFT_CONNECTOR_TENANT_ID ?? 'common'}/oauth2/v2.0/authorize`,
    tokenUrl: `https://login.microsoftonline.com/${process.env.MICROSOFT_CONNECTOR_TENANT_ID ?? 'common'}/oauth2/v2.0/token`,
    scopes: ['offline_access', 'Files.Read.All', 'Sites.Read.All', 'User.Read'],
  });
}

function oauthConfig(input: Omit<OAuthProviderConfig, 'clientId' | 'clientSecret'> & {
  clientId?: string;
  clientSecret?: string;
}): OAuthProviderConfig | null {
  if (!input.clientId || !input.clientSecret) {
    return null;
  }
  return {
    clientId: input.clientId,
    clientSecret: input.clientSecret,
    authorizeUrl: input.authorizeUrl,
    tokenUrl: input.tokenUrl,
    scopes: input.scopes,
  };
}

function buildAuthorizeUrl(provider: ConnectorProvider, config: OAuthProviderConfig, redirectUri: string, state: string): string {
  const url = new URL(config.authorizeUrl);
  url.searchParams.set('client_id', config.clientId);
  url.searchParams.set('redirect_uri', redirectUri);
  url.searchParams.set('response_type', 'code');
  url.searchParams.set('state', state);

  if (provider === 'dropbox') {
    url.searchParams.set('token_access_type', 'offline');
    url.searchParams.set('scope', config.scopes.join(' '));
  } else if (provider === 'sharepoint') {
    url.searchParams.set('response_mode', 'query');
    url.searchParams.set('scope', config.scopes.join(' '));
  } else if (provider !== 'box') {
    url.searchParams.set('access_type', 'offline');
    url.searchParams.set('include_granted_scopes', 'true');
    url.searchParams.set('scope', config.scopes.join(' '));
  }

  return url.toString();
}

interface ConnectorToken {
  accessToken: string;
  refreshToken: string | null;
  scopes: string[];
  expiresAt: Date | null;
}

async function exchangeConnectorCode(
  provider: ConnectorProvider,
  config: OAuthProviderConfig,
  redirectUri: string,
  code: string
): Promise<ConnectorToken> {
  const params = new URLSearchParams({
    client_id: config.clientId,
    client_secret: config.clientSecret,
    code,
    redirect_uri: redirectUri,
    grant_type: 'authorization_code',
  });

  const response = await fetch(config.tokenUrl, {
    method: 'POST',
    headers: { 'content-type': 'application/x-www-form-urlencoded' },
    body: params,
  });

  if (!response.ok) {
    const text = await response.text().catch(() => '');
    throw new Error(`${connectorLabel(provider)} token exchange failed: ${response.status} ${text.slice(0, 160)}`);
  }

  const body = (await response.json()) as {
    access_token?: string;
    refresh_token?: string;
    expires_in?: number;
    scope?: string;
  };

  if (!body.access_token) {
    throw new Error(`${connectorLabel(provider)} token response did not include an access token.`);
  }

  return {
    accessToken: body.access_token,
    refreshToken: body.refresh_token ?? null,
    scopes: body.scope?.split(/\s+/).filter(Boolean) ?? [],
    expiresAt: body.expires_in ? new Date(Date.now() + body.expires_in * 1000) : null,
  };
}

async function fetchConnectorProfile(
  provider: ConnectorProvider,
  accessToken: string
): Promise<{ externalAccountId: string; accountLabel: string }> {
  if (provider === 'google_drive') {
    const body = await fetchJson<{ user?: { permissionId?: string; emailAddress?: string; displayName?: string } }>(
      'https://www.googleapis.com/drive/v3/about?fields=user',
      accessToken
    );
    const user = body.user ?? {};
    return {
      externalAccountId: user.permissionId ?? user.emailAddress ?? 'google-drive-account',
      accountLabel: user.emailAddress ?? user.displayName ?? 'Google Drive account',
    };
  }

  if (provider === 'dropbox') {
    const body = await fetchJson<{
      account_id?: string;
      email?: string;
      name?: { display_name?: string };
    }>('https://api.dropboxapi.com/2/users/get_current_account', accessToken, 'POST');
    return {
      externalAccountId: body.account_id ?? body.email ?? 'dropbox-account',
      accountLabel: body.email ?? body.name?.display_name ?? 'Dropbox account',
    };
  }

  if (provider === 'box') {
    const body = await fetchJson<{ id?: string; login?: string; name?: string }>(
      'https://api.box.com/2.0/users/me',
      accessToken
    );
    return {
      externalAccountId: body.id ?? body.login ?? 'box-account',
      accountLabel: body.login ?? body.name ?? 'Box account',
    };
  }

  const body = await fetchJson<{ id?: string; mail?: string; userPrincipalName?: string; displayName?: string }>(
    'https://graph.microsoft.com/v1.0/me',
    accessToken
  );
  return {
    externalAccountId: body.id ?? body.mail ?? body.userPrincipalName ?? 'sharepoint-account',
    accountLabel: body.mail ?? body.userPrincipalName ?? body.displayName ?? 'SharePoint account',
  };
}

async function fetchJson<T>(
  url: string,
  accessToken: string,
  method: 'GET' | 'POST' = 'GET',
  body?: unknown
): Promise<T> {
  const response = await fetch(url, {
    method,
    headers: {
      authorization: `Bearer ${accessToken}`,
      ...(body ? { 'content-type': 'application/json' } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
  });
  if (!response.ok) {
    const text = await response.text().catch(() => '');
    throw new Error(`Connector profile request failed: ${response.status} ${text.slice(0, 160)}`);
  }
  return (await response.json()) as T;
}

function connectorDeepLink(input: {
  status: 'connected' | 'error';
  provider?: ConnectorProvider;
  projectId?: string;
  message?: string;
}): string {
  const url = new URL('glasswork://knowledge/connectors/callback');
  url.searchParams.set('status', input.status);
  if (input.provider) url.searchParams.set('provider', input.provider);
  if (input.projectId) url.searchParams.set('projectId', input.projectId);
  if (input.message) url.searchParams.set('message', input.message.slice(0, 200));
  return url.toString();
}
