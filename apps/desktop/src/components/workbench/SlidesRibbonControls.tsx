import { useState } from 'react';
import { AlignCenter, AlignJustify, AlignLeft, AlignRight, ArrowDown, ArrowUp, Baseline, Bold, BringToFront, ChartBar, ChartColumn, ChartLine, ChartPie, Check, ChevronDown, ChevronLeft, ChevronRight, Circle, Copy, Eraser, ExternalLink, FileCheck2, FileDown, Image as ImageIcon, Italic, Layers, LayoutTemplate, ListChecks, ListPlus, Loader2, MessageSquare, NotebookPen, Plus, Redo2, RefreshCw, RotateCcw, Ruler, Search, SendToBack, Shapes, Square, SquareRoundCorner, StickyNote, Table2, TextCursorInput, Trash2, Type, Undo2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '@/components/ui/dropdown-menu';
import { Input } from '@/components/ui/input';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { Textarea } from '@/components/ui/textarea';
import type { SlidesAssertionPredicate, SlidesAssertionResult, SlidesChartKind, SlidesChartSpec, SlidesLayoutInfo, SlidesOracleReport, SlidesPdfExport, SlidesPresetGeometry, SlidesResourceLimits, SlidesTextAlignment, SlidesZOrder } from '@/lib/ipc/glassSlides';
import { WorkbenchRibbonButton } from './WorkbenchRibbon';
import {
  CHART_KINDS, CHECK_KINDS, chartFromTable, chartTableText, checkPredicate, editBlocker, layoutCheckSummary, newTableRefusal, pdfExportDetail, pdfExportSummary, SAMPLE_CHART_TABLE, Z_ORDER_LABELS,
  type SlidesChartLimits, type SlidesCheckKind, type SlidesCheckTarget, type SlidesTextFormatState, type SlidesTextFormatValues,
} from './slidesRibbonUtils';

/**
 * The slides ribbon's PowerPoint-shaped controls. Each one only DESCRIBES an
 * edit — text, notes, geometry, layout, deletion — and hands it to the
 * workspace, which stages it as the same retained operation an agent would
 * send. A disabled control always says why, in its tooltip. Nothing here
 * owns document state; the workspace does.
 */

export function SlidesFileControls({ stagedCount, busy, status, onApply, onDiscard, undoBlocker, redoBlocker, onUndo, onRedo, onOpenExternal, onReload }: {
  stagedCount: number;
  busy: boolean;
  status: string;
  onApply: () => void;
  onDiscard: () => void;
  undoBlocker: string | null;
  redoBlocker: string | null;
  onUndo: () => void;
  onRedo: () => void;
  onOpenExternal: () => void;
  onReload: () => void;
}) {
  const applyBlocker = editBlocker({ busy, status, detail: !stagedCount ? 'Stage edits first, then apply them as one batch' : null });
  return (<>
    <WorkbenchRibbonButton icon={<FileCheck2 className="h-4 w-4" />} label="Apply"
      disabled={Boolean(applyBlocker)} title={applyBlocker ?? 'Apply the staged batch as one verified change'}
      testId="glass-slides-apply-batch" onClick={onApply} />
    <WorkbenchRibbonButton icon={<Eraser className="h-4 w-4" />} label="Discard"
      disabled={busy || !stagedCount} title={stagedCount ? 'Discard the staged batch' : 'Nothing staged'}
      testId="glass-slides-discard" onClick={onDiscard} />
    <WorkbenchRibbonButton compact icon={<Undo2 className="h-4 w-4" />} label="Undo"
      disabled={Boolean(undoBlocker)} title={undoBlocker ?? 'Undo reverts the last applied batch; earlier files are in Versions'}
      testId="glass-slides-undo" onClick={onUndo} />
    <WorkbenchRibbonButton compact icon={<Redo2 className="h-4 w-4" />} label="Redo"
      disabled={Boolean(redoBlocker)} title={redoBlocker ?? 'Redo the batch last undone'}
      testId="glass-slides-redo" onClick={onRedo} />
    <WorkbenchRibbonButton icon={<ExternalLink className="h-4 w-4" />} label="Open original app"
      title="Open in PowerPoint" testId="glass-slides-open-external" onClick={onOpenExternal} />
    <WorkbenchRibbonButton icon={<RefreshCw className="h-4 w-4" />} label="Reload"
      disabled={busy} title="Reload from disk" testId="glass-slides-reload" onClick={onReload} />
  </>);
}

/**
 * File > Export PDF: print every slide as the preview draws it, through Chromium, to a PDF beside the deck. "Allow gaps"
 * lets it export when some objects would print as placeholder boxes, not at all, or without their characters; the
 * result then counts them. Without it such a deck is refused and nothing is written.
 */
export function SlidesExportPdfControl({ blocker, exporting, result, error, onExport }: {
  blocker: string | null;
  exporting: boolean;
  result: SlidesPdfExport | null;
  error: string | null;
  onExport: (allowGaps: boolean) => void;
}) {
  const [allowGaps, setAllowGaps] = useState(false);
  const summary = exporting ? 'Printing in Chromium…' : error ? `Not exported: ${error}` : result ? pdfExportSummary(result) : null;
  return (<>
    <WorkbenchRibbonButton icon={exporting ? <Loader2 className="h-4 w-4 animate-spin" /> : <FileDown className="h-4 w-4" />} label="Export PDF"
      disabled={exporting || Boolean(blocker)}
      title={blocker ?? "Print every slide as this preview draws it to a PDF beside the deck, through Chromium (downloaded once, after you allow it). It is the preview's rendering, not PowerPoint's"}
      testId="glass-slides-export-pdf" onClick={() => onExport(allowGaps)} />
    <label className="flex h-9 shrink-0 items-center gap-1.5 px-1 text-xs text-foreground-secondary"
      title="Export even when some objects would print as placeholder boxes, not at all, or without characters the preview fonts cannot draw; the result lists each">
      <input type="checkbox" checked={allowGaps} disabled={exporting} onChange={(event) => setAllowGaps(event.target.checked)}
        data-testid="glass-slides-export-allow-gaps" />
      Allow gaps
    </label>
    {summary && <span className={`max-w-96 truncate px-2 text-xs ${error ? 'text-destructive' : 'text-foreground-secondary'}`}
      title={error ?? (result ? pdfExportDetail(result) : summary)} aria-live="polite" data-testid="glass-slides-export-pdf-status">{summary}</span>}
  </>);
}

export function SlidesEditControls({ textBlocker, notesBlocker, deleteBlocker, onStageText, onStageNotes, onStageDelete }: {
  textBlocker: string | null;
  notesBlocker: string | null;
  deleteBlocker: string | null;
  onStageText: () => void;
  onStageNotes: () => void;
  onStageDelete: () => void;
}) {
  return (<>
    <WorkbenchRibbonButton icon={<Type className="h-4 w-4" />} label="Edit text"
      disabled={Boolean(textBlocker)} title={textBlocker ?? 'Stage the text edit for review'}
      testId="glass-slides-edit-text" onClick={onStageText} />
    <WorkbenchRibbonButton icon={<NotebookPen className="h-4 w-4" />} label="Edit notes"
      disabled={Boolean(notesBlocker)} title={notesBlocker ?? 'Stage the speaker-notes edit for review'}
      testId="glass-slides-edit-notes" onClick={onStageNotes} />
    <WorkbenchRibbonButton icon={<Eraser className="h-4 w-4" />} label="Delete object"
      disabled={Boolean(deleteBlocker)} title={deleteBlocker ?? 'Stage object deletion for review'}
      testId="glass-slides-delete-shape" onClick={onStageDelete} />
  </>);
}

const ALIGNMENTS: { alignment: SlidesTextAlignment; label: string; icon: typeof AlignLeft }[] = [
  { alignment: 'left', label: 'Align left', icon: AlignLeft },
  { alignment: 'center', label: 'Center', icon: AlignCenter },
  { alignment: 'right', label: 'Align right', icon: AlignRight },
  { alignment: 'justify', label: 'Justify', icon: AlignJustify },
];

/** A colour input's value: the shared colour when it is `#rrggbb`, else black. */
function colourInputValue(color: string | null): string {
  return color && /^#[0-9a-f]{6}$/.test(color) ? color : '#000000';
}

/**
 * Home > Font: bold, italic, text colour and alignment for every run and
 * paragraph of the selected text object. `format` is what the object shows
 * with its staged edit on top (null values are mixed); a button is pressed
 * only when the whole object has that value. Bold and Italic turn it on
 * unless the whole object already has it. Each change joins the object's
 * one staged `set_text_format`.
 */
export function SlidesFontControls({ blocker, format, onChange }: {
  blocker: string | null;
  format: SlidesTextFormatState | null;
  onChange: (change: SlidesTextFormatValues) => void;
}) {
  const disabled = Boolean(blocker);
  return (<>
    <WorkbenchRibbonButton compact icon={<Bold className="h-4 w-4" />} label="Bold" pressed={format?.bold === true}
      disabled={disabled} title={blocker ?? 'Stage bold for all text in the selected object'}
      testId="glass-slides-bold" onClick={() => onChange({ bold: format?.bold !== true })} />
    <WorkbenchRibbonButton compact icon={<Italic className="h-4 w-4" />} label="Italic" pressed={format?.italic === true}
      disabled={disabled} title={blocker ?? 'Stage italic for all text in the selected object'}
      testId="glass-slides-italic" onClick={() => onChange({ italic: format?.italic !== true })} />
    <label className={`flex h-11 w-9 shrink-0 flex-col items-center justify-center gap-0.5 rounded-md text-foreground-secondary ${disabled ? 'cursor-not-allowed opacity-40' : 'cursor-pointer hover:bg-background-hover'}`}
      title={blocker ?? 'Stage a colour for all text in the selected object'}>
      <Baseline className="h-4 w-4" />
      <input type="color" aria-label="Text colour" data-testid="glass-slides-text-color" disabled={disabled}
        value={colourInputValue(format?.color ?? null)} onChange={(event) => onChange({ color: event.target.value })}
        className="h-1.5 w-5 cursor-[inherit] border-0 bg-transparent p-0" />
    </label>
    {ALIGNMENTS.map(({ alignment, label, icon: Icon }) => (
      <WorkbenchRibbonButton key={alignment} compact icon={<Icon className="h-4 w-4" />} label={label}
        pressed={format?.alignment === alignment} disabled={disabled}
        title={blocker ?? `${label}: stage for every paragraph of the selected object`}
        testId={`glass-slides-align-${alignment}`} onClick={() => onChange({ alignment })} />
    ))}
  </>);
}

const Z_ORDER_ICONS: Record<SlidesZOrder, typeof Layers> = { front: BringToFront, forward: ArrowUp, backward: ArrowDown, back: SendToBack };

/**
 * Home > Arrange: restack the selected object among the objects on its
 * slide. `refusal` says why a position is unavailable (the object is
 * already there), or null.
 */
export function SlidesArrangeControls({ blocker, refusal, onArrange }: {
  blocker: string | null;
  refusal: (position: SlidesZOrder) => string | null;
  onArrange: (position: SlidesZOrder) => void;
}) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="ghost" size="sm" disabled={Boolean(blocker)} title={blocker ?? 'Stage moving the selected object in front of or behind others'}
          data-testid="glass-slides-arrange" className="h-9 gap-1 text-xs">
          <Layers className="h-4 w-4" /> Arrange <ChevronDown className="h-3 w-3" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start">
        {(Object.keys(Z_ORDER_LABELS) as SlidesZOrder[]).map((position) => {
          const Icon = Z_ORDER_ICONS[position];
          const reason = refusal(position);
          return (
            <DropdownMenuItem key={position} disabled={Boolean(reason)} title={reason ?? undefined}
              data-testid={`glass-slides-arrange-${position}`} onSelect={() => onArrange(position)}>
              <Icon className="mr-2 h-4 w-4" /> {Z_ORDER_LABELS[position]}
            </DropdownMenuItem>
          );
        })}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/**
 * Insert > Picture: the user picks a PNG or JPEG file and describes it; the
 * host reads the file and applies it at once, as a change of its own, on top
 * of the open slide at its natural size fitted to the slide. Its bytes never
 * cross IPC or enter the ledger. The description is required, as the core
 * requires one.
 */
export function SlidesPictureControl({ blocker, applying, maxMiB, onChoose, onInsert }: {
  blocker: string | null;
  applying: boolean;
  maxMiB: number;
  onChoose: () => Promise<string | null>;
  onInsert: (image: { imagePath: string; altText: string }) => Promise<boolean>;
}) {
  const [open, setOpen] = useState(false);
  const [imagePath, setImagePath] = useState<string | null>(null);
  const [altText, setAltText] = useState('');
  const name = imagePath?.split(/[\\/]/).pop() ?? null;
  const choose = async () => {
    const chosen = await onChoose();
    if (!chosen) return;
    setImagePath(chosen);
    // A starting point the user is expected to improve, not a description.
    setAltText((current) => current || (chosen.split(/[\\/]/).pop() ?? '').replace(/\.[^.]+$/, '').replace(/[-_]+/g, ' '));
  };
  const submit = async () => {
    if (imagePath && altText.trim() && await onInsert({ imagePath, altText: altText.trim() })) {
      setImagePath(null);
      setAltText('');
      setOpen(false);
    }
  };
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button variant="ghost" size="sm" disabled={Boolean(blocker)} title={blocker ?? 'Insert a picture from a file'}
          data-testid="glass-slides-insert-picture" className="h-9 gap-1 text-xs">
          <ImageIcon className="h-4 w-4" /> Picture
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-80 p-3" data-testid="glass-slides-insert-picture-popover">
        <div className="text-xs font-semibold">Insert picture</div>
        <p className="mt-1 text-[11px] text-muted-foreground">PNG or JPEG, up to {maxMiB} MiB. It goes on top of this slide at its natural size, fitted to the slide, and is saved at once as its own change.</p>
        <Button variant="outline" size="sm" className="mt-2 h-8 w-full justify-start text-xs" disabled={applying} onClick={() => void choose()} data-testid="glass-slides-choose-picture">
          <span className="truncate">{name ?? 'Choose an image…'}</span>
        </Button>
        <Input aria-label="Picture description" value={altText} disabled={applying} className="mt-2 h-8 text-xs"
          placeholder="Describe the picture for someone who cannot see it" onChange={(event) => setAltText(event.target.value)} />
        <div className="mt-3 flex justify-end gap-2">
          <Button variant="ghost" size="sm" className="h-7 text-xs" disabled={applying} onClick={() => setOpen(false)}>Cancel</Button>
          <Button size="sm" className="h-7 text-xs" disabled={!imagePath || !altText.trim() || applying} onClick={() => void submit()}>
            {applying && <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />}Insert picture
          </Button>
        </div>
      </PopoverContent>
    </Popover>
  );
}

