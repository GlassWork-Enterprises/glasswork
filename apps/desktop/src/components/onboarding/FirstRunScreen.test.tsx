import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { FirstRunScreen } from './FirstRunScreen';

describe('FirstRunScreen', () => {
  it('offers ChatGPT first, then own keys, a local model and Skip, and asks for no GlassWork account, credits or folder', () => {
    const markup = renderToStaticMarkup(<FirstRunScreen onDone={() => {}} />);
    const order = [
      'Connect a model',
      'Continue with ChatGPT',
      // Before anyone signs in, where their requests go and the policy.
      'sends OpenAI your requests',
      'Privacy policy',
      'Only ChatGPT Plus and Pro plans supported.',
      'Use my own API keys',
      'Use a model on this computer',
      'Skip for now',
    ].map((text) => markup.indexOf(text));
    expect(order).not.toContain(-1);
    expect(order).toEqual([...order].sort((a, b) => a - b));
    // The title band stays a window-drag region.
    expect(markup).toContain('data-tauri-drag-region');
    for (const retired of [/GlassWork account/i, /credit/i, /GlassRouter/i, /GlassWork Pro/i, /folder/i, /project/i, /github\.com/i]) {
      expect(markup).not.toMatch(retired);
    }
  });
});
