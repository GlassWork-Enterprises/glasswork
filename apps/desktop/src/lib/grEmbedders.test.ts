import { describe, expect, it } from 'vitest';
import catalogJson from '../catalog/local-model-catalog.v1.json';
import {
  cloudEmbeddingsEnabledForEmbedder,
  DEFAULT_GR_EMBEDDING_MODEL,
  GROUNDED_RESEARCH_EMBEDDERS,
  groundedResearchEmbedderLabel,
  LOCAL_HASH_GR_EMBEDDING_MODEL,
  normalizedGroundedResearchEmbedder,
  OPENAI_GR_EMBEDDING_MODEL,
  catalogEmbedderOption,
  nativeEmbedderAvailability,
} from './grEmbedders';
import type { NativeEmbeddingStatus } from './ipc/nativeEmbeddings';

describe('grounded research embedder options', () => {
  it('derives every local option from the catalog data file', () => {
    const local = GROUNDED_RESEARCH_EMBEDDERS.filter((option) => option.localModelId);
    expect(local).toHaveLength(catalogJson.embeddingModels.length);
    for (const embedder of catalogJson.embeddingModels) {
      const option = local.find((entry) => entry.localModelId === embedder.id);
      expect(option, `no picker option for ${embedder.id}`).toBeDefined();
      expect(option?.value).toBe(embedder.choiceValue);
      // The pull button sends `ollamaTag` to `local_model_pull`, which only
      // accepts curated tags — a mismatch here is a rejected download.
      if ('ollamaTag' in embedder && embedder.ollamaTag) {
        expect(option?.runtime).toBe('ollama');
        expect(option?.ollamaTag).toBe(embedder.ollamaTag);
      } else {
        expect(option?.runtime).toBe('native');
        expect(option?.ollamaTag).toBeUndefined();
      }
    }
  });

  it('never advertises a local embedder as unconditionally available', () => {
    // Install state is runtime truth from `local_model_runtime_status`; a
    // static "Available" badge is what made an unpulled model look ready.
    for (const option of GROUNDED_RESEARCH_EMBEDDERS.filter((entry) => entry.localModelId)) {
      expect(option.badge).toBeUndefined();
    }
  });

  it('keeps an optional native model distinct from Ollama and the default', () => {
    const native = catalogEmbedderOption({
      id: 'embeddinggemma-2', displayName: 'EmbeddingGemma 2', runtime: 'native',
      choiceValue: 'local:embeddinggemma-2', dimensions: 768, contextTokens: 8192,
      licenseName: 'Apache-2.0', licenseUrl: 'https://www.apache.org/licenses/LICENSE-2.0',
      sizeNote: '~310 MB download', weights: { bytes: 309855456 },
    });
    expect(native.runtime).toBe('native');
    expect(native.ollamaTag).toBeUndefined();
    expect(native.detail).toContain('without Ollama');
    expect(native.detail).toContain('8K input limit');
    expect(cloudEmbeddingsEnabledForEmbedder(native.value)).toBe(false);
    expect(GROUNDED_RESEARCH_EMBEDDERS[0].value).toBe(DEFAULT_GR_EMBEDDING_MODEL);
  });

  it('links every downloadable embedder to the license of its weights', () => {
    const local = GROUNDED_RESEARCH_EMBEDDERS.flatMap((option) =>
      option.runtime === 'ollama' || option.runtime === 'native' ? [option] : []
    );
    expect(local.length).toBeGreaterThan(0);
    for (const option of local) {
      expect(option.license.name).not.toBe('');
      expect(option.license.url).toMatch(/^https:\/\//);
    }
    // EmbeddingGemma (300M) is under the Gemma Terms of Use; EmbeddingGemma 2
    // is Apache-2.0 like Gemma 4, and its model card, not the bare Apache
    // text, also states the Gemma Prohibited Use Policy.
    const byId = (id: string) => local.find((option) => option.localModelId === id);
    expect(byId('embeddinggemma')?.license).toEqual({
      name: 'Gemma Terms of Use',
      url: 'https://ai.google.dev/gemma/terms',
    });
    expect(byId('embeddinggemma-2')?.license).toEqual({
      name: 'Apache-2.0',
      url: 'https://huggingface.co/google/embeddinggemma-2',
    });
  });

  it('states the input limit so a 2K embedder is not silently fed longer chunks', () => {
    const nomic = GROUNDED_RESEARCH_EMBEDDERS.find(
      (option) => option.localModelId === 'nomic-embed-text'
    );
    expect(nomic?.detail).toContain('2K input limit');
  });
});

describe('normalizedGroundedResearchEmbedder', () => {
  it('upgrades the legacy planned alias to the verified tag', () => {
    expect(normalizedGroundedResearchEmbedder('local:embeddinggemma-300m-qat-q4')).toBe(
      'ollama:embeddinggemma:300m'
    );
  });

  it('maps retired picker options onto the hash fallback', () => {
    // These shipped as disabled "Planned" rows. A settings file still
    // holding one must select something the picker can highlight instead
    // of rendering a raw slug with nothing selected.
    for (const retired of ['local:qwen-small', 'local:mistral-small']) {
      expect(normalizedGroundedResearchEmbedder(retired)).toBe(LOCAL_HASH_GR_EMBEDDING_MODEL);
    }
  });

  it('defaults an empty choice to on-device and keeps legacy OpenAI spellings on OpenAI', () => {
    expect(DEFAULT_GR_EMBEDDING_MODEL).toBe(LOCAL_HASH_GR_EMBEDDING_MODEL);
    expect(cloudEmbeddingsEnabledForEmbedder(DEFAULT_GR_EMBEDDING_MODEL)).toBe(false);
    expect(normalizedGroundedResearchEmbedder(undefined)).toBe(DEFAULT_GR_EMBEDDING_MODEL);
    expect(normalizedGroundedResearchEmbedder('  ')).toBe(DEFAULT_GR_EMBEDDING_MODEL);
    for (const legacy of ['text-embedding-3-small', 'openai:text-embedding-3-small']) {
      expect(normalizedGroundedResearchEmbedder(legacy)).toBe(OPENAI_GR_EMBEDDING_MODEL);
    }
  });

  it('resolves every stored value to a value the picker can show as selected', () => {
    const values = new Set(GROUNDED_RESEARCH_EMBEDDERS.map((option) => option.value));
    for (const stored of [
      undefined,
      'glasswork-local-lexical-v1',
      'local:embeddinggemma-300m-qat-q4',
      'local:qwen-small',
      'openai:text-embedding-3-small',
      ...GROUNDED_RESEARCH_EMBEDDERS.map((option) => option.value),
      ...catalogJson.embeddingModels.map((entry) => entry.storedModelId),
    ]) {
      const normalized = normalizedGroundedResearchEmbedder(stored);
      expect(values.has(normalized), `${stored} normalizes to unknown ${normalized}`).toBe(true);
      expect(groundedResearchEmbedderLabel(stored)).not.toBe(normalized);
    }
  });
});

describe('native embedder availability', () => {
  const ready: NativeEmbeddingStatus = {
    modelId: 'embeddinggemma-2', state: 'ready', installed: true,
    supported: true, engineAvailable: true, downloadedBytes: 309855456,
    totalBytes: 309855456, message: 'Ready',
  };

  it('requires an installed ready model and available engine before selection', () => {
    expect(nativeEmbedderAvailability(ready)).toMatchObject({ selectable: true, downloadable: false });
    expect(nativeEmbedderAvailability()).toMatchObject({ selectable: false, downloadable: false });
    for (const status of [
      { ...ready, supported: false },
      { ...ready, engineAvailable: false },
      { ...ready, installed: false },
      { ...ready, state: 'installing' as const },
    ]) {
      expect(nativeEmbedderAvailability(status).selectable).toBe(false);
    }
  });

  it('allows missing or corrupt weights to be downloaded only on a supported runtime', () => {
    for (const state of ['not_installed', 'corrupt'] as const) {
      const status = { ...ready, state, installed: false };
      expect(nativeEmbedderAvailability(status)).toMatchObject({ selectable: false, downloadable: true });
      expect(nativeEmbedderAvailability({ ...status, engineAvailable: false }).downloadable).toBe(false);
      expect(nativeEmbedderAvailability({ ...status, supported: false }).downloadable).toBe(false);
    }
  });
});

describe('cloudEmbeddingsEnabledForEmbedder', () => {
  it('is false for both local spellings and true for OpenAI', () => {
    expect(cloudEmbeddingsEnabledForEmbedder(OPENAI_GR_EMBEDDING_MODEL)).toBe(true);
    expect(cloudEmbeddingsEnabledForEmbedder(LOCAL_HASH_GR_EMBEDDING_MODEL)).toBe(false);
    expect(cloudEmbeddingsEnabledForEmbedder('ollama:nomic-embed-text')).toBe(false);
    expect(cloudEmbeddingsEnabledForEmbedder('local:embeddinggemma-300m-qat-q4')).toBe(false);
  });

  it('is false for uncurated and reserved local ids', () => {
    expect(cloudEmbeddingsEnabledForEmbedder('ollama:mxbai-embed-large')).toBe(false);
    expect(cloudEmbeddingsEnabledForEmbedder('native:embeddinggemma-2')).toBe(false);
    expect(cloudEmbeddingsEnabledForEmbedder('Ollama:mxbai-embed-large')).toBe(false);
  });
});
