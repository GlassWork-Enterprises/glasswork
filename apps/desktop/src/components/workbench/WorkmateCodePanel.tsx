import type { SpreadsheetScriptRunResponse, SpreadsheetSqlRunResult } from '@/lib/ipc/spreadsheet';
import { useState } from 'react';
import { ChevronRight, Code2, Maximize2, Minimize2, Play, TableProperties } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { api } from '@/lib/tauri';
import {
  buildInsertOperation,
  displaySqlValue,
  formatSqlExecutionTime,
  PYTHON_HELP,
  SQL_DISPLAY_ROW_LIMIT,
  SQL_HELP,
  type WorkmateCodeAnchor,
  type WorkmateCodeTab,
} from '@/lib/workmateCodePanel';
import { refFromPos } from '@/lib/gridSelection';
import { mustSwallowWebviewChord } from '@/lib/keyboard';
import { cn } from '@/lib/utils';
import { COMPOSER_FIELD_CLASSES } from '@/components/common/composerChrome';

/**
 * Workmate code panel (Track M v0): a collapsible SQL + Python dock that
 * sits next to the chat dock and shares its rail width. Open state lives
 * with the host — the labeled "Code" button in the spreadsheet toolbar is
 * the toggle. Deliberately light — SQL runs read-only DuckDB queries over
 * the model projection; Python runs through the backend script runtime
 * whose whole API is the `glasswork_sheet` prelude. All writes reuse the
 * op ledger: SQL inserts apply as actor "user", script edits as actor
 * "script", so undo and the live grid repaint come for free. Pure logic
 * lives in `lib/workmateCodePanel.ts`.
 */

const TAB_FIELD_CLASSES =
  'w-full min-h-[4.5rem] resize-y rounded-md border border-border bg-background-secondary p-2 font-mono text-xs text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-primary/40';

