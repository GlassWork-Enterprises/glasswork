/* Shared markdown parsing and rendering for conversation and artifact surfaces. */
/* eslint-disable react-refresh/only-export-components */
import { Fragment, useState, type ReactNode } from 'react';
import { FileText, Loader2, Presentation, Table2, type LucideIcon } from 'lucide-react';
import { CopyableBlock } from '@/components/common/CopyableBlock';
import { fileBasename } from '@/lib/fileOpen';
import { openInBrowser } from '@/lib/shell';
import { showError } from '@/lib/toast';
import { workbenchModeForPath, type WorkbenchMode } from '@/lib/workbench';
import { cn } from '@/lib/utils';

export type MarkdownBlock =
  | { kind: 'heading'; level: number; text: string }
  | { kind: 'copyable'; label: string | null; text: string }
  | { kind: 'steps'; lines: string[] }
  | { kind: 'unordered_list'; items: string[] }
  | { kind: 'ordered_list'; items: string[] }
  | {
      kind: 'table';
      header: string[];
      alignments: Array<'left' | 'center' | 'right' | null>;
      rows: string[][];
    }
  | { kind: 'paragraph'; text: string };

export interface MarkdownRenderContext {
  block: MarkdownBlock;
  blockIndex: number;
}

const HEADING_PATTERN = /^\s{0,3}(#{1,6})\s+(.*)$/;
const UNORDERED_PATTERN = /^\s*[-*]\s+(.*)$/;
const ORDERED_PATTERN = /^\s*\d+[.)]\s+(.*)$/;
const TABLE_DIVIDER_PATTERN = /^:?-{3,}:?$/;
const FENCE_START_PATTERN = /^\s{0,3}(`{3,}|~{3,})(.*)$/;

interface FenceStart {
  character: '`' | '~';
  length: number;
  label: string | null;
}

function parseFenceStart(line: string): FenceStart | null {
  const match = line.match(FENCE_START_PATTERN);
  if (!match) return null;
  return {
    character: match[1][0] as '`' | '~',
    length: match[1].length,
    label: match[2].trim() || null,
  };
}

function isFenceClose(line: string, fence: FenceStart): boolean {
  const pattern = fence.character === '`' ? /^(`{3,})$/ : /^(~{3,})$/;
  const match = line.trim().match(pattern);
  if (!match) return false;
  const leadingSpaces = line.match(/^\s*/)?.[0].length ?? 0;
  return leadingSpaces <= 3 && match[1].length >= fence.length;
}

function parseTableRow(line: string): string[] | null {
  if (!line.includes('|')) return null;
  const cells: string[] = [];
  let cell = '';
  let escaped = false;
  let inCode = false;
  for (const character of line.trim()) {
    if (escaped) {
      cell += character === '|' ? '|' : `\\${character}`;
      escaped = false;
      continue;
    }
    if (character === '\\') {
      escaped = true;
      continue;
    }
    if (character === '`') {
      inCode = !inCode;
      cell += character;
      continue;
    }
    if (character === '|' && !inCode) {
      cells.push(cell.trim());
      cell = '';
      continue;
    }
    cell += character;
  }
  if (escaped) cell += '\\';
  cells.push(cell.trim());
  if (line.trimStart().startsWith('|')) cells.shift();
  if (line.trimEnd().endsWith('|')) cells.pop();
  return cells.length >= 2 ? cells : null;
}

function tableAlignments(line: string, columnCount: number) {
  const cells = parseTableRow(line);
  if (!cells || cells.length !== columnCount) return null;
  const alignments = cells.map((cell) => {
    const compact = cell.replace(/\s+/g, '');
    if (!TABLE_DIVIDER_PATTERN.test(compact)) return undefined;
    if (compact.startsWith(':') && compact.endsWith(':')) return 'center' as const;
    if (compact.endsWith(':')) return 'right' as const;
    if (compact.startsWith(':')) return 'left' as const;
    return null;
  });
  return alignments.every((alignment) => alignment !== undefined)
    ? alignments as Array<'left' | 'center' | 'right' | null>
    : null;
}

