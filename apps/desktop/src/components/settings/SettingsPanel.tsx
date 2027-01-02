import { useEffect, useMemo, useRef, useState } from 'react';
import { getVersion } from '@tauri-apps/api/app';
import { Search, MessageSquarePlus, Check, HardDrive, Key, X, Cable, LogOut, Loader2, ShieldCheck, SlidersHorizontal, Trash2 } from 'lucide-react';
import { ProblemNotice } from '@/components/common/ProblemNotice';
import { Button } from '@/components/ui/button';
import { Switch } from '@/components/ui/switch';
import { Input } from '@/components/ui/input';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { useSettingsStore } from '@/stores/settingsStore';
import { adoptSavedKeyAsDefault, keyCheckProblem, type FirstRunProblem } from '@/lib/firstRun';
import { confirmAction } from '@/lib/confirmAction';
import { api, apiKeyProviders, loadProviderInfo, PROVIDER_INFO, type ProviderInfo } from '@/lib/tauri';
import { showSuccess, showError } from '@/lib/toast';
import { AccountSettings } from './AccountSettings';
import { AppUpdateStatus } from './AppUpdateStatus';
import { ChatGptPlanSettings } from './ChatGptPlanSettings';
import { FeedbackSettings } from './FeedbackSettings';
import { ConnectorsSettings } from './ConnectorsSettings';
import { LocalModelSettings } from './LocalModelSettings';
import { OpenRouterKeyOptions } from './OpenRouterKeyOptions';
import { PrivacySettings } from './PrivacySettings';
import { OPENROUTER_PROVIDER_ID } from '@/lib/openrouter';
import { PRODUCT_AVAILABILITY } from '@/lib/productAvailability';
import { useOpenRouterStore } from '@/stores/openrouterStore';

interface SettingsPanelProps {
  onClose?: () => void;
  /** The tab to show. A new value moves an open panel there. */
  defaultTab?: string;
  /** Told of each tab the person opens, so `defaultTab` can follow it. */
  onTabChange?: (tab: string) => void;
}

const sections = [
  { id: 'account', label: 'General', icon: SlidersHorizontal, keywords: 'about glasswork version updates third-party licenses keep working close window' },
  { id: 'connectors', label: 'Connectors', icon: Cable, keywords: 'add disconnect mcp server tools services' },
  { id: 'feedback', label: 'Feedback', icon: MessageSquarePlus, keywords: 'send feedback report a bug request a change crash reports github' },
  { id: 'models', label: 'Models', icon: Key, keywords: 'chatgpt plan sign in provider api keys keychain local models ollama' },
  { id: 'privacy', label: 'Privacy', icon: ShieldCheck, keywords: 'privacy policy data what glasswork sends collects stores' },
  { id: 'storage', label: 'Storage', icon: HardDrive, keywords: 'compact database disk reclaimable space' },
];

function resolveTab(tab?: string) {
  if (tab === 'api' || tab === 'local-models') return 'models';
  return sections.find(({ id }) => id === tab)?.id ?? 'account';
}

function SectionHeader({ title, description }: { title: string; description?: string }) {
  return (
    <div>
      <h3 className="text-lg font-medium">{title}</h3>
      {description && <p className="mt-1 text-sm text-foreground-secondary">{description}</p>}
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
        description="Compacting returns unused database space to disk. GlassWork also does this automatically at launch when enough space can be reclaimed."
      />
      <div className="flex flex-wrap items-center justify-between gap-3 py-2 text-sm">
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
  disabled,
  onChange,
}: {
  checked: boolean;
  disabled: boolean;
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
    <div className="mt-6 space-y-3" data-testid="window-settings">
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
          disabled={disabled}
          checked={checked}
          onCheckedChange={onChange}
        />
      </div>
    </div>
  );
}

type KeyProvider = { id: string; name: string };

const withoutKey = <T,>(keys: Record<string, T>, id: string): Record<string, T> =>
  Object.fromEntries(Object.entries(keys).filter(([provider]) => provider !== id));

/** What a removed key leaves behind when the default model needs it: the
 *  default stays the user's choice, and the pre-run check guides the next send. */
function removedDefaultNote(providerId: string): string | undefined {
  const current = useSettingsStore.getState().settings?.defaultProvider;
  if (current?.providerType !== providerId) return undefined;
  return `${current.model} was your default model. Add a new key, or pick another model in the composer's model picker, before your next request.`;
}

