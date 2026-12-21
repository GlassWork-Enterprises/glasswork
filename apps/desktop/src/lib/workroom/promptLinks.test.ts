import { describe, expect, it } from 'vitest';
import {
  canonicalSourceLocator,
  extractPromptSourceUrls,
  promptSourceAlreadyIndexed,
} from './promptLinks';

describe('prompt link helpers', () => {
  it('extracts http links from prose and trims sentence punctuation', () => {
    expect(extractPromptSourceUrls('Summarize https://example.com/report.md.')).toEqual([
      { url: 'https://example.com/report.md' },
    ]);
  });

  it('keeps balanced parentheses in URLs but drops markdown closing parens', () => {
    expect(extractPromptSourceUrls('See [doc](https://example.com/a_(b))')).toEqual([
      { url: 'https://example.com/a_(b)' },
    ]);
  });

  it('normalizes www and bare domain links to https URLs', () => {
    expect(extractPromptSourceUrls('Compare www.example.com/docs and glasswork.app.')).toEqual([
      { url: 'https://www.example.com/docs' },
      { url: 'https://glasswork.app/' },
    ]);
  });

  it('does not turn vague website references or file names into sources', () => {
    expect(extractPromptSourceUrls('Use the example website to summarize README.md')).toEqual([]);
  });

  it('does not extract domains from email addresses', () => {
    expect(extractPromptSourceUrls('Ask ops@example.com about example.com')).toEqual([
      { url: 'https://example.com/' },
    ]);
  });

  it('deduplicates links and matches already indexed sources by locator', () => {
    const [source] = extractPromptSourceUrls('Use https://example.com and https://example.com/.');

    expect(canonicalSourceLocator(source.url)).toBe('https://example.com');
    expect(
      promptSourceAlreadyIndexed(
        [{ locator: 'https://example.com', title: 'Example', metadata: null }],
        source
      )
    ).toBe(true);
  });
});
