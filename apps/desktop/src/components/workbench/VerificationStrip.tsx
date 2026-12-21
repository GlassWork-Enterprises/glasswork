import { useState } from 'react';
import {
  AlertTriangle,
  CheckCircle2,
  ChevronUp,
  HelpCircle,
  Plus,
  X,
} from 'lucide-react';
import { cn } from '@/lib/utils';

/** One declared invariant with its current verdict. */
export interface SpreadsheetCheckRow {
  assertionId: string;
  label: string;
  formula: string;
  status: 'pass' | 'fail' | 'stale';
  message: string;
  tolerance?: number | null;
  sheetName?: string;
  cellRef?: string;
}

export interface VerificationStripProps {
  /** Every declared check with its current status (empty = no strip). */
  checks: SpreadsheetCheckRow[];
  onRevealCell: (sheetName: string, cellRef: string) => void;
  /** Remove one check through the normal op path (attributed, undoable). */
  onRemove: (assertionId: string) => void;
  /** Declare a new check; tolerance omitted means strict TRUE/FALSE. */
  onAdd: (input: { label: string; formula: string; tolerance?: number }) => void;
  /** Replace a check's definition in one attributed, undoable batch. */
  onEdit: (
    assertionId: string,
    input: { label: string; formula: string; tolerance?: number }
  ) => void;
}

/**
 * The verification loop made user-visible: durable assertions re-check
 * after every batch by any actor, and this pill is their always-on summary.
 *
 * Collapsed it is one small bottom-left pill (no vertical real estate);
 * expanded it lists every check — pass and fail alike, because "all passed"
 * must be distinguishable from "none declared" — with click-to-cell, per-
 * check removal, and an add form. Add/remove go through the same ledger
 * ops the agent uses, so they are attributed and undoable.
 */