export function SettingsPanel({ onClose, defaultTab, onTabChange }: SettingsPanelProps = {}) {
  const { settings, fetchSettings, _apiKeyStored, keyReadErrors, hasApiKey, setApiKey, deleteApiKey } =
    useSettingsStore();

  const [appVersion, setAppVersion] = useState('development');
  const [tab, setTab] = useState(() => resolveTab(defaultTab));
  const [query, setQuery] = useState('');
  const [apiKeys, setApiKeys] = useState<Record<string, string>>({});
  const [providerInfo, setProviderInfo] = useState<Record<string, ProviderInfo>>(PROVIDER_INFO);
  const [saving, setSaving] = useState(false);
  const [keyProblems, setKeyProblems] = useState<Record<string, FirstRunProblem>>({});
  /** The provider whose key was last removed here. */
  const [removedKey, setRemovedKey] = useState<string | null>(null);
  /** Counts each provider's key changes, so a slow test of an older key says nothing. */
  const keyVersions = useRef<Record<string, number>>({});
  const keyProviders = useMemo(
    () => apiKeyProviders(providerInfo).sort((a, b) => a.name.localeCompare(b.name, 'en', { sensitivity: 'base' })),
    [providerInfo]
  );

  useEffect(() => {
    fetchSettings();
  }, [fetchSettings]);

  // A link inside Settings, like the sign-in's Privacy policy, names a tab too.
  useEffect(() => setTab(resolveTab(defaultTab)), [defaultTab]);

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
    let cancelled = false;
    const loadKeys = async () => {
      for (const { id } of keyProviders) {
        if (cancelled) return;
        await hasApiKey(id);
      }
    };
    void loadKeys();
    return () => { cancelled = true; };
  }, [keyProviders, hasApiKey]);

  const forgetKeyTest = (id: string) => {
    keyVersions.current[id] = (keyVersions.current[id] ?? 0) + 1;
    setKeyProblems((problems) => withoutKey(problems, id));
  };

  /** One short message with a key just saved. It reports and never blocks: a
   *  provider also refuses a good key whose account lacks its default model. */
  const testSavedKey = async ({ id, name }: KeyProvider, apiKey: string) => {
    const model = providerInfo[id]?.defaultModel;
    if (!model) return;
    const version = keyVersions.current[id];
    let problem: FirstRunProblem;
    try {
      const check = await api.llmCheckApiKey({ providerType: id, model, apiKey });
      if (check.outcome === 'ok') return;
      problem = keyCheckProblem(name, model, check);
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      problem = { headline: 'The key is saved, but GlassWork could not test it.', detail, tone: 'caution' };
    }
    if (keyVersions.current[id] === version) setKeyProblems((problems) => ({ ...problems, [id]: problem }));
  };

  /** Delete one stored key once the user confirms; false when they decline.
   *  A failed delete throws (the vault may still hold the key), so the row
   *  keeps showing it stored and nothing says it is gone. */
  const removeKey = async ({ id, name }: KeyProvider): Promise<boolean> => {
    const elsewhere = id === OPENROUTER_PROVIDER_ID ? ' It keeps working until you delete it on OpenRouter.' : '';
    if (!(await confirmAction(`Remove the stored ${name} API key from this device?${elsewhere}`, 'Remove'))) return false;
    await deleteApiKey(id);
    setRemovedKey(id);
    setApiKeys((keys) => withoutKey(keys, id));
    forgetKeyTest(id);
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

  const handleSave = async ({ id, name }: KeyProvider) => {
    const key = apiKeys[id]?.trim();
    if (!key || saving) return;
    setSaving(true);
    try {
      await setApiKey(id, key);
      // An approval that came later would replace the key just pasted.
      if (id === OPENROUTER_PROVIDER_ID) void useOpenRouterStore.getState().cancel();
      setApiKeys((keys) => withoutKey(keys, id));
      forgetKeyTest(id);
      void testSavedKey({ id, name }, key);
    } catch (e) {
      showError(e, `Could not save the ${name} key`, { force: true });
      setSaving(false);
      return;
    }
    try {
      const adopted = await adoptSavedKeyAsDefault([id]);
      showSuccess(
        `Saved the ${name} key`,
        adopted ? `${adopted.model} from ${adopted.providerName} is now your default model.` : undefined,
        { force: true }
      );
    } catch (e) {
      showError(e, 'Key saved, but the default model could not be updated', { force: true });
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

  if (!settings) return <div className="p-4">Loading settings...</div>;

  const term = query.trim().toLowerCase();
  const matches = [
    ...sections.map(({ id, label, keywords }) => ({ tab: id, label, keywords, provider: '' })),
    ...keyProviders.map(({ id, name }) => ({
      tab: 'models', label: `${name} API key`, keywords: id, provider: id,
    })),
  ].filter(({ label, keywords }) => `${label} ${keywords}`.toLowerCase().includes(term));

  const navigate = (section: string, provider?: string) => {
    setQuery('');
    setTab(section);
    onTabChange?.(section);
    if (provider) {
      requestAnimationFrame(() => document.getElementById(`settings-key-${provider}`)?.focus());
    }
  };

  return (
    <Tabs
      orientation="vertical"
      value={tab}
      onValueChange={navigate}
      className="grid h-full grid-cols-[2.75rem_minmax(0,1fr)_2.75rem] grid-rows-[auto_minmax(0,1fr)] gap-x-3 px-4 pb-4 md:grid-cols-[9rem_minmax(0,1fr)_9rem] lg:grid-cols-[10rem_minmax(0,1fr)_10rem]"
    >
      <h2 className="self-center pl-3 font-semibold max-md:sr-only">Settings</h2>
      <div className="relative col-start-2 my-5">
        <Search className="pointer-events-none absolute left-3 top-3 h-4 w-4 text-foreground-secondary" />
        <Input
          type="search"
          aria-label="Search settings"
          placeholder="Search settings"
          className="rounded-full pl-10"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === 'Enter' && term && matches.length) {
              navigate(matches[0].tab, matches[0].provider);
            }
          }}
        />
      </div>
      {onClose && (
        <Button variant="ghost" size="icon" className="self-center justify-self-end" onClick={onClose} aria-label="Close settings">
          <X className="h-4 w-4" />
        </Button>
      )}

      <aside className="col-start-1 row-start-2 flex flex-col overflow-y-auto p-1">
        <TabsList aria-label="Settings sections" className="flex h-auto flex-col items-stretch gap-1 bg-transparent p-0">
          {sections.map(({ id, label, icon: Icon }) => (
            <TabsTrigger
              key={id}
              value={id}
              onClick={() => setQuery('')}
              title={label}
              className="justify-center gap-2 rounded-md px-2 py-2 md:justify-start md:px-3 hover:bg-background-hover data-[state=active]:bg-transparent data-[state=active]:text-primary data-[state=active]:shadow-[0_0_8px_rgba(108,165,247,0.15)] data-[state=active]:ring-1 data-[state=active]:ring-primary"
            >
              <Icon className="h-4 w-4" />
              <span className="max-md:sr-only">{label}</span>
            </TabsTrigger>
          ))}
        </TabsList>
        {PRODUCT_AVAILABILITY.cloudAccountUi && settings.accountMode === 'cloud' && (
          <Button variant="ghost" className="mt-auto justify-start gap-2" onClick={handleSignOut} disabled={saving}>
            <LogOut className="h-4 w-4" />
            Log out
          </Button>
        )}
      </aside>

      {term && (
        <div className="col-start-2 row-start-2 overflow-y-auto p-1" aria-label="Search results" role="region">
          {!matches.length && <p role="status" className="text-sm text-foreground-secondary">No matching settings</p>}
          {matches.map(({ label, tab, provider }) => (
            <Button key={label} variant="ghost" className="w-full justify-start" onClick={() => navigate(tab, provider)}>
              {label}
            </Button>
          ))}
        </div>
      )}
      <div hidden={!!term} className="col-start-2 row-start-2 min-w-0">
        <TabsContent value="account" className="mt-0 h-full overflow-y-auto p-1">
          {PRODUCT_AVAILABILITY.cloudAccountUi && <AccountSettings />}
          <SectionHeader title="About GlassWork" description={`GlassWork v${appVersion}`} />
          <div className="mt-2 flex flex-wrap items-center gap-3 text-xs text-foreground-secondary">
            <AppUpdateStatus />
          </div>
          <p className="mt-6 text-xs text-foreground-secondary">
            View the license terms for libraries included in GlassWork.{' '}
            <button
              type="button"
              className="text-primary hover:underline"
              onClick={() => void api.openThirdPartyLicenses().catch((e) =>
                showError(e, 'Could not open the license list', { force: true })
              )}
            >
              Third-party licenses
            </button>
          </p>
          <WindowSettings
            checked={settings.keepWorkingWhenClosed ?? true}
            disabled={saving}
            onChange={(keepWorkingWhenClosed) => {
              setSaving(true);
              void useSettingsStore.getState().updateSettings({ ...settings, keepWorkingWhenClosed })
                .catch((error) => showError(error, 'Could not save window settings', { force: true }))
                .finally(() => setSaving(false));
            }}
          />
        </TabsContent>
        <TabsContent value="connectors" className="mt-0 h-full overflow-y-auto p-1">
          <ConnectorsSettings />
        </TabsContent>
        <TabsContent value="feedback" className="mt-0 h-full overflow-y-auto p-1">
          <FeedbackSettings />
        </TabsContent>
        <TabsContent value="models" className="mt-0 h-full space-y-6 overflow-y-auto p-1">
          <ChatGptPlanSettings />
          <SectionHeader
            title="Provider API keys"
            description="GlassWork saves API keys only in your system’s credential vault. Model requests are sent to your selected provider, which may use third-party inference services. Saving a key sends that provider one short test message."
          />
          {keyReadErrors.size > 0 && (
            <div role="alert" className="flex flex-wrap items-center justify-between gap-2 text-sm text-status-yellow">
              <p className="min-w-48 flex-1">{keyReadErrors.values().next().value}</p>
              <Button size="sm" variant="outline" onClick={async () => {
                for (const id of keyReadErrors.keys()) await hasApiKey(id);
              }}>
                Retry
              </Button>
            </div>
          )}
          {keyProviders.map(({ id, name }) => {
            const stored = _apiKeyStored.get(id);
            const edited = !!apiKeys[id]?.trim();
            return (
              <div key={id} className="space-y-2">
                <label htmlFor={`settings-key-${id}`} className="text-sm font-medium">{name}</label>
                <div className="relative">
                  <Input
                    id={`settings-key-${id}`}
                    type="password"
                    autoComplete="off"
                    className="pr-20"
                    aria-label={`${name} API key`}
                    value={apiKeys[id] || ''}
                    disabled={saving}
                    onChange={(e) => setApiKeys({ ...apiKeys, [id]: e.target.value })}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') void handleSave({ id, name });
                    }}
                    placeholder={stored ? 'Saved on this device. Enter a replacement key.' : `Enter your ${name} API key`}
                  />
                  <div className="absolute inset-y-0 right-1 flex items-center gap-1">
                    {edited ? (
                      <Button
                        variant="ghost"
                        size="icon"
                        className="h-8 w-8 rounded-full text-primary"
                        disabled={saving}
                        onClick={() => void handleSave({ id, name })}
                        aria-label={`Save ${name} key`}
                        title={`Save ${name} key`}
                      >
                        <Check className="h-4 w-4" />
                      </Button>
                    ) : stored && (
                      <span role="img" aria-label={`${name} key saved`} title="Stored on this device" className="rounded-full bg-status-green/15 p-1 text-status-green ring-1 ring-status-green/40">
                        <Check className="h-4 w-4" />
                      </span>
                    )}
                    {stored && (
                      <Button
                        variant="ghost"
                        size="icon"
                        className="h-8 w-8 text-foreground-secondary hover:bg-destructive/10 hover:text-destructive"
                        disabled={saving}
                        onClick={() => void handleRemoveKey({ id, name })}
                        aria-label={`Remove ${name} key`}
                        title={`Remove ${name} key`}
                      >
                        <Trash2 className="h-4 w-4" />
                      </Button>
                    )}
                  </div>
                </div>
                {keyProblems[id] && <ProblemNotice problem={keyProblems[id]} />}
                {id === OPENROUTER_PROVIDER_ID && (
                  <OpenRouterKeyOptions stored={stored === true} removed={removedKey === id} />
                )}
              </div>
            );
          })}
          <LocalModelSettings reveal={defaultTab === 'local-models'} />
        </TabsContent>
        <TabsContent value="privacy" className="mt-0 h-full overflow-y-auto p-1">
          <PrivacySettings />
        </TabsContent>
        <TabsContent value="storage" className="mt-0 h-full overflow-y-auto p-1">
          <StorageSettings />
        </TabsContent>
      </div>
    </Tabs>
  );
}
