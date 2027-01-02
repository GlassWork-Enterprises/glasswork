import type { NativeEmbeddingProgress, NativeEmbeddingStatus } from '@/lib/ipc/nativeEmbeddings';
import { nativeEmbeddingError, nativeEmbeddings } from '@/lib/nativeEmbeddings';
import type {
  LocalEmbeddingModelStatus,
  LocalModelCatalog,
  LocalModelCatalogEntry,
  LocalModelPullEvent,
  LocalModelRuntimeStatus,
} from '@/lib/ipc/models';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  ChevronDown,
  ChevronRight,
  Box,
  Check,
  Cpu,
  Download,
  ExternalLink,
  KeyRound,
  Loader2,
  Search,
  Square,
} from 'lucide-react';
import { CHATGPT_PROVIDER_ID, MODEL_PICKER_TRIGGER_ATTRIBUTE, OPEN_MODEL_PICKER_EVENT } from '@/lib/chatgptPlan';
import { api, loadProviderInfo, PROVIDER_INFO, tauriListen, type ProviderInfo } from '@/lib/tauri';
import {
  byokProviderModelGroups,
  clearRouterCatalogCache,
  compareByokModelLabels,
  getRouterCatalog,
  type ByokPickerModel,
  type ByokProviderModelGroup,
  type RouterCatalog,
} from '@/lib/glassrouterCatalog';
import { LOCAL_MODEL_CATALOG_FALLBACK } from '@/lib/localModelCatalog';
import { MODELS } from '@/lib/models';
import {
  groundedResearchEmbedderLabel,
  GROUNDED_RESEARCH_EMBEDDERS,
  normalizedGroundedResearchEmbedder,
  nativeEmbedderAvailability,
} from '@/lib/grEmbedders';
import { ChatGptPlanIndicator } from '@/components/agent/ChatGptPlan';
import { ChatGptConnectDialog } from '@/components/chatgpt/ChatGptConnectDialog';
import { OpenRouterConnectDialog } from '@/components/openrouter/OpenRouterConnectDialog';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { OPENROUTER_PROVIDER_ID } from '@/lib/openrouter';
import { openInBrowser } from '@/lib/shell';
import { chatGptPlanReady, useChatGptStore } from '@/stores/chatgptStore';
import { useNavigationStore } from '@/stores/navigationStore';
import { useOpenRouterStore } from '@/stores/openrouterStore';
import { useSettingsStore } from '@/stores/settingsStore';
import { showError, showSuccess } from '@/lib/toast';
import { cn } from '@/lib/utils';

interface ModelPickerProps {
  providerType: string;
  model: string;
  apiKey?: string;
  baseUrl?: string;
  onChange: (providerType: string, model: string) => void;
  className?: string;
  triggerVariant?: 'default' | 'compact';
  /** Rendered at the bottom of the dropdown — context usage, credit
   *  balance. Keeps live status one click away without a second
   *  composer row. */
  statusFooter?: React.ReactNode;
  appModelChoice?: {
    selected: boolean;
    scope: 'task' | 'research';
    onSelect: () => void;
  };
  groundedResearchEmbedder?: {
    value?: string | null;
    onChange: (value: string) => void;
  };
}

/** Rows beyond which the search input appears. */
const SEARCH_THRESHOLD = 12;
const STOPPED_PULL_MESSAGE = 'Local model download stopped.';

type PullProgress = Pick<LocalModelPullEvent, 'status' | 'message' | 'progress'>;