/**
 * Insert > Table: the user picks a size and stages an empty table in the
 * middle of the slide, header row on, as PowerPoint inserts one. Its cells
 * are typed into once the batch is applied, one at a time, like any cell.
 */
export function SlidesTableControl({ blocker, maxCells, slideHeight, onInsert }: {
  blocker: string | null;
  maxCells: number;
  /** The slide's height in points, which bounds the rows. */
  slideHeight: number;
  onInsert: (rows: number, columns: number) => void;
}) {
  const [open, setOpen] = useState(false);
  const [rows, setRows] = useState('3');
  const [columns, setColumns] = useState('3');
  const refusal = newTableRefusal(Number(rows), Number(columns), maxCells, slideHeight);
  const stage = () => {
    if (refusal) return;
    onInsert(Number(rows), Number(columns));
    setOpen(false);
  };
  const size = (label: string, value: string, onChange: (value: string) => void) => (
    <label className="flex flex-1 flex-col gap-1 text-[11px] text-muted-foreground">{label}
      <Input aria-label={`Table ${label.toLowerCase()}`} type="number" min={1} step={1} value={value}
        className="h-8 text-xs" onChange={(event) => onChange(event.target.value)} />
    </label>
  );
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button variant="ghost" size="sm" disabled={Boolean(blocker)} title={blocker ?? 'Stage an empty table in the middle of the slide'}
          data-testid="glass-slides-insert-table" className="h-9 gap-1 text-xs">
          <Table2 className="h-4 w-4" /> Table
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-64 p-3" data-testid="glass-slides-insert-table-popover">
        <div className="text-xs font-semibold">Insert table</div>
        <p className="mt-1 text-[11px] text-muted-foreground">Header row on, in PowerPoint&apos;s default table style, which this preview draws as a plain grid.</p>
        <div className="mt-2 flex gap-2">
          {size('Rows', rows, setRows)}
          {size('Columns', columns, setColumns)}
        </div>
        {refusal && <p className="mt-2 text-[11px] text-destructive">{refusal}</p>}
        <div className="mt-3 flex justify-end gap-2">
          <Button variant="ghost" size="sm" className="h-7 text-xs" onClick={() => setOpen(false)}>Cancel</Button>
          <Button size="sm" className="h-7 text-xs" disabled={Boolean(refusal)} title={refusal ?? undefined} onClick={stage}
            data-testid="glass-slides-stage-table">Stage table</Button>
        </div>
      </PopoverContent>
    </Popover>
  );
}