export function WorkmateCodePanel({
  modelId,
  open,
  onOpenChange,
  expanded,
  onExpandedChange,
  getAnchor,
  className,
}: {
  modelId: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  expanded: boolean;
  onExpandedChange: (expanded: boolean) => void;
  getAnchor: () => WorkmateCodeAnchor | null;
  className?: string;
}) {
  const [tab, setTab] = useState<WorkmateCodeTab>('sql');

  const [sql, setSql] = useState('');
  const [sqlRunning, setSqlRunning] = useState(false);
  const [sqlError, setSqlError] = useState<string | null>(null);
  const [sqlResult, setSqlResult] = useState<SpreadsheetSqlRunResult | null>(null);
  const [inserting, setInserting] = useState(false);
  const [insertNote, setInsertNote] = useState<string | null>(null);

  const [code, setCode] = useState('');
  const [scriptRunning, setScriptRunning] = useState(false);
  const [scriptError, setScriptError] = useState<string | null>(null);
  const [scriptResult, setScriptResult] = useState<SpreadsheetScriptRunResponse | null>(null);

  const runSql = async () => {
    const statement = sql.trim();
    if (!statement || sqlRunning) return;
    setSqlRunning(true);
    setSqlError(null);
    setInsertNote(null);
    try {
      setSqlResult(await api.spreadsheetSqlRun({ modelId, sql: statement }));
    } catch (error) {
      setSqlResult(null);
      setSqlError(error instanceof Error ? error.message : String(error));
    } finally {
      setSqlRunning(false);
    }
  };

  const insertAtSelection = async () => {
    if (!sqlResult || inserting) return;
    const anchor = getAnchor();
    if (!anchor) return;
    const operation = buildInsertOperation(sqlResult.columns, sqlResult.rows, anchor);
    if (!operation) return;
    setInserting(true);
    setSqlError(null);
    try {
      // One batch, actor "user": the grid repaints from cells_updated and
      // a single undo removes the whole materialized result.
      if (!sqlResult.snapshotId || typeof sqlResult.ledgerSeq !== 'number') throw new Error('Run the query again before inserting; its snapshotId is missing.');
      await api.spreadsheetApplyOperations({ modelId, actor: 'user', operations: [operation], expectedSnapshotId: sqlResult.snapshotId, expectedLedgerSeq: sqlResult.ledgerSeq });
      setInsertNote(`Inserted at ${refFromPos({ row: anchor.row, col: anchor.col })}.`);
    } catch (error) {
      setSqlError(error instanceof Error ? error.message : String(error));
    } finally {
      setInserting(false);
    }
  };

  const runScript = async () => {
    const body = code.trim();
    if (!body || scriptRunning) return;
    setScriptRunning(true);
    setScriptError(null);
    try {
      const anchor = getAnchor();
      setScriptResult(
        await api.spreadsheetScriptRun({
          modelId,
          sheetName: anchor?.sheetName ?? null,
          code: body,
        })
      );
    } catch (error) {
      setScriptResult(null);
      setScriptError(error instanceof Error ? error.message : String(error));
    } finally {
      setScriptRunning(false);
    }
  };

  // Collapsed: nothing renders — the grid keeps its height and the "Code"
  // toolbar button (the host's toggle) is the way back in.
  if (!open) return null;

  return (
    // stopPropagation: the workspace root forwards keydown to the grid;
    // typing SQL or Python must never move the grid selection. That same
    // stop starves the grid's mod+D/mod+R swallow (webview bookmark and
    // PAGE RELOAD), so this panel must preventDefault those chords itself —
    // Ctrl+R run-query muscle memory in the SQL box must never reload the
    // app. The chords still go nowhere (the stop keeps the grid from
    // filling while focus is here).
    <div
      className={cn('flex min-h-0 w-full flex-col', className)}
      onKeyDown={(event) => {
        if (mustSwallowWebviewChord(event)) event.preventDefault();
        event.stopPropagation();
      }}
      data-testid="workmate-code-panel"
    >
      <div className={cn('flex h-full min-h-0 flex-col gap-2 p-2', COMPOSER_FIELD_CLASSES)}>
        <div className="flex shrink-0 items-center gap-1">
          <CodeTabButton
            active={tab === 'sql'}
            icon={TableProperties}
            label="SQL"
            testId="workmate-code-tab-sql"
            onClick={() => setTab('sql')}
          />
          <CodeTabButton
            active={tab === 'python'}
            icon={Code2}
            label="Python"
            testId="workmate-code-tab-python"
            onClick={() => setTab('python')}
          />
          <button
            type="button"
            className="ml-auto inline-flex h-7 w-7 items-center justify-center rounded-md text-muted-foreground hover:bg-background-hover hover:text-foreground"
            onClick={() => onExpandedChange(!expanded)}
            title={expanded ? 'Restore the code panel' : 'Expand the code panel'}
            aria-label={expanded ? 'Restore the code panel' : 'Expand the code panel'}
            data-testid="workmate-code-expand"
          >
            {expanded ? <Minimize2 className="h-4 w-4" /> : <Maximize2 className="h-4 w-4" />}
          </button>
          <button
            type="button"
            className="inline-flex h-7 w-7 items-center justify-center rounded-md text-muted-foreground hover:bg-background-hover hover:text-foreground"
            onClick={() => onOpenChange(false)}
            title="Close the code panel"
            aria-label="Close the code panel"
            data-testid="workmate-code-collapse"
          >
            <ChevronRight className="h-4 w-4" />
          </button>
        </div>

        {tab === 'sql' ? (
          <div className="flex min-h-0 flex-col gap-2 overflow-y-auto">
            <textarea
              value={sql}
              onChange={(event) => setSql(event.target.value)}
              rows={3}
              spellCheck={false}
              placeholder="SELECT sheet_name, cell_ref, display_value, formula FROM cells LIMIT 20"
              className={cn(TAB_FIELD_CLASSES, expanded && 'min-h-[12rem]')}
              data-testid="workmate-sql-input"
            />
            <div className="flex shrink-0 items-center gap-2">
              <Button
                type="button"
                size="sm"
                className="h-7 gap-1.5 px-2 text-xs"
                onClick={() => void runSql()}
                disabled={sqlRunning || !sql.trim()}
                data-testid="workmate-sql-run"
              >
                <Play className="h-3 w-3" />
                {sqlRunning ? 'Running' : 'Run'}
              </Button>
              {sqlResult && sqlResult.rows.length > 0 && (
                <Button
                  type="button"
                  size="sm"
                  variant="secondary"
                  className="h-7 px-2 text-xs"
                  onClick={() => void insertAtSelection()}
                  disabled={inserting}
                  title="Write the result grid (headers + rows) into the sheet at the active cell as one undoable batch"
                  data-testid="workmate-sql-insert"
                >
                  {inserting ? 'Inserting' : 'Insert at selection'}
                </Button>
              )}
              {insertNote && <span className="text-xs text-muted-foreground">{insertNote}</span>}
            </div>
            <div className="shrink-0 text-[11px] leading-4 text-muted-foreground">{SQL_HELP}</div>
            {sqlError && (
              <pre
                className="shrink-0 whitespace-pre-wrap rounded-md border border-status-red/40 bg-status-red/10 p-2 font-mono text-[11px] text-status-red"
                data-testid="workmate-sql-error"
              >
                {sqlError}
              </pre>
            )}
            {sqlResult && (
              <div
                className="min-h-0 overflow-auto rounded-md border border-border"
                data-testid="workmate-sql-results"
              >
                <table className="w-full border-collapse text-left font-mono text-[11px]">
                  <thead>
                    <tr>
                      {sqlResult.columns.map((column) => (
                        <th
                          key={column}
                          className="sticky top-0 border-b border-border bg-background-secondary px-2 py-1 font-semibold text-foreground"
                        >
                          {column}
                        </th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {sqlResult.rows.slice(0, SQL_DISPLAY_ROW_LIMIT).map((row, rowIndex) => (
                      <tr key={rowIndex}>
                        {row.map((value, colIndex) => (
                          <td
                            key={colIndex}
                            className="border-b border-border/50 px-2 py-1 text-foreground-secondary"
                          >
                            {displaySqlValue(value)}
                          </td>
                        ))}
                      </tr>
                    ))}
                  </tbody>
                </table>
                <div className="px-2 py-1 text-[11px] text-muted-foreground">
                  {sqlResult.rowCount} row{sqlResult.rowCount === 1 ? '' : 's'}
                  {sqlResult.truncated ? ' (truncated at 500)' : ''}
                  {sqlResult.executionMs !== undefined
                    ? ` · DuckDB ${formatSqlExecutionTime(sqlResult.executionMs)}`
                    : ''}
                </div>
              </div>
            )}
          </div>
        ) : (
          <div className="flex min-h-0 flex-col gap-2 overflow-y-auto">
            <textarea
              value={code}
              onChange={(event) => setCode(event.target.value)}
              rows={5}
              spellCheck={false}
              placeholder={'import glasswork_sheet as gs\ngs.set("A1", gs.get("A1") or 0)'}
              className={cn(TAB_FIELD_CLASSES, expanded && 'min-h-[12rem]')}
              data-testid="workmate-python-input"
            />
            <div className="flex shrink-0 items-center gap-2">
              <Button
                type="button"
                size="sm"
                className="h-7 gap-1.5 px-2 text-xs"
                onClick={() => void runScript()}
                disabled={scriptRunning || !code.trim()}
                data-testid="workmate-python-run"
              >
                <Play className="h-3 w-3" />
                {scriptRunning ? 'Running' : 'Run'}
              </Button>
              {scriptResult?.applied && (
                <span className="text-xs text-muted-foreground" data-testid="workmate-python-applied">
                  Applied {scriptResult.editCount} cell edit{scriptResult.editCount === 1 ? '' : 's'} as
                  one undoable batch (actor "script").
                </span>
              )}
            </div>
            <div className="shrink-0 text-[11px] leading-4 text-muted-foreground">{PYTHON_HELP}</div>
            {(scriptError || scriptResult) && (
              <pre
                className="min-h-0 overflow-auto whitespace-pre-wrap rounded-md border border-border bg-background-secondary p-2 font-mono text-[11px] text-foreground-secondary"
                data-testid="workmate-python-output"
              >
                {scriptResult?.stdout}
                {scriptResult?.stdout && (scriptResult?.error || scriptError) ? '\n' : ''}
                {(scriptResult?.error || scriptError) && (
                  <span className="text-status-red">{scriptResult?.error ?? scriptError}</span>
                )}
              </pre>
            )}
          </div>
        )}
      </div>
    </div>
  );
}

function CodeTabButton({
  active,
  icon: Icon,
  label,
  onClick,
  testId,
}: {
  active: boolean;
  icon: typeof Code2;
  label: string;
  onClick: () => void;
  testId: string;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className={cn(
        'inline-flex h-7 items-center gap-1.5 rounded-md px-2 text-xs font-medium text-muted-foreground hover:bg-background-hover hover:text-foreground',
        active && 'bg-background-hover text-foreground'
      )}
      data-testid={testId}
    >
      <Icon className="h-3.5 w-3.5" />
      {label}
    </button>
  );
}
