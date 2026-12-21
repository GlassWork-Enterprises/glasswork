import type { CloudAccount } from '@/lib/ipc/account';
import { useEffect, useState } from 'react';
import { Cloud, LogOut, ExternalLink, Loader2, CheckCircle2, AlertTriangle, LogIn, ChevronDown } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Separator } from '@/components/ui/separator';
import { api } from '@/lib/tauri';
import { useSettingsStore } from '@/stores/settingsStore';
import { openInBrowser } from '@/lib/shell';
import { showSuccess, showError } from '@/lib/toast';
import { startCloudSignIn } from '@/lib/cloudSignIn';

/** Settings → Account panel for account sign-in. Rendered only when
 *  `PRODUCT_AVAILABILITY.cloudAccountUi` is on; the launch is BYOK and local
 *  models only, so nothing needs an account yet. */

export function AccountSettings() {
  const { settings, fetchSettings } = useSettingsStore();
  const signedIn = settings?.accountMode === 'cloud';

  const [account, setAccount] = useState<CloudAccount | null>(null);
  const [loading, setLoading] = useState(false);
  const [token, setToken] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [showTokenPaste, setShowTokenPaste] = useState(false);
  const [signingIn, setSigningIn] = useState(false);

  // Fetch account info when signed in; poll every 60s.
  useEffect(() => {
    if (!signedIn) {
      setAccount(null);
      return;
    }
    let cancelled = false;
    let interval: ReturnType<typeof setInterval> | null = null;

    const load = async () => {
      setLoading(true);
      try {
        const data = await api.cloudGetAccount();
        if (!cancelled) setAccount(data);
      } catch (e) {
        if (!cancelled) setError(String(e));
      } finally {
        if (!cancelled) setLoading(false);
      }
    };
    load();
    interval = setInterval(load, 60_000);
    return () => {
      cancelled = true;
      if (interval) clearInterval(interval);
    };
  }, [signedIn]);

  const handleSignIn = async () => {
    setSigningIn(true);
    setError(null);
    try {
      const result = await startCloudSignIn({
        cloudApiBase: settings?.cloudApiBase,
      });
      setAccount(result.account);
      showSuccess('Signed in to GlassWork');
      await fetchSettings();
    } catch (e) {
      setError(String(e));
      showError(String(e));
    } finally {
      setSigningIn(false);
    }
  };

  const handleConnectWithToken = async () => {
    const trimmed = token.trim();
    if (!trimmed) return;
    setBusy(true);
    setError(null);
    try {
      const data = await api.cloudSaveToken(trimmed);
      setAccount(data);
      setToken('');
      setShowTokenPaste(false);
      showSuccess('Connected to GlassWork');
      await fetchSettings();
    } catch (e) {
      setError(String(e));
      showError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleSignOut = async () => {
    setBusy(true);
    try {
      await api.cloudSignOut();
      setAccount(null);
      showSuccess('Signed out of GlassWork');
      await fetchSettings();
    } catch (e) {
      showError(String(e));
    } finally {
      setBusy(false);
    }
  };

  if (!signedIn) {
    return (
      <div className="space-y-6">
        <div className="flex items-start gap-3">
          <div className="mt-0.5 flex h-10 w-10 shrink-0 items-center justify-center rounded-full bg-accent/20">
            <Cloud className="h-5 w-5 text-accent" />
          </div>
          <div>
            <h3 className="text-lg font-medium">GlassWork account</h3>
            <p className="mt-1 text-sm text-muted-foreground">
              Sign in with WorkOS AuthKit to connect this app to your GlassWork account.
            </p>
          </div>
        </div>

        <Separator />

        <div className="space-y-3">
          <Button size="lg" className="w-full" onClick={handleSignIn} disabled={signingIn}>
            {signingIn ? (
              <><Loader2 className="mr-2 h-4 w-4 animate-spin" /> Waiting for browser…</>
            ) : (
              <><LogIn className="mr-2 h-4 w-4" /> Sign in with GlassWork</>
            )}
          </Button>
          <p className="text-center text-xs text-muted-foreground">
            Opens your browser to sign in. We'll bring you back automatically.
          </p>

          {/* Fallback: paste token manually. Collapsed by default. */}
          <button
            onClick={() => setShowTokenPaste((v) => !v)}
            className="w-full text-center text-xs text-muted-foreground hover:text-foreground focus:outline-none focus:underline"
          >
            Have an API token? Paste it instead
            <ChevronDown className={`ml-1 inline h-3 w-3 transition-transform ${showTokenPaste ? 'rotate-180' : ''}`} />
          </button>
          {showTokenPaste && (
            <div className="space-y-2 rounded-md border border-border bg-background-tertiary p-3">
              <p className="text-xs text-muted-foreground">
                Generate a GlassWork account token from the dashboard. It starts with
                {' '}<code className="text-[11px]">gw_live_</code> in production.
              </p>
              <div className="flex gap-2">
                <Input
                  type="password"
                  value={token}
                  onChange={(e) => setToken(e.target.value)}
                  placeholder="gw_live_..."
                  className="font-mono text-sm"
                  disabled={busy}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' && token.trim() && !busy) handleConnectWithToken();
                  }}
                />
                <Button onClick={handleConnectWithToken} disabled={busy || !token.trim()}>
                  {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : 'Connect'}
                </Button>
              </div>
            </div>
          )}

          {error && (
            <div className="flex items-start gap-2 rounded-md border border-destructive/30 bg-destructive/10 p-2 text-xs text-destructive">
              <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
              <span className="break-words">{error}</span>
            </div>
          )}
        </div>

        <Separator />

        <div>
          <Button variant="outline" onClick={() => openInBrowser('https://www.glasswork.app')}>
            <ExternalLink className="mr-2 h-4 w-4" />
            Open GlassWork website
          </Button>
        </div>
      </div>
    );
  }

  return (
    <div className="space-y-6">
      {/* Header */}
      <div className="flex items-start gap-3">
        <div className="mt-0.5 flex h-10 w-10 shrink-0 items-center justify-center rounded-full bg-green-500/20">
          <CheckCircle2 className="h-5 w-5 text-green-400" />
        </div>
        <div className="min-w-0 flex-1">
          <h3 className="text-lg font-medium">GlassWork account</h3>
          <p className="mt-1 text-sm text-muted-foreground break-all">
            Signed in{account?.email ? ` as ${account.email}` : ''}
            {loading ? ' · refreshing…' : ''}
          </p>
          {(account?.plan || account?.primaryOrganization) && (
            <p className="mt-1 text-xs text-muted-foreground">
              {account.primaryOrganization?.name ? `${account.primaryOrganization.name} · ` : ''}
              {(account.plan || 'free').replace('_', ' ')}
            </p>
          )}
        </div>
      </div>

      {error && (
        <div className="flex items-start gap-2 rounded-md border border-destructive/30 bg-destructive/10 p-2 text-xs text-destructive">
          <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
          <span className="break-words">{error}</span>
        </div>
      )}

      <Separator />

      <div>
        <Button variant="ghost" onClick={handleSignOut} disabled={busy} className="text-muted-foreground">
          <LogOut className="mr-2 h-4 w-4" />
          Sign out of GlassWork
        </Button>
      </div>
    </div>
  );
}
