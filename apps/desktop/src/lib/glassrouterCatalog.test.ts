import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import bundledCatalog from '@/catalog/model-catalog.v1.json';
import {
  BAKED_FALLBACK,
  ROUTER_CATALOG_LAST_GOOD_KEY,
  byokProviderModelGroups,
  catalogContextWindow,
  clearRouterCatalogCache,
  getRouterCatalog,
  normalizeCatalogProviderType,
} from './glassrouterCatalog';

// The live path is off for the BYOK launch; these tests turn it on to keep
// it tested, and one pins the shipped switch.
const availability = vi.hoisted(() => ({ liveModelCatalog: true }));
vi.mock('./productAvailability', () => ({ PRODUCT_AVAILABILITY: availability }));

function liveCatalog() {
  return {
    ...structuredClone(bundledCatalog),
    revision: `sha256:${'1'.repeat(64)}`,
    available_managed_model_ids: bundledCatalog.models
      .filter((model) => model.bindings.some((binding) => binding.channel === 'managed'))
      .map((model) => model.id),
  };
}

function stubFetch(payload: unknown) {
  const fetchMock = vi.fn(async () => ({ ok: true, json: async () => payload }));
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

function memoryStorage() {
  const values = new Map<string, string>();
  return {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => values.set(key, value),
    removeItem: (key: string) => values.delete(key),
    clear: () => values.clear(),
  };
}

describe('GlassRouter catalog repository', () => {
  beforeEach(() => {
    clearRouterCatalogCache();
    vi.stubGlobal('localStorage', memoryStorage());
    availability.liveModelCatalog = true;
  });

  it('ships with the bundled catalog only: the BYOK launch fetches nothing (PRIV-05)', async () => {
    const shipped = await vi.importActual<typeof import('./productAvailability')>('./productAvailability');
    expect(shipped.PRODUCT_AVAILABILITY.liveModelCatalog).toBe(false);

    availability.liveModelCatalog = false;
    const fetchMock = stubFetch(liveCatalog());
    localStorage.setItem(ROUTER_CATALOG_LAST_GOOD_KEY, JSON.stringify(liveCatalog()));

    expect(await getRouterCatalog()).toBe(BAKED_FALLBACK);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('validates and caches a versioned live catalog', async () => {
    const fetchMock = stubFetch(liveCatalog());

    const [first, second] = await Promise.all([getRouterCatalog(), getRouterCatalog()]);
    const third = await getRouterCatalog();

    expect(first.source).toBe('live');
    expect(first.schemaVersion).toBe(1);
    expect(first.revision).toBe(`sha256:${'1'.repeat(64)}`);
    expect(first).toBe(second);
    expect(third).toBe(first);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(localStorage.getItem(ROUTER_CATALOG_LAST_GOOD_KEY)).not.toBeNull();
  });

  it('falls back live → last-good → bundled and retries failed live fetches', async () => {
    stubFetch(liveCatalog());
    await getRouterCatalog();
    clearRouterCatalogCache();
    const fetchMock = vi.fn(async () => { throw new Error('offline'); });
    vi.stubGlobal('fetch', fetchMock);

    const lastGood = await getRouterCatalog();
    expect(lastGood.source).toBe('last-good');

    localStorage.clear();
    clearRouterCatalogCache();
    const bundled = await getRouterCatalog();
    expect(bundled).toBe(BAKED_FALLBACK);
    expect(bundled.source).toBe('bundled');

    await getRouterCatalog();
    expect(fetchMock).toHaveBeenCalledTimes(3);
  });

  it('rejects unrelated or unsupported payloads before persisting them', async () => {
    stubFetch({ object: 'error', schema_version: 1 });

    expect(await getRouterCatalog()).toBe(BAKED_FALLBACK);
    expect(localStorage.getItem(ROUTER_CATALOG_LAST_GOOD_KEY)).toBeNull();
  });

  it('derives picker groups only from selectable, tool-capable BYOK bindings', () => {
    const groups = byokProviderModelGroups(BAKED_FALLBACK, ['openai', 'kimi', 'deepseek']);
    const openai = groups.find((group) => group.providerType === 'openai');
    const kimi = groups.find((group) => group.providerType === 'kimi');
    const deepseek = groups.find((group) => group.providerType === 'deepseek');

    expect(openai?.models.some((model) => model.model === 'gpt-5.6-sol')).toBe(true);
    expect(openai?.models.some((model) => model.model === 'gpt-4o-mini')).toBe(false);
    expect(kimi?.models.some((model) => model.model === 'kimi-k3')).toBe(true);
    expect(deepseek?.models.some((model) => model.model === 'deepseek-reasoner')).toBe(false);
  });

  it('resolves explicit provider aliases and binding-specific context', () => {
    expect(normalizeCatalogProviderType('kimi')).toBe('moonshot');
    expect(normalizeCatalogProviderType('glasswork_cloud')).toBe('glassrouter');
    expect(catalogContextWindow(BAKED_FALLBACK, 'kimi', 'kimi-k3')).toBe(1_048_576);
    expect(catalogContextWindow(BAKED_FALLBACK, 'openai', 'gpt-5.6-sol')).toBe(1_050_000);
    expect(catalogContextWindow(BAKED_FALLBACK, 'glasswork_pro', 'glassrouter/auto')).toBe(200_000);
    expect(catalogContextWindow(BAKED_FALLBACK, 'openai', 'future-model')).toBeUndefined();
  });

  // The snapshot is GlassRouter's `npm run catalog:export` output, copied by
  // its sync-glasswork-catalog job. A sync that brings a `free_tier` block
  // back fails here; so does a hand edit that skips the revision.
  it('bundles no free_tier block, under the revision GlassRouter computes', () => {
    const raw = readFileSync(new URL('../catalog/model-catalog.v1.json', import.meta.url), 'utf8');
    const { revision, ...document } = JSON.parse(raw) as Record<string, unknown>;

    expect(document.free_tier ?? null).toBeNull();
    expect(BAKED_FALLBACK.freeTier).toBeNull();
    // GlassRouter's recipe (src/public-catalog.ts): the SHA-256 of the
    // compact JSON of every other field, in its own key order.
    expect(revision).toBe(`sha256:${createHash('sha256').update(JSON.stringify(document)).digest('hex')}`);
  });
});
