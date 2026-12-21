/** Contract tests for shared workbook-anchor chips. */
import { describe, expect, it } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import type { ResolvedAnchor } from '@/stores/surfaceSessionStore';
import { RefChip } from './RefChip';

const anchor: ResolvedAnchor = {
  kind: 'val',
  reference: 'Sheet1!B4',
  modelId: 'model-1',
  sourcePath: '/tmp/model.xlsx',
  sheetName: 'Sheet1',
  cellRef: 'B4',
  rangeRef: 'B4',
  alive: true,
  role: 'output',
  liveValueSnapshot: '41',
  formula: '=A4+1',
  sourceId: null,
};

describe('RefChip', () => {
  it('keeps a resolved blank cell navigable and distinguishes it from missing or zero', () => {
    const markup = renderToStaticMarkup(
      <RefChip anchor={{ ...anchor, liveValueSnapshot: '', formula: null }} onOpen={() => undefined} />,
    );
    expect(markup).toContain('>Blank</button>');
    expect(markup).toContain('aria-disabled="false"');
    expect(markup).not.toContain('#REF!');
    expect(markup).not.toContain('reference not found');
    expect(renderToStaticMarkup(
      <RefChip anchor={{ ...anchor, liveValueSnapshot: '0', formula: null }} />,
    )).toContain('>0</button>');
  });

  it('preserves the captured value when the current workbook changes', () => {
    expect(renderToStaticMarkup(<RefChip anchor={anchor} liveValue="42" />)).toContain(
      '>41</button>',
    );
    expect(renderToStaticMarkup(<RefChip anchor={anchor} />)).toContain('>41</button>');
  });

  it('does not invent a missing historical value from the live model', () => {
    const markup = renderToStaticMarkup(<RefChip anchor={{ ...anchor, liveValueSnapshot: null }} liveValue="999" />);
    expect(markup).toContain('>Value not captured</button>');
    expect(markup).not.toContain('>999</button>');
  });

  it('retains captured evidence when the current target is unavailable', () => {
    expect(renderToStaticMarkup(<RefChip anchor={{ ...anchor, alive: false }} />)).toContain('>41</button>');
  });

  it('keeps independent messages and workbooks tied to their own captured values', () => {
    for (const current of ['999', '41', '', null]) {
      const first = renderToStaticMarkup(<RefChip anchor={anchor} liveValue={current} />);
      const second = renderToStaticMarkup(<RefChip anchor={{ ...anchor, modelId: 'model-2', liveValueSnapshot: '72' }} liveValue={current} />);
      expect(first).toContain('>41</button>');
      expect(second).toContain('>72</button>');
    }
  });

  it('renders unresolved values as an explicit dead reference', () => {
    const markup = renderToStaticMarkup(
      <RefChip
        anchor={{
          ...anchor,
          reference: 'Sheet1!ZZ9',
          cellRef: 'ZZ9',
          alive: false,
          role: 'ghost',
          liveValueSnapshot: null,
        }}
      />,
    );
    expect(markup).toContain('#REF!');
    expect(markup).toContain('aria-disabled="true"');
    expect(markup).toContain('border-dashed');
    expect(markup).not.toContain('line-through');
  });

  it('renders a quiet pending mark, never #REF!, before anchors resolve', () => {
    const markup = renderToStaticMarkup(
      <RefChip
        pending
        anchor={{
          ...anchor,
          reference: 'Sheet1!B11',
          cellRef: 'B11',
          alive: false,
          role: 'ghost',
          liveValueSnapshot: null,
        }}
      />,
    );
    expect(markup).toContain('…');
    expect(markup).not.toContain('#REF!');
    expect(markup).not.toContain('border-dashed');
    expect(markup).not.toContain('reference not found');
  });

  it('uses distinct colors for live input, intermediate, and output roles', () => {
    const input = renderToStaticMarkup(<RefChip anchor={{ ...anchor, role: 'input' }} />);
    const intermediate = renderToStaticMarkup(
      <RefChip anchor={{ ...anchor, role: 'intermediate' }} />
    );
    const output = renderToStaticMarkup(<RefChip anchor={{ ...anchor, role: 'output' }} />);

    expect(input).toContain('text-blue-300');
    expect(intermediate).toContain('text-green-300');
    expect(output).toContain('text-yellow-300');
    expect([input, intermediate, output].join('')).not.toContain('border-dashed');
  });
});
