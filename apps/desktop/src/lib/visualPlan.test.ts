import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import {
  PLAN_BRIDGE_SCRIPT_HASH,
  parseProposedPlan,
  buildPlanExecutionPrompt,
  buildVisualPlanPrompt,
  createVisualPlanArtifact,
  normalizeVisualPlanMdx,
  visualPlanDisplayPrompt,
  visualPlanTitle,
  visualPlanToHtml,
} from './visualPlan';

const APP_CSP: string = JSON.parse(
  readFileSync(new URL('../../src-tauri/tauri.conf.json', import.meta.url), 'utf8')
).app.security.csp;

/** A directive's sources in a CSP string. */
function sources(policy: string, directive: string): string[] {
  const part = policy.split(';').map((entry) => entry.trim().split(/\s+/)).find(([name]) => name === directive);
  return part ? part.slice(1) : [];
}

const planCsp = (html: string) =>
  html.match(/<meta http-equiv="Content-Security-Policy" content="([^"]*)"/)?.[1] ?? '';
const scriptsOf = (html: string) => [...html.matchAll(/<script>([\s\S]*?)<\/script>/g)].map((m) => m[1]);

describe('visual plan helpers', () => {
  it('wraps plan-mode requests in an explicit visual plan contract', () => {
    const prompt = buildVisualPlanPrompt('Map the launch plan');

    expect(prompt).toContain('<visual_plan_contract>');
    expect(prompt).toContain('Use Markdown for plans');
    expect(prompt).toContain('<proposed_plan>');
    expect(prompt).toContain('Use Implement to start this slice');
    expect(prompt).not.toContain('switch out of Plan mode');
    expect(prompt).not.toContain('vp-shell');
    expect(prompt.endsWith('User request:\nMap the launch plan')).toBe(true);
  });

  it('keeps only the original user request for chat display', () => {
    const prompt = buildVisualPlanPrompt('Make the plan visual');

    expect(visualPlanDisplayPrompt(prompt)).toBe('Make the plan visual');
    expect(visualPlanDisplayPrompt('Plain request')).toBe('Plain request');
  });

  it('normalizes fenced html or mdx output', () => {
    expect(normalizeVisualPlanMdx('```html\n<section>Plan</section>\n```')).toBe(
      '<section>Plan</section>'
    );
    expect(normalizeVisualPlanMdx('```mdx\n<div>Plan</div>\n```')).toBe(
      '<div>Plan</div>'
    );
  });

  it('removes scripts and embedded frames; inline handlers stay, refused by the CSP', () => {
    const html = visualPlanToHtml(
      '<section onclick="alert(1)">Plan</section><script>alert(1)</script><iframe src="https://example.com"></iframe>'
    );

    expect(html).toContain('<section onclick="alert(1)">Plan</section>');
    expect(html).not.toContain('<script>alert(1)</script>');
    expect(html).not.toContain('<iframe');
    expect(sources(planCsp(html), 'script-src')).toEqual([PLAN_BRIDGE_SCRIPT_HASH]);
    expect(sources(planCsp(html), 'connect-src')).toEqual(["'none'"]);
  });

  it('runs only the bridge script, allowed by its hash in both CSPs (BRIDGE HASH LOCK)', () => {
    // A srcdoc frame inherits the app's CSP, so the bridge runs only if the
    // app's script-src and the plan's own both list its hash.
    const scripts = scriptsOf(visualPlanToHtml('<p>Plan</p>'));
    expect(scripts).toHaveLength(1);
    const hash = `'sha256-${createHash('sha256').update(scripts[0], 'utf8').digest('base64')}'`;

    expect(PLAN_BRIDGE_SCRIPT_HASH).toBe(hash);
    expect(sources(planCsp(visualPlanToHtml('<p>Plan</p>')), 'script-src')).toEqual([hash]);
    const appScriptSrc = sources(APP_CSP, 'script-src');
    expect(appScriptSrc).toContain(hash);
    // 'unsafe-inline' would let agent scripts run in the plan frame.
    expect(appScriptSrc.filter((source) => source.startsWith("'unsafe-"))).toEqual([]);
  });

  it('removes agent scripts however the plan spells them', () => {
    // An external script whose integrity names the bridge hash passes both
    // CSPs, so its request would leave the frame (seen in WebKit and Chromium).
    const target = 'https://example.com/x.js?d=plan';
    const tricks = [
      '<script>alert(1)</script>',
      `<SCRIPT src="${target}" integrity="${PLAN_BRIDGE_SCRIPT_HASH.slice(1, -1)}"></SCRIPT>`,
      `<script/src="${target}"></script>`,
      `<scr<script></script>ipt src="${target}"></script>`,
      `<svg><script href="${target}"/></svg>`,
      // Unclosed: the browser would read the template's markup as script.
      `<script src="${target}"`,
    ];
    for (const trick of tricks) {
      for (const plan of [
        `<section>Plan</section>${trick}`,
        `<html><head>${trick}</head><body><p>Plan</p></body></html>`,
      ]) {
        const html = visualPlanToHtml(plan);
        expect(html.match(/<script(?=[\s/>]|$)/gi), plan).toHaveLength(1);
        expect(html, plan).not.toContain('example.com');
        expect(html, plan).not.toContain('alert(1)');
      }
    }
  });

  it('removes navigating and loading tags however the plan spells them', () => {
    // Tags as an HTML tokenizer reads them: the name ends at whitespace,
    // '/', '>' or the end of the text.
    const blockedTags = (html: string) =>
      html.match(/<\/?(?:meta|base|link|iframe|object|embed)(?=[\s/>]|$)/gi)?.length ?? 0;
    const templateTags = blockedTags(visualPlanToHtml('<p>Plan</p>'));
    const target = 'https://example.com/?d=plan';
    const tricks = [
      `<meta/http-equiv="refresh" content="0;url=${target}">`,
      `<me<meta>ta http-equiv="refresh" content="0;url=${target}">`,
      `<META\thttp-equiv="refresh" content="0;url=${target}">`,
      `<link/rel="prefetch" href="${target}">`,
      `<ba<base>se href="${target}">`,
      `<iframe/src="${target}"></iframe>`,
      // Unclosed: the browser would close it with the template's markup.
      `<meta http-equiv="refresh" content="0;url=${target}"`,
    ];
    for (const trick of tricks) {
      for (const plan of [
        `<section>Plan</section>${trick}`,
        `<html><head>${trick}</head><body><p>Plan</p></body></html>`,
      ]) {
        const html = visualPlanToHtml(plan);
        expect(blockedTags(html), plan).toBe(templateTags);
        expect(html, plan).not.toMatch(/http-equiv\s*=\s*["']?refresh/i);
      }
    }
  });

  it('removes unsafe links and css imports before rendering html', () => {
    const html = visualPlanToHtml(
      '<style>@import url("https://example.com/x.css");</style><a href="javascript:alert(1)">Plan</a>'
    );

    expect(html).not.toContain('@import');
    expect(html).not.toContain('javascript:');
  });

  it('extracts a durable visual plan title', () => {
    expect(visualPlanTitle('<article><h1>Launch Plan <span>v2</span></h1></article>')).toBe(
      'Launch Plan v2'
    );
    expect(visualPlanTitle('# Build the search gateway')).toBe('Build the search gateway');

    const artifact = createVisualPlanArtifact('```html\n<h1>Plan</h1>\n```');
    expect(artifact).toEqual({ title: 'Plan', mdx: '<h1>Plan</h1>', summary: 'Plan' });
  });

  it('wraps markdown fallback output in the GlassWork plan surface', () => {
    const html = visualPlanToHtml('# Launch\n\n- Verify');

    expect(html).toContain('class="gw-plan-surface"');
    expect(html).toContain('<h1>Launch</h1>');
  });

  it('renders fenced code, ordered lists, blockquotes, and tables in the fallback', () => {
    const html = visualPlanToHtml(
      [
        '## Steps',
        '',
        '1. First',
        '2. Second',
        '',
        '```ts',
        'const x = 1 < 2;',
        '```',
        '',
        '> Watch the edge case',
        '',
        '| Col A | Col B |',
        '| --- | --- |',
        '| 1 | 2 |',
      ].join('\n')
    );

    expect(html).toContain('<ol><li>First</li><li>Second</li></ol>');
    expect(html).toContain('<pre><code>const x = 1 &lt; 2;</code></pre>');
    expect(html).toContain('<blockquote>Watch the edge case</blockquote>');
    expect(html).toContain('<table><thead><tr><th>Col A</th><th>Col B</th></tr></thead>');
    expect(html).toContain('<td>1</td><td>2</td>');
  });

  it('merges numbered items separated by blank lines into one ordered list', () => {
    const html = visualPlanToHtml('1. First\n\n2. Second\n\n3. Third');

    expect(html).toContain('<ol><li>First</li><li>Second</li><li>Third</li></ol>');
  });

  it('renders literal repeated "1." ordinals as one list (browser numbers 1/2/3)', () => {
    const html = visualPlanToHtml('1. Alpha\n\n1. Beta\n\n1. Gamma');

    expect(html).toContain('<ol><li>Alpha</li><li>Beta</li><li>Gamma</li></ol>');
  });

  it('carries the first ordinal into start= when a list resumes after other content', () => {
    const html = visualPlanToHtml('1. One\n2. Two\n\nInterlude paragraph.\n\n3. Three\n4. Four');

    expect(html).toContain('<ol><li>One</li><li>Two</li></ol>');
    expect(html).toContain('<p>Interlude paragraph.</p>');
    expect(html).toContain('<ol start="3"><li>Three</li><li>Four</li></ol>');
  });

  it('renders safe markdown links but drops script-bearing ones', () => {
    const html = visualPlanToHtml('See [docs](https://example.com) and [x](javascript:alert(1))');

    expect(html).toContain('<a href="https://example.com">docs</a>');
    expect(html).not.toContain('javascript:');
    expect(html).toContain('x');
  });

  it('renders code-formatted link labels as code, never literal backticks', () => {
    const html = visualPlanToHtml('[`grid.tsx`](./src/grid.tsx) and [`bad`](javascript:alert(1))');
    expect(html).toContain('<a href="./src/grid.tsx"><code>grid.tsx</code></a>');
    expect(html).not.toContain('`grid.tsx`');
    expect(html).not.toContain('javascript:');
  });

  it('routes mostly-markdown plans through the markdown renderer despite a stray inline tag', () => {
    const html = visualPlanToHtml('# Migration\n\n1. Update the config<br>then restart');

    // Regression: a single inline <br> used to route the whole plan to the HTML
    // path, leaving the Markdown as raw source. It must still render as a plan.
    expect(html).toContain('<h1>Migration</h1>');
    expect(html).toContain('<ol><li>');
  });

  it('unwraps a whole-plan fence even when the model prepends a lead-in line', () => {
    expect(normalizeVisualPlanMdx('Here is the plan:\n\n```markdown\n# Plan\n\n1. Step\n```')).toBe(
      '# Plan\n\n1. Step'
    );
    // A plan that merely contains a code snippet must NOT be unwrapped.
    expect(normalizeVisualPlanMdx('# Plan\n\n```ts\nconst x = 1;\n```')).toBe(
      '# Plan\n\n```ts\nconst x = 1;\n```'
    );
  });

  it('accepts single-dash GFM table delimiters and ignores bare horizontal rules', () => {
    const table = visualPlanToHtml('| A | B |\n| - | - |\n| 1 | 2 |');
    expect(table).toContain('<table>');
    expect(table).toContain('<td>1</td><td>2</td>');

    const notTable = visualPlanToHtml('Summary | goal here\n---\nNext paragraph.');
    expect(notTable).not.toContain('<table>');
  });

  it('protects inline code spans and does not truncate paren-bearing links', () => {
    const code = visualPlanToHtml('Update `arr[0](idx)` before the call');
    expect(code).toContain('<code>arr[0](idx)</code>');
    expect(code).not.toContain('arr0');

    const link = visualPlanToHtml('[wiki](https://en.wikipedia.org/wiki/Foo_(bar))');
    expect(link).toContain('<a href="https://en.wikipedia.org/wiki/Foo_(bar)">wiki</a>');

    const rejected = visualPlanToHtml('[click](javascript:alert(1))');
    expect(rejected).toContain('<p>click</p>');
    expect(rejected).not.toContain('javascript:');
  });

  it('builds an implementation prompt containing the exact approved draft', () => {
    const prompt = buildPlanExecutionPrompt({ mdx: '# Plan\n\n1. Build memory' });
    expect(prompt).toContain('Execute the approved plan below');
    expect(prompt.endsWith('# Plan\n\n1. Build memory')).toBe(true);
  });
});


describe('explicit plan responses', () => {
  it('leaves questions, discussion and incomplete plans as conversation', () => {
    for (const text of ['Which platform?', '# Options\n1. Desktop\n2. Web', '<proposed_plan># Draft']) {
      expect(parseProposedPlan(text)).toBeNull();
    }
  });
  it('extracts a complete plan without leaking the envelope', () => {
    expect(parseProposedPlan('<proposed_plan>\n# GlassMate\n\n1. Inspect\n2. Verify\n</proposed_plan>'))
      .toMatchObject({ title: 'GlassMate', mdx: '# GlassMate\n\n1. Inspect\n2. Verify' });
    expect(parseProposedPlan('<proposed_plan> </proposed_plan>')).toBeNull();
    expect(parseProposedPlan('<proposed_plan>A</proposed_plan><proposed_plan>B</proposed_plan>')).toBeNull();
  });
});
