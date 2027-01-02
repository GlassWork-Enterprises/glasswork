/**
 * GlassRouter's versioned provider/model catalog.
 *
 * One repository boundary owns network refresh, schema validation, durable
 * last-good recovery, and the bundled offline snapshot. UI callers receive a
 * ready-to-use catalog and never merge model metadata or infer provider ids.
 * While `PRODUCT_AVAILABILITY.liveModelCatalog` is off, the bundled snapshot
 * is the catalog and nothing is fetched.
 */

import bundledCatalog from '@/catalog/model-catalog.v1.json';
import { PRODUCT_AVAILABILITY } from './productAvailability';
import { api } from './tauri';

export const ROUTER_CATALOG_URL_KEY = 'glasswork.routerCatalogUrl';
export const ROUTER_CATALOG_LAST_GOOD_KEY = 'glasswork.routerCatalog.lastGood.v1';
const DEFAULT_CATALOG_URL = 'https://api.glasswork.app/v1/catalog';
const GLASSWORK_TENANT_ID = 'glasswork';
const CATALOG_SCHEMA_VERSION = 1;
const CATALOG_TTL_MS = 15 * 60 * 1000;
const FETCH_TIMEOUT_MS = 10_000;

export interface RouterCatalogPricing {
  inputUsdPerMillionTokens: number;
  outputUsdPerMillionTokens: number;
  currency: 'USD';
  basis: string;
}

const EFFORT_LEVELS = ['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'] as const;
export type RouterEffortLevel = (typeof EFFORT_LEVELS)[number];

export interface RouterReasoningEfforts {
  /** Weakest first. */
  supported: RouterEffortLevel[];
  /** What a run uses when no level is chosen, when known. */
  default?: RouterEffortLevel;
}

export interface RouterCatalogBinding {
  channel: 'managed' | 'byok';
  providerId: string;
  modelId: string;
  selectable: boolean;
  contextWindowTokens: number;
  maxOutputTokens?: number;
  supportsTools: boolean;
  supportsVision: boolean;
  supportsEmbeddings: boolean;
  pricing?: RouterCatalogPricing;
  /** Absent when the model takes no effort level. */
  reasoningEfforts?: RouterReasoningEfforts;
}

export interface RouterCatalogModel {
  id: string;
  displayName: string;
  family: string;
  ownedBy: string;
  selectable: boolean;
  aliases: string[];
  contextWindowTokens: number;
  maxOutputTokens?: number;
  supportsTools: boolean;
  supportsVision: boolean;
  supportsEmbeddings: boolean;
  qualityTier?: string;
  bindings: RouterCatalogBinding[];
}

export interface RouterCatalogProvider {
  id: string;
  displayName: string;
  clientAliases: string[];
}

export interface RouterCatalogRoute {
  id: string;
  displayName: string;
  description?: string;
  contextWindowTokens: number;
  aliases: string[];
}

export interface RouterFreeTier {
  models: string[];
}

export interface RouterCatalog {
  source: 'live' | 'last-good' | 'bundled';
  schemaVersion: 1;
  revision: string;
  defaultModel: string;
  providers: RouterCatalogProvider[];
  models: RouterCatalogModel[];
  routes: RouterCatalogRoute[];
  freeTier: RouterFreeTier | null;
  availableManagedModelIds: string[];
}

export interface ByokPickerModel {
  providerType: string;
  model: string;
  label: string;
  routerModelId: string;
}

export interface ByokProviderModelGroup {
  providerType: string;
  models: ByokPickerModel[];
}

export const BAKED_FALLBACK = parseVersionedCatalog(bundledCatalog, 'bundled');

let cached: { catalog: RouterCatalog; fetchedAt: number } | null = null;
let inflight: Promise<RouterCatalog> | null = null;

export function routerCatalogUrl(): string {
  try {
    const override = typeof localStorage !== 'undefined'
      ? localStorage.getItem(ROUTER_CATALOG_URL_KEY)
      : null;
    if (override?.trim()) return override.trim();
  } catch {
    // Restricted/test contexts use the production endpoint.
  }
  return DEFAULT_CATALOG_URL;
}

/** Resolve live → persisted last-good → bundled, while always retrying live;
 *  the bundled catalog alone while the live catalog is off. */
