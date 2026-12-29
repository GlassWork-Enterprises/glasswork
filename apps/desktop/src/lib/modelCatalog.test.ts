import { describe, expect, it } from 'vitest';
import { modelDisplayName } from './modelCatalog';

describe('modelDisplayName', () => {
  it('labels Amazon models on the OpenRouter BYOK route', () => {
    expect(modelDisplayName('openrouter', 'amazon/nova-2-lite-v1')).toBe('Amazon Nova 2 Lite');
    expect(modelDisplayName('openrouter', 'amazon/nova-pro-v1')).toBe('Amazon Nova Pro');
  });

  it('labels provider catalog models', () => {
    expect(modelDisplayName('openai', 'gpt-5.5')).toBe('OpenAI GPT-5.5');
  });

  it('labels router routes', () => {
    expect(modelDisplayName('glasswork_pro', 'glassrouter/auto')).toBe('Auto');
  });

  it('labels retired ids via the legacy map', () => {
    expect(modelDisplayName('openai', 'gpt-4o-mini')).toBe('OpenAI GPT-4o Mini');
  });

  // Providers echo dated snapshot ids back into run records
  // (gpt-5.5 → gpt-5.5-2026-04-23); the run header must keep the
  // human label instead of leaking the raw snapshot id.
  it('labels dated snapshot ids as their base model', () => {
    expect(modelDisplayName('openai', 'gpt-5.5-2026-04-23')).toBe('OpenAI GPT-5.5');
    expect(modelDisplayName(undefined, 'claude-opus-5-2026-06-01')).toBe('Claude Opus 5');
  });

  it('keeps unknown ids visible, dated or not', () => {
    expect(modelDisplayName('openai', 'gpt-99-experimental')).toBe('gpt-99-experimental');
    expect(modelDisplayName('openai', 'gpt-99-2026-01-01')).toBe('gpt-99-2026-01-01');
  });

  it('returns null for blank ids', () => {
    expect(modelDisplayName('openai', '  ')).toBeNull();
    expect(modelDisplayName('openai', null)).toBeNull();
  });
});
