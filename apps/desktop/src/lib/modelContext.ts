import { api } from '@/lib/tauri';
import { catalogContextWindow, getRouterCatalog } from '@/lib/glassrouterCatalog';

export const DEFAULT_MODEL_CONTEXT_TOKENS = 128_000;
export const MIN_CONVERSATION_CONTEXT_TOKENS = 2_000;
export const MAX_CONVERSATION_CONTEXT_TOKENS = 32_000;

export function conversationContextTokenBudget(modelContextTokens: number): number {
  return Math.max(
    MIN_CONVERSATION_CONTEXT_TOKENS,
    Math.min(MAX_CONVERSATION_CONTEXT_TOKENS, Math.floor(modelContextTokens / 20)),
  );
}

export async function resolveModelContextWindow(
  providerType: string,
  model: string,
  baseUrl?: string,
): Promise<number> {
  const backend = await api.llmModelContextLength(providerType, model, baseUrl).catch(() => null);
  if (backend) return backend;
  const catalog = await getRouterCatalog().catch(() => null);
  return (catalog && catalogContextWindow(catalog, providerType, model))
    ?? DEFAULT_MODEL_CONTEXT_TOKENS;
}
