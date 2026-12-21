import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { FirstRunScreen } from './FirstRunScreen';

describe('FirstRunScreen', () => {
  it('opens on the key path with Skip, and asks for no account, credits or folder', () => {
    const markup = renderToStaticMarkup(<FirstRunScreen onDone={() => {}} />);
    expect(markup).toContain('Connect a model');
    expect(markup).toContain('API key');
    expect(markup).toContain('Local model');
    expect(markup).toContain('Skip for now');
    expect(markup).toContain('Choose a provider');
    // Nothing to test until a provider and a key are given.
    expect(markup).toMatch(/<button[^>]*type="submit"[^>]*disabled=""[^>]*>Test and save/);
    // The title band stays a window-drag region.
    expect(markup).toContain('data-tauri-drag-region');
    for (const retired of [/sign in/i, /credit/i, /GlassRouter/i, /GlassWork Pro/i, /folder/i, /project/i]) {
      expect(markup).not.toMatch(retired);
    }
  });
});