export async function getRouterCatalog(): Promise<RouterCatalog> {
  if (!PRODUCT_AVAILABILITY.liveModelCatalog) return BAKED_FALLBACK;
  if (cached && Date.now() - cached.fetchedAt < CATALOG_TTL_MS) return cached.catalog;
  if (inflight) return inflight;
  inflight = fetchCatalog().finally(() => {
    inflight = null;
  });
  return inflight;
}

export function clearRouterCatalogCache(): void {
  cached = null;
  inflight = null;
}

async function fetchCatalog(): Promise<RouterCatalog> {
  try {
    const payload = await fetchCatalogPayload(routerCatalogUrl());
    const catalog = parseCatalog(payload, 'live');
    persistLastGood(payload);
    cached = { catalog, fetchedAt: Date.now() };
    return catalog;
  } catch {
    return loadLastGood() ?? BAKED_FALLBACK;
  }
}

async function fetchCatalogPayload(url: string): Promise<unknown> {
  if (hasTauriBridge()) return api.routerCatalogFetch(url);
  const response = await fetch(url, { signal: AbortSignal.timeout(FETCH_TIMEOUT_MS) });
  if (!response.ok) throw new Error(`catalog request failed: ${response.status}`);
  return response.json();
}

function hasTauriBridge(): boolean {
  return (
    typeof window !== 'undefined' &&
    ('__TAURI_INTERNALS__' in window || '__TAURI__' in window)
  );
}

function persistLastGood(payload: unknown): void {
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem(ROUTER_CATALOG_LAST_GOOD_KEY, JSON.stringify(payload));
    }
  } catch {
    // Persistence is a resilience layer; the bundled catalog still works.
  }
}

function loadLastGood(): RouterCatalog | null {
  try {
    const raw = typeof localStorage !== 'undefined'
      ? localStorage.getItem(ROUTER_CATALOG_LAST_GOOD_KEY)
      : null;
    return raw ? parseCatalog(JSON.parse(raw), 'last-good') : null;
  } catch {
    return null;
  }
}

function parseCatalog(payload: unknown, source: RouterCatalog['source']): RouterCatalog {
  const input = record(payload, 'catalog');
  if (input.object !== 'glassrouter.catalog') throw new Error('not a GlassRouter catalog');
  if (input.schema_version === CATALOG_SCHEMA_VERSION) {
    return parseVersionedCatalog(input, source);
  }
  return parseLegacyCatalog(input, source);
}

function parseVersionedCatalog(
  payload: unknown,
  source: RouterCatalog['source']
): RouterCatalog {
  const input = record(payload, 'catalog');
  if (input.schema_version !== CATALOG_SCHEMA_VERSION) {
    throw new Error(`unsupported catalog schema: ${String(input.schema_version)}`);
  }
  const providers = array(input.catalog_providers, 'catalog_providers').map(parseProvider);
  const models = array(input.models, 'models').map(parseModel);
  const routes = array(input.routes, 'routes').map(parseRoute);
  assertUnique(providers.map((provider) => provider.id), 'provider id');
  assertUnique(models.map((model) => model.id), 'model id');
  assertUnique(routes.flatMap((route) => [route.id, ...route.aliases]), 'route id or alias');
  const defaultModel = text(input.default_model, 'default_model');
  const revision = text(input.revision, 'revision');
  if (!/^sha256:[a-f0-9]{64}$/.test(revision)) throw new Error('invalid catalog revision');
  if (!models.some((model) => model.id === defaultModel)) {
    throw new Error(`catalog default model is missing: ${defaultModel}`);
  }
  const providerIds = new Set(providers.map((provider) => provider.id));
  const bindingKeys = new Set<string>();
  for (const model of models) {
    for (const binding of model.bindings) {
      if (!providerIds.has(binding.providerId)) {
        throw new Error(`${model.id} references unknown provider ${binding.providerId}`);
      }
      const key = `${binding.channel}:${binding.providerId}:${binding.modelId}`;
      if (bindingKeys.has(key)) throw new Error(`duplicate catalog binding: ${key}`);
      bindingKeys.add(key);
    }
  }
  const freeTier = parseFreeTier(input.free_tier) ?? parseTenantFreeTier(input.tenants);
  for (const modelId of freeTier?.models ?? []) {
    const model = models.find((candidate) => candidate.id === modelId);
    if (!model?.bindings.some((binding) => binding.channel === 'managed' && binding.selectable)) {
      throw new Error(`free-tier model has no selectable managed binding: ${modelId}`);
    }
  }
  const availableManagedModelIds = stringArray(input.available_managed_model_ids) ??
    models.flatMap((model) =>
      model.bindings.some((binding) => binding.channel === 'managed') ? [model.id] : []
    );
  const managedModelIds = new Set(models.flatMap((model) =>
    model.bindings.some((binding) => binding.channel === 'managed') ? [model.id] : []
  ));
  for (const modelId of availableManagedModelIds) {
    if (!managedModelIds.has(modelId)) throw new Error(`unknown available managed model: ${modelId}`);
  }
  return {
    source,
    schemaVersion: CATALOG_SCHEMA_VERSION,
    revision,
    defaultModel,
    providers,
    models,
    routes,
    freeTier,
    availableManagedModelIds,
  };
}

