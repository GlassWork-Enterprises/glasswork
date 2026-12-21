import { ink, accent, surface, glass } from '@glasswork/design-system/tokens';

const VISUAL_PLAN_CONTRACT = `
You are producing GlassWork Plan mode output: a concise, reviewable plan, not implementation work.

Discuss scope and ask clarifying questions in ordinary Markdown when needed. Do not label a question or discussion as a plan.
When you have a complete proposed plan, wrap ONLY that plan in <proposed_plan> and </proposed_plan>. This explicit envelope enables the Implement action. Do not use these tags for questions, progress, or partial proposals.

Structure the plan so a reviewer can act on it:
- A title (H1) and a one or two sentence summary of the goal.
- Numbered steps. Each step names the specific files, functions, or data it touches and the concrete change to make.
- Risks or open decisions that need a human call.
- Verification: the tests, commands, or checks that would prove each part works.

Use Markdown for plans. Keep revisions in the conversation; do not produce HTML or a separate editor. End a completed plan with "Use Implement to start this slice" (or "Use Implement to start this plan"). Do not ask the user to switch modes manually.
Keep it compact. Do not depend on scripts (they do not run), external assets or network calls.
`.trim();

/** A plan is explicit model output, not every final response made while planning. */
export function parseProposedPlan(input: string): VisualPlanArtifact | null {
  const matches = [...input.matchAll(/<proposed_plan>([\s\S]*?)<\/proposed_plan>/g)];
  if (matches.length !== 1 || !matches[0][1].trim()) return null;
  if (matches[0][1].includes('<proposed_plan>')) return null;
  return createVisualPlanArtifact(matches[0][1]);
}

export type VisualPlanStatus = 'draft' | 'approved';

export type VisualPlanFeedbackKind = 'comment' | 'suggestion' | 'replace';

export interface VisualPlanFeedback {
  id: string;
  kind: VisualPlanFeedbackKind;
  target: string;
  text: string;
  selection?: string | null;
  createdAt: number;
}

export interface VisualPlanArtifact {
  title: string;
  mdx: string;
  summary: string;
}

export function buildVisualPlanPrompt(task: string): string {
  return `<visual_plan_contract>\n${VISUAL_PLAN_CONTRACT}\n</visual_plan_contract>\n\nUser request:\n${task}`;
}

/** Implementation always receives the exact reviewed draft from this task. */
export function buildPlanExecutionPrompt(args: { mdx: string }): string {
  return [
    'Execute the approved plan below. Follow it step by step, then tell me what you changed and how you verified each part.',
    '',
    'Approved plan:',
    args.mdx.trim(),
  ].join('\n');
}

export function visualPlanDisplayPrompt(input: string): string {
  const match = input.match(/\n\nUser request:\n([\s\S]*)$/);
  return match ? match[1].trim() : input;
}

