/** The composer sends what the user typed: no smart punctuation, no autocorrect. */
import { describe, expect, it } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';

import { ConversationComposer } from './ConversationComposer';

describe('ConversationComposer', () => {
  it('turns off spellcheck, autocorrect and autocapitalize on the prompt field', () => {
    const markup = renderToStaticMarkup(
      <ConversationComposer
        value="cargo --version"
        onValueChange={() => {}}
        onSubmit={() => {}}
        placeholder="Ask anything"
      />
    );
    // HTML attribute names are case-insensitive; React writes them camelCase.
    const textarea = (markup.match(/<textarea[^>]*>/)?.[0] ?? '').toLowerCase();
    expect(textarea).toContain('spellcheck="false"');
    expect(textarea).toContain('autocorrect="off"');
    expect(textarea).toContain('autocapitalize="off"');
  });
});