/** Transitional adapter for already-deployed pre-v1 GlassRouter responses. */
function parseLegacyCatalog(
  input: Record<string, unknown>,
  source: RouterCatalog['source']
): RouterCatalog {
  const liveModels = Array.isArray(input.models) ? input.models : [];
  const liveById = new Map(
    liveModels
      .filter((value): value is Record<string, unknown> => isRecord(value) && typeof value.id === 'string')
      .map((value) => [value.id as string, value])
  );
  const models = BAKED_FALLBACK.models.map((model) => {
    const live = liveById.get(model.id);
    if (!live) return model;
    return {
      ...model,
      displayName: optionalText(live.display_name) ?? model.displayName,
      contextWindowTokens: optionalPositiveNumber(live.context_window_tokens) ?? model.contextWindowTokens,
      supportsTools: typeof live.supports_tools === 'boolean' ? live.supports_tools : model.supportsTools,
      supportsVision: typeof live.supports_vision === 'boolean' ? live.supports_vision : model.supportsVision,
    };
  });
  return {
    ...BAKED_FALLBACK,
    source,
    revision: 'legacy-live',
    defaultModel: optionalText(input.default_model) ?? BAKED_FALLBACK.defaultModel,
    models,
    routes: parseLegacyRoutes(input.routes),
    freeTier: parseTenantFreeTier(input.tenants) ?? BAKED_FALLBACK.freeTier,
    availableManagedModelIds: [...liveById.keys()],
  };
}

function parseProvider(value: unknown): RouterCatalogProvider {
  const input = record(value, 'provider');
  return {
    id: text(input.id, 'provider.id'),
    displayName: text(input.display_name, 'provider.display_name'),
    clientAliases: stringArray(input.client_aliases) ?? [],
  };
}

function parseModel(value: unknown): RouterCatalogModel {
  const input = record(value, 'model');
  const bindings = array(input.bindings, 'model.bindings').map(parseBinding);
  if (bindings.length === 0) throw new Error('catalog model has no bindings');
  return {
    id: text(input.id, 'model.id'),
    displayName: text(input.display_name, 'model.display_name'),
    family: text(input.family, 'model.family'),
    ownedBy: text(input.owned_by, 'model.owned_by'),
    selectable: input.selectable !== false,
    aliases: stringArray(input.aliases) ?? [],
    contextWindowTokens: positiveNumber(input.context_window_tokens, 'model.context_window_tokens'),
    maxOutputTokens: optionalPositiveNumber(input.max_output_tokens),
    supportsTools: input.supports_tools === true,
    supportsVision: input.supports_vision === true,
    supportsEmbeddings: input.supports_embeddings === true,
    qualityTier: optionalText(input.quality_tier),
    bindings,
  };
}

function parseBinding(value: unknown): RouterCatalogBinding {
  const input = record(value, 'binding');
  const channel = input.channel;
  if (channel !== 'managed' && channel !== 'byok') throw new Error('invalid binding channel');
  return {
    channel,
    providerId: text(input.provider_id, 'binding.provider_id'),
    modelId: text(input.model_id, 'binding.model_id'),
    selectable: input.selectable !== false,
    contextWindowTokens: positiveNumber(input.context_window_tokens, 'binding.context_window_tokens'),
    maxOutputTokens: optionalPositiveNumber(input.max_output_tokens),
    supportsTools: input.supports_tools === true,
    supportsVision: input.supports_vision === true,
    supportsEmbeddings: input.supports_embeddings === true,
    pricing: parsePricing(input.pricing),
    reasoningEfforts: parseReasoningEfforts(input.reasoning_efforts, input.reasoning_effort),
  };
}

