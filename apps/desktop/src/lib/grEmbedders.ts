// Grounded Research embedder picker options. The local options are NOT
// duplicated here: they come from the single-owner data file
// `apps/desktop/src/catalog/local-model-catalog.v1.json`, which the Rust
// local-embedding runtime also reads. Update the JSON, not this file.
//
// The import is deliberately uncast: `resolveJsonModule` infers the file's
// real shape, so a renamed or dropped field fails the typecheck here
// instead of arriving as `undefined` in the picker.
import catalogJson from '../catalog/local-model-catalog.v1.json';
import type { NativeEmbeddingStatus } from '@/lib/ipc/nativeEmbeddings';

export const OPENAI_GR_EMBEDDING_MODEL = 'cloud:text-embedding-3-small';
export const LOCAL_HASH_GR_EMBEDDING_MODEL = 'local:hash';
/** What a project indexes with until the user picks an embedder: on-device,
 *  so source text reaches OpenAI only when the user picks OpenAI (decided
 *  2026-10-25). `GrSettings::default` in storage/settings.rs agrees. */
export const DEFAULT_GR_EMBEDDING_MODEL = LOCAL_HASH_GR_EMBEDDING_MODEL;

interface EmbedderOptionBase {
  value: string;
  label: string;
  detail: string;
  badge?: string;
  disabled?: boolean;
}

/** The weights' license, shown with a link where the picker downloads them. */
export interface EmbedderLicense {
  name: string;
  url: string;
}

export type GroundedResearchEmbedderOption = EmbedderOptionBase & (
  | { runtime: 'cloud' | 'hash'; localModelId?: never; ollamaTag?: never }
  | { runtime: 'ollama'; localModelId: string; ollamaTag: string; license: EmbedderLicense }
  | {
      runtime: 'native';
      localModelId: string;
      downloadBytes: number;
      license: EmbedderLicense;
      ollamaTag?: never;
    }
);

interface CatalogEmbedder {
  id: string;
  displayName: string;
  choiceValue: string;
  dimensions: number;
  contextTokens: number;
  licenseName: string;
  licenseUrl: string;
  sizeNote: string;
  runtime?: string;
  ollamaTag?: string;
  weights?: { bytes: number };
}

function formatTokenLimit(tokens: number): string {
  return tokens >= 1000 ? `${Math.round(tokens / 1024)}K` : `${tokens}`;
}

export function catalogEmbedderOption(embedder: CatalogEmbedder): GroundedResearchEmbedderOption {
  const base = {
    value: embedder.choiceValue,
    label: embedder.displayName,
    localModelId: embedder.id,
    license: { name: embedder.licenseName, url: embedder.licenseUrl },
  };
  // The license is not repeated here: the picker links it on its own line.
  const limits = `${embedder.dimensions} dims, ${formatTokenLimit(embedder.contextTokens)} input limit`;
  if (embedder.runtime === 'native' && embedder.weights) {
    return {
      ...base,
      runtime: 'native',
      downloadBytes: embedder.weights.bytes,
      detail: `Private semantic retrieval without Ollama. ${embedder.sizeNote}, ${limits}.`,
    };
  }
  if ((embedder.runtime === undefined || embedder.runtime === 'ollama') && embedder.ollamaTag) {
    return {
      ...base,
      runtime: 'ollama',
      ollamaTag: embedder.ollamaTag,
      detail: `Local semantic embeddings via Ollama (${embedder.sizeNote}, ${limits}). Private, on-device.`,
    };
  }
  throw new Error(`Invalid local embedder runtime configuration: ${embedder.id}`);
}

const localEmbedders = catalogJson.embeddingModels.map(catalogEmbedderOption);

export const GROUNDED_RESEARCH_EMBEDDERS: GroundedResearchEmbedderOption[] = [
  {
    value: LOCAL_HASH_GR_EMBEDDING_MODEL,
    runtime: 'hash',
    label: 'Local hash fallback',
    detail: 'On-device lexical hash vectors. Private, deterministic, less semantic.',
    badge: 'Default',
  },
  {
    value: OPENAI_GR_EMBEDDING_MODEL,
    runtime: 'cloud',
    label: 'OpenAI text-embedding-3-small',
    detail: 'Cloud semantic retrieval: sends source text to OpenAI with your OpenAI API key.',
  },
  ...localEmbedders,
];

// Choice spellings the picker no longer lists. Kept so a settings file
// written by an older build still resolves to something the picker can
// show as selected, instead of rendering a raw slug with nothing
// highlighted. These map to the hash fallback, which is what the backend
// has always done with them.
const RETIRED_LOCAL_CHOICES: Record<string, string> = {
  'local:qwen-small': LOCAL_HASH_GR_EMBEDDING_MODEL,
  'local:mistral-small': LOCAL_HASH_GR_EMBEDDING_MODEL,
};

export function normalizedGroundedResearchEmbedder(value?: string | null): string {
  const trimmed = value?.trim();
  if (!trimmed) return DEFAULT_GR_EMBEDDING_MODEL;
  if (trimmed === 'text-embedding-3-small' || trimmed === 'openai:text-embedding-3-small') {
    return OPENAI_GR_EMBEDDING_MODEL;
  }
  if (trimmed === 'glasswork-local-lexical-v1') return LOCAL_HASH_GR_EMBEDDING_MODEL;
  // Legacy planned alias from before the Ollama tag was verified.
  if (trimmed === 'local:embeddinggemma-300m-qat-q4') return 'ollama:embeddinggemma:300m';
  const catalogEntry = catalogJson.embeddingModels.find((entry) =>
    entry.choiceValue === trimmed || entry.storedModelId === trimmed || entry.aliases.includes(trimmed)
  );
  if (catalogEntry) return catalogEntry.choiceValue;
  return RETIRED_LOCAL_CHOICES[trimmed] ?? trimmed;
}

export function groundedResearchEmbedderLabel(value?: string | null): string {
  const normalized = normalizedGroundedResearchEmbedder(value);
  return GROUNDED_RESEARCH_EMBEDDERS.find((option) => option.value === normalized)?.label ?? normalized;
}

export function nativeEmbedderAvailability(status?: NativeEmbeddingStatus): {
  selectable: boolean;
  downloadable: boolean;
  message: string;
} {
  if (!status) return { selectable: false, downloadable: false, message: 'Checking availability…' };
  if (!status.supported || !status.engineAvailable || status.state === 'installing') {
    return { selectable: false, downloadable: false, message: status.message };
  }
  const selectable = status.state === 'ready' && status.installed;
  const downloadable = status.state === 'not_installed' || status.state === 'corrupt';
  return { selectable, downloadable, message: status.message };
}

// Model-id prefixes that promise on-device embedding. Mirrors `LOCAL_EMBEDDING_PREFIXES` in
// src-tauri/src/gr/embed.rs, whose PREFIX LOCK test reads this line.
const LOCAL_EMBEDDER_PREFIXES = ['ollama:', 'local:', 'native:'];

export function cloudEmbeddingsEnabledForEmbedder(value?: string | null): boolean {
  const normalized = normalizedGroundedResearchEmbedder(value).toLowerCase();
  return !LOCAL_EMBEDDER_PREFIXES.some((prefix) => normalized.startsWith(prefix));
}
