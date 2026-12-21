import { describe, expect, it } from 'vitest';
import { decodeHtmlText } from './htmlEntities';

describe('decodeHtmlText', () => {
  it('decodes numeric and named HTML5 entities as plain text', () => {
    expect(
      decodeHtmlText('England&#039;s &ldquo;record&rdquo; &mdash; 130&deg;F &amp; rising')
    ).toBe('England\'s “record” — 130°F & rising');
  });

  it('leaves ordinary text untouched', () => {
    expect(decodeHtmlText("England's record")).toBe("England's record");
  });
});