function parseReasoningEfforts(value: unknown, sent: unknown): RouterReasoningEfforts | undefined {
  if (!isRecord(value) || !Array.isArray(value.supported)) return undefined;
  const supported = value.supported;
  // `sent` is the level GlassWork itself puts in a request with no choice.
  const usual = sent ?? value.default;
  const levels = EFFORT_LEVELS.filter((level) => supported.includes(level));
  if (levels.length === 0) return undefined;
  return { supported: levels, default: levels.find((level) => level === usual) };
}

function parseRoute(value: unknown): RouterCatalogRoute {
  const input = record(value, 'route');
  return {
    id: text(input.id, 'route.id'),
    displayName: text(input.display_name, 'route.display_name'),
    description: optionalText(input.description),
    contextWindowTokens: positiveNumber(input.context_window_tokens, 'route.context_window_tokens'),
    aliases: stringArray(input.aliases) ?? [],
  };
}

function parseLegacyRoutes(value: unknown): RouterCatalogRoute[] {
  if (!Array.isArray(value)) return BAKED_FALLBACK.routes;
  const ids = new Set(
    value.filter(isRecord).map((route) => optionalText(route.id)).filter((id): id is string => Boolean(id))
  );
  const routes = BAKED_FALLBACK.routes.filter((route) => ids.has(route.id));
  return routes.length > 0 ? routes : BAKED_FALLBACK.routes;
}

function parseFreeTier(value: unknown): RouterFreeTier | null {
  if (!isRecord(value)) return null;
  const models = stringArray(value.models);
  if (!models) return null;
  return { models };
}

function parseTenantFreeTier(value: unknown): RouterFreeTier | null {
  if (!Array.isArray(value)) return null;
  const tenant = value
    .filter(isRecord)
    .find((entry) => entry.id === GLASSWORK_TENANT_ID && isRecord(entry.free_tier));
  return tenant ? parseFreeTier(tenant.free_tier) : null;
}

function parsePricing(value: unknown): RouterCatalogPricing | undefined {
  if (!isRecord(value)) return undefined;
  const input = value.inputUsdPerMillionTokens;
  const output = value.outputUsdPerMillionTokens;
  if (typeof input !== 'number' || input < 0 || typeof output !== 'number' || output < 0) {
    return undefined;
  }
  return {
    inputUsdPerMillionTokens: input,
    outputUsdPerMillionTokens: output,
    currency: 'USD',
    basis: optionalText(value.basis) ?? 'Catalog rate',
  };
}

function record(value: unknown, field: string): Record<string, unknown> {
  if (!isRecord(value)) throw new Error(`${field} must be an object`);
  return value;
}

function array(value: unknown, field: string): unknown[] {
  if (!Array.isArray(value)) throw new Error(`${field} must be an array`);
  return value;
}

function text(value: unknown, field: string): string {
  const result = optionalText(value);
  if (!result) throw new Error(`${field} must be a non-empty string`);
  return result;
}

function optionalText(value: unknown): string | undefined {
  return typeof value === 'string' && value.trim() ? value.trim() : undefined;
}

function positiveNumber(value: unknown, field: string): number {
  const result = optionalPositiveNumber(value);
  if (!result) throw new Error(`${field} must be positive`);
  return result;
}

function optionalPositiveNumber(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : undefined;
}

function stringArray(value: unknown): string[] | undefined {
  if (!Array.isArray(value) || !value.every((entry) => typeof entry === 'string')) return undefined;
  return value.map((entry) => entry.trim()).filter(Boolean);
}

