import type { AppSettings } from '@/lib/ipc/settings';
import { useEffect, useMemo, useState } from 'react';
import { getVersion } from '@tauri-apps/api/app';
import { Save, Key, X, Cable, LogOut, Loader2, SlidersHorizontal, Trash2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { ScrollArea } from '@/components/ui/scroll-area';
import { Separator } from '@/components/ui/separator';
import { Switch } from '@/components/ui/switch';
import { useSettingsStore } from '@/stores/settingsStore';
import { adoptSavedKeyAsDefault } from '@/lib/firstRun';
import { confirmAction } from '@/lib/confirmAction';
import { api, apiKeyProviders, loadProviderInfo, PROVIDER_INFO, type ProviderInfo } from '@/lib/tauri';
import { showSuccess, showError } from '@/lib/toast';
import { AccountSettings } from './AccountSettings';
import { AppUpdateStatus } from './AppUpdateStatus';
import { ConnectorsSettings } from './ConnectorsSettings';
import { PRODUCT_AVAILABILITY } from '@/lib/productAvailability';

interface SettingsPanelProps {
  onClose?: () => void;
  /** Back-compat with the previous multi-tab layout; callers can pass the old
   * names and we'll translate to the account/models grouping. */
  defaultTab?: string;
}

/** Translate old tab names from callers that haven't migrated to the new grouping. */
function resolveTab(old: string | undefined): string {
  switch (old) {
    case 'api':
    case 'models':
      return 'models';
    case 'connectors':
      return 'connectors';
    default:
      return 'account';
  }
}

function SectionHeader({ title, description }: { title: string; description?: string }) {
  return (
    <div>
      <h3 className="text-lg font-medium">{title}</h3>
      {description && <p className="text-sm text-muted-foreground">{description}</p>}
    </div>
  );
}

function formatMb(bytes: number): string {
  return `${Math.round(bytes / (1024 * 1024))} MB`;
}

/** Database footprint + on-demand VACUUM (product decision, 2026-08-12). SQLite
 *  keeps freed pages inside the file forever; compacting returns them to
 *  disk. Startup also compacts automatically past a dead-space threshold —
 *  this row is for doing it now and for seeing the numbers. */
function StorageSettings() {
  const [stats, setStats] = useState<{ fileBytes: number; reclaimableBytes: number } | null>(
    null
  );
  const [compacting, setCompacting] = useState(false);
  const refresh = () => {
    api
      .dbCompactStats()
      .then(setStats)
      .catch(() => setStats(null));
  };
  useEffect(refresh, []);
  const compact = async () => {
    setCompacting(true);
    try {
      const result = await api.dbCompact();
      showSuccess(`Compacted database — freed ${formatMb(result.freedBytes)}`, undefined, {
        force: true,
      });
      refresh();
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Failed to compact database', {
        force: true,
      });
    } finally {
      setCompacting(false);
    }
  };
  return (
    <div className="space-y-3" data-testid="storage-settings">
      <SectionHeader
        title="Storage"
        description="Deleted data leaves reusable free space inside the database file; compacting returns it to disk. This also runs automatically at launch when worthwhile."
      />
      <div className="flex items-center justify-between rounded-md border border-border px-3 py-2 text-sm">
        <span className="text-muted-foreground">
          {stats
            ? `Database ${formatMb(stats.fileBytes)} · Reclaimable ${formatMb(stats.reclaimableBytes)}`
            : 'Database size unavailable'}
        </span>
        <Button
          size="sm"
          variant="outline"
          disabled={compacting || !stats}
          onClick={() => void compact()}
        >
          {compacting && <Loader2 className="mr-2 h-3.5 w-3.5 animate-spin" />}
          Compact database
        </Button>
      </div>
    </div>
  );
}

/** The switch that lets work go on with the window closed. Shown only where
 *  that works: macOS 14.6 and later. */