export function VerificationStrip({
  checks,
  onRevealCell,
  onRemove,
  onAdd,
  onEdit,
}: VerificationStripProps) {
  const [open, setOpen] = useState(false);
  const [adding, setAdding] = useState(false);
  /** Non-null while the form edits an existing check. */
  const [editingId, setEditingId] = useState<string | null>(null);
  const [label, setLabel] = useState('');
  const [formula, setFormula] = useState('');
  const [tolerance, setTolerance] = useState('');

  const openBlankForm = () => {
    setEditingId(null);
    setLabel('');
    setFormula('');
    setTolerance('');
    setAdding(true);
  };

  const openEditForm = (item: SpreadsheetCheckRow) => {
    setEditingId(item.assertionId);
    setLabel(item.label);
    setFormula(item.formula);
    setTolerance(item.tolerance != null ? String(item.tolerance) : '');
    setAdding(true);
  };

  if (checks.length === 0) return null;

  const failed = checks.filter((item) => item.status === 'fail');
  const stale = checks.filter((item) => item.status === 'stale');
  const passed = checks.length - failed.length - stale.length;
  const clean = failed.length === 0 && stale.length === 0;

  const submitAdd = () => {
    const trimmedLabel = label.trim();
    const trimmedFormula = formula.trim();
    if (!trimmedLabel || !trimmedFormula) return;
    const parsedTolerance = tolerance.trim() === '' ? undefined : Number(tolerance);
    const payload = {
      label: trimmedLabel,
      formula: trimmedFormula.startsWith('=') ? trimmedFormula : `=${trimmedFormula}`,
      tolerance:
        parsedTolerance !== undefined && Number.isFinite(parsedTolerance)
          ? parsedTolerance
          : undefined,
    };
    if (editingId) onEdit(editingId, payload);
    else onAdd(payload);
    setEditingId(null);
    setLabel('');
    setFormula('');
    setTolerance('');
    setAdding(false);
  };

  return (
    <div
      data-testid="workbench-verification-strip"
      className="pointer-events-auto relative text-xs"
    >
      {open && (
        <div
          data-testid="verification-panel"
          className="absolute bottom-full right-0 z-30 mb-2 w-[24rem] max-w-[80vw] rounded-lg border border-border bg-solid-base shadow-lg"
        >
          <div className="flex items-center justify-between border-b border-border/60 px-3 py-2">
            <span className="font-medium text-foreground">
              Checks — re-verified after every change
            </span>
            <span className="flex items-center gap-1">
              <button
                type="button"
                aria-label="Add check"
                title="Add a check"
                className="rounded p-0.5 text-muted-foreground hover:bg-accent/40 hover:text-foreground"
                onClick={() => (adding ? setAdding(false) : openBlankForm())}
              >
                <Plus className="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                aria-label="Close checks"
                className="rounded p-0.5 text-muted-foreground hover:bg-accent/40 hover:text-foreground"
                onClick={() => setOpen(false)}
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </span>
          </div>
          {adding && (
            <div className="space-y-1.5 border-b border-border/60 px-3 py-2">
              <input
                value={label}
                onChange={(event) => setLabel(event.target.value)}
                placeholder="Label (e.g. Balance sheet balances)"
                className="w-full rounded border border-border bg-background px-2 py-1 text-xs"
              />
              <input
                value={formula}
                onChange={(event) => setFormula(event.target.value)}
                placeholder="Formula, e.g. =ABS(BS!B40-BS!B75) — TRUE/FALSE, or set a tolerance"
                className="w-full rounded border border-border bg-background px-2 py-1 font-mono text-xs"
              />
              <div className="flex items-center gap-2">
                <input
                  value={tolerance}
                  onChange={(event) => setTolerance(event.target.value)}
                  placeholder="Tolerance (optional)"
                  className="w-32 rounded border border-border bg-background px-2 py-1 text-xs"
                />
                <button
                  type="button"
                  className="rounded bg-primary px-2 py-1 text-xs text-primary-foreground disabled:opacity-50"
                  disabled={!label.trim() || !formula.trim()}
                  onClick={submitAdd}
                >
                  {editingId ? 'Save check' : 'Add check'}
                </button>
                <button
                  type="button"
                  className="rounded px-2 py-1 text-xs text-muted-foreground hover:bg-accent/40"
                  onClick={() => {
                    setAdding(false);
                    setEditingId(null);
                  }}
                >
                  Cancel
                </button>
              </div>
            </div>
          )}
          <ul className="max-h-64 overflow-y-auto py-1">
            {checks.map((item) => {
              const navigable = Boolean(item.sheetName && item.cellRef);
              return (
                <li
                  key={item.assertionId}
                  className="group flex items-center gap-2 px-3 py-1.5 hover:bg-accent/30"
                  title={item.message || item.formula}
                >
                  {item.status === 'pass' ? (
                    <CheckCircle2
                      className="h-3.5 w-3.5 shrink-0 text-status-green"
                      aria-hidden
                    />
                  ) : item.status === 'stale' ? (
                    <HelpCircle
                      className="h-3.5 w-3.5 shrink-0 text-status-yellow"
                      aria-hidden
                    />
                  ) : (
                    <AlertTriangle
                      className="h-3.5 w-3.5 shrink-0 text-status-red"
                      aria-hidden
                    />
                  )}
                  <button
                    type="button"
                    className="min-w-0 flex-1 truncate rounded px-0.5 text-left text-foreground hover:text-primary"
                    title="Edit this check"
                    onClick={() => openEditForm(item)}
                  >
                    {item.label}
                  </button>
                  {navigable && (
                    <button
                      type="button"
                      className="shrink-0 rounded px-1 font-mono text-[11px] text-muted-foreground hover:bg-accent/40 hover:text-primary"
                      onClick={() => onRevealCell(item.sheetName!, item.cellRef!)}
                      title={`Jump to ${item.sheetName}!${item.cellRef}`}
                    >
                      {item.sheetName}!{item.cellRef}
                    </button>
                  )}
                  <button
                    type="button"
                    aria-label={`Remove check: ${item.label}`}
                    className="shrink-0 rounded p-0.5 text-muted-foreground opacity-0 transition group-hover:opacity-100 hover:bg-accent/40 hover:text-destructive"
                    onClick={() => onRemove(item.assertionId)}
                  >
                    <X className="h-3 w-3" />
                  </button>
                </li>
              );
            })}
          </ul>
        </div>
      )}
      <button
        type="button"
        data-testid="verification-summary"
        aria-expanded={open}
        title={`${passed} passed${failed.length ? ` · ${failed.length} failed` : ''}${
          stale.length ? ` · ${stale.length} unchecked` : ''
        } — click to inspect`}
        className={cn(
          'flex items-center gap-1.5 rounded-full border border-border bg-solid-base px-2.5 py-1 shadow-sm transition hover:border-primary/40',
          clean ? 'text-muted-foreground' : 'text-status-yellow',
        )}
        onClick={() => setOpen((value) => !value)}
      >
        {clean ? (
          <CheckCircle2 className="h-3.5 w-3.5 text-status-green" aria-hidden />
        ) : (
          <AlertTriangle className="h-3.5 w-3.5 text-status-yellow" aria-hidden />
        )}
        <span className="whitespace-nowrap">
          {clean
            ? `${passed} ${passed === 1 ? 'check' : 'checks'}`
            : `${passed}/${checks.length} checks`}
        </span>
        <ChevronUp
          className={cn('h-3 w-3 opacity-70 transition-transform', open && 'rotate-180')}
          aria-hidden
        />
      </button>
    </div>
  );
}