function assertUnique(values: string[], field: string): void {
  if (new Set(values).size !== values.length) throw new Error(`duplicate catalog ${field}`);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** Resolve a desktop provider id to the catalog's canonical provider id. */
export function normalizeCatalogProviderType(
  providerType: string,
  catalog: RouterCatalog = BAKED_FALLBACK
): string {
  const normalized = providerType.trim().toLowerCase();
  return catalog.providers.find(
    (provider) => provider.id === normalized || provider.clientAliases.includes(normalized)
  )?.id ?? normalized;
}

/** Exact provider/model binding lookup; callers do not infer canonical ids. */
export function catalogModelBinding(
  catalog: RouterCatalog,
  providerType: string,
  modelId: string
): { model: RouterCatalogModel; binding: RouterCatalogBinding } | undefined {
  const providerId = normalizeCatalogProviderType(providerType, catalog);
  for (const model of catalog.models) {
    const binding = model.bindings.find(
      (candidate) => candidate.providerId === providerId && candidate.modelId === modelId
    );
    if (binding) return { model, binding };
  }
  return undefined;
}

/** Context lookup for a route, canonical id, alias, or exact provider binding. */
export function catalogContextWindow(
  catalog: RouterCatalog,
  providerType: string,
  modelId: string
): number | undefined {
  const route = catalog.routes.find(
    (candidate) => candidate.id === modelId || candidate.aliases.includes(modelId)
  );
  if (route) return route.contextWindowTokens;
  const bound = catalogModelBinding(catalog, providerType, modelId);
  if (bound) return bound.binding.contextWindowTokens;
  const canonical = catalog.models.find(
    (model) => model.id === modelId || model.aliases.includes(modelId)
  );
  return canonical?.contextWindowTokens;
}

/** Provider groups come entirely from explicit catalog bindings. */
export function byokProviderModelGroups(
  catalog: RouterCatalog,
  providerTypes: string[]
): ByokProviderModelGroup[] {
  const providerSet = new Set(providerTypes);
  const groups = new Map<string, ByokPickerModel[]>();
  for (const model of catalog.models) {
    for (const binding of model.bindings) {
      if (binding.channel !== 'byok' || !binding.selectable || !binding.supportsTools || binding.supportsEmbeddings) {
        continue;
      }
      const providerType = clientProviderType(catalog, binding.providerId, providerSet);
      if (!providerType) continue;
      const entry: ByokPickerModel = {
        providerType,
        model: binding.modelId,
        label: model.displayName,
        routerModelId: model.id,
      };
      const existing = groups.get(providerType) ?? [];
      if (!existing.some((candidate) => candidate.model === entry.model)) existing.push(entry);
      groups.set(providerType, existing);
    }
  }
  return providerTypes
    .map((providerType) => ({
      providerType,
      models: (groups.get(providerType) ?? []).sort(compareByokModelLabels),
    }))
    .filter((group) => group.models.length > 0);
}

function clientProviderType(
  catalog: RouterCatalog,
  providerId: string,
  available: Set<string>
): string | undefined {
  const provider = catalog.providers.find((entry) => entry.id === providerId);
  return [providerId, ...(provider?.clientAliases ?? [])].find((id) => available.has(id));
}

export function compareByokModelLabels(a: ByokPickerModel, b: ByokPickerModel): number {
  const labelCompare = compareLabelsWithDescendingVersions(a.label, b.label);
  if (labelCompare !== 0) return labelCompare;
  return compareLabelsWithDescendingVersions(a.model, b.model);
}

function compareLabelsWithDescendingVersions(a: string, b: string): number {
  const aParts = tokenizeLabel(a);
  const bParts = tokenizeLabel(b);
  const length = Math.max(aParts.length, bParts.length);
  for (let index = 0; index < length; index += 1) {
    const left = aParts[index];
    const right = bParts[index];
    if (left == null) return -1;
    if (right == null) return 1;
    if (left.kind === 'number' && right.kind === 'number') {
      const numeric = right.value - left.value;
      if (numeric !== 0) return numeric;
      continue;
    }
    const comparison = left.raw.localeCompare(right.raw, undefined, {
      numeric: false,
      sensitivity: 'base',
    });
    if (comparison !== 0) return comparison;
  }
  return 0;
}

function tokenizeLabel(value: string): Array<
  | { kind: 'number'; value: number; raw: string }
  | { kind: 'text'; raw: string }
> {
  return (value.toLowerCase().match(/\d+(?:\.\d+)*|[^\d]+/g) ?? []).map((raw) => {
    if (/^\d/.test(raw)) {
      const parts = raw.split('.').map(Number);
      const numeric = parts.reduce((total, part, index) => total + part / 1000 ** index, 0);
      return { kind: 'number' as const, value: numeric, raw };
    }
    return { kind: 'text' as const, raw };
  });
}
