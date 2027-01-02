import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { FirstRunScreen } from './FirstRunScreen';

describe('FirstRunScreen', () => {
  it('offers ChatGPT first, then OpenRouter, own keys, a local model and Skip, and asks for no GlassWork account, GlassWork credits or folder', () => {
    const markup = renderToStaticMarkup(<FirstRunScreen onDone={() => {}} />);
    const order = [
      'Connect a model',
      'Continue with ChatGPT',
      // Before anyone signs in, where their requests go and the policy.
      'sends OpenAI your requests',
      'Privacy policy',
      'Only ChatGPT Plus and Pro plans supported.',
      'Connect OpenRouter',
      // Before anyone approves it, whose money a run spends.
      'Runs spend your OpenRouter credits',
      'Use my own API keys',
      'Use a model on this computer',
      'Skip for now',
    ].map((text) => markup.indexOf(text));
    expect(order).not.toContain(-1);
    expect(order).toEqual([...order].sort((a, b) => a - b));
    // The title band stays a window-drag region.
    expect(markup).toContain('data-tauri-drag-region');
    for (const retired of [/GlassWork account/i, /GlassWork credit/i, /GlassRouter/i, /GlassWork Pro/i, /folder/i, /project/i, /github\.com/i]) {
      expect(markup).not.toMatch(retired);
    }
  });
});