function isTableStart(lines: string[], index: number): boolean {
  const header = parseTableRow(lines[index] ?? '');
  return Boolean(
    header &&
    index + 1 < lines.length &&
    tableAlignments(lines[index + 1], header.length),
  );
}

function collectListItems(
  lines: string[],
  startIndex: number,
  pattern: RegExp,
): { items: string[]; nextIndex: number } {
  const items: string[] = [];
  let index = startIndex;
  const indent = (line: string) => line.match(/^\s*/)?.[0].length ?? 0;
  const baseIndent = indent(lines[startIndex]);
  while (index < lines.length) {
    const line = lines[index];
    const match = line.match(pattern);
    if (match && indent(line) === baseIndent) {
      items.push(match[1]);
      index += 1;
      continue;
    }
    if (line.trim() && indent(line) > baseIndent && items.length) {
      // Keep nesting relative to this list; the child renderer parses it recursively.
      items[items.length - 1] += '\n' + line.slice(baseIndent + 2);
      index += 1;
      continue;
    }
    if (!line.trim()) {
      let next = index;
      while (next < lines.length && !lines[next].trim()) next += 1;
      if (next < lines.length && (indent(lines[next]) > baseIndent ||
          (indent(lines[next]) === baseIndent && pattern.test(lines[next])))) {
        index = next;
        continue;
      }
    }
    break;
  }

  return { items, nextIndex: index };
}

export function splitMarkdownBlocks(content: string): MarkdownBlock[] {
  const lines = content.replace(/\r\n/g, '\n').split('\n');
  const blocks: MarkdownBlock[] = [];
  let index = 0;

  while (index < lines.length) {
    if (!lines[index].trim()) {
      index += 1;
      continue;
    }

    const heading = lines[index].match(HEADING_PATTERN);
    if (heading) {
      blocks.push({ kind: 'heading', level: heading[1].length, text: heading[2] });
      index += 1;
      continue;
    }

    const fence = parseFenceStart(lines[index]);
    if (fence) {
      const text: string[] = [];
      index += 1;
      while (index < lines.length && !isFenceClose(lines[index], fence)) {
        text.push(lines[index]);
        index += 1;
      }
      if (index < lines.length) index += 1;
      if (fence.label === 'steps') {
        blocks.push({ kind: 'steps', lines: text.filter((line) => line.trim()) });
      } else {
        blocks.push({ kind: 'copyable', label: fence.label, text: text.join('\n') });
      }
      continue;
    }

    const tableHeader = parseTableRow(lines[index]);
    const alignments = tableHeader && isTableStart(lines, index)
      ? tableAlignments(lines[index + 1], tableHeader.length)
      : null;
    if (tableHeader && alignments) {
      const rows: string[][] = [];
      index += 2;
      while (index < lines.length && lines[index].trim()) {
        const row = parseTableRow(lines[index]);
        if (!row) break;
        rows.push(Array.from({ length: tableHeader.length }, (_, cellIndex) => row[cellIndex] ?? ''));
        index += 1;
      }
      blocks.push({ kind: 'table', header: tableHeader, alignments, rows });
      continue;
    }

    if (UNORDERED_PATTERN.test(lines[index])) {
      const { items, nextIndex } = collectListItems(lines, index, UNORDERED_PATTERN);
      index = nextIndex;
      blocks.push({ kind: 'unordered_list', items });
      continue;
    }

    if (ORDERED_PATTERN.test(lines[index])) {
      const { items, nextIndex } = collectListItems(lines, index, ORDERED_PATTERN);
      index = nextIndex;
      blocks.push({ kind: 'ordered_list', items });
      continue;
    }

    const paragraph: string[] = [];
    while (
      index < lines.length &&
      lines[index].trim() &&
      !UNORDERED_PATTERN.test(lines[index]) &&
      !ORDERED_PATTERN.test(lines[index]) &&
      !HEADING_PATTERN.test(lines[index]) &&
      !parseFenceStart(lines[index]) &&
      !isTableStart(lines, index)
    ) {
      paragraph.push(lines[index]);
      index += 1;
    }
    blocks.push({ kind: 'paragraph', text: paragraph.join('\n') });
  }

  return blocks;
}

