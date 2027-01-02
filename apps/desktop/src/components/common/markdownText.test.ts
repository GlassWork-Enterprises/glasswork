/** Contract tests for shared markdown parsing and rendering. */
import { describe, expect, it } from 'vitest';
import { Children, createElement, isValidElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import {
  looksLikeFilePath,
  MarkdownText,
  renderInlineMarkdown,
  splitMarkdownBlocks,
  WorkbenchHandoffChip,
} from './markdownText';

describe('splitMarkdownBlocks', () => {
  it('parses a steps fence as a live answer block', () => {
    expect(splitMarkdownBlocks([
      '```steps',
      'Gross revenue = [[val:Sheet1!D2]]',
      'Net = [[val:Sheet1!D8]]',
      '```',
    ].join('\n'))).toEqual([{
      kind: 'steps',
      lines: [
        'Gross revenue = [[val:Sheet1!D2]]',
        'Net = [[val:Sheet1!D8]]',
      ],
    }]);
  });

  it('parses headings by level', () => {
    expect(splitMarkdownBlocks('# Title\n\n### C. Two upstream-legal risks')).toEqual([
      { kind: 'heading', level: 1, text: 'Title' },
      { kind: 'heading', level: 3, text: 'C. Two upstream-legal risks' },
    ]);
  });

  it('starts a new block when a heading follows a paragraph line', () => {
    expect(splitMarkdownBlocks('Intro line\n## Section\nBody line')).toEqual([
      { kind: 'paragraph', text: 'Intro line' },
      { kind: 'heading', level: 2, text: 'Section' },
      { kind: 'paragraph', text: 'Body line' },
    ]);
  });

  it('splits lists and paragraphs like the original renderer', () => {
    expect(
      splitMarkdownBlocks('Lead-in\n- one\n- two\n\n1. first\n2) second\n\nClosing\nwrapped')
    ).toEqual([
      { kind: 'paragraph', text: 'Lead-in' },
      { kind: 'unordered_list', items: ['one', 'two'] },
      { kind: 'ordered_list', items: ['first', 'second'] },
      { kind: 'paragraph', text: 'Closing\nwrapped' },
    ]);
  });

  it('keeps blank-separated ordered items in one list so numbering continues', () => {
    expect(
      splitMarkdownBlocks('1. Shock\n\n1. Denial\n\n1. Anger\n\n1. Bargaining')
    ).toEqual([
      {
        kind: 'ordered_list',
        items: ['Shock', 'Denial', 'Anger', 'Bargaining'],
      },
    ]);
  });

  it('continues visible numbering across explanatory paragraphs', () => {
    const markup = renderToStaticMarkup(
      createElement(MarkdownText, {
        content: [
          '1. First finding',
          '',
          'Evidence for the first finding.',
          '',
          '1. Second finding',
          '',
          'Evidence for the second finding.',
          '',
          '1. Third finding',
        ].join('\n'),
      }),
    );

    expect(markup).toContain('<ol class="list-decimal space-y-1 pl-5" start="1">');
    expect(markup).toContain('<ol class="list-decimal space-y-1 pl-5" start="2">');
    expect(markup).toContain('<ol class="list-decimal space-y-1 pl-5" start="3">');
  });

  it('does not treat unspaced hashes or deep indents as headings', () => {
    expect(splitMarkdownBlocks('#nohash\n    # indented')).toEqual([
      { kind: 'paragraph', text: '#nohash\n    # indented' },
    ]);
  });

  it('parses GFM tables with alignment and escaped pipes', () => {
    expect(splitMarkdownBlocks([
      '| Team | Titles | Note |',
      '|:-----|------:|:----:|',
      '| **Argentina** | 3 | 1978, 1986, 2022 |',
      '| France | 2 | `A | B` and A \\| B |',
    ].join('\n'))).toEqual([{
      kind: 'table',
      header: ['Team', 'Titles', 'Note'],
      alignments: ['left', 'right', 'center'],
      rows: [
        ['**Argentina**', '3', '1978, 1986, 2022'],
        ['France', '2', '`A | B` and A | B'],
      ],
    }]);
  });

  it('leaves pipe-delimited prose alone without a GFM divider row', () => {
    expect(splitMarkdownBlocks('A | B\nThis is ordinary prose.')).toEqual([
      { kind: 'paragraph', text: 'A | B\nThis is ordinary prose.' },
    ]);
  });

  it('starts a table after prose even without an empty separator line', () => {
    expect(splitMarkdownBlocks([
      'Current comparison:',
      '| Team | Titles |',
      '|---|---:|',
      '| Argentina | 3 |',
    ].join('\n'))).toEqual([
      { kind: 'paragraph', text: 'Current comparison:' },
      {
        kind: 'table',
        header: ['Team', 'Titles'],
        alignments: [null, 'right'],
        rows: [['Argentina', '3']],
      },
    ]);
  });

  it('parses fenced snippets as copyable blocks with their label', () => {
    expect(splitMarkdownBlocks([
      'SQL is great for inspection:',
      '```sql',
      'SELECT sheet_name, cell_ref',
      "FROM cells",
      '```',
      'But SQL is not used for edits.',
    ].join('\n'))).toEqual([
      { kind: 'paragraph', text: 'SQL is great for inspection:' },
      {
        kind: 'copyable',
        label: 'sql',
        text: "SELECT sheet_name, cell_ref\nFROM cells",
      },
      { kind: 'paragraph', text: 'But SQL is not used for edits.' },
    ]);
  });

  it('preserves blank lines and treats unlabeled fences as pasteable text', () => {
    expect(splitMarkdownBlocks([
      '```',
      'first line',
      '',
      'third line',
      '```',
    ].join('\n'))).toEqual([
      {
        kind: 'copyable',
        label: null,
        text: 'first line\n\nthird line',
      },
    ]);
  });

  it('supports tilde fences and unterminated fenced snippets', () => {
    expect(splitMarkdownBlocks('~~~text\nalpha\n~~~')).toEqual([
      { kind: 'copyable', label: 'text', text: 'alpha' },
    ]);
    expect(splitMarkdownBlocks('```ts\nconst x = 1;')).toEqual([
      { kind: 'copyable', label: 'ts', text: 'const x = 1;' },
    ]);
  });
});

describe('looksLikeFilePath', () => {
  it('recognizes Windows and explicit local file targets with spaces', () => {
    expect(looksLikeFilePath(String.raw`C:\Users\Example User\Client Forms\account.pdf`)).toBe(true);
    expect(looksLikeFilePath(String.raw`\\server\Client Forms\account.pdf`)).toBe(true);
    expect(looksLikeFilePath('/tmp/Client Forms/account.pdf')).toBe(true);
    expect(looksLikeFilePath('./Client Forms/account.pdf')).toBe(true);
  });

  it('does not turn commands containing paths into open-file controls', () => {
    for (const command of [
      String.raw`python C:\Users\Example User\script.py`,
      String.raw`Get-Content C:\Client Forms\account.pdf`,
      'cat /tmp/Client Forms/account.pdf',
      '/tmp/tool --output /tmp/account.pdf',
      '/usr/bin/python /tmp/report.py',
      String.raw`C:\tools\python.exe C:\Client Forms\report.py`,
      String.raw`C:\tools\python.exe report.py`,
      String.raw`C:\Program Files\Python\python.exe report.py`,
      '/usr/bin/python3 report.py',
      '/usr/bin/node app.js',
      './build.sh report.pdf',
      'const path = "/tmp/client.pdf"',
      '/tmp/tool --output /tmp/account.pdf\nrm /tmp/account.pdf',
    ]) expect(looksLikeFilePath(command)).toBe(false);
  });

  it('accepts prefixed paths and slashed paths with text extensions', () => {
    expect(looksLikeFilePath('outputs/report.md')).toBe(true);
    expect(looksLikeFilePath('./notes.txt')).toBe(true);
    expect(looksLikeFilePath('~/Documents/summary.md')).toBe(true);
    expect(looksLikeFilePath('/tmp/data.json')).toBe(true);
    expect(looksLikeFilePath('src/lib/tauri.ts')).toBe(true);
  });

  // The OS-open extensions (lib/fileOpen OS_OPEN_EXTENSIONS) must chip
  // from bare `dir/file.ext` mentions too — they used to be missing from
  // FILE_PATH_EXTENSION_PATTERN, so 'builds/model.xlsx' never chipped.
  it('accepts slashed paths with the binary/office OS-open extensions', () => {
    expect(looksLikeFilePath('builds/model.xlsx')).toBe(true);
    expect(looksLikeFilePath('builds/model.xlsm')).toBe(true);
    expect(looksLikeFilePath('builds/model.xls')).toBe(true);
    expect(looksLikeFilePath('/tmp/Legacy Model.XLS')).toBe(true);
    expect(looksLikeFilePath('reports/memo.docx')).toBe(true);
    expect(looksLikeFilePath('decks/pitch.pptx')).toBe(true);
    expect(looksLikeFilePath('papers/analysis.pdf')).toBe(true);
    for (const extension of ['docm', 'pptx', 'pptm', 'potx', 'ods', 'tsv']) {
      expect(looksLikeFilePath('reports/report.' + extension)).toBe(true);
    }
    expect(looksLikeFilePath('https://example.com/report.pdf')).toBe(false);
  });

  it('rejects code snippets and plain identifiers', () => {
    expect(looksLikeFilePath('const x = 1')).toBe(false);
    expect(looksLikeFilePath('workroomReadTextFile')).toBe(false);
    expect(looksLikeFilePath('a/b')).toBe(false);
    expect(looksLikeFilePath('model.xlsx')).toBe(false); // no slash, no prefix
    expect(looksLikeFilePath('')).toBe(false);
  });
});

describe('artifact path links', () => {
  it.each(['#L3677', '#L12-L19', ':12:4'])('opens source references without passing %s to the filesystem', (anchor) => {
    const opened: string[] = [];
    const path = 'apps/desktop/src-tauri/src/agent/simple_loop.rs';
    const [node] = renderInlineMarkdown(`[model usage](${path}${anchor})`, (value) => opened.push(value));
    if (!isValidElement<{ onClick: () => void }>(node)) throw new Error('expected source link');
    node.props.onClick();
    expect(opened).toEqual([path]);
    expect(looksLikeFilePath(`https://example.com/file.rs${anchor}`)).toBe(false);
  });

  it.each([
    ['Quarterly report', 'report.html'],
    ['Quarterly slides', 'deck.pptm'],
    ['evidence record', 'packages/glassslides/docs/evidence/2026-09-28-glassslides-costs.md'],
    ['GlassSheet master plan', 'plans/2026-08-glasssheet-master-plan.md'],
  ])('opens the labeled local link %s through the existing callback', (label, path) => {
    const opened: string[] = [];
    const [node] = renderInlineMarkdown(`[${label}](${path})`, (value) => opened.push(value));
    if (!isValidElement<{ children: ReactNode; onClick: () => void }>(node)) throw new Error('expected link');
    expect(node.props.children).toBe(label);
    node.props.onClick();
    expect(opened).toEqual([path]);
  });

  it('opens code-labeled local links and the project-root guide without showing backticks', () => {
    const opened: string[] = [];
    for (const input of ['[`AGENTS.md`](AGENTS.md)', '[`grid.tsx`](src/grid.tsx)', '[`grid[1].tsx`](src/grid.tsx)', '`AGENTS.md`', 'See AGENTS.md for guidance']) {
      const markup = renderToStaticMarkup(createElement(MarkdownText, {
        content: input, onOpenFile: (path) => opened.push(path),
      }));
      expect(markup).toContain('<button');
      expect(markup).not.toContain('`');
    }
    const [node] = renderInlineMarkdown('[`AGENTS.md`](AGENTS.md)', (path) => opened.push(path));
    if (!isValidElement<{ onClick: () => void }>(node)) throw new Error('expected file action');
    node.props.onClick();
    expect(opened).toEqual(['AGENTS.md']);
    expect(renderToStaticMarkup(createElement(MarkdownText, { content: 'AGENTS.md' }))).not.toContain('<button');
    expect(renderToStaticMarkup(createElement(MarkdownText, {
      content: 'javascript:AGENTS.md [unsafe](javascript:alert(1))',
      onOpenFile: (path) => opened.push(path),
    }))).not.toContain('<button');
  });

  it('does not send URL or executable schemes to the local-file callback', () => {
    for (const path of ['https://example.com/file.md', 'javascript:alert.md', 'data:text/file.md', 'file:///tmp/file.md', '//example.com/file.md']) {
      expect(looksLikeFilePath(path)).toBe(false);
      const markup = renderToStaticMarkup(createElement(MarkdownText, { content: `[link](${path})`, onOpenFile: () => { throw new Error('unexpected open'); } }));
      // An https link is a button too, but it opens the browser.
      if (path.startsWith('https:')) expect(markup).toContain('in your browser');
      else expect(markup).not.toContain('<button');
    }
  });

  it('renders labeled file links in prose, lists and tables without parsing code spans as links', () => {
    const markup = renderToStaticMarkup(createElement(MarkdownText, {
      content: 'See [guide](docs/guide.md).\n\n- [plan](plans/next.md)\n\n| File |\n|---|\n| [evidence](docs/evidence.md) |\n\n`[literal](docs/raw.md)`', onOpenFile: () => undefined,
    }));
    expect(markup.match(/<button/g)).toHaveLength(3);
    expect(markup).toContain('[literal](docs/raw.md)');
  });
  it('shows a compact filename but opens the exact Windows path with spaces', () => {
    const path = String.raw`C:\Users\Example User\Client Forms\U123_Example_Trust_final.pdf`;
    const opened: string[] = [];
    const [node] = renderInlineMarkdown(`\`${path}\``, (value) => opened.push(value));
    expect(isValidElement(node)).toBe(true);
    if (!isValidElement<{ children: ReactNode; title: string; onClick: () => void }>(node)) {
      throw new Error('Expected a file action');
    }
    expect(node.props.children).toBe('U123_Example_Trust_final.pdf');
    expect(node.props.title).toBe(`Open ${path}`);
    node.props.onClick();
    expect(opened).toEqual([path]);
  });

  it('preserves all manifest cells while using compact artifact links', () => {
    const path = String.raw`C:\Users\Example User\Very Long Project Name\Final_Client_PDFs\U123_Example_Trust_final.pdf`;
    const markup = renderToStaticMarkup(createElement(MarkdownText, {
      content: `| Client | Output | Positions | Limitations |\n|---|---|---|---|\n| Example Trust | \`${path}\` | ASSET_A +7; ASSET_B -3 | Signature blank |`,
      onOpenFile: () => undefined,
    }));
    expect(markup).toContain('>U123_Example_Trust_final.pdf</button>');
    expect(markup).toContain('ASSET_A +7; ASSET_B -3');
    expect(markup).toContain('Signature blank');
    expect(markup).toContain(`title="Open ${path}"`);
  });
});

describe('Workbench handoff chip affordance', () => {
  const workbenchChips = (text: string) => {
    const roots = renderInlineMarkdown(
      text,
      () => undefined,
      () => undefined
    );
    const found: ReactNode[] = [];
    const visit = (node: ReactNode) => {
      if (!isValidElement(node)) return;
      if (String(node.key).endsWith(':workbench')) found.push(node);
      Children.forEach((node.props as { children?: ReactNode }).children, visit);
    };
    roots.forEach(visit);
    return found;
  };

  it('offers the chip for spreadsheet file paths', () => {
    expect(workbenchChips('Saved `outputs/model.xlsx`.')).toHaveLength(1);
    expect(workbenchChips('Opened `archives/model.xls`.')).toHaveLength(1);
    expect(workbenchChips('Opened `/tmp/Legacy Model.XLS`.')).toHaveLength(1);
    expect(workbenchChips('Saved `/tmp/proj/model.csv`.')).toHaveLength(1);
  });

  it('recursively recognizes a path inside bold markup', () => {
    expect(workbenchChips('Saved **`outputs/model.xlsx`**.')).toHaveLength(1);
  });

  it("excludes '~/' paths — neither the handoff join nor the import expands '~'", () => {
    expect(workbenchChips('Saved `~/models/model.xlsx`.')).toHaveLength(0);
  });

  it('excludes non-spreadsheet paths', () => {
    expect(workbenchChips('Saved `outputs/report.md`.')).toHaveLength(0);
  });
});

describe('renderInlineMarkdown prose escapes', () => {
  it('renders model-escaped currency without a literal backslash', () => {
    expect(renderInlineMarkdown(String.raw`Week 1 gross profit: \$914.40`)).toEqual([
      'Week 1 gross profit: $914.40',
    ]);
  });

  it('keeps escaped currency verbatim inside code spans', () => {
    const nodes = renderInlineMarkdown('Use `\\$#,##0.00` for currency.');
    const code = nodes.find((node) => isValidElement(node));
    expect(isValidElement(code) && (code.props as { children?: ReactNode }).children).toBe(
      String.raw`\$#,##0.00`
    );
  });
});

describe('WorkbenchHandoffChip', () => {
  it('opens in Workbench by default and takes a surface\'s own label and title', () => {
    const chip = (props: { label?: string; title?: string }) => renderToStaticMarkup(
      createElement(WorkbenchHandoffChip, { path: '/tmp/memo_v03.docx', kind: 'word', onOpen: () => undefined, ...props })
    );
    expect(chip({})).toContain('title="Open /tmp/memo_v03.docx in Workbench"');
    expect(chip({})).toMatch(/>Workbench<\/button>$/);
    const here = chip({ label: 'Open here', title: 'Open memo_v03.docx here.' });
    expect(here).toContain('title="Open memo_v03.docx here."');
    expect(here).toMatch(/>Open here<\/button>$/);
  });
});


it('renders nested mixed lists and preserves inline formatting', () => {
  const html = renderToStaticMarkup(createElement(MarkdownText, {
    content: '1. Build memory\n   - Add **storage**\n     - Keep `scope`\n   - Add UI\n2. Verify',
  }));
  expect(html.match(/<ol/g)).toHaveLength(1);
  expect(html.match(/<ul/g)).toHaveLength(2);
  expect(html.match(/<li/g)).toHaveLength(5);
  expect(html).toContain('storage</strong>');
  expect(html).toContain('scope</code>');
  expect(html).toContain('</ul></div></li>');
});

describe('web links in model text', () => {
  const html = (text: string) =>
    renderToStaticMarkup(createElement(MarkdownText, { content: text, onOpenFile: () => {} }));

  it('opens an https link on click and shows the real host beside the label', () => {
    const markup = html('See [the report](https://example.com/q3).');
    expect(markup).toContain('<button');
    expect(markup).toContain('(example.com)');
    // Nothing the webview could fetch or navigate to by itself.
    expect(markup).not.toMatch(/href|src=/);
  });

  it('names the host a disguised address really goes to', () => {
    expect(html('[bank.com](https://bank.com@evil.example/login)')).toContain('(evil.example)');
  });

  it.each(['http://example.com', 'javascript:alert`1`', 'data:text/html,x', 'file:///etc/passwd'])(
    'leaves %s as text',
    (target) => {
      expect(html(`[open](${target})`)).not.toContain('<button');
    },
  );
});