export function normalizeVisualPlanMdx(input: string): string {
  const unwrapped = unwrapWholePlanFence(input.trim()).trim();
  const leadingStripped = unwrapped.replace(/^```(?:html|mdx|markdown|md)?\s*/i, '');
  // Only drop a trailing fence when a leading wrapper fence was also removed;
  // otherwise a plan that legitimately ends in a code block loses its closing ```.
  const stripped =
    leadingStripped !== unwrapped ? leadingStripped.replace(/\s*```$/i, '') : leadingStripped;
  return stripped.trim();
}

// Weaker/local models often wrap the whole plan in one ```markdown/html fence,
// sometimes after a lead-in line ("Here is the plan:"). Unwrap that so the plan
// renders instead of showing up as a single raw code block. Restricted to
// markup languages and to fences that span essentially the whole reply, so a
// plan that merely *contains* a ```ts snippet is left untouched.
function unwrapWholePlanFence(input: string): string {
  const match = input.match(/^([\s\S]*?)```(?:html|mdx|markdown|md)[ \t]*\n([\s\S]*?)\n?```([\s\S]*)$/i);
  if (!match) return input;
  const before = match[1].trim();
  const inner = match[2];
  const after = match[3].trim();
  if (after) return input; // real content after the fence → not a pure wrapper
  if (before && (before.includes('\n') || before.length > 120)) return input;
  return inner;
}

export function createVisualPlanArtifact(input: string): VisualPlanArtifact {
  const mdx = normalizeVisualPlanMdx(input);
  return {
    title: visualPlanTitle(mdx),
    mdx,
    summary: compactVisualPlanSummary(mdx),
  };
}

export function visualPlanTitle(input: string): string {
  const mdx = normalizeVisualPlanMdx(input);
  const htmlHeading = mdx.match(/<h1(?:\s[^>]*)?>([\s\S]*?)<\/h1>/i)?.[1];
  const markdownHeading = mdx.match(/^#\s+(.+)$/m)?.[1];
  const rawTitle = htmlHeading ?? markdownHeading ?? 'Plan';
  return plainText(rawTitle).slice(0, 80) || 'Plan';
}

export function compactVisualPlanSummary(input: string, maxLength = 900): string {
  const text = plainText(normalizeVisualPlanMdx(input));
  return text.length > maxLength ? `${text.slice(0, maxLength - 1).trim()}...` : text;
}

/**
 * The plan frame's one script: it reports clicks and text selections to
 * the parent (`VisualPlanPreview`) for feedback targeting. A srcdoc frame
 * inherits the app's CSP, so two policies govern it, the app's
 * (src-tauri/tauri.conf.json) and the plan's own; each allows inline
 * script only by this script's hash. Agent-written scripts never run: the
 * sanitizer removes `<script>` elements and both policies refuse inline
 * code and event handlers.
 */
const PLAN_BRIDGE_SCRIPT = `
(() => {
  const SOURCE = 'glasswork-plan';
  let lastTarget = 'plan';

  const send = (type, payload = {}) => {
    window.parent.postMessage({ source: SOURCE, type, payload }, '*');
  };

  const textOf = (node) => (node?.innerText || node?.textContent || '').replace(/\\s+/g, ' ').trim();
  const describe = (node) => {
    const el = node?.nodeType === Node.ELEMENT_NODE ? node : node?.parentElement;
    if (!el || el === document.body || el === document.documentElement) return 'plan';
    if (el.id) return '#' + el.id;
    const heading = el.querySelector?.('h1,h2,h3');
    const label = heading ? textOf(heading) : textOf(el);
    const name = el.tagName ? el.tagName.toLowerCase() : 'element';
    return label ? name + ': ' + label.slice(0, 90) : name;
  };

  const publishSelection = () => {
    const selection = window.getSelection();
    const text = selection?.toString().replace(/\\s+/g, ' ').trim();
    if (!text) return;
    const anchor = selection.anchorNode;
    lastTarget = describe(anchor);
    send('selection', { text, target: lastTarget });
  };

  document.addEventListener('click', (event) => {
    document.querySelectorAll('.gw-plan-target').forEach((entry) => entry.classList.remove('gw-plan-target'));
    const target = event.target?.closest?.('section,article,table,svg,canvas,pre,blockquote,li,h1,h2,h3,p,.card,.panel') || event.target;
    if (target?.classList) target.classList.add('gw-plan-target');
    lastTarget = describe(target);
    send('target', { target: lastTarget });
  }, true);

  document.addEventListener('mouseup', publishSelection);
  document.addEventListener('keyup', publishSelection);

  send('ready', { target: lastTarget });
})();
`;

/** CSP source for `PLAN_BRIDGE_SCRIPT`. The app CSP's script-src lists it
 *  too; visualPlan.test.ts locks both to the script (BRIDGE HASH LOCK). */
export const PLAN_BRIDGE_SCRIPT_HASH = "'sha256-tdIb29hjPUvSSeBpU44IdVqp6/f2cnGjj3anM38pvTI='";

/** The plan frame's sandbox: scripts, for the bridge, in an opaque origin.
 *  Never add allow-same-origin: with allow-scripts it lifts the sandbox. */
export const VISUAL_PLAN_FRAME_SANDBOX = 'allow-scripts';

export function visualPlanToHtml(input: string): string {
  const normalized = normalizeVisualPlanMdx(input);
  const { head, body } = splitHtmlDocument(normalized);
  const content = looksLikeHtml(body) ? sanitizePlanHtml(body) : markdownFallbackToHtml(body);

  return `<!doctype html>
<html>
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src ${PLAN_BRIDGE_SCRIPT_HASH}; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; frame-src 'none'; form-action 'none'; base-uri 'none'" />
  <style>
    :root { color-scheme: dark; }
    * { box-sizing: border-box; }
    body {
      margin: 0;
      background: ${surface.base};
      color: ${ink.primary};
      font: 14px/1.55 Inter, ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
    }
    main {
      min-height: 100vh;
      padding: 24px;
    }
    .gw-plan-surface {
      width: min(100%, 1040px);
      margin: 0 auto;
    }
    h1, h2, h3 { color: ${ink.primary}; line-height: 1.15; margin: 0 0 10px; }
    h1 { font-size: 28px; }
    h2 { color: ${accent.cyan}; font-size: 18px; margin-top: 24px; }
    h3 { font-size: 15px; margin-top: 18px; }
    p, ul, ol { margin: 0 0 12px; }
    ul, ol { padding-left: 22px; }
    section, article, .card, .panel {
      border: 1px solid rgba(148,178,235,.18);
      border-radius: 8px;
      background: rgba(5,9,20,.52);
      padding: 16px;
      margin: 0 0 14px;
    }
    table { width: 100%; border-collapse: collapse; margin: 12px 0; }
    th, td { border-bottom: 1px solid ${glass.border}; padding: 8px; text-align: left; vertical-align: top; }
    th { color: ${ink.secondary}; font-size: 12px; text-transform: uppercase; }
    code, pre {
      border-radius: 6px;
      background: rgba(10,16,32,.76);
      color: ${ink.primary};
      font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
    }
    code { padding: 1px 4px; }
    pre { overflow: auto; padding: 12px; }
    blockquote {
      margin: 0 0 12px;
      padding: 2px 0 2px 12px;
      border-left: 2px solid ${accent.cyan};
      color: ${ink.secondary};
    }
    a { color: ${accent.blue}; }
    svg, canvas { max-width: 100%; }
    .gw-plan-target {
      outline: 1px solid rgba(122,210,245,.5);
      box-shadow: 0 0 0 3px rgba(122,210,245,.1);
    }
  </style>
  ${sanitizeHeadHtml(head)}
</head>
<body>
  <main>
    <article class="gw-plan-surface">${content || '<p>No plan content returned.</p>'}</article>
  </main>
  <script>${PLAN_BRIDGE_SCRIPT}</script>
</body>
</html>`;
}

function splitHtmlDocument(input: string): { head: string; body: string } {
  const head = input.match(/<head(?:\s[^>]*)?>([\s\S]*?)<\/head>/i)?.[1] ?? '';
  const body =
    input.match(/<body(?:\s[^>]*)?>([\s\S]*?)<\/body>/i)?.[1] ??
    input
      .replace(/<!doctype[^>]*>/gi, '')
      .replace(/<\/?html(?:\s[^>]*)?>/gi, '')
      .replace(/<\/?head(?:\s[^>]*)?>/gi, '')
      .replace(/<\/?body(?:\s[^>]*)?>/gi, '');
  return { head, body };
}

/**
 * Tags a plan may not contain: frames and plugins, and the head elements
 * that load or navigate on their own (`<meta http-equiv="refresh">`,
 * `<base>`, `<link>`). The plan frame's CSP blocks fetches, but not a meta
 * refresh navigating the frame itself. A tag name ends where an HTML
 * tokenizer ends it, at whitespace, `/`, `>` or the end of the text, so
 * `<meta/http-equiv=…>` is a meta element; an unclosed tag at the end is
 * removed too, or the browser would close it with the template's markup.
 */
const BLOCKED_TAGS = /<\/?(?:iframe|object|embed|base|link|meta)(?=[\s/>]|$)[^>]*>?/gi;

/**
 * Script elements with their content, to the first `</script` or, when
 * unclosed, the end of the text. They could not run (see
 * `PLAN_BRIDGE_SCRIPT`), but an external one whose `integrity` names the
 * bridge's hash would still be fetched: hash sources admit it.
 */
const SCRIPT_ELEMENTS = /<script(?=[\s/>]|$)[\s\S]*?(?:<\/script(?=[\s/>]|$)[^>]*>?|$)/gi;

/** Apply `strip` until nothing changes, so a removal cannot join the text
 *  around it into a new tag (`<me<meta>ta http-equiv=…>`). */
function stripUntilStable(input: string, strip: (text: string) => string): string {
  let previous: string;
  let current = input;
  do {
    previous = current;
    current = strip(previous);
  } while (current !== previous);
  return current;
}

function sanitizeHeadHtml(input: string): string {
  return stripUntilStable(input, (text) =>
    text.replace(SCRIPT_ELEMENTS, '').replace(BLOCKED_TAGS, '').replace(/@import\s+[^;]+;/gi, '')
  );
}

function sanitizePlanHtml(input: string): string {
  return stripUntilStable(input, (text) =>
    text
      .replace(SCRIPT_ELEMENTS, '')
      .replace(BLOCKED_TAGS, '')
      .replace(/\s+(?:href|src)\s*=\s*(["'])\s*(?:javascript|data:text\/html):[\s\S]*?\1/gi, '')
      .replace(/@import\s+[^;]+;/gi, '')
  );
}

// Route to the HTML sanitizer only when the content *starts* as an HTML
// document or block (what strong models emit for rich plans). A plan that is
// Markdown with the odd inline tag (<br>, <b>) — common from weaker/local
// models — starts with Markdown and goes through the Markdown renderer instead,
// so it renders as a formatted plan rather than raw source.
function looksLikeHtml(value: string): boolean {
  return /^\s*<[a-z!/]/i.test(value);
}

// A small, dependency-free Markdown block renderer for the fallback path.
// The visual plan contract steers rich plans toward HTML; this covers the
// common Markdown constructs a brief plan uses without pulling in a parser.
function markdownFallbackToHtml(markdown: string): string {
  const lines = markdown.replace(/\r\n/g, '\n').split('\n');
  const out: string[] = [];
  let index = 0;

  const isBlockStart = (line: string): boolean =>
    /^```/.test(line) ||
    /^#{1,3}\s/.test(line) ||
    /^[-*]\s+/.test(line) ||
    /^\d+\.\s+/.test(line) ||
    /^>\s?/.test(line);

  while (index < lines.length) {
    const line = lines[index];

    if (/^```/.test(line)) {
      const code: string[] = [];
      index += 1;
      while (index < lines.length && !/^```\s*$/.test(lines[index])) {
        code.push(lines[index]);
        index += 1;
      }
      index += 1; // skip closing fence (if any)
      out.push(`<pre><code>${escapeHtml(code.join('\n'))}</code></pre>`);
      continue;
    }

    if (!line.trim()) {
      index += 1;
      continue;
    }

    const heading = line.match(/^(#{1,3})\s+(.*)$/);
    if (heading) {
      const level = heading[1].length;
      out.push(`<h${level}>${inlineMarkdown(escapeHtml(heading[2].trim()))}</h${level}>`);
      index += 1;
      continue;
    }

    if (isTableHeader(lines, index)) {
      const header = splitTableRow(lines[index]);
      index += 2; // header + delimiter row
      const rows: string[][] = [];
      while (index < lines.length && lines[index].includes('|') && lines[index].trim()) {
        rows.push(splitTableRow(lines[index]));
        index += 1;
      }
      out.push(renderMarkdownTable(header, rows));
      continue;
    }

    if (/^>\s?/.test(line)) {
      const quote: string[] = [];
      while (index < lines.length && /^>\s?/.test(lines[index])) {
        quote.push(lines[index].replace(/^>\s?/, ''));
        index += 1;
      }
      out.push(`<blockquote>${inlineMarkdown(escapeHtml(quote.join(' ')))}</blockquote>`);
      continue;
    }

    if (/^[-*]\s+/.test(line)) {
      const items: string[] = [];
      while (index < lines.length && /^[-*]\s+/.test(lines[index])) {
        items.push(`<li>${inlineMarkdown(escapeHtml(lines[index].replace(/^[-*]\s+/, '')))}</li>`);
        index += 1;
      }
      out.push(`<ul>${items.join('')}</ul>`);
      continue;
    }

    if (/^\d+\.\s+/.test(line)) {
      // Loose lists are one list: numbered items separated by blank lines
      // merge into a single <ol>, so browser numbering runs 1/2/3 even when
      // the model wrote "1." for every item. A list that resumes after other
      // content carries its first ordinal via start=.
      const start = Number(line.match(/^(\d+)\./)?.[1] ?? '1');
      const items: string[] = [];
      while (index < lines.length) {
        if (/^\d+\.\s+/.test(lines[index])) {
          items.push(`<li>${inlineMarkdown(escapeHtml(lines[index].replace(/^\d+\.\s+/, '')))}</li>`);
          index += 1;
          continue;
        }
        if (!lines[index].trim()) {
          let peek = index;
          while (peek < lines.length && !lines[peek].trim()) peek += 1;
          if (peek < lines.length && /^\d+\.\s+/.test(lines[peek])) {
            index = peek;
            continue;
          }
        }
        break;
      }
      out.push(`<ol${start !== 1 ? ` start="${start}"` : ''}>${items.join('')}</ol>`);
      continue;
    }

    const paragraph: string[] = [];
    while (
      index < lines.length &&
      lines[index].trim() &&
      !isBlockStart(lines[index]) &&
      !isTableHeader(lines, index)
    ) {
      paragraph.push(lines[index]);
      index += 1;
    }
    out.push(`<p>${inlineMarkdown(escapeHtml(paragraph.join(' ')))}</p>`);
  }

  return out.join('\n');
}

function isTableHeader(lines: string[], index: number): boolean {
  const header = lines[index];
  const delimiter = lines[index + 1];
  // Both rows must carry pipes (so a bare "---" divider is not mistaken for a
  // table), and every delimiter cell is an optional-colon run of hyphens — a
  // single dash counts, matching GitHub-flavored Markdown.
  if (!header?.includes('|') || !delimiter?.includes('|')) return false;
  const cells = splitTableRow(delimiter);
  return cells.length > 0 && cells.every((cell) => /^:?-+:?$/.test(cell));
}

function splitTableRow(line: string): string[] {
  return line
    .trim()
    .replace(/^\|/, '')
    .replace(/\|$/, '')
    .split('|')
    .map((cell) => cell.trim());
}

function renderMarkdownTable(header: string[], rows: string[][]): string {
  const head = `<thead><tr>${header
    .map((cell) => `<th>${inlineMarkdown(escapeHtml(cell))}</th>`)
    .join('')}</tr></thead>`;
  const body = `<tbody>${rows
    .map(
      (row) =>
        `<tr>${row.map((cell) => `<td>${inlineMarkdown(escapeHtml(cell))}</td>`).join('')}</tr>`
    )
    .join('')}</tbody>`;
  return `<table>${head}${body}</table>`;
}

function plainText(value: string): string {
  return decodeHtml(value.replace(/<[^>]+>/g, ' '))
    .replace(/\s+/g, ' ')
    .trim();
}

function decodeHtml(value: string): string {
  return value
    .replace(/&amp;/g, '&')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'");
}

function inlineMarkdown(value: string): string {
  // Pull code spans out first so their contents (which routinely contain
  // brackets, parens, and ** ) are never touched by the link or bold passes,
  // then restore them verbatim as <code>. The value is already HTML-escaped,
  // so a raw '<' cannot appear in it and the placeholder cannot collide.
  const codeSpans: string[] = [];
  const withoutCode = value.replace(/`([^`]+)`/g, (_match, code: string) => {
    codeSpans.push(code);
    return `<<CODE${codeSpans.length - 1}>>`;
  });

  const linked = withoutCode
    // Allow one level of balanced parens in the URL so "..._(bar)" links are
    // not truncated at the first ')'.
    .replace(/\[([^\]]+)\]\(((?:[^()]|\([^()]*\))*)\)/g, (_match, text: string, rawUrl: string) => {
      const url = rawUrl.trim();
      const label = text.replace(/<<CODE(\d+)>>/g, (_placeholder, i: string) => `<code>${codeSpans[Number(i)]}</code>`);
      return isSafeUrl(url) ? `<a href="${url}">${label}</a>` : label;
    })
    .replace(/\*\*(.*?)\*\*/g, '<strong>$1</strong>');

  return linked.replace(/<<CODE(\d+)>>/g, (_match, i: string) => `<code>${codeSpans[Number(i)]}</code>`);
}

// Reject javascript:/data: and other script-bearing schemes on the Markdown
// path (the HTML path is covered by sanitizePlanHtml). The value is already
// HTML-escaped, so only the protocol needs guarding.
function isSafeUrl(url: string): boolean {
  return /^(https?:\/\/|mailto:|#|\/|\.\/|\.\.\/)/i.test(url);
}

function escapeHtml(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}
