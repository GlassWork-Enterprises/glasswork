import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { CopyableBlock } from './CopyableBlock';

describe('CopyableBlock', () => {
  it('renders a labeled pasteable block with a copy affordance', () => {
    const markup = renderToStaticMarkup(
      <CopyableBlock value={'SELECT *\nFROM cells'} label="sql" />
    );
    expect(markup).toContain('sql');
    expect(markup).toContain('SELECT *');
    expect(markup).toContain('FROM cells');
    expect(markup).toContain('Copy text');
  });

  it('defaults unlabeled snippets to text', () => {
    const markup = renderToStaticMarkup(<CopyableBlock value="plain notes" />);
    expect(markup).toContain('text');
    expect(markup).toContain('plain notes');
  });
});