const CHART_ICONS: Record<SlidesChartKind, typeof ChartColumn> = { column: ChartColumn, bar: ChartBar, line: ChartLine, pie: ChartPie };

/**
 * Insert > Chart, or Chart data for the selected chart: the user picks a
 * kind, a title and a number format, and pastes or types the data table
 * (series across, categories down), which stages `insert_chart` in the
 * middle of the slide or `update_chart_data` for `chart`. The chart is
 * drawn as shapes, so PowerPoint's Edit Data is unavailable, and the
 * popover says so.
 */
export function SlidesChartControl({ mode, chart, blocker, limits, onStage }: {
  mode: 'insert' | 'edit';
  /** The selected chart's table, which `edit` starts from. */
  chart: SlidesChartSpec | null;
  blocker: string | null;
  /** The descriptor's chart bounds; null while the deck opens. */
  limits: SlidesChartLimits | null;
  onStage: (chart: SlidesChartSpec) => void;
}) {
  const [open, setOpen] = useState(false);
  const [kind, setKind] = useState<SlidesChartKind>('column');
  const [title, setTitle] = useState('');
  const [table, setTable] = useState(SAMPLE_CHART_TABLE);
  const [numberFormat, setNumberFormat] = useState('');
  const editing = mode === 'edit';
  const parsed = limits ? chartFromTable(table, kind, title, numberFormat, limits) : { refusal: 'Opening…' };
  const refusal = 'refusal' in parsed ? parsed.refusal : null;
  // Opening starts from the selected chart's table, or a sample for a new one.
  const toggle = (next: boolean) => {
    if (next) {
      setKind(chart?.kind ?? 'column');
      setTitle(chart?.title ?? '');
      setTable(chart ? chartTableText(chart) : SAMPLE_CHART_TABLE);
      setNumberFormat(chart?.number_format ?? '');
    }
    setOpen(next);
  };
  const stage = () => {
    if (!('chart' in parsed)) return;
    onStage(parsed.chart);
    setOpen(false);
  };
  const noun = editing ? 'chart data' : 'chart';
  return (
    <Popover open={open} onOpenChange={toggle}>
      <PopoverTrigger asChild>
        <Button variant="ghost" size="sm" disabled={Boolean(blocker)}
          title={blocker ?? (editing ? 'Edit the selected chart\u2019s data and redraw it' : 'Stage a chart drawn from a data table in the middle of the slide')}
          data-testid={editing ? 'glass-slides-chart-data' : 'glass-slides-insert-chart'} className="h-9 gap-1 text-xs">
          <ChartColumn className="h-4 w-4" /> {editing ? 'Chart data' : 'Chart'}
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-80 p-3" data-testid="glass-slides-chart-popover">
        <div className="text-xs font-semibold">{editing ? 'Chart data' : 'Insert chart'}</div>
        <p className="mt-1 text-[11px] text-muted-foreground">Drawn as shapes from this table, which the deck keeps; PowerPoint&apos;s Edit Data is unavailable.</p>
        <div className="mt-2 flex gap-1" role="radiogroup" aria-label="Chart kind">
          {CHART_KINDS.map(({ kind: option, label }) => {
            const Icon = CHART_ICONS[option];
            return (
              <Button key={option} role="radio" aria-checked={kind === option} variant={kind === option ? 'secondary' : 'ghost'} size="sm"
                className="h-7 flex-1 gap-1 px-1 text-[11px]" data-testid={`glass-slides-chart-kind-${option}`} onClick={() => setKind(option)}>
                <Icon className="h-3.5 w-3.5" /> {label}
              </Button>
            );
          })}
        </div>
        <Input aria-label="Chart title" value={title} placeholder="Title (optional)" className="mt-2 h-8 text-xs"
          onChange={(event) => setTitle(event.target.value)} />
        <Textarea aria-label="Chart data" value={table} rows={6} spellCheck={false} data-testid="glass-slides-chart-table"
          placeholder={'Paste cells: series names across the first row, categories down the first column'}
          className="mt-2 font-mono text-[11px]" onChange={(event) => setTable(event.target.value)} />
        <Input aria-label="Number format" value={numberFormat} placeholder="Number format, such as $#,##0 or 0% (optional)"
          className="mt-2 h-8 text-xs" onChange={(event) => setNumberFormat(event.target.value)} />
        {refusal && <p className="mt-2 text-[11px] text-destructive" data-testid="glass-slides-chart-refusal">{refusal}</p>}
        <div className="mt-3 flex justify-end gap-2">
          <Button variant="ghost" size="sm" className="h-7 text-xs" onClick={() => setOpen(false)}>Cancel</Button>
          <Button size="sm" className="h-7 text-xs" disabled={Boolean(refusal)} title={refusal ?? undefined} onClick={stage}
            data-testid="glass-slides-stage-chart">Stage {noun}</Button>
        </div>
      </PopoverContent>
    </Popover>
  );
}

