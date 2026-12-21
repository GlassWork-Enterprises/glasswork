import {
  BAKED_FALLBACK,
  byokProviderModelGroups,
  catalogModelBinding,
} from '@/lib/glassrouterCatalog';
import bundledCatalog from '@/catalog/model-catalog.v1.json';

export interface ModelCatalogEntry {
  value: string;
  label: string;
  free?: boolean;
  badge?: string;
}

const CLIENT_PROVIDER_TYPES = BAKED_FALLBACK.providers.flatMap((provider) => [
  provider.id,
  ...provider.clientAliases,
]);

/** Bundled BYOK choices. The generated GlassRouter snapshot is the sole source. */
export const MODELS: Record<string, ModelCatalogEntry[]> = Object.fromEntries(
  byokProviderModelGroups(BAKED_FALLBACK, CLIENT_PROVIDER_TYPES).map((group) => [
    group.providerType,
    group.models.map((model) => ({ value: model.model, label: model.label })),
  ])
);

for (const model of bundledCatalog.local_models.models) {
  const existing = MODELS[model.provider_type] ?? [];
  existing.push({ value: model.model, label: model.display_name, free: true, badge: 'Local' });
  MODELS[model.provider_type] = existing;
}

const DATED_SNAPSHOT_SUFFIX = /-\d{4}-\d{2}-\d{2}$/;

/** Stable display label for a route, canonical model, or provider binding. */
export function modelDisplayName(
  providerType?: string | null,
  model?: string | null,
): string | null {
  const modelId = model?.trim();
  if (!modelId) return null;
  const route = BAKED_FALLBACK.routes.find(
    (entry) => entry.id === modelId || entry.aliases.includes(modelId)
  );
  if (route) return route.displayName;
  if (providerType) {
    const bound = catalogModelBinding(BAKED_FALLBACK, providerType, modelId);
    if (bound) return bound.model.displayName;
  }
  const uniqueBindingMatches = BAKED_FALLBACK.models.filter((entry) =>
    entry.bindings.some((binding) => binding.modelId === modelId)
  );
  if (uniqueBindingMatches.length === 1) return uniqueBindingMatches[0].displayName;
  const canonical = BAKED_FALLBACK.models.find(
    (entry) => entry.id === modelId || entry.aliases.includes(modelId)
  );
  if (canonical) return canonical.displayName;
  if (DATED_SNAPSHOT_SUFFIX.test(modelId)) {
    const base = modelId.replace(DATED_SNAPSHOT_SUFFIX, '');
    const baseLabel = modelDisplayName(providerType, base);
    if (baseLabel && baseLabel !== base) return baseLabel;
  }
  return modelId;
}