/**
 * Model-authored lists commonly place an explanatory paragraph between
 * numbered points and repeat the Markdown marker `1.` for every point. Our
 * block parser keeps those paragraphs separate, so carry the visible counter
 * across paragraph-only gaps while resetting it at a real section boundary.
 */
function orderedListStart(blocks: readonly MarkdownBlock[], blockIndex: number): number {
  let start = 1;
  for (let index = 0; index < blockIndex; index += 1) {
    const block = blocks[index];
    if (block.kind === 'ordered_list') {
      start += block.items.length;
    } else if (block.kind !== 'paragraph') {
      start = 1;
    }
  }
  return start;
}

// Extensions that let a bare `dir/file.ext` code span chip as a file path
// (prefixed paths — 'outputs/', './', '~/', '/' — chip regardless). The
// text formats open in the in-app preview; the binary/office tail
// (xlsx/xlsm/xls/docx/pptx/pdf) routes to the OS opener via lib/fileOpen's
// OS_OPEN_EXTENSIONS — keep that set covered here, or a bare
// 'outputs/model.xlsx'-style mention never renders a chip at all.
const FILE_PATH_EXTENSION_PATTERN =
  /\.(md|markdown|txt|json|jsonl|yaml|yml|toml|csv|tsv|ts|tsx|js|jsx|mjs|cjs|rs|py|rb|go|java|html|css|scss|sh|xml|sql|log|ini|cfg|conf|env|xlsx|xlsm|xls|docx|pptx|pdf)$/i;