export function SlidesStructureControls({ layouts, insertBlocker, duplicateBlocker, moveUpBlocker, moveDownBlocker, deleteBlocker, onInsert, onDuplicate, onMoveUp, onMoveDown, onDelete }: {
  layouts: SlidesLayoutInfo[];
  insertBlocker: string | null;
  duplicateBlocker: string | null;
  moveUpBlocker: string | null;
  moveDownBlocker: string | null;
  deleteBlocker: string | null;
  onInsert: (layoutPart: string) => void;
  onDuplicate: () => void;
  onMoveUp: () => void;
  onMoveDown: () => void;
  onDelete: () => void;
}) {
  return (<>
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="ghost" size="sm" disabled={Boolean(insertBlocker)} title={insertBlocker ?? 'Stage a new slide after this one, from a deck layout'}
          data-testid="glass-slides-new-slide" className="h-9 gap-1 text-xs">
          <Plus className="h-4 w-4" /> New slide <ChevronDown className="h-3 w-3" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="max-h-64 overflow-auto">
        {layouts.map((layout) => (
          <DropdownMenuItem key={layout.part}
            data-testid={`glass-slides-new-slide-${layout.part.split('/').pop()?.replace('.xml', '')}`}
            onSelect={() => onInsert(layout.part)}>
            {layout.name}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
    <WorkbenchRibbonButton compact icon={<Copy className="h-4 w-4" />} label="Duplicate slide"
      disabled={Boolean(duplicateBlocker)} title={duplicateBlocker ?? 'Stage a copy of this slide and its speaker notes after it'}
      testId="glass-slides-duplicate-slide" onClick={onDuplicate} />
    <WorkbenchRibbonButton compact icon={<ArrowUp className="h-4 w-4" />} label="Move slide up"
      disabled={Boolean(moveUpBlocker)} title={moveUpBlocker ?? 'Stage moving this slide one place earlier'}
      testId="glass-slides-move-slide-up" onClick={onMoveUp} />
    <WorkbenchRibbonButton compact icon={<ArrowDown className="h-4 w-4" />} label="Move slide down"
      disabled={Boolean(moveDownBlocker)} title={moveDownBlocker ?? 'Stage moving this slide one place later'}
      testId="glass-slides-move-slide-down" onClick={onMoveDown} />
    <WorkbenchRibbonButton icon={<Trash2 className="h-4 w-4" />} label="Delete slide"
      disabled={Boolean(deleteBlocker)} title={deleteBlocker ?? 'Stage deleting this slide and its speaker notes'}
      testId="glass-slides-delete-slide" onClick={onDelete} />
  </>);
}

/** The outlines the Shape menu offers, in the core's `SlidesPresetGeometry` names. */
const PRESET_SHAPES: { geometry: SlidesPresetGeometry; label: string; icon: typeof Square }[] = [
  { geometry: 'rect', label: 'Rectangle', icon: Square },
  { geometry: 'round_rect', label: 'Rounded rectangle', icon: SquareRoundCorner },
  { geometry: 'ellipse', label: 'Oval', icon: Circle },
];

/**
 * The colour picked when Theme fill is cleared. A new shape's text takes the
 * deck's other-text colour, usually dark, until Home > Font colours it, so
 * the default is light enough to read dark text on.
 */
const CUSTOM_FILL = '#c6d9f1';

/**
 * The Insert tab: a text box or a filled shape, placed in the middle of the
 * slide, holding the text typed here. `fill` null takes the theme's accent
 * colour, as a new PowerPoint shape does.
 */
export function SlidesInsertControls({ text, fill, blocker, textBoxBlocker, onText, onFill, onTextBox, onShape }: {
  text: string;
  fill: string | null;
  blocker: string | null;
  textBoxBlocker: string | null;
  onText: (text: string) => void;
  onFill: (fill: string | null) => void;
  onTextBox: () => void;
  onShape: (geometry: SlidesPresetGeometry) => void;
}) {
  return (<>
    <label className="flex h-9 items-center gap-2 rounded-md px-2 text-xs text-foreground-secondary">
      <Type className="h-3.5 w-3.5" />
      <input aria-label="New object text" disabled={Boolean(blocker)} value={text}
        onChange={(event) => onText(event.target.value)} placeholder="Text for a new object…"
        className="w-40 bg-transparent outline-none placeholder:text-foreground-muted" />
    </label>
    <WorkbenchRibbonButton icon={<TextCursorInput className="h-4 w-4" />} label="Text box"
      disabled={Boolean(textBoxBlocker)} title={textBoxBlocker ?? 'Stage a text box holding this text in the middle of the slide'}
      testId="glass-slides-insert-text-box" onClick={onTextBox} />
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="ghost" size="sm" disabled={Boolean(blocker)} title={blocker ?? 'Stage a filled shape in the middle of the slide'}
          data-testid="glass-slides-insert-shape" className="h-9 gap-1 text-xs">
          <Shapes className="h-4 w-4" /> Shape <ChevronDown className="h-3 w-3" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start">
        {PRESET_SHAPES.map(({ geometry, label, icon: Icon }) => (
          <DropdownMenuItem key={geometry} data-testid={`glass-slides-insert-shape-${geometry}`} onSelect={() => onShape(geometry)}>
            <Icon className="mr-2 h-4 w-4" /> {label}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
    <label className="flex h-9 items-center gap-1.5 px-2 text-xs text-foreground-secondary" title="Fill a new shape with the theme's accent colour">
      <input type="checkbox" aria-label="Theme fill" disabled={Boolean(blocker)} checked={fill === null}
        onChange={(event) => onFill(event.target.checked ? null : CUSTOM_FILL)} />
      Theme fill
    </label>
    <input type="color" aria-label="New shape fill" disabled={Boolean(blocker) || fill === null} value={fill ?? CUSTOM_FILL}
      title={fill === null ? 'Clear Theme fill to pick a colour' : 'Fill for a new shape'}
      onChange={(event) => onFill(event.target.value)} className="h-7 w-8 cursor-pointer rounded border border-border bg-transparent disabled:cursor-not-allowed disabled:opacity-50" />
  </>);
}

export function SlidesFindControls({ query, busy, onQuery }: {
  query: string;
  busy: boolean;
  onQuery: (query: string) => void;
}) {
  return (
    <label className="flex h-9 items-center gap-2 rounded-md px-2 text-xs text-foreground-secondary">
      <Search className="h-3.5 w-3.5" />
      <input aria-label="Search presentation" disabled={busy} value={query}
        onChange={(event) => onQuery(event.target.value)} placeholder="Find in deck…"
        className="w-36 bg-transparent outline-none placeholder:text-foreground-muted" />
    </label>
  );
}

export function SlidesLayoutControls({ layouts, currentLayoutPart, blocker, resetBlocker, onSelect, onReset }: {
  layouts: SlidesLayoutInfo[];
  currentLayoutPart: string | null;
  blocker: string | null;
  resetBlocker: string | null;
  onSelect: (layoutPart: string) => void;
  onReset: () => void;
}) {
  return (<>
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="ghost" size="sm" disabled={Boolean(blocker)} title={blocker ?? 'Apply a deck layout to this slide'}
          data-testid="glass-slides-layout-menu" className="h-9 gap-1 text-xs">
          <LayoutTemplate className="h-4 w-4" /> Layout <ChevronDown className="h-3 w-3" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="max-h-64 overflow-auto">
        {layouts.map((layout) => (
          <DropdownMenuItem key={layout.part} disabled={layout.part === currentLayoutPart}
            data-testid={`glass-slides-layout-${layout.part.split('/').pop()?.replace('.xml', '')}`}
            onSelect={() => onSelect(layout.part)}>
            <span className="flex w-full items-center justify-between gap-4">
              {layout.name}
              {layout.part === currentLayoutPart && <Check className="h-3 w-3 text-primary" />}
            </span>
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
    <WorkbenchRibbonButton icon={<RotateCcw className="h-4 w-4" />} label="Reset slide"
      disabled={Boolean(resetBlocker)} title={resetBlocker ?? 'Stage returning placeholders to their layout positions; text is kept'}
      testId="glass-slides-reset-slide" onClick={onReset} />
  </>);
}

export function SlidesReviewControls({ verification, preservation }: {
  verification: { passed: boolean; checks: string[] } | null;
  preservation: { parts_copied: number; untouched_parts_byte_identical: boolean } | null;
}) {
  if (!verification) return <span className="px-2 text-xs text-foreground-muted">No edits applied in this reader yet.</span>;
  return (
    <span className="flex items-center gap-2 px-2 text-xs" data-testid="glass-slides-review-state">
      <FileCheck2 className={`h-4 w-4 ${verification.passed ? 'text-status-green' : 'text-status-yellow'}`} />
      <span className="text-foreground-secondary">
        {verification.passed ? 'Verified' : 'Verification did not pass'}
        {preservation && ` · ${preservation.parts_copied} parts preserved${preservation.untouched_parts_byte_identical ? ', byte-identical' : ''}`}
      </span>
    </span>
  );
}

/** Shows or hides the current slide's review comments, which are read-only. */
export function SlidesCommentsControl({ count, open, onToggle }: { count: number; open: boolean; onToggle: () => void }) {
  const on = count === 1 ? '1 comment on this slide' : `${count} comments on this slide`;
  return (
    <WorkbenchRibbonButton icon={<MessageSquare className="h-4 w-4" />} label="Comments" pressed={open}
      title={`${open ? 'Hide' : 'Show'} comments · ${on}`} testId="glass-slides-toggle-comments" onClick={onToggle} />
  );
}

/**
 * Review > Checks: shows or hides the deck's checks (its stored assertions)
 * with their results, and Add check stages a new one for the whole deck,
 * the current slide or the selected object. The file keeps each check, and
 * every later edit re-checks it; a check the core cannot compute reads
 * "Not checked", never a pass.
 */
export function SlidesChecksControl({ results, open, onToggle, blocker, objectBlocker, limits, onStage }: {
  /** Null while the host is checking. */
  results: SlidesAssertionResult[] | null;
  open: boolean;
  onToggle: () => void;
  blocker: string | null;
  /** Why the selected object cannot be a check's scope, or null. */
  objectBlocker: string | null;
  limits: Pick<SlidesResourceLimits, 'max_assertion_values' | 'max_assertion_name_chars' | 'max_slide_edge_points'> | null;
  onStage: (target: SlidesCheckTarget, predicate: SlidesAssertionPredicate) => void;
}) {
  const [adding, setAdding] = useState(false);
  const [kind, setKind] = useState<SlidesCheckKind>('text_fits');
  const [target, setTarget] = useState<SlidesCheckTarget>('deck');
  const [value, setValue] = useState('');
  const failing = results?.filter((result) => result.status === 'fail').length ?? 0;
  const unchecked = results?.filter((result) => result.status === 'stale').length ?? 0;
  const summary = results === null ? 'checking' : !results.length ? 'none yet'
    : [`${results.length - failing - unchecked} pass`, failing && `${failing} fail`, unchecked && `${unchecked} not checked`].filter(Boolean).join(', ');
  const built = limits ? checkPredicate(kind, value, limits) : { refusal: 'Open a presentation first' };
  const targetRefusal = target === 'object' ? (kind === 'has_title' ? 'A title check applies to slides, not one object' : objectBlocker) : null;
  const refusal = 'refusal' in built ? built.refusal : targetRefusal;
  const input = kind === 'within_safe_margin' ? { label: 'Margin (pt)', placeholder: '36' }
    : kind === 'fonts_within' ? { label: 'Typefaces, comma-separated', placeholder: 'Calibri, Arial' }
    : kind === 'colors_within' ? { label: 'Colours, comma-separated', placeholder: '#1F4E79, #000000' } : null;
  const stage = () => {
    if (refusal || !('predicate' in built)) return;
    onStage(target, built.predicate);
    setAdding(false);
  };
  const choice = (id: SlidesCheckTarget, label: string) => (
    <label className="flex items-center gap-1"><input type="radio" name="glass-slides-check-target" checked={target === id}
      onChange={() => setTarget(id)} aria-label={`Check ${label.toLowerCase()}`} />{label}</label>
  );
  return (<>
    <WorkbenchRibbonButton icon={<ListChecks className="h-4 w-4" />} label="Checks" pressed={open}
      title={`${open ? 'Hide' : 'Show'} the deck's checks · ${summary}`} testId="glass-slides-toggle-checks" onClick={onToggle} />
    <Popover open={adding} onOpenChange={setAdding}>
      <PopoverTrigger asChild>
        <Button variant="ghost" size="sm" disabled={Boolean(blocker)} title={blocker ?? 'Stage a check the file keeps and every later edit re-runs'}
          data-testid="glass-slides-add-check" className="h-9 gap-1 text-xs">
          <ListPlus className="h-4 w-4" /> Add check
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-72 p-3 text-xs" data-testid="glass-slides-add-check-popover">
        <div className="font-semibold">Add check</div>
        <div className="mt-2 flex flex-col gap-1 text-[11px] text-muted-foreground">Check
          <Select value={kind} onValueChange={(next) => setKind(next as SlidesCheckKind)}>
            <SelectTrigger aria-label="Check kind" className="h-8 text-xs text-foreground"><SelectValue /></SelectTrigger>
            <SelectContent>
              {CHECK_KINDS.map((item) => <SelectItem key={item.kind} value={item.kind} className="text-xs">{item.label}</SelectItem>)}
            </SelectContent>
          </Select>
        </div>
        {input && <label className="mt-2 flex flex-col gap-1 text-[11px] text-muted-foreground">{input.label}
          <Input aria-label={input.label} value={value} placeholder={input.placeholder} className="h-8 text-xs" onChange={(event) => setValue(event.target.value)} />
        </label>}
        <fieldset className="mt-2 flex gap-3 text-[11px]"><legend className="mb-1 text-muted-foreground">Applies to</legend>
          {choice('deck', 'Whole deck')}{choice('slide', 'This slide')}{choice('object', 'Selected object')}
        </fieldset>
        {kind === 'text_fits' && <p className="mt-2 text-[11px] text-muted-foreground">Measured in the preview&apos;s bundled faces, which each result names; PowerPoint&apos;s own layout is not checked.</p>}
        {kind === 'colors_within' && <p className="mt-2 text-[11px] text-muted-foreground">Theme and inherited text colours are resolved; a colour the preview cannot resolve reads as not checked.</p>}
        {refusal && <p className="mt-2 text-[11px] text-destructive">{refusal}</p>}
        <div className="mt-3 flex justify-end gap-2">
          <Button variant="ghost" size="sm" className="h-7 text-xs" onClick={() => setAdding(false)}>Cancel</Button>
          <Button size="sm" className="h-7 text-xs" disabled={Boolean(refusal)} title={refusal ?? undefined} onClick={stage}
            data-testid="glass-slides-stage-check">Stage check</Button>
        </div>
      </PopoverContent>
    </Popover>
  </>);
}

const LAYOUT_CHECK_TONE: Record<SlidesOracleReport['status'], string> = {
  agree: 'text-status-green',
  disagree: 'text-destructive',
  stale: 'text-status-yellow',
};

/**
 * Review > Layout: "Check layout in browser engine" lays out the shown slide's measured text in the pinned Chromium
 * and compares each line's width with the preview's. It checks the preview's own measurement in its bundled faces,
 * not PowerPoint's layout. Until the browser is installed (the first check starts its one-time download) the result
 * is "Not checked", never agreement.
 */
export function SlidesLayoutCheckControl({ report, checking, error, blocker, onCheck }: {
  report: SlidesOracleReport | null;
  checking: boolean;
  error: string | null;
  blocker: string | null;
  onCheck: () => void;
}) {
  const summary = checking ? 'Checking in Chromium…' : error ? `The check could not run: ${error}` : report ? layoutCheckSummary(report) : null;
  const tone = error ? 'text-destructive' : report && !checking ? LAYOUT_CHECK_TONE[report.status] : 'text-foreground-secondary';
  return (<>
    <WorkbenchRibbonButton icon={checking ? <Loader2 className="h-4 w-4 animate-spin" /> : <Ruler className="h-4 w-4" />} label="Check layout"
      disabled={checking || Boolean(blocker)}
      title={blocker ?? "Check layout in browser engine: lay out this slide's measured text in Chromium and compare each line's width with the preview's. The first check asks to download Chromium once (the app shows its size)"}
      testId="glass-slides-check-layout" onClick={onCheck} />
    {summary && <span className={`max-w-80 truncate px-2 text-xs ${tone}`} title={report?.detail ?? summary} aria-live="polite"
      data-testid="glass-slides-layout-check">{summary}</span>}
  </>);
}

export function SlidesViewControls({ slideIndex, slideCount, busy, onPrev, onNext, notesOpen, onToggleNotes }: {
  slideIndex: number;
  slideCount: number;
  busy: boolean;
  onPrev: () => void;
  onNext: () => void;
  notesOpen: boolean;
  onToggleNotes: () => void;
}) {
  return (<>
    <WorkbenchRibbonButton compact icon={<ChevronLeft className="h-4 w-4" />} label="Previous slide"
      disabled={busy || slideIndex === 0} title="Previous slide" testId="glass-slides-prev" onClick={onPrev} />
    <span className="flex h-9 items-center px-1 text-xs text-foreground-secondary" aria-live="polite">
      {slideCount ? `${slideIndex + 1} / ${slideCount}` : '—'}
    </span>
    <WorkbenchRibbonButton compact icon={<ChevronRight className="h-4 w-4" />} label="Next slide"
      disabled={busy || slideIndex + 1 >= slideCount} title="Next slide" testId="glass-slides-next" onClick={onNext} />
    <WorkbenchRibbonButton icon={<StickyNote className="h-4 w-4" />} label="Notes" pressed={notesOpen}
      title={notesOpen ? 'Hide speaker notes' : 'Show speaker notes'} testId="glass-slides-toggle-notes" onClick={onToggleNotes} />
  </>);
}