function WindowSettings({
  checked,
  onChange,
}: {
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  const [supported, setSupported] = useState(false);
  useEffect(() => {
    api
      .keepWorkingSupported()
      .then(setSupported)
      .catch(() => setSupported(false));
  }, []);
  if (!supported) return null;
  return (
    <>
      <div className="space-y-3" data-testid="window-settings">
        <SectionHeader title="Window" />
        <div className="flex items-center justify-between gap-4 rounded-md border border-border px-3 py-2 text-sm">
          <div>
            <div>Keep working when I close the window</div>
            <div className="text-xs text-muted-foreground">
              While an agent or a program runs, closing hides the window. Click the Dock icon to
              open it again.
            </div>
          </div>
          <Switch
            aria-label="Keep working when I close the window"
            checked={checked}
            onCheckedChange={onChange}
          />
        </div>
      </div>
      <Separator className="my-6" />
    </>
  );
}

type KeyProvider = { id: string; name: string };

const withoutKey = (keys: Record<string, string>, id: string) =>
  Object.fromEntries(Object.entries(keys).filter(([provider]) => provider !== id));

/** What a removed key leaves behind when the default model needs it: the
 *  default stays the user's choice, and the pre-run check guides the next send. */
function removedDefaultNote(providerId: string): string | undefined {
  const current = useSettingsStore.getState().settings?.defaultProvider;
  if (current?.providerType !== providerId) return undefined;
  return `${current.model} was your default model. Add a new key, or pick another model in the composer's model picker, before your next request.`;
}

export function SettingsPanel({ onClose, defaultTab }: SettingsPanelProps = {}) {
  const { settings, fetchSettings, updateSettings, hasApiKey, setApiKey, deleteApiKey } =
    useSettingsStore();

  const [appVersion, setAppVersion] = useState('development');
  const [localSettings, setLocalSettings] = useState<AppSettings | null>(null);
  // The providers with a stored key (never its value: SEC-02), and the
  // fields as the user types new keys.
  const [storedKeys, setStoredKeys] = useState<ReadonlySet<string>>(new Set());
  const [apiKeys, setApiKeys] = useState<Record<string, string>>({});
  const [showKeys, setShowKeys] = useState<Record<string, boolean>>({});
  const [providerInfo, setProviderInfo] = useState<Record<string, ProviderInfo>>(PROVIDER_INFO);
  const [saving, setSaving] = useState(false);
  const keyProviders = useMemo(() => apiKeyProviders(providerInfo), [providerInfo]);

  useEffect(() => {
    fetchSettings();
  }, [fetchSettings]);

  useEffect(() => {
    getVersion()
      .then(setAppVersion)
      .catch(() => setAppVersion('development'));
  }, []);

  useEffect(() => {
    let cancelled = false;
    loadProviderInfo()
      .then((loaded) => {
        if (!cancelled) setProviderInfo(loaded);
      })
      .catch(() => {
        if (!cancelled) setProviderInfo(PROVIDER_INFO);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (settings) {
      setLocalSettings(settings);
    }
  }, [settings]);

  useEffect(() => {
    const loadKeys = async () => {
      const stored = new Set<string>();
      for (const { id } of keyProviders) {
        if (await hasApiKey(id)) stored.add(id);
      }
      setStoredKeys(stored);
    };
    loadKeys();
  }, [keyProviders, hasApiKey]);

  /** Delete one stored key once the user confirms; false when they decline.
   *  A failed delete throws (the vault may still hold the key), so the row
   *  keeps showing it stored and nothing says it is gone. */
  const removeKey = async ({ id, name }: KeyProvider): Promise<boolean> => {
    if (!(await confirmAction(`Remove the stored ${name} API key from this device?`, 'Remove'))) return false;
    await deleteApiKey(id);
    setStoredKeys((keys) => new Set([...keys].filter((provider) => provider !== id)));
    setApiKeys((keys) => withoutKey(keys, id));
    return true;
  };

  const handleRemoveKey = async (provider: KeyProvider) => {
    setSaving(true);
    try {
      if (!(await removeKey(provider))) return;
      showSuccess(`Removed the ${provider.name} key`, removedDefaultNote(provider.id), { force: true });
    } catch (e) {
      showError(e, `Could not remove the ${provider.name} key`, { force: true });
    } finally {
      setSaving(false);
    }
  };

  const handleSave = async () => {
    if (!localSettings) return;
    setSaving(true);
    let failure: unknown = null;
    // The providers this save wrote a key for. An empty field keeps the
    // stored key; Remove deletes it.
    const saved: string[] = [];
    try {
      await updateSettings(localSettings);
      for (const provider of keyProviders) {
        const key = apiKeys[provider.id]?.trim() ?? '';
        if (!key) continue;
        await setApiKey(provider.id, key);
        saved.push(provider.id);
        setStoredKeys((keys) => new Set(keys).add(provider.id));
        setApiKeys((keys) => withoutKey(keys, provider.id));
      }
    } catch (e) {
      failure = e;
    }
    try {
      // A stored key fixes a default that cannot run, even when a step above
      // failed: a key this save wrote first, then any other stored key. A
      // default that runs stays.
      const candidates = [...saved, ...storedKeys];
      const adopted = candidates.length > 0 ? await adoptSavedKeyAsDefault(candidates) : null;
      const adoptedNote = adopted && `${adopted.model} from ${adopted.providerName} is now your default model.`;
      // force: the Workroom surface suppresses toasts, but this modal
      // covers the composer and the toast is the save's only feedback.
      if (failure) {
        showError(failure, 'Failed to save settings', { force: true });
        if (adoptedNote) showSuccess(adoptedNote, undefined, { force: true });
      } else {
        showSuccess('Settings saved', adoptedNote || undefined, { force: true });
      }
    } catch (e) {
      showError(failure ?? e, 'Failed to save settings', { force: true });
    } finally {
      setSaving(false);
    }
  };

  const handleSignOut = async () => {
    setSaving(true);
    try {
      await api.cloudSignOut();
      await fetchSettings();
      showSuccess('Signed out of GlassWork', undefined, { force: true });
    } catch (e) {
      showError(e, 'Failed to sign out', { force: true });
    } finally {
      setSaving(false);
    }
  };

  if (!localSettings) {
    return <div className="p-4">Loading settings...</div>;
  }

  const defaultResolvedTab = resolveTab(defaultTab);
  const signedIn =
    PRODUCT_AVAILABILITY.cloudAccountUi && localSettings.accountMode === 'cloud';
  const tabTriggerClass =
    'w-full justify-start gap-2 rounded-md px-3 py-2 text-left data-[state=active]:bg-background-hover data-[state=active]:shadow-none';

  return (
    <div className="flex h-full flex-col">
      <div className="flex items-center justify-between border-b border-border px-4 py-3">
        <div>
          <h2 className="font-semibold">Settings</h2>
          <div className="mt-0.5 flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
            <span>GlassWork v{appVersion}</span>
            <span aria-hidden="true">·</span>
            <AppUpdateStatus />
            <span aria-hidden="true">·</span>
            <button
              type="button"
              className="hover:text-foreground hover:underline"
              onClick={() =>
                void api
                  .openThirdPartyLicenses()
                  .catch((e) => showError(e, 'Could not open the license list', { force: true }))
              }
            >
              Third-party licenses
            </button>
          </div>
        </div>
        <div className="flex items-center gap-2">
          <Button onClick={handleSave} disabled={saving}>
            <Save className="mr-2 h-4 w-4" />
            {saving ? 'Saving...' : 'Save Changes'}
          </Button>
          {onClose && (
            <Button variant="ghost" size="icon" onClick={onClose} aria-label="Close settings" title="Close settings">
              <X className="h-4 w-4" />
            </Button>
          )}
        </div>
      </div>

      <Tabs defaultValue={defaultResolvedTab} className="flex min-h-0 flex-1 overflow-hidden">
        <aside className="flex w-60 shrink-0 flex-col border-r border-border p-3">
          <TabsList className="flex h-auto w-full flex-col items-stretch justify-start gap-1 bg-transparent p-0">
            <TabsTrigger value="account" className={tabTriggerClass}>
              <SlidersHorizontal className="h-4 w-4" />
              General
            </TabsTrigger>
            <TabsTrigger value="models" className={tabTriggerClass}>
              <Key className="h-4 w-4" />
              Models
            </TabsTrigger>
            <TabsTrigger value="connectors" className={tabTriggerClass}>
              <Cable className="h-4 w-4" />
              Connectors
            </TabsTrigger>
          </TabsList>
          {signedIn && (
            <div className="mt-auto border-t border-border pt-3">
              <Button
                type="button"
                variant="ghost"
                className="w-full justify-start gap-2 text-muted-foreground"
                onClick={() => void handleSignOut()}
                disabled={saving}
              >
                <LogOut className="h-4 w-4" />
                Log out
              </Button>
            </div>
          )}
        </aside>

        <ScrollArea className="min-w-0 flex-1 overflow-hidden">
          <div className="p-5">
            <TabsContent value="account" className="mt-0">
              {/* Account sign-in stays implemented but hidden: the launch is BYOK and local models only. */}
              {PRODUCT_AVAILABILITY.cloudAccountUi && (
                <>
                  <AccountSettings />
                  <Separator className="my-6" />
                </>
              )}
              <WindowSettings
                checked={localSettings.keepWorkingWhenClosed ?? true}
                onChange={(keepWorkingWhenClosed) =>
                  setLocalSettings({ ...localSettings, keepWorkingWhenClosed })
                }
              />
              <StorageSettings />
            </TabsContent>

            {/* Models: API keys for LLM providers */}
            <TabsContent value="models" className="mt-0">
              <div className="space-y-6">
                <SectionHeader
                  title="Provider API keys"
                  description="Connected provider keys are stored in the OS keychain where available, with an encrypted device fallback. Provider calls are made directly from the desktop app."
                />
                <Separator />
                <ProviderKeyList
                  providers={keyProviders}
                  storedKeys={storedKeys}
                  apiKeys={apiKeys}
                  setApiKeys={setApiKeys}
                  showKeys={showKeys}
                  setShowKeys={setShowKeys}
                  onRemove={(provider) => void handleRemoveKey(provider)}
                  busy={saving}
                />
              </div>
            </TabsContent>

            {/* Connectors: MCP servers giving the agent external tools */}
            <TabsContent value="connectors" className="mt-0">
              <ConnectorsSettings />
            </TabsContent>
          </div>
        </ScrollArea>
      </Tabs>
    </div>
  );
}

// ── Provider key list ──────────────────────────────────────────────
//
// Provider keys are saved to device credential storage and used for direct
// desktop calls to the selected provider.

interface ProviderKeyListProps {
  providers: KeyProvider[];
  /** Providers with a stored key: only these offer Remove. */
  storedKeys: ReadonlySet<string>;
  apiKeys: Record<string, string>;
  setApiKeys: (keys: Record<string, string>) => void;
  showKeys: Record<string, boolean>;
  setShowKeys: (keys: Record<string, boolean>) => void;
  onRemove: (provider: KeyProvider) => void;
  busy: boolean;
}

function ProviderKeyList({
  providers,
  storedKeys,
  apiKeys,
  setApiKeys,
  showKeys,
  setShowKeys,
  onRemove,
  busy,
}: ProviderKeyListProps) {
  return (
    <div className="space-y-4">
      {[...providers].sort((a, b) => a.name.localeCompare(b.name)).map(({ id, name }) => {
        return (
          <div key={id} className="space-y-2">
            <div className="flex items-center justify-between">
              <label className="font-medium">{name}</label>
            </div>
            <div className="flex gap-2">
              <Input
                type={showKeys[id] ? 'text' : 'password'}
                aria-label={`${name} API key`}
                value={apiKeys[id] || ''}
                onChange={(e) => setApiKeys({ ...apiKeys, [id]: e.target.value })}
                placeholder={
                  storedKeys.has(id)
                    ? 'Stored on this device. Enter a new API key to replace it.'
                    : `Enter your ${name} API key`
                }
              />
              <Button
                variant="outline"
                onClick={() => setShowKeys({ ...showKeys, [id]: !showKeys[id] })}
              >
                {showKeys[id] ? 'Hide' : 'Show'}
              </Button>
              {storedKeys.has(id) ? (
                <Button
                  variant="ghost"
                  size="icon"
                  className="shrink-0 text-muted-foreground hover:text-red-300"
                  disabled={busy}
                  onClick={() => onRemove({ id, name })}
                  aria-label={`Remove ${name} key`}
                  title={`Remove ${name} key`}
                >
                  <Trash2 className="h-4 w-4" />
                </Button>
              ) : (
                // Holds Remove's width, so every row's field lines up.
                <div className="h-10 w-10 shrink-0" aria-hidden />
              )}
            </div>
          </div>
        );
      })}
    </div>
  );
}
