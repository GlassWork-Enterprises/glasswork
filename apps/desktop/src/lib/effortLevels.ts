import type { AgentSettings } from '@/lib/ipc/agent';
import { BAKED_FALLBACK, catalogModelBinding, type RouterEffortLevel } from '@/lib/glassrouterCatalog';

export const EFFORT_LABELS: Record<RouterEffortLevel, string> = {
  none: 'Off',
  minimal: 'Minimal',
  low: 'Low',
  medium: 'Medium',
  high: 'High',
  xhigh: 'Extra high',
  max: 'Max',
};

/** The levels this provider takes for this model, weakest first. Read from
 *  the bundled catalog, the copy the backend checks each request against. */
export function modelEfforts(providerType: string, model: string) {
  return catalogModelBinding(BAKED_FALLBACK, providerType, model)?.binding.reasoningEfforts;
}

/** Same key as Rust's `AgentSettings::reasoning_effort`. */
export function effortKey(providerType: string, model: string): string {
  return `${providerType}/${model}`;
}

/** The saved level, or undefined when the model runs at its default. */
export function chosenEffort(
  agent: AgentSettings | undefined,
  providerType: string,
  model: string,
): RouterEffortLevel | undefined {
  const saved = agent?.reasoningEfforts?.[effortKey(providerType, model)];
  return modelEfforts(providerType, model)?.supported.find((level) => level === saved);
}

/** "High effort" for a finished run, or null when the run recorded no level
 *  or an overload moved it to a model that does not take the level. */
export function runEffortLabel(providerType?: string, model?: string, effort?: string): string | null {
  if (!effort || !(effort in EFFORT_LABELS)) return null;
  const level = effort as RouterEffortLevel;
  const levels = providerType && model ? modelEfforts(providerType, model) : undefined;
  if (levels && !levels.supported.includes(level)) return null;
  return level === 'none' ? 'reasoning off' : `${EFFORT_LABELS[level]} effort`;
}
