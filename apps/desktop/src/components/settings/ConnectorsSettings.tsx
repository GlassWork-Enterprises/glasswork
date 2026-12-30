/**
 * Settings -> Connectors: manage MCP connector servers.
 *
 * A connector gives the agent tools on an external service (email,
 * calendars, repositories) via the Model Context Protocol. The user adds
 * a server (remote URL or local command), optionally with an access
 * token; GlassWork connects, lists its tools, and the agent can then use
 * them with approval. Status is always shown honestly: Connected /
 * Disconnected / Error with the real message.
 *
 * Connectors are global: a connected one is available in every project.
 * Connect turns a connector on and Disconnect turns it off; the choice is
 * stored, so it holds across refreshes and restarts.
 */
import { useCallback, useEffect, useState } from 'react';
import { Cable, ChevronDown, ChevronRight, Plug, PlugZap, Plus, Trash2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { Textarea } from '@/components/ui/textarea';
import { api } from '@/lib/tauri';
import type { McpServerView, McpTransport } from '@/lib/tauri';
import { showError } from '@/lib/toast';
import { cn } from '@/lib/utils';

export function ConnectorsSettings() {
  const [servers, setServers] = useState<McpServerView[]>([]);
  const [loading, setLoading] = useState(true);
  const [adding, setAdding] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      setServers(await api.mcpServersList());
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Connectors', { force: true });
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const withBusy = async (id: string, action: () => Promise<unknown>) => {
    setBusyId(id);
    try {
      await action();
      await refresh();
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Connector', { force: true });
      await refresh();
    } finally {
      setBusyId(null);
    }
  };

  return (
    <div className="space-y-4">
      <div>
        <h3 className="text-lg font-medium">Connectors</h3>
        <p className="mt-1 text-sm text-foreground-secondary">
          Connect external services (email, calendars, repositories) through MCP servers.
          A connected connector works in every project; a disconnected one stays off until
          you connect it again. If a server needs sign-in, a browser opens when you connect.
          Ask-first prompts before every connector call. Auto-apply runs calls the server marks
          read-only and still asks before one that may send or change something.
        </p>
      </div>

      {loading ? (
        <div className="text-xs text-muted-foreground">Loading connectors...</div>
      ) : servers.length === 0 && !adding ? (
        <div className="rounded-md border border-dashed border-border p-4 text-xs leading-5 text-muted-foreground">
          No connectors yet. Add a remote MCP server URL (from a provider or an
          aggregator like Composio) or a local command like{' '}
          <code className="text-foreground">npx -y @modelcontextprotocol/server-github</code>.
        </div>
      ) : (
        <div className="space-y-2">
          {servers.map((server) => (
            <ConnectorCard
              key={server.id}
              server={server}
              busy={busyId === server.id}
              onConnect={() => withBusy(server.id, () => api.mcpServerConnect(server.id))}
              onDisconnect={() => withBusy(server.id, () => api.mcpServerDisconnect(server.id))}
              onDelete={() => withBusy(server.id, () => api.mcpServerDelete(server.id))}
            />
          ))}
        </div>
      )}

      {adding ? (
        <AddConnectorForm
          onDone={async (saved) => {
            setAdding(false);
            if (saved) await refresh();
          }}
        />
      ) : (
        <Button size="sm" variant="outline" className="h-8 gap-1.5 text-xs" onClick={() => setAdding(true)}>
          <Plus className="h-3.5 w-3.5" />
          Add connector
        </Button>
      )}
    </div>
  );
}

function StatusChip({ server }: { server: McpServerView }) {
  const status = server.status;
  return (
    <span
      className={cn(
        'rounded-full border px-2 py-0.5 text-[11px]',
        status.state === 'connected' && 'border-emerald-500/40 text-emerald-300',
        status.state === 'disconnected' && 'border-border text-muted-foreground',
        status.state === 'error' && 'border-red-500/40 text-red-300'
      )}
      title={status.state === 'error' ? status.message : undefined}
    >
      {status.state === 'connected'
        ? `Connected · ${status.toolCount} tools`
        : status.state === 'error'
          ? 'Error'
          : 'Disconnected'}
    </span>
  );
}

function ConnectorCard({
  server,
  busy,
  onConnect,
  onDisconnect,
  onDelete,
}: {
  server: McpServerView;
  busy: boolean;
  onConnect: () => void;
  onDisconnect: () => void;
  onDelete: () => void;
}) {
  const [showTools, setShowTools] = useState(false);
  const connected = server.status.state === 'connected';

  return (
    <div className="rounded-md border border-border bg-background-secondary p-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <Cable className="h-4 w-4 shrink-0 text-primary" />
          <span className="truncate text-sm font-medium">{server.name}</span>
          <StatusChip server={server} />
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {!connected && (
            <Button size="sm" className="h-7 gap-1 text-xs" disabled={busy} onClick={onConnect}>
              <PlugZap className="h-3.5 w-3.5" />
              {busy ? 'Connecting...' : 'Connect'}
            </Button>
          )}
          {/* An enabled connector that failed to connect retries on every
              launch until it is turned off, so offer Disconnect there too. */}
          {(connected || (server.enabled && server.status.state === 'error')) && (
            <Button size="sm" variant="outline" className="h-7 gap-1 text-xs" disabled={busy} onClick={onDisconnect}>
              <Plug className="h-3.5 w-3.5" />
              Disconnect
            </Button>
          )}
          <Button
            size="sm"
            variant="ghost"
            className="h-7 w-7 p-0 text-muted-foreground hover:text-red-300"
            disabled={busy}
            onClick={onDelete}
            aria-label={`Remove ${server.name}`}
          >
            <Trash2 className="h-3.5 w-3.5" />
          </Button>
        </div>
      </div>
      <div className="mt-1 truncate font-mono text-[11px] text-muted-foreground" title={server.endpoint}>
        {server.transport === 'http' ? server.endpoint : `$ ${server.endpoint}`}
        {server.hasBearerToken ? ' · token stored' : ''}
        {server.envKeys.length > 0 ? ` · env: ${server.envKeys.join(', ')}` : ''}
      </div>
      {server.status.state === 'error' && (
        <div className="mt-2 rounded border border-red-500/30 bg-red-500/5 px-2 py-1.5 text-[11px] leading-4 text-red-300">
          {server.status.message}
        </div>
      )}
      {connected && server.tools.length > 0 && (
        <button
          type="button"
          className="mt-2 flex items-center gap-1 text-[11px] text-muted-foreground hover:text-foreground"
          onClick={() => setShowTools((v) => !v)}
        >
          {showTools ? <ChevronDown className="h-3 w-3" /> : <ChevronRight className="h-3 w-3" />}
          {server.tools.length} tools
        </button>
      )}
      {connected && showTools && (
        <ul className="mt-1 space-y-0.5 pl-4">
          {server.tools.map((tool) => (
            <li key={tool.name} className="text-[11px] leading-4 text-muted-foreground">
              <span className="font-mono text-foreground">{tool.name}</span>
              {tool.description ? ` — ${tool.description.slice(0, 90)}` : ''}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

/** Parse "KEY=value" lines into an env map; ignores blanks and comments. */
function parseEnvLines(text: string): Record<string, string> {
  const env: Record<string, string> = {};
  for (const line of text.split('\n')) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith('#')) continue;
    const eq = trimmed.indexOf('=');
    if (eq <= 0) continue;
    env[trimmed.slice(0, eq).trim()] = trimmed.slice(eq + 1).trim();
  }
  return env;
}

function AddConnectorForm({ onDone }: { onDone: (saved: boolean) => void }) {
  const [name, setName] = useState('');
  const [transport, setTransport] = useState<McpTransport>('http');
  const [endpoint, setEndpoint] = useState('');
  const [token, setToken] = useState('');
  const [envText, setEnvText] = useState('');
  const [showOauthApp, setShowOauthApp] = useState(false);
  const [oauthClientId, setOauthClientId] = useState('');
  const [oauthClientSecret, setOauthClientSecret] = useState('');
  const [oauthScope, setOauthScope] = useState('');
  const [saving, setSaving] = useState(false);

  const save = async () => {
    setSaving(true);
    try {
      const view = await api.mcpServerUpsert({
        name,
        transport,
        endpoint,
        bearerToken: transport === 'http' ? token || undefined : undefined,
        env: transport === 'stdio' ? parseEnvLines(envText) : undefined,
        oauthClientId: transport === 'http' ? oauthClientId || undefined : undefined,
        oauthClientSecret: transport === 'http' ? oauthClientSecret || undefined : undefined,
        oauthScope: transport === 'http' ? oauthScope || undefined : undefined,
      });
      // Try the first connection right away so the user sees a real
      // status instead of a silent "saved".
      await api.mcpServerConnect(view.id).catch(() => undefined);
      onDone(true);
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Add connector', { force: true });
      setSaving(false);
    }
  };

  return (
    <div className="space-y-2 rounded-md border border-border bg-background-secondary p-3">
      <div className="grid grid-cols-[1fr_9rem] gap-2">
        <Input
          value={name}
          onChange={(e) => setName(e.target.value)}
          placeholder="Name (e.g. GitHub)"
          className="h-8 text-sm"
        />
        <Select value={transport} onValueChange={(v) => setTransport(v as McpTransport)}>
          <SelectTrigger className="h-8 text-xs">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="http">Remote URL</SelectItem>
            <SelectItem value="stdio">Local command</SelectItem>
          </SelectContent>
        </Select>
      </div>
      <Input
        value={endpoint}
        onChange={(e) => setEndpoint(e.target.value)}
        placeholder={
          transport === 'http'
            ? 'https://mcp.example.com/mcp'
            : 'npx -y @modelcontextprotocol/server-github'
        }
        className="h-8 font-mono text-xs"
      />
      {transport === 'http' && (
        <>
          <Input
            value={token}
            onChange={(e) => setToken(e.target.value)}
            placeholder="Access token (optional — stored in your OS keychain)"
            type="password"
            className="h-8 text-xs"
          />
          <p className="text-[11px] leading-4 text-muted-foreground">
            Leave the token blank if the server uses sign-in — a browser opens to
            authorize when you connect.
          </p>
          <button
            type="button"
            className="text-[11px] text-muted-foreground underline-offset-2 hover:text-foreground hover:underline"
            onClick={() => setShowOauthApp((v) => !v)}
          >
            {showOauthApp ? 'Hide' : 'Advanced:'} bring your own OAuth app
          </button>
          {showOauthApp && (
            <div className="space-y-2 rounded border border-border/60 p-2">
              <p className="text-[11px] leading-4 text-muted-foreground">
                Only needed for servers that require a pre-registered app (e.g. Slack).
                Create an OAuth app on the provider, set the redirect URI to
                <code className="mx-1 text-foreground">http://127.0.0.1</code> (any port),
                and paste its credentials here.
              </p>
              <Input
                value={oauthClientId}
                onChange={(e) => setOauthClientId(e.target.value)}
                placeholder="OAuth client ID"
                className="h-8 text-xs"
              />
              <Input
                value={oauthClientSecret}
                onChange={(e) => setOauthClientSecret(e.target.value)}
                placeholder="OAuth client secret (if the app has one)"
                type="password"
                className="h-8 text-xs"
              />
              <Input
                value={oauthScope}
                onChange={(e) => setOauthScope(e.target.value)}
                placeholder="Scopes (space-separated, e.g. search:read chat:write)"
                className="h-8 text-xs"
              />
            </div>
          )}
        </>
      )}
      {transport === 'stdio' && (
        <>
          <Textarea
            value={envText}
            onChange={(e) => setEnvText(e.target.value)}
            placeholder={'Environment variables (KEY=value per line)\nSLACK_BOT_TOKEN=xoxb-...\nSLACK_TEAM_ID=T01234567'}
            className="min-h-[72px] resize-none font-mono text-xs"
          />
          <p className="text-[11px] leading-4 text-muted-foreground">
            Many local servers read credentials from environment variables. Values are
            stored in your OS keychain.
          </p>
        </>
      )}
      <div className="flex justify-end gap-2">
        <Button size="sm" variant="ghost" className="h-8 text-xs" disabled={saving} onClick={() => onDone(false)}>
          Cancel
        </Button>
        <Button
          size="sm"
          className="h-8 text-xs"
          disabled={saving || !name.trim() || !endpoint.trim()}
          onClick={save}
        >
          {saving ? 'Connecting...' : 'Save & connect'}
        </Button>
      </div>
    </div>
  );
}
