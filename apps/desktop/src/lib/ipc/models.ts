// LLM types
export interface ToolCall {
  id: string;
  function: {
    name: string;
    arguments: string;
  };
}

export interface ToolDefinition {
  name: string;
  description: string;
  parameters: Record<string, unknown>;
}

export interface ProviderCatalogEntry {
  id: string;
  name: string;
  requiresApiKey: boolean;
  defaultModel: string;
  source: string;
}

/** `llm_check_api_key`'s request: one short chat to `model` with `apiKey`. */
export interface LlmCheckApiKeyRequest {
  providerType: string;
  model: string;
  apiKey: string;
}

/** How a key check ended (`llm/key_check.rs` KeyCheckOutcome). */
export type ApiKeyCheckOutcome = 'ok' | 'invalid_key' | 'billing' | 'unreachable' | 'failed';

export interface ApiKeyCheck {
  outcome: ApiKeyCheckOutcome;
  /** The provider's own message, key scrubbed; null on `ok`. */
  detail: string | null;
}

export interface ModelInfo {
  id: string;
  name: string;
  contextLength?: number;
  supportsVision: boolean;
  supportsTools: boolean;
}

export type LocalHardwareClass = 'small' | 'balanced' | 'high';

export interface LocalHardwareSnapshot {
  os: string;
  arch: string;
  cpuThreads: number;
  memoryBytes?: number | null;
  hardwareClass: LocalHardwareClass;
  supportsManagedSidecar: boolean;
}

export interface LocalModelRuntime {
  id: string;
  providerType: string;
  displayName: string;
  endpoint: string;
  managedState: string;
  supportedPlatforms: string[];
}

export interface LocalModelCatalogEntry {
  id: string;
  displayName: string;
  providerType: string;
  model: string;
  runtimeId: string;
  role: string;
  requiredMemoryGb: number;
  contextWindowTokens: number;
  supportsTools: boolean;
  supportsVision: boolean;
  licenseName: string;
  licenseUrl: string;
  recommendedFor: LocalHardwareClass[];
}

export interface LocalModelCatalog {
  object: 'glasswork.localModelCatalog';
  version: number;
  defaultModelId: string;
  recommendedModelId: string;
  hardware: LocalHardwareSnapshot;
  runtime: LocalModelRuntime;
  models: LocalModelCatalogEntry[];
}

export type LocalModelRuntimeHealth =
  | 'ready'
  | 'missing_runtime'
  | 'missing_recommended_model'
  | 'unsupported_platform';

export interface LocalMlxBackend {
  appleSilicon: boolean;
  unifiedMemorySufficient: boolean;
  ollamaVersion?: string | null;
  mlxCapableVersion: boolean;
  envRequested: boolean;
  supported: boolean;
  recommendation: string;
}

export interface LocalEmbeddingModelStatus {
  id: string;
  installed: boolean;
}

export interface LocalModelRuntimeStatus {
  runtimeId: string;
  endpoint: string;
  reachable: boolean;
  version?: string | null;
  installedModels: string[];
  /** Installed models whose Ollama metadata confirms local completion. */
  chatModels: string[];
  defaultModelId: string;
  defaultAvailable: boolean;
  recommendedModelId: string;
  recommendedAvailable: boolean;
  health: LocalModelRuntimeHealth;
  managedState: string;
  sidecarBundled: boolean;
  installUrl: string;
  // Required, not optional: the Rust command always returns both, the e2e
  // mock carries both, and a contract lock keeps them that way. Optional
  // here is how they stayed unread.
  mlx: LocalMlxBackend;
  embeddingModels: LocalEmbeddingModelStatus[];
}

export interface LocalModelPullResponse {
  model: string;
  completed: boolean;
}

export interface LocalModelPullEvent {
  model: string;
  status: string;
  progress?: number | null;
  message: string;
  digest?: string | null;
}
