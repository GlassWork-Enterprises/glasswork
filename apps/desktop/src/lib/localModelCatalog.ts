// Fallback local-model catalog used when the Tauri `local_model_catalog`
// command is unreachable (e.g. web builds). The entries are NOT duplicated
// here: they are read from the single-owner data file
// `apps/desktop/src/catalog/local-model-catalog.v1.json`, which the Rust
// backend also reads. Update the JSON, not this file.
import type { LocalHardwareClass, LocalModelCatalog, LocalModelCatalogEntry } from '@/lib/ipc/models';
// Uncast on purpose: `resolveJsonModule` infers the data file's real
// shape, so a renamed or dropped field fails the typecheck here rather
// than reaching the picker as `undefined`. Only `recommendedFor` needs
// narrowing, because JSON gives it as `string[]`.
import catalogJson from '../catalog/local-model-catalog.v1.json';

export const LOCAL_HARDWARE_CLASSES = ['small', 'balanced', 'high'] as const;

function isHardwareClass(value: string): value is LocalHardwareClass {
  return (LOCAL_HARDWARE_CLASSES as readonly string[]).includes(value);
}

// Unknown classes are dropped rather than thrown on: a bad value in a
// bundled data file must not white-screen the app at import time. The
// catalog contract test is what fails loudly on it.
export function toHardwareClasses(values: readonly string[]): LocalHardwareClass[] {
  return values.filter(isHardwareClass);
}

const models = catalogJson.models.map(
  (model): LocalModelCatalogEntry => ({
    id: model.id,
    displayName: model.displayName,
    providerType: model.providerType,
    model: model.model,
    runtimeId: model.runtimeId,
    role: model.role,
    requiredMemoryGb: model.requiredMemoryGb,
    contextWindowTokens: model.contextWindowTokens,
    supportsTools: model.supportsTools,
    supportsVision: model.supportsVision,
    licenseName: model.licenseName,
    licenseUrl: model.licenseUrl,
    recommendedFor: toHardwareClasses(model.recommendedFor),
  })
);

const recommendedByHardware: Record<LocalHardwareClass, string> =
  catalogJson.recommendedByHardware;

// The fallback cannot classify hardware, so it assumes the middle tier.
const FALLBACK_HARDWARE_CLASS: LocalHardwareClass = 'balanced';

export const LOCAL_MODEL_CATALOG_FALLBACK: LocalModelCatalog = {
  object: 'glasswork.localModelCatalog',
  version: catalogJson.schemaVersion,
  defaultModelId: catalogJson.defaultModelId,
  recommendedModelId:
    recommendedByHardware[FALLBACK_HARDWARE_CLASS] ?? catalogJson.defaultModelId,
  hardware: {
    os: 'unknown',
    arch: 'unknown',
    cpuThreads: 0,
    memoryBytes: null,
    hardwareClass: FALLBACK_HARDWARE_CLASS,
    supportsManagedSidecar: true,
  },
  runtime: {
    id: 'ollama',
    providerType: 'ollama',
    displayName: 'Ollama',
    endpoint: 'http://127.0.0.1:11434',
    managedState: 'external_or_future_sidecar',
    supportedPlatforms: ['macos', 'windows', 'linux'],
  },
  models,
};