/// Grouped model picker.
///
/// The person's ChatGPT plan leads the picker, or one row that connects it,
/// then their API keys, of which OpenRouter's comes through the browser, then
/// local models. GlassWork sells no models at launch: a stored
/// `glasswork_pro` selection is not offered and shows as "Choose model" so
/// the user picks a usable one.
export function ModelPicker({
  providerType,
  model,
  onChange,
  className,
  triggerVariant = 'default',
  statusFooter,
  appModelChoice,
  groundedResearchEmbedder,
}: ModelPickerProps) {
  const [menuOpen, setMenuOpen] = useState(false);
  const [providers, setProviders] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [catalog, setCatalog] = useState<RouterCatalog | null>(null);
  const [localCatalog, setLocalCatalog] = useState<LocalModelCatalog | null>(null);
  const [localRuntime, setLocalRuntime] = useState<LocalModelRuntimeStatus | null>(null);
  const [localRuntimeLoading, setLocalRuntimeLoading] = useState(false);
  const [pullingModel, setPullingModel] = useState<string | null>(null);
  const [pullProgress, setPullProgress] = useState<Record<string, PullProgress>>({});
  const [query, setQuery] = useState('');
  const [providerKeyStatus, setProviderKeyStatus] = useState<Record<string, boolean>>({});
  const [providerInfo, setProviderInfo] = useState<Record<string, ProviderInfo>>(PROVIDER_INFO);
  const [collapsedKeyProviders, setCollapsedKeyProviders] = useState<Record<string, boolean>>({});
  const [localModelsCollapsed, setLocalModelsCollapsed] = useState(false);
  const [nativeStatuses, setNativeStatuses] = useState<Record<string, NativeEmbeddingStatus>>({});
  const [nativeStatusError, setNativeStatusError] = useState<string | null>(null);
  const [nativeEventsReady, setNativeEventsReady] = useState(false);
  const [nativeEventsError, setNativeEventsError] = useState<string | null>(null);
  const [nativeProgress, setNativeProgress] = useState<Record<string, NativeEmbeddingProgress>>({});
  const [nativeInstalling, setNativeInstalling] = useState<string | null>(null);
  const [nativeCancelling, setNativeCancelling] = useState<string | null>(null);
  const [pendingEmbedder, setPendingEmbedder] = useState<string | null>(null);
  const [connectingPlan, setConnectingPlan] = useState(false);
  const closeConnectPlan = useCallback(() => setConnectingPlan(false), []);
  const [connectingOpenRouter, setConnectingOpenRouter] = useState(false);
  const closeConnectOpenRouter = useCallback(() => setConnectingOpenRouter(false), []);
  const openRouterWaiting = useOpenRouterStore((state) => state.waiting);
  const showEmbedderPicker = Boolean(groundedResearchEmbedder);

  const searchRef = useRef<HTMLInputElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const nativeStatusRequest = useRef(0);
  const setShowSettings = useNavigationStore((state) => state.setShowSettings);
  const hasApiKey = useSettingsStore((state) => state.hasApiKey);
  const apiKeyVersion = useSettingsStore((state) => state.apiKeyVersion);
  const planStatus = useChatGptStore((state) => state.status);
  const planReady = chatGptPlanReady(planStatus);
  const planModels = useChatGptStore((state) => state.models);
  const planModelsError = useChatGptStore((state) => state.modelsError);
  const refreshPlan = useChatGptStore((state) => state.refresh);
  const loadPlanModels = useChatGptStore((state) => state.loadModels);

  useEffect(() => {
    void refreshPlan();
  }, [refreshPlan]);

  const refreshNativeStatus = useCallback(async () => {
    const request = ++nativeStatusRequest.current;
    try {
      const statuses = await nativeEmbeddings.status();
      if (request !== nativeStatusRequest.current) return;
      setNativeStatuses(Object.fromEntries(statuses.map((status) => [status.modelId, status])));
      setNativeStatusError(null);
    } catch (error) {
      if (request !== nativeStatusRequest.current) return;
      setNativeStatuses({});
      setNativeStatusError(`Could not check local embedder availability. ${nativeEmbeddingError(error).message}`);
    }
  }, []);

  useEffect(() => {
    setNativeEventsReady(false);
    if (!menuOpen || !showEmbedderPicker || !GROUNDED_RESEARCH_EMBEDDERS.some((entry) => entry.runtime === 'native')) return;
    void refreshNativeStatus();
    let disposed = false;
    let unlisten: (() => void) | undefined;
    tauriListen<NativeEmbeddingProgress>('native-embedding:progress', (event) => {
      if (disposed) return;
      setNativeProgress((previous) => ({ ...previous, [event.modelId]: event }));
      if (['completed', 'cancelled', 'failed'].includes(event.status)) {
        setNativeInstalling((id) => id === event.modelId ? null : id);
        setNativeCancelling((id) => id === event.modelId ? null : id);
        void refreshNativeStatus();
      }
    }).then((cleanup) => {
      if (disposed) cleanup();
      else {
        unlisten = cleanup;
        setNativeEventsReady(true);
        setNativeEventsError(null);
      }
    }).catch(() => {
      if (!disposed) setNativeEventsError('Download progress is unavailable. Reopen the picker to retry.');
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [menuOpen, refreshNativeStatus, showEmbedderPicker]);

  const refreshRouterCatalog = useCallback(async (force = false) => {
    if (force) clearRouterCatalogCache();
    const loaded = await getRouterCatalog();
    setCatalog(loaded);
    return loaded;
  }, []);

  useEffect(() => {
    let cancelled = false;
    getRouterCatalog().then((loaded) => {
      if (!cancelled) setCatalog(loaded);
    });
    return () => {
      cancelled = true;
    };
  }, []);

  const refreshLocalRuntime = useCallback(async (): Promise<LocalModelRuntimeStatus | null> => {
    setLocalRuntimeLoading(true);
    try {
      const status = await api.localModelRuntimeStatus();
      setLocalRuntime(status);
      return status;
    } catch {
      setLocalRuntime(null);
      return null;
    } finally {
      setLocalRuntimeLoading(false);
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    api
      .localModelCatalog()
      .then((loaded) => {
        if (!cancelled) setLocalCatalog(loaded);
      })
      .catch(() => {
        if (!cancelled) setLocalCatalog(LOCAL_MODEL_CATALOG_FALLBACK);
      });
    void refreshLocalRuntime();
    return () => {
      cancelled = true;
    };
  }, [refreshLocalRuntime]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let disposed = false;
    tauriListen<LocalModelPullEvent>('local-model:pull', (event) => {
      setPullProgress((prev) => ({
        ...prev,
        [event.model]: {
          status: event.status,
          message: event.message,
          progress: event.progress ?? prev[event.model]?.progress ?? null,
        },
      }));
    })
      .then((cleanup) => {
        if (disposed) cleanup();
        else unlisten = cleanup;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      unlisten?.();
    };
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
    api
      .llmProviderCatalog()
      .then((loaded) => {
        if (!cancelled) setProviders(loaded.map((provider) => provider.id));
      })
      .catch((e) => {
        if (!cancelled) {
          setProviders(Object.keys(MODELS));
          setError(String(e));
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const localEntries = useMemo(() => localCatalog?.models ?? [], [localCatalog]);

  /** Providers that belong in the "Your API keys" section: everything
   *  that isn't the Pro proxy, the ChatGPT plan or the local runtime. */
  const keyProviders = useMemo(
    () =>
      providers.filter(
        (p) =>
          p !== 'glasswork_pro' && p !== 'glasswork_cloud' && p !== CHATGPT_PROVIDER_ID && p !== 'ollama'
      ),
    [providers]
  );
  const keyProviderGroups = useMemo(() => {
    if (!catalog) return [];
    const catalogGroups = new Map(
      byokProviderModelGroups(catalog, keyProviders).map((group) => [group.providerType, group.models])
    );
    return keyProviders
      .map((providerType) => ({
        providerType,
        models: catalogGroups.get(providerType) ?? fallbackByokModels(providerType),
      }))
      .filter((group) => group.models.length > 0)
      .sort((a, b) =>
        providerDisplayName(a.providerType, providerInfo).localeCompare(
          providerDisplayName(b.providerType, providerInfo),
          undefined,
          { sensitivity: 'base' }
        )
      );
  }, [catalog, keyProviders, providerInfo]);

  const loadProviderKeyStatus = useCallback(async () => {
    const entries = await Promise.all(
      keyProviders.map(async (provider) => [provider, await hasApiKey(provider)] as const)
    );
    return Object.fromEntries(entries);
  }, [hasApiKey, keyProviders]);

  useEffect(() => {
    let cancelled = false;
    if (keyProviders.length === 0) {
      setProviderKeyStatus({});
      return () => {
        cancelled = true;
      };
    }
    loadProviderKeyStatus()
      .then((status) => {
        if (!cancelled) setProviderKeyStatus(status);
      })
      .catch(() => {
        if (!cancelled) setProviderKeyStatus({});
      });
    return () => {
      cancelled = true;
    };
  }, [apiKeyVersion, keyProviders.length, loadProviderKeyStatus]);

  const trimmedQuery = query.trim().toLowerCase();
  const matchesQuery = (label: string, id: string) =>
    !trimmedQuery || label.toLowerCase().includes(trimmedQuery) || id.toLowerCase().includes(trimmedQuery);
  const providerGroupMatchesQuery = (group: ByokProviderModelGroup): ByokProviderModelGroup | null => {
    if (!trimmedQuery) return group;
    const displayName = providerDisplayName(group.providerType, providerInfo);
    if (matchesQuery(displayName, group.providerType)) return group;
    const models = group.models.filter((entry) => matchesQuery(entry.label, entry.model));
    return models.length > 0 ? { ...group, models } : null;
  };

  const visiblePlanModels = planReady
    ? planModels.filter((entry) => matchesQuery(entry.displayName, entry.slug) || matchesQuery('ChatGPT plan', ''))
    : [];
  const showConnectPlan = !planReady && matchesQuery('Connect ChatGPT Plus or Pro plan', '');
  const visibleLocal = localEntries.filter((m) => matchesQuery(m.displayName, m.model));
  const visibleKeyProviderGroups = keyProviderGroups
    .map(providerGroupMatchesQuery)
    .filter((group): group is ByokProviderModelGroup => group !== null);
  const showLocalSection = !trimmedQuery || visibleLocal.length > 0 || !localCatalog;
  const localSectionCollapsed = localModelsCollapsed && !trimmedQuery;

  const totalEntries =
    localEntries.length +
    (planReady ? planModels.length : 0) +
    keyProviderGroups.reduce((n, group) => n + group.models.length + 1, 0);
  const showSearch = totalEntries > SEARCH_THRESHOLD;

  // Trigger label.
  const isProSelection = providerType === 'glasswork_pro' || providerType === 'glasswork_cloud';
  const isLocalSelection = providerType === 'ollama';
  const localSelectionLabel = useMemo(() => {
    if (!isLocalSelection) return undefined;
    return localEntries.find((entry) => entry.model === model)?.displayName;
  }, [isLocalSelection, localEntries, model]);
  const byokSelectionLabel = useMemo(() => {
    return keyProviderGroups
      .find((group) => group.providerType === providerType)
      ?.models.find((entry) => entry.model === model)?.label;
  }, [keyProviderGroups, providerType, model]);
  const isPlanSelection = providerType === CHATGPT_PROVIDER_ID;
  const planSelectionLabel = isPlanSelection
    ? planModels.find((entry) => entry.slug === model)?.displayName
    : undefined;
  const label = isProSelection
    ? 'Choose model'
    : planSelectionLabel ?? localSelectionLabel ?? byokSelectionLabel ?? model ?? 'Choose model';
  const embedderStatusById = useMemo(() => {
    const byId = new Map<string, LocalEmbeddingModelStatus>();
    for (const status of localRuntime?.embeddingModels ?? []) {
      byId.set(status.id, status);
    }
    return byId;
  }, [localRuntime]);
  const selectedEmbedder = normalizedGroundedResearchEmbedder(groundedResearchEmbedder?.value);
  const embedderLabel = groundedResearchEmbedderLabel(selectedEmbedder);

  const requestEmbedderChange = (value: string) => {
    if (value === selectedEmbedder) return;
    setMenuOpen(false);
    setPendingEmbedder(value);
  };

  const handleNativeDownload = async (modelId: string, e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    if (nativeInstalling || !nativeEventsReady) return;
    setNativeInstalling(modelId);
    setNativeProgress((previous) => ({ ...previous, [modelId]: {
      modelId, status: 'downloading', progress: 0, downloadedBytes: 0,
      totalBytes: nativeStatuses[modelId]?.totalBytes ?? 0, message: 'Starting download…',
    } }));
    try {
      const status = await nativeEmbeddings.install({ modelId });
      setNativeStatuses((previous) => ({ ...previous, [modelId]: status }));
      setNativeProgress((previous) => ({ ...previous, [modelId]: {
        modelId, status: 'completed', progress: 1, downloadedBytes: status.downloadedBytes,
        totalBytes: status.totalBytes, message: status.message,
      } }));
      // Download completion never changes the global embedder preference.
    } catch (error) {
      const detail = nativeEmbeddingError(error);
      setNativeProgress((previous) => ({ ...previous, [modelId]: {
        modelId, status: detail.code === 'cancelled' ? 'cancelled' : 'failed',
        progress: previous[modelId]?.progress ?? 0,
        downloadedBytes: previous[modelId]?.downloadedBytes ?? 0,
        totalBytes: previous[modelId]?.totalBytes ?? 0, message: detail.message,
      } }));
    } finally {
      setNativeInstalling(null);
      setNativeCancelling(null);
      await refreshNativeStatus();
    }
  };

  const handleNativeCancel = async (modelId: string, e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    setNativeCancelling(modelId);
    try {
      await nativeEmbeddings.cancel({ modelId });
    } catch (error) {
      setNativeCancelling(null);
      showError(nativeEmbeddingError(error).message, 'Could not stop embedder download', { force: true });
      await refreshNativeStatus();
    }
  };

  const selectLocalModel = (entry: LocalModelCatalogEntry) => onChange(entry.providerType, entry.model);
  const selectByokModel = (entry: ByokPickerModel) => onChange(entry.providerType, entry.model);
  const connectApiKey = (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    // Close the picker before opening Settings: an open Radix modal
    // dropdown paints over the equal-z-index Settings overlay AND holds a
    // body-wide pointer-events lock that makes the modal unclickable.
    setMenuOpen(false);
    setShowSettings(true, 'models');
  };
  /** OpenRouter gives a key through the browser; its dialog also leads to the
   *  key field. */
  const connectOpenRouter = (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    setMenuOpen(false);
    setConnectingOpenRouter(true);
  };

  // Every local embedder row links its weights' license, so the terms
  // (the Gemma Terms of Use for EmbeddingGemma 300M) sit beside each
  // Download or Pull button.
  const handleOpenLicense = async (url: string, e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    try {
      await openInBrowser(url);
    } catch (error) {
      // The Workroom hides unforced toasts; this failed a direct click.
      showError(error, 'Could not open the license', { force: true });
    }
  };

  const handleInstallOllama = async (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    try {
      await openInBrowser(localRuntime?.installUrl ?? 'https://ollama.com/download');
    } catch (error) {
      showError(error, 'Could not open Ollama download');
    }
  };

  // Takes the minimum a pull needs, so curated embedding tags reuse the
  // exact download/cancel/progress path the chat models already have.
  const handlePullLocalModel = async (
    entry: { model: string; displayName: string },
    e: React.MouseEvent
  ) => {
    e.preventDefault();
    e.stopPropagation();
    if (pullingModel) return;
    setPullingModel(entry.model);
    setPullProgress((prev) => ({
      ...prev,
      [entry.model]: { status: 'starting', message: 'Starting local model download.', progress: null },
    }));
    try {
      await api.localModelPull(entry.model);
      setPullProgress((prev) => ({
        ...prev,
        [entry.model]: { status: 'completed', message: 'Local model is ready.', progress: 1 },
      }));
      showSuccess(`${entry.displayName} is ready`);
      await refreshLocalRuntime();
    } catch (error) {
      if (String(error).includes(STOPPED_PULL_MESSAGE)) {
        setPullProgress((prev) => ({
          ...prev,
          [entry.model]: {
            status: 'cancelled',
            message: STOPPED_PULL_MESSAGE,
            progress: prev[entry.model]?.progress ?? null,
          },
        }));
        return;
      }
      setPullProgress((prev) => ({
        ...prev,
        [entry.model]: { status: 'failed', message: String(error), progress: prev[entry.model]?.progress ?? null },
      }));
      showError(error, 'Could not prepare local model');
    } finally {
      setPullingModel(null);
    }
  };

  const handleStopLocalModelPull = async (
    entry: { model: string; displayName: string },
    e: React.MouseEvent
  ) => {
    e.preventDefault();
    e.stopPropagation();
    if (pullingModel !== entry.model) return;
    setPullProgress((prev) => ({
      ...prev,
      [entry.model]: {
        status: 'cancel_requested',
        message: 'Stopping local model download.',
        progress: prev[entry.model]?.progress ?? null,
      },
    }));
    try {
      await api.localModelPullCancel(entry.model);
    } catch (error) {
      showError(error, 'Could not stop local model download');
    }
  };

  const handleSearchKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    // Hand ArrowDown/ArrowUp to the menu items and let Escape bubble so
    // Radix closes the dropdown. Every other key belongs to the input —
    // stop it so the menu's typeahead doesn't steal focus mid-word.
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      e.stopPropagation();
      const items = contentRef.current?.querySelectorAll<HTMLElement>(
        '[role="menuitem"]:not([data-disabled]), [role="menuitemcheckbox"]:not([data-disabled])'
      );
      if (items?.length) (e.key === 'ArrowDown' ? items[0] : items[items.length - 1]).focus();
      return;
    }
    if (e.key === 'Escape') return;
    e.stopPropagation();
  };

  const renderLocalItem = (entry: LocalModelCatalogEntry) => {
    const selected = !appModelChoice?.selected && providerType === entry.providerType && model === entry.model;
    const recommended = localCatalog?.recommendedModelId === entry.id;
    const installed = localRuntime?.installedModels.includes(entry.model) === true;
    const progress = pullProgress[entry.model];
    const pulling =
      pullingModel === entry.model && progress?.status !== 'failed' && progress?.status !== 'cancelled';
    const progressPct = progress?.progress == null ? null : Math.round(progress.progress * 100);
    return (
      <DropdownMenuItem
        key={`local/${entry.id}`}
        onClick={() => selectLocalModel(entry)}
        className={cn(selected && 'bg-accent/10 text-accent')}
      >
        <span className="min-w-0 truncate">
          <span className="truncate">{entry.displayName}</span>
          <span className="ml-1 text-xs text-muted-foreground">{entry.model}</span>
        </span>
        {installed ? (
          <span className="ml-auto pl-3 text-xs text-muted-foreground">Installed</span>
        ) : localRuntime?.reachable ? (
          <button
            type="button"
            className="ml-auto inline-flex h-6 shrink-0 items-center gap-1 rounded-sm border border-border px-1.5 text-[11px] text-foreground-secondary hover:border-accent hover:text-accent disabled:cursor-not-allowed disabled:opacity-70"
            disabled={pullingModel != null && !pulling}
            onClick={(e) =>
              void (pulling ? handleStopLocalModelPull(entry, e) : handlePullLocalModel(entry, e))
            }
            title={
              pulling
                ? `Stop downloading ${entry.displayName}`
                : `Download ${entry.displayName} through Ollama`
            }
          >
            {pulling ? <Square className="h-3 w-3" /> : <Download className="h-3 w-3" />}
            {pulling ? (progressPct == null ? 'Stop' : `Stop ${progressPct}%`) : 'Pull'}
          </button>
        ) : (
          <span className="ml-auto pl-3 text-xs text-muted-foreground">
            {recommended ? 'Recommended' : `${entry.requiredMemoryGb} GB`}
          </span>
        )}
      </DropdownMenuItem>
    );
  };

  const renderByokGroup = (group: ByokProviderModelGroup) => {
    const displayName = providerDisplayName(group.providerType, providerInfo);
    const hasKey = providerKeyStatus[group.providerType] === true;
    const collapsed = collapsedKeyProviders[group.providerType] !== false && !trimmedQuery;
    return (
      <div key={group.providerType}>
        <div className="flex items-center gap-1 px-2 py-1 text-xs font-medium text-muted-foreground">
          <button
            type="button"
            className="flex min-w-0 flex-1 items-center gap-1.5 text-left hover:text-foreground"
            onClick={() =>
              setCollapsedKeyProviders((prev) => ({
                ...prev,
                [group.providerType]: collapsed ? false : true,
              }))
            }
          >
            {collapsed ? <ChevronRight className="h-3 w-3" /> : <ChevronDown className="h-3 w-3" />}
            <span className="truncate">{displayName}</span>
          </button>
          {hasKey ? (
            <span className="inline-flex shrink-0 items-center gap-1 text-[11px] text-status-green">
              <Check className="h-3 w-3" />
              Connected
            </span>
          ) : (
            <button
              type="button"
              className="shrink-0 rounded-sm border border-border px-1.5 py-0.5 text-[11px] text-foreground-secondary hover:border-accent hover:text-accent"
              onClick={group.providerType === OPENROUTER_PROVIDER_ID ? connectOpenRouter : connectApiKey}
            >
              {group.providerType !== OPENROUTER_PROVIDER_ID
                ? 'Connect API Key'
                : openRouterWaiting
                  ? 'Finish in browser'
                  : 'Connect OpenRouter'}
            </button>
          )}
        </div>
        {!collapsed &&
          group.models.map((entry) => (
            <DropdownMenuItem
              key={`${group.providerType}/${entry.model}`}
              disabled={!hasKey}
              title={hasKey ? entry.label : `Connect ${displayName} API key first`}
              onClick={hasKey ? () => selectByokModel(entry) : undefined}
              className={cn(
                'pl-7',
                !hasKey && 'text-muted-foreground',
                !appModelChoice?.selected && group.providerType === providerType && entry.model === model && hasKey && 'bg-accent/10 text-accent'
              )}
            >
              <span className="truncate">{entry.label}</span>
            </DropdownMenuItem>
          ))}
      </div>
    );
  };

  const renderEmbedderColumn = () => {
    if (!groundedResearchEmbedder) return null;
    return (
      <div className="max-h-[82vh] min-w-0 overflow-y-auto border-l border-border/70 bg-background-secondary/70 px-2 py-2">
        <div className="mb-2 flex items-center gap-1.5 px-1 text-xs font-semibold uppercase tracking-wider text-muted-foreground">
          <Search className="h-3 w-3" />
          <span>Retrieval embedder</span>
        </div>
        <div className="space-y-1">
          {GROUNDED_RESEARCH_EMBEDDERS.map((entry) => {
            const selected = selectedEmbedder === entry.value;
            if (entry.runtime === 'native') {
              const status = nativeStatuses[entry.localModelId];
              const availability = nativeEmbedderAvailability(status);
              const progress = nativeProgress[entry.localModelId];
              const installing = nativeInstalling === entry.localModelId || status?.state === 'installing';
              const cancelling = nativeCancelling === entry.localModelId;
              const fraction = progress?.progress ?? (status && status.totalBytes > 0 ? status.downloadedBytes / status.totalBytes : 0);
              const percentage = Math.round(Math.min(1, Math.max(0, fraction)) * 100);
              const message = nativeStatusError ?? nativeEventsError ?? (
                progress && (installing || progress.status === 'failed' || progress.status === 'cancelled')
                  ? progress.message : availability.message
              );
              return (
                <div
                  key={entry.value}
                  className={cn('rounded-sm px-2 py-2', selected && 'ring-1 ring-inset ring-accent/60')}
                  data-testid={`native-embedder-${entry.localModelId}`}
                >
                  <DropdownMenuItem
                    disabled={entry.disabled || !availability.selectable || installing}
                    onSelect={() => requestEmbedderChange(entry.value)}
                    className="min-w-0 px-0 py-1"
                    title={entry.label}
                  >
                    <span>{entry.label}</span>
                    {selected && <Check className="ml-1 h-3 w-3 shrink-0 text-accent" />}
                  </DropdownMenuItem>
                  <p className="text-[11px] leading-4 text-muted-foreground">{entry.detail}</p>
                  {(availability.downloadable || installing) && (
                      <button
                        type="button"
                        className="mt-1 inline-flex h-6 min-w-[7.5rem] shrink-0 items-center justify-center gap-1 rounded-sm border border-border px-1.5 text-[11px] text-foreground-secondary hover:border-accent hover:text-accent disabled:cursor-not-allowed disabled:opacity-70"
                        disabled={cancelling || (!installing && (!nativeEventsReady || nativeInstalling !== null))}
                        onClick={(event) => void (installing
                          ? handleNativeCancel(entry.localModelId, event)
                          : handleNativeDownload(entry.localModelId, event))}
                        aria-label={installing ? `Cancel ${entry.label} download` : `Download ${entry.label}`}
                      >
                        {installing ? <Square className="h-3 w-3" /> : <Download className="h-3 w-3" />}
                        {cancelling ? 'Stopping…' : installing ? `Cancel ${percentage}%` : `Download (~${Math.round(entry.downloadBytes / 1_000_000)} MB)`}
                      </button>
                  )}
                  <button
                    type="button"
                    className="mt-1 block text-[11px] leading-4 text-muted-foreground hover:text-foreground hover:underline"
                    onClick={(event) => void handleOpenLicense(entry.license.url, event)}
                  >
                    License: {entry.license.name}
                  </button>
                  <p className={cn('mt-1 text-[11px] leading-4', progress?.status === 'failed' ? 'text-status-red' : 'text-muted-foreground')} role="status">
                    {message}
                  </p>
                  {installing && (
                    <div role="progressbar" aria-label={`${entry.label} download`} aria-valuemin={0} aria-valuemax={100} aria-valuenow={percentage} className="mt-1 h-1 overflow-hidden rounded bg-background-tertiary">
                      <div className="h-full bg-accent" style={{ width: `${percentage}%` }} />
                    </div>
                  )}
                </div>
              );
            }
            // A curated local embedder is only usable once its tag is
            // pulled. Report that instead of an unconditional "Available",
            // and offer the download right here.
            const tag = entry.ollamaTag;
            const status = entry.localModelId
              ? embedderStatusById.get(entry.localModelId)
              : undefined;
            const installed = status?.installed === true;
            const runtimeDown = Boolean(tag) && localRuntime?.reachable === false;
            // Offer the download only once the runtime has answered, the
            // same bar the chat-model rows use.
            const canPull = localRuntime?.reachable === true;
            const progress = tag ? pullProgress[tag] : undefined;
            const pulling =
              tag != null &&
              pullingModel === tag &&
              progress?.status !== 'failed' &&
              progress?.status !== 'cancelled';
            const progressPct =
              progress?.progress == null ? null : Math.round(progress.progress * 100);
            const pullTarget = tag ? { model: tag, displayName: entry.label } : null;
            const license = entry.runtime === 'ollama' ? entry.license : null;
            const disabled = entry.disabled || runtimeDown;
            return (
              <DropdownMenuItem
                key={entry.value}
                disabled={disabled}
                onClick={() => requestEmbedderChange(entry.value)}
                className={cn(
                  'flex-col items-start gap-0.5 whitespace-normal px-2 py-2',
                  selected && 'bg-accent/10 text-accent',
                  disabled && 'text-muted-foreground'
                )}
              >
                <span className="flex w-full min-w-0 items-center gap-2">
                  <span className="min-w-0 flex-1 truncate">{entry.label}</span>
                  {pullTarget && !installed && canPull ? (
                    <button
                      type="button"
                      className="shrink-0 inline-flex h-6 items-center gap-1 rounded-sm border border-border px-1.5 text-[11px] text-foreground-secondary hover:border-accent hover:text-accent disabled:cursor-not-allowed disabled:opacity-70"
                      disabled={pullingModel != null && !pulling}
                      onClick={(e) =>
                        void (pulling
                          ? handleStopLocalModelPull(pullTarget, e)
                          : handlePullLocalModel(pullTarget, e))
                      }
                      title={
                        pulling
                          ? `Stop downloading ${entry.label}`
                          : `Download ${entry.label} through Ollama`
                      }
                    >
                      {pulling ? <Square className="h-3 w-3" /> : <Download className="h-3 w-3" />}
                      {pulling ? (progressPct == null ? 'Stop' : `Stop ${progressPct}%`) : 'Pull'}
                    </button>
                  ) : (
                    <span className="shrink-0 text-[11px] text-muted-foreground">
                      {runtimeDown
                        ? 'Needs Ollama'
                        : installed
                        ? 'Installed'
                        : entry.badge}
                    </span>
                  )}
                </span>
                <span className="text-[11px] leading-4 text-muted-foreground">{entry.detail}</span>
                {license && (
                  <button
                    type="button"
                    className="text-[11px] leading-4 text-muted-foreground hover:text-foreground hover:underline"
                    onClick={(e) => void handleOpenLicense(license.url, e)}
                  >
                    License: {license.name}
                  </button>
                )}
                {selected && pullTarget && !installed && (
                  <span className="text-[11px] leading-4 text-amber-300">
                    {runtimeDown
                      ? 'Ollama is not running, so indexing falls back to hash vectors.'
                      : `Not downloaded yet — indexing falls back to hash vectors until you pull ${tag}.`}
                  </span>
                )}
              </DropdownMenuItem>
            );
          })}
        </div>
      </div>
    );
  };

  const handleOpenChange = (open: boolean) => {
    if (!open) {
      setQuery('');
      return;
    }
    // Land focus in the search box once Radix has mounted the content;
    // falls through harmlessly when the search row isn't rendered.
    void refreshRouterCatalog(true);
    void loadProviderKeyStatus()
      .then(setProviderKeyStatus)
      .catch(() => {});
    void refreshPlan().then((status) => (chatGptPlanReady(status) ? loadPlanModels() : undefined));
    requestAnimationFrame(() => searchRef.current?.focus());
  };

  // "Choose another model" on a run that met the plan's limit opens this menu.
  const openMenu = useRef(() => {});
  openMenu.current = () => {
    setMenuOpen(true);
    handleOpenChange(true);
  };
  useEffect(() => {
    const trigger = triggerRef.current;
    const open = () => openMenu.current();
    trigger?.addEventListener(OPEN_MODEL_PICKER_EVENT, open);
    return () => trigger?.removeEventListener(OPEN_MODEL_PICKER_EVENT, open);
  }, []);

  return (
    <>
    <DropdownMenu
      open={menuOpen}
      onOpenChange={(open) => {
        setMenuOpen(open);
        handleOpenChange(open);
      }}
    >
      <DropdownMenuTrigger asChild>
        <button
          ref={triggerRef}
          className={cn(
            'inline-flex items-center gap-1.5 border border-border bg-background-tertiary text-xs hover:bg-background-hover',
            triggerVariant === 'compact'
              ? 'h-8 rounded-full px-2.5'
              : 'rounded-md px-2 py-1',
            className
          )}
          title={error ? `Model picker error: ${error}` : 'Pick model'}
          aria-label={`Model: ${label}`}
          {...{ [MODEL_PICKER_TRIGGER_ATTRIBUTE]: '' }}
        >
          {triggerVariant === 'default' && <Box className="h-3.5 w-3.5" />}
          <span className="max-w-[180px] truncate">{label}</span>
          <ChevronDown className="h-3 w-3 opacity-60" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent
        ref={contentRef}
        align="end"
        className={cn(
          'max-h-[82vh] overflow-hidden',
          showEmbedderPicker ? 'w-[42rem]' : 'w-80'
        )}
      >
        <div className={cn('max-h-[82vh]', showEmbedderPicker && 'grid grid-cols-[minmax(0,1fr)_18rem]')}>
          <div className="max-h-[82vh] min-w-0 overflow-y-auto">
            {showEmbedderPicker && (
              <div className="border-b border-border px-3 py-2 text-xs text-muted-foreground">
                <span className="font-medium text-foreground">Answer model:</span> {label}
                <span className="mx-1.5 text-muted-foreground/60">/</span>
                <span className="font-medium text-foreground">Embedder:</span> {embedderLabel}
              </div>
            )}
            {showSearch && (
              <div className="sticky -top-1 z-10 -mx-1 -mt-1 mb-1 flex items-center gap-1.5 border-b border-border bg-popover px-3 py-2">
                <Search className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                <input
                  ref={searchRef}
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  onKeyDown={handleSearchKeyDown}
                  placeholder="Search models..."
                  className="w-full bg-transparent text-sm outline-none placeholder:text-muted-foreground"
                />
              </div>
            )}

            {appModelChoice && 'use my app model'.includes(trimmedQuery) && (
              <DropdownMenuCheckboxItem
                checked={appModelChoice.selected}
                onSelect={appModelChoice.onSelect}
                aria-label="Use my app model"
              >
                Use my app model
                <span className="ml-auto pl-2 text-xs text-muted-foreground">
                  {appModelChoice.scope === 'task' ? 'This task' : 'New research tasks'}
                </span>
              </DropdownMenuCheckboxItem>
            )}
            {planReady && (visiblePlanModels.length > 0 || (!trimmedQuery && planModels.length === 0)) && (
              <>
                <DropdownMenuLabel className="text-xs uppercase tracking-wider text-muted-foreground">
                  ChatGPT plan
                </DropdownMenuLabel>
                {planModels.length === 0 && (
                  <DropdownMenuItem disabled className="whitespace-normal">
                    {planModelsError ?? 'Loading your plan’s models...'}
                  </DropdownMenuItem>
                )}
                {visiblePlanModels.map((entry) => (
                  <DropdownMenuItem
                    key={`${CHATGPT_PROVIDER_ID}/${entry.slug}`}
                    onClick={() => onChange(CHATGPT_PROVIDER_ID, entry.slug)}
                    className={cn(
                      !appModelChoice?.selected && isPlanSelection && model === entry.slug && 'bg-accent/10 text-accent'
                    )}
                  >
                    <span className="truncate">{entry.displayName}</span>
                  </DropdownMenuItem>
                ))}
                <DropdownMenuSeparator />
              </>
            )}
            {showConnectPlan && (
              <>
                <DropdownMenuLabel className="text-xs uppercase tracking-wider text-muted-foreground">
                  ChatGPT plan
                </DropdownMenuLabel>
                <DropdownMenuItem
                  className="whitespace-normal"
                  onSelect={() => {
                    setMenuOpen(false);
                    setConnectingPlan(true);
                  }}
                >
                  {planStatus?.state === 'signing_in' ? (
                    <>
                      <Loader2 className="mr-2 h-3.5 w-3.5 shrink-0 animate-spin" aria-hidden />
                      Finish signing in to ChatGPT in your browser.
                    </>
                  ) : planStatus?.state === 'signed_in' ? (
                    'Turn on plan use'
                  ) : (
                    'Connect ChatGPT Plus or Pro'
                  )}
                </DropdownMenuItem>
                <DropdownMenuSeparator />
              </>
            )}
            {(!trimmedQuery || visibleKeyProviderGroups.length > 0) && (
              <>
                <DropdownMenuLabel className="flex items-center gap-1.5 text-xs uppercase tracking-wider text-muted-foreground">
                  <KeyRound className="h-3 w-3" />
                  Your API keys
                </DropdownMenuLabel>
                {visibleKeyProviderGroups.map(renderByokGroup)}
              </>
            )}

            {showLocalSection && (
              <>
                <DropdownMenuSeparator />
                <div className="px-2 py-1.5">
                  <button
                    type="button"
                    className="flex w-full items-center gap-1.5 text-left text-xs font-semibold uppercase tracking-wider text-muted-foreground hover:text-foreground"
                    onClick={() => setLocalModelsCollapsed((collapsed) => !collapsed)}
                  >
                    {localSectionCollapsed ? (
                      <ChevronRight className="h-3 w-3" />
                    ) : (
                      <ChevronDown className="h-3 w-3" />
                    )}
                    <Cpu className="h-3 w-3" />
                    <span>Local on this device</span>
                  </button>
                  {!localSectionCollapsed && (
                    <div className="pt-1 text-[11px] leading-4 text-muted-foreground">
                      {localRuntimeLoading && !localRuntime
                        ? 'Checking the local runtime...'
                        : localRuntime?.reachable === false
                        ? 'Download Ollama to run models locally for free.'
                        : localRuntime?.health === 'missing_recommended_model'
                        ? 'Ollama is running. Pull a model once, then it runs locally.'
                        : 'Runs through Ollama on macOS, Windows, and Linux. No hosted account required.'}
                    </div>
                  )}
                  {!localSectionCollapsed && localRuntime?.mlx.supported && (
                    <div className="pt-1 text-[11px] leading-4 text-muted-foreground">
                      {localRuntime.mlx.recommendation}
                    </div>
                  )}
                </div>
                {!localSectionCollapsed && (
                  <>
                    {localRuntime?.reachable === false && (
                      <DropdownMenuItem onClick={handleInstallOllama}>
                        <ExternalLink className="mr-2 h-3.5 w-3.5" />
                        Install Ollama
                      </DropdownMenuItem>
                    )}
                    {!localCatalog && <DropdownMenuItem disabled>Loading local catalog...</DropdownMenuItem>}
                    {visibleLocal.map(renderLocalItem)}
                  </>
                )}
              </>
            )}

            {statusFooter && (
              <>
                <DropdownMenuSeparator />
                <div className="flex flex-wrap items-center gap-1.5 px-2 py-1.5">{statusFooter}</div>
              </>
            )}
          </div>
          {renderEmbedderColumn()}
        </div>
      </DropdownMenuContent>
    </DropdownMenu>
    {isPlanSelection && planReady && <ChatGptPlanIndicator />}
    <ChatGptConnectDialog open={connectingPlan} onClose={closeConnectPlan} returnFocus={triggerRef} />
    <OpenRouterConnectDialog open={connectingOpenRouter} onClose={closeConnectOpenRouter} returnFocus={triggerRef} />
    <Dialog open={pendingEmbedder !== null} onOpenChange={(open) => { if (!open) setPendingEmbedder(null); }}>
      <DialogContent className="max-w-md gap-4 p-5" onCloseAutoFocus={(event) => {
        event.preventDefault();
        triggerRef.current?.focus();
      }}>
        <DialogHeader>
          <DialogTitle className="text-base">Use {groundedResearchEmbedderLabel(pendingEmbedder)} for retrieval?</DialogTitle>
          <DialogDescription className="pt-1 text-xs leading-5">
            This changes the retrieval embedder for all projects. Each project rebuilds its index on its next refresh. Retrieval continues using the best-covered available index while rebuilding.
          </DialogDescription>
        </DialogHeader>
        <DialogFooter>
          <Button variant="outline" size="sm" onClick={() => setPendingEmbedder(null)}>Cancel</Button>
          <Button size="sm" onClick={() => {
            if (pendingEmbedder) groundedResearchEmbedder?.onChange(pendingEmbedder);
            setPendingEmbedder(null);
          }}>Use embedder</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
    </>
  );
}

function fallbackByokModels(providerType: string): ByokPickerModel[] {
  return (MODELS[providerType] ?? [])
    .map((entry) => ({
      providerType,
      model: entry.value,
      label: entry.label,
      routerModelId: `${providerType}/${entry.value}`,
    }))
    .sort(compareByokModelLabels);
}

function providerDisplayName(
  provider: string,
  providerInfo: Record<string, ProviderInfo> = PROVIDER_INFO
): string {
  const label = providerInfo[provider]?.name;
  if (label) return label;
  return provider
    .split(/[_\s-]+/)
    .filter(Boolean)
    .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
    .join(' ');
}