/** Source anchors are display metadata, never part of the filesystem path. */
function localFileTarget(value: string): string {
  return value.trim().replace(/(?:#L[1-9]\d*(?:-L?[1-9]\d*)?|:[1-9]\d*(?::[1-9]\d*)?)$/, '');
}

export function looksLikeFilePath(value: string): boolean {
  const trimmed = localFileTarget(value);
  if (!trimmed || /[\r\n\t]/.test(trimmed)) return false;
  // Local callbacks are not a URL opener (including javascript/data/file).
  if (/^[a-z][a-z\d+.-]*:/i.test(trimmed) && !/^[A-Za-z]:[\\/]/.test(trimmed)) return false;
  if (trimmed.startsWith('//')) return false;
  if (/[|<>]/.test(trimmed) || /\s(?:--?\w|[A-Za-z]:[\\/]|\/|\.\/|~\/|\\\\)/.test(trimmed)) return false;
  if (/\.(?:exe|com|cmd|bat|ps1|sh)\s+\S/i.test(trimmed)) return false;
  if (/\/(?:python(?:\d+(?:\.\d+)?)?|node|bash|sh|zsh|pwsh|powershell)\s+\S/i.test(trimmed)) return false;
  // Explicit local paths may contain spaces (especially Windows user folders).
  // Only a known file extension makes whitespace-bearing text a file target;
  // commands and arbitrary prose remain code, never an open-file action.
  const explicitLocalPath = /^(?:[A-Za-z]:[\\/]|\\\\[^\\]+\\|\/|\.\/|~\/)/.test(trimmed);
  if (/\s/.test(trimmed)) return explicitLocalPath && FILE_PATH_EXTENSION_PATTERN.test(trimmed);
  if (/^(?:[A-Za-z]:[\\/]|\\\\[^\\]+\\)/.test(trimmed)) {
    return FILE_PATH_EXTENSION_PATTERN.test(trimmed);
  }
  if (trimmed === 'AGENTS.md') return true; // project-root guide; the file opener resolves it locally
  if (/^(outputs\/|\.\/|~\/|\/)/.test(trimmed)) return true;
  return trimmed.includes('/') && FILE_PATH_EXTENSION_PATTERN.test(trimmed);
}

/** Workbench handoff chip next to a supported file chip. Local pending
 * state disables the button and swaps in a spinner while the import runs,
 * so a double-click cannot start a second handoff (the service also
 * single-flights by path as the hard guarantee). */

/** One icon per Workbench mode. A Record (not a ternary with a fallthrough)
 * so adding a mode forces an explicit icon choice here. */
const WORKBENCH_MODE_ICONS: Record<WorkbenchMode, LucideIcon> = {
  spreadsheet: Table2,
  word: FileText,
  slides: Presentation,
};

/** A surface's wording for one saved file's Workbench chip, when the click
 *  does something other than open it in Workbench (the default label and
 *  title). The Workmate dock says "Open here" for a version of its file. */
export type WorkbenchHandoffText = (path: string) => { label: string; title: string } | undefined;

export function WorkbenchHandoffChip({
  path,
  onOpen,
  kind = 'spreadsheet',
  label = 'Workbench',
  title,
}: {
  path: string;
  onOpen: (path: string) => void | Promise<void>;
  kind?: WorkbenchMode;
  label?: string;
  title?: string;
}) {
  const [pending, setPending] = useState(false);
  const KindIcon = WORKBENCH_MODE_ICONS[kind];
  return (
    <button
      type="button"
      disabled={pending}
      className="ml-1 inline-flex items-center gap-1 rounded bg-background-tertiary px-1.5 py-0.5 align-[-0.2em] text-[0.9em] text-muted-foreground hover:bg-primary/10 hover:text-primary disabled:pointer-events-none disabled:opacity-60"
      onClick={() => {
        if (pending) return;
        setPending(true);
        void Promise.resolve(onOpen(path)).finally(() => setPending(false));
      }}
      title={title ?? `Open ${path} in Workbench`}
    >
      {pending ? (
        <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" aria-hidden />
      ) : (
        <KindIcon className="h-3.5 w-3.5 shrink-0" aria-hidden />
      )}
      {label}
    </button>
  );
}

/** The host of an https link, or null for anything else a model can write. */
function httpsHost(target: string): string | null {
  try {
    const url = new URL(target);
    return url.protocol === 'https:' ? url.host : null;
  } catch {
    return null;
  }
}

/** A web link in model text. The model chose the label and the address, so
 *  the host is always shown beside the label, and nothing loads before the
 *  click. */
function WebLink({ label, target, host }: { label: string; target: string; host: string }) {
  return (
    <button
      type="button"
      className="text-left text-primary underline underline-offset-2 [overflow-wrap:anywhere] hover:bg-primary/10"
      title={`Open ${target} in your browser`}
      onClick={() => {
        void openInBrowser(target).catch((cause) => {
          showError(cause instanceof Error ? cause : new Error(String(cause)), 'Could not open link');
        });
      }}
    >
      {label} <span className="text-muted-foreground">({host})</span>
    </button>
  );
}

export function renderInlineMarkdown(
  text: string,
  onOpenFile?: (path: string) => void,
  onOpenInWorkbench?: (path: string) => void | Promise<void>
): ReactNode[] {
  const nodes: ReactNode[] = [];
  const pattern = /(`[^`]+`|\*\*[^*]+\*\*|\[(?:`[^`\n]+`|[^\]\n])+\]\((?:<[^>\n]+>|[^\s()]+)\)|(?<![\w./:])AGENTS\.md(?![\w./]))/g;
  // Models commonly escape currency as `\$123` to avoid math rendering.
  // `$` is a CommonMark-escapable punctuation character, so the backslash
  // is syntax rather than user-visible text. Keep code spans verbatim and
  // normalize only ordinary prose segments.
  const prose = (value: string) => value.replace(/\\\$/g, '$');
  let lastIndex = 0;
  let match: RegExpExecArray | null;

  while ((match = pattern.exec(text)) !== null) {
    if (match.index > lastIndex) {
      nodes.push(prose(text.slice(lastIndex, match.index)));
    }
    const token = match[0];
    const key = `${match.index}:${token}`;
    if (token.startsWith('`')) {
      const code = token.slice(1, -1);
      if (onOpenFile && looksLikeFilePath(code)) {
        const path = localFileTarget(code);
        const filename = fileBasename(path);
        nodes.push(
          <button
            key={key}
            type="button"
            className="max-w-full rounded bg-background-tertiary px-1 py-0.5 text-left text-[0.92em] text-primary underline decoration-dotted underline-offset-2 [overflow-wrap:anywhere] hover:bg-primary/10"
            onClick={() => onOpenFile(path)}
            title={`Open ${path}`}
            aria-label={`Open ${path}`}
          >
            {filename}
          </button>
        );
        // Spreadsheet files hand off to the Workbench grid; the text
        // preview above stays the chip's primary action. '~/…' paths are
        // excluded: neither the handoff's working-directory join nor the
        // import command expands '~', so the chip could only fail.
        if (
          onOpenInWorkbench &&
          workbenchModeForPath(path) === 'spreadsheet' &&
          !path.startsWith('~/')
        ) {
          nodes.push(
            <WorkbenchHandoffChip key={`${key}:workbench`} path={path} onOpen={onOpenInWorkbench} />
          );
        }
      } else {
        nodes.push(
          <code key={key} className="rounded bg-background-tertiary px-1 py-0.5 text-[0.92em] text-foreground">
            {code}
          </code>
        );
      }
    } else if (token === 'AGENTS.md') {
      nodes.push(onOpenFile ? (
        <button key={key} type="button" onClick={() => onOpenFile('AGENTS.md')}
          className="text-primary underline decoration-dotted underline-offset-2 hover:bg-primary/10"
          title="Open AGENTS.md" aria-label="Open AGENTS.md">AGENTS.md</button>
      ) : token);
    } else if (token.startsWith('[')) {
      const link = /^\[((?:`[^`\n]+`|[^\]\n])+)\]\((.+)\)$/.exec(token)!;
      const target = link[2].replace(/^<|>$/g, '');
      const path = localFileTarget(target);
      const label = link[1].replace(/^`([^`]+)`$/, '$1');
      const host = httpsHost(target);
      if (host) {
        nodes.push(<WebLink key={key} label={label} target={target} host={host} />);
      } else if (onOpenFile && looksLikeFilePath(path)) {
        nodes.push(
          <button key={key} type="button"
            className="text-primary underline decoration-dotted underline-offset-2 [overflow-wrap:anywhere] hover:bg-primary/10"
            title={`Open ${target}`} aria-label={`Open ${target}`} onClick={() => onOpenFile(path)}>
            {label}
          </button>
        );
      } else {
        nodes.push(token);
      }
    } else {
      nodes.push(
        <strong key={key} className="font-semibold text-foreground">
          {renderInlineMarkdown(token.slice(2, -2), onOpenFile, onOpenInWorkbench)}
        </strong>
      );
    }
    lastIndex = pattern.lastIndex;
  }

  if (lastIndex < text.length) {
    nodes.push(prose(text.slice(lastIndex)));
  }
  return nodes;
}

export function MarkdownText({
  content,
  className,
  onOpenFile,
  onOpenInWorkbench,
  renderInline,
  renderAfterBlock,
}: {
  content: string;
  className?: string;
  onOpenFile?: (path: string) => void;
  onOpenInWorkbench?: (path: string) => void | Promise<void>;
  renderInline?: (text: string, context: MarkdownRenderContext) => ReactNode;
  renderAfterBlock?: (block: MarkdownBlock, blockIndex: number) => ReactNode;
}) {
  const renderInlineText =
    renderInline ?? ((text: string) => renderInlineMarkdown(text, onOpenFile, onOpenInWorkbench));
  const blocks = splitMarkdownBlocks(content);
  return (
    <div className={cn('min-w-0 max-w-full space-y-2 leading-relaxed', className)}>
      {blocks.map((block, index) => {
        const context = { block, blockIndex: index };
        const renderBlockInline = (text: string) => renderInlineText(text, context);
        const renderListItem = (item: string) => {
          const [first, ...children] = item.split('\n');
          return <>{renderBlockInline(first)}{children.length > 0 && (
            <MarkdownText content={children.join('\n')} onOpenFile={onOpenFile}
              onOpenInWorkbench={onOpenInWorkbench} renderInline={renderInline}
              renderAfterBlock={renderAfterBlock} className="mt-1" />
          )}</>;
        };
        const renderedBlock = (() => {
          if (block.kind === 'heading') {
            return (
              <div
                className={cn(
                  'font-semibold text-foreground',
                  block.level === 1 ? 'text-base' : 'text-sm',
                  index > 0 && 'pt-2'
                )}
              >
                {renderBlockInline(block.text)}
              </div>
            );
          }
          if (block.kind === 'copyable') {
            return <CopyableBlock value={block.text} label={block.label} />;
          }
          if (block.kind === 'steps') {
            return (
              <ol
                className="space-y-1 rounded-md border border-border bg-card/40 px-4 py-3"
                data-testid="answer-steps"
              >
                {block.lines.map((line, itemIndex) => (
                  <li key={itemIndex} className="flex gap-3">
                    <span className="w-5 shrink-0 text-right font-mono text-xs text-muted-foreground">
                      {itemIndex + 1}.
                    </span>
                    <span>{renderBlockInline(line)}</span>
                  </li>
                ))}
              </ol>
            );
          }
          if (block.kind === 'unordered_list') {
            return (
              <ul className="list-disc space-y-1 pl-5">
                {block.items.map((item, itemIndex) => (
                  <li key={itemIndex}>{renderListItem(item)}</li>
                ))}
              </ul>
            );
          }
          if (block.kind === 'ordered_list') {
            return (
              <ol className="list-decimal space-y-1 pl-5" start={orderedListStart(blocks, index)}>
                {block.items.map((item, itemIndex) => (
                  <li key={itemIndex}>{renderListItem(item)}</li>
                ))}
              </ol>
            );
          }
          if (block.kind === 'table') {
            return (
              <div className="min-w-0 max-w-full overflow-x-auto border-y border-border">
                <table className="w-full min-w-full table-auto border-collapse text-sm">
                  <thead className="bg-background-secondary/55 text-foreground">
                    <tr>
                      {block.header.map((cell, cellIndex) => (
                        <th
                          key={cellIndex}
                          scope="col"
                          className={cn(
                            'min-w-[8rem] border-b border-border px-3 py-2 font-semibold [overflow-wrap:anywhere]',
                            tableAlignmentClass(block.alignments[cellIndex]),
                          )}
                        >
                          {renderBlockInline(cell)}
                        </th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {block.rows.map((row, rowIndex) => (
                      <tr key={rowIndex} className="border-b border-border/70 last:border-b-0">
                        {row.map((cell, cellIndex) => (
                          <td
                            key={cellIndex}
                            className={cn(
                              'min-w-[8rem] max-w-[24rem] px-3 py-2 align-top text-foreground-secondary [overflow-wrap:anywhere]',
                              tableAlignmentClass(block.alignments[cellIndex]),
                            )}
                          >
                            {renderBlockInline(cell)}
                          </td>
                        ))}
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            );
          }
          return (
            <p className="whitespace-pre-wrap">
              {renderBlockInline(block.text)}
            </p>
          );
        })();
        return (
          <Fragment key={index}>
            {renderedBlock}
            {renderAfterBlock?.(block, index)}
          </Fragment>
        );
      })}
    </div>
  );
}

function tableAlignmentClass(alignment: 'left' | 'center' | 'right' | null | undefined) {
  if (alignment === 'center') return 'text-center';
  if (alignment === 'right') return 'text-right';
  return 'text-left';
}
