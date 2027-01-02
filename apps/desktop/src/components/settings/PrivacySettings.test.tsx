import { readFileSync } from 'node:fs';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';

vi.mock('@/lib/privacyPolicy', () => ({ openFullPrivacyPolicy: () => {} }));

import { PrivacySettings } from './PrivacySettings';

const full = readFileSync(new URL('../../../../../docs/legal/PRIVACY.md', import.meta.url), 'utf8');
const short = renderToStaticMarkup(<PrivacySettings />);

describe('the short privacy policy in Settings', () => {
  it('carries the full policy\'s dates', () => {
    const dates = /^_(Last updated: [^.]+\. Effective [A-Z][a-z]+ \d+, \d{4})/m.exec(full)?.[1];
    expect(dates).toBeDefined();
    expect(short).toContain(`${dates}.`);
  });

  it('names the same company, contact and recipients as the full policy', () => {
    for (const name of [
      'GlassWork Enterprises Inc.', 'privacy@glasswork.app', 'github.com', 'OpenAI', 'OpenRouter', 'Brave', 'DuckDuckGo', 'Exa',
      'Google', 'Hugging Face', 'Ollama',
    ]) {
      expect(short, name).toContain(name);
      expect(full, name).toContain(name);
    }
  });
});
