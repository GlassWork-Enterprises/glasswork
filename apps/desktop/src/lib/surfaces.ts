import type { AppSettings } from '@/lib/ipc/settings';
export const SURFACE_IDS = ['workroom', 'workbench'] as const;

export type SurfaceId = (typeof SURFACE_IDS)[number];
// Compatibility-only ids accepted from older saved settings and backend rows.
export type LegacySurfaceId =
  | 'grounded_research'
  | 'knowledge'
  | 'knowledge_lm'
  | 'local_coding'
  | 'cody'
  | 'workmate';
export type BackendSurfaceId = SurfaceId;
export type SurfaceFeatureFlagKey = 'surfaceWorkroom' | 'surfaceWorkbench';

export interface SurfaceDefinition {
  id: SurfaceId;
  backendId: BackendSurfaceId;
  label: string;
  order: number;
  featureFlagKey: SurfaceFeatureFlagKey;
  statusLabel: string;
  starterTaskId: SurfaceId;
  sessionOwnership: 'workspace' | 'terminal';
}

export const DEFAULT_SURFACE_ID: SurfaceId = 'workroom';

export const SURFACE_DEFINITIONS: SurfaceDefinition[] = [
  {
    id: 'workroom',
    backendId: 'workroom',
    label: 'Workroom',
    order: 1,
    featureFlagKey: 'surfaceWorkroom',
    statusLabel: 'Workroom',
    starterTaskId: 'workroom',
    sessionOwnership: 'workspace',
  },
  {
    id: 'workbench',
    backendId: 'workbench',
    label: 'Workbench',
    order: 2,
    featureFlagKey: 'surfaceWorkbench',
    statusLabel: 'Workbench',
    starterTaskId: 'workbench',
    sessionOwnership: 'workspace',
  },
];

export function getSurfaceDefinition(surfaceId: SurfaceId): SurfaceDefinition {
  return (
    SURFACE_DEFINITIONS.find((surface) => surface.id === surfaceId) ??
    SURFACE_DEFINITIONS[0]
  );
}

export function getSurfaceLabel(surfaceId: SurfaceId): string {
  return getSurfaceDefinition(surfaceId).label;
}

export function getSurfaceStatusLabel(surfaceId: SurfaceId): string {
  return getSurfaceDefinition(surfaceId).statusLabel;
}

export function toBackendSurfaceId(surfaceId: SurfaceId): BackendSurfaceId {
  return getSurfaceDefinition(surfaceId).backendId;
}

export function fromBackendSurfaceId(surfaceId: BackendSurfaceId | LegacySurfaceId | string): SurfaceId {
  if (surfaceId === 'workbench') return 'workbench';
  // Compatibility-only: the surface was named Workmate before 2026-08.
  if (surfaceId === 'workmate') return 'workbench';
  if (surfaceId === 'workroom') return DEFAULT_SURFACE_ID;
  if (
    // Compatibility-only: these are Workroom-owned modes or retired surface ids.
    surfaceId === 'grounded_research' ||
    surfaceId === 'knowledge' ||
    surfaceId === 'knowledge_lm' ||
    surfaceId === 'local_coding' ||
    surfaceId === 'cody'
  ) {
    return DEFAULT_SURFACE_ID;
  }
  return DEFAULT_SURFACE_ID;
}

export function isSurfaceEnabled(
  settings: Pick<AppSettings, 'extensions'> | null | undefined,
  surfaceId: SurfaceId
): boolean {
  if (surfaceId === DEFAULT_SURFACE_ID) return true;
  const { featureFlagKey } = getSurfaceDefinition(surfaceId);
  return settings?.extensions?.[featureFlagKey] ?? true;
}

export function getEnabledSurfaceDefinitions(
  settings: Pick<AppSettings, 'extensions'> | null | undefined
): SurfaceDefinition[] {
  const enabled = SURFACE_DEFINITIONS
    .filter((surface) => isSurfaceEnabled(settings, surface.id))
    .sort((a, b) => a.order - b.order);
  return enabled.length > 0 ? enabled : [getSurfaceDefinition(DEFAULT_SURFACE_ID)];
}

export function normalizeSurfaceId(
  surfaceId: SurfaceId | BackendSurfaceId | LegacySurfaceId | string | null | undefined,
  settings?: Pick<AppSettings, 'extensions'> | null
): SurfaceId {
  if (surfaceId) {
    const normalized = fromBackendSurfaceId(surfaceId);
    if (isSurfaceEnabled(settings, normalized)) {
      return normalized;
    }
  }
  return getEnabledSurfaceDefinitions(settings)[0]?.id ?? DEFAULT_SURFACE_ID;
}
