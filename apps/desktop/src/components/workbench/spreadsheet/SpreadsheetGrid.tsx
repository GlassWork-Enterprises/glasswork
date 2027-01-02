import type { SpreadsheetExportRow } from '@/lib/ipc/artifacts';
import type {
  SpreadsheetBorderStyle,
  SpreadsheetCellEdit,
  SpreadsheetChartKind,
  SpreadsheetChartSpec,
  SpreadsheetChartState,
  SpreadsheetGridCellSource,
  SpreadsheetOperation,
} from '@/lib/ipc/spreadsheet';
/**
 * Deep spreadsheet workspace: rendering, selection, editing, formatting,
 * charts, navigation, and model synchronization stay behind SpreadsheetGrid.
 */
import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type MouseEvent,
  type MutableRefObject,
  type PointerEvent,
  type ReactNode,
} from 'react';
import { createPortal } from 'react-dom';
import { defaultRangeExtractor, useVirtualizer, type Range } from '@tanstack/react-virtual';
import {
  AlignCenter,
  AlignLeft,
  AlignRight,
  AreaChart,
  BarChart3,
  Baseline,
  Bold,
  Check,
  ChevronLeft,
  ChevronRight,
  ClipboardPaste,
  Code2,
  Eye,
  Filter,
  FunctionSquare,
  Grid2x2,
  Hash,
  Italic,
  LineChart,
  Loader2,
  PaintBucket,
  PieChart,
  Plus,
  Sigma,
  Snowflake,
  SortAsc,
  SortDesc,
  Underline,
  X,
} from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Switch } from '@/components/ui/switch';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { Textarea } from '@/components/ui/textarea';
import {
  Tooltip,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger,
} from '@/components/ui/tooltip';
import { openSpreadsheetWorkbook, spreadsheetEditError } from '@/lib/spreadsheetWorkbook';
import { registerPendingEdits } from '../workbookSave';
import { macSpreadsheetClipboard } from '@/lib/spreadsheetClipboard';
import {
  CHART_MAX_INFERRED_SERIES,
  CHART_SOURCE_MAX_COLS,
  CHART_SOURCE_MAX_ROWS,
  chartAnchorForSelection,
  inferChartSpecFromAreas,
  inferChartSpecFromSelection,
} from '@/lib/chartAuthoring';
import {
  isMac,
  isPasteSpecialDirectChord,
  mod,
  mustSwallowWebviewChord,
  pasteSpecialShortcutLabel,
} from '@/lib/keyboard';
import { buildAutoColorStyles, type AutoColorCell } from '@/lib/autoColor';
import {
  answerMapAnchorBelongsToSheet,
  answerMapTargetSheet,
} from '@/lib/spreadsheetAnswerMap';
import { BANKER_PALETTE } from '@/lib/bankerPalette';
import {
  anchorNumberFormat as projectedAnchorNumberFormat,
  buildFormatCycleEdits,
  formatCycleQuery,
  nextBankerFormat,
  parseFormatCycleRows,
  type FormatCycleRow,
} from '@/lib/numberFormatCycle';
import {
  chooserCategoryForNumberFormat,
  formatSpreadsheetDisplayValue,
  SPREADSHEET_NUMBER_FORMAT_CATEGORIES,
  spreadsheetNumberFormatCodeError,
  type SpreadsheetNumberFormatCategory,
} from '@/lib/spreadsheetNumberFormat';
import {
  buildStyleActionEdits,
  repeatColumnWidthOperations,
  repeatContentEdit,
  repeatRowHeightOperations,
  repeatStructuralOperation,
  styleActionCellCount,
  type RepeatTemplate,
  type StyleAction,
} from '@/lib/repeatAction';
import { parseTsv } from '@/lib/tsv';
import {
  buildPasteEdits,
  buildPasteSpecialEdits,
  captureClipboard,
  mergeClipboardRawContent,
  type PasteSpecialOptions,
  type SpreadsheetClipboard,
} from '@/lib/gridClipboard';
import {
  buildFillEdits,
  fillRects,
  parseFillRawValue,
  rawEntryValue,
  snapshotFillSource,
  type FillDirection,
} from '@/lib/gridFill';
import { rewriteFormulaReferences } from '@/lib/formulaRewrite';
import {
  autoCloseFormula,
  cycleReferenceAnchors,
  insertPointRef,
  isPointContext,
  moveFormulaReference,
  qualifyFormulaCellRef,
} from '@/lib/formulaEdit';
import { pointModeArrow, pointModeTarget, type PointModeState } from '@/lib/formulaPointMode';
import {
  formulaReferenceHighlights,
  ROLE_COLORS,
  type FormulaRefHighlight,
} from '@/lib/formulaHighlight';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { cellTextClass } from '@/lib/cellTextColor';
import { completeFormulaFunction, FORMULA_FUNCTIONS } from '@/lib/formulaFunctions';
import {
  autofitColumnWidth,
  clampColumnWidth,
  MODEL_DEFAULT_COL_WIDTH,
} from '@/lib/gridColumnWidths';
import {
  clampRowHeight,
  draggedRowHeight,
  ENGINE_DEFAULT_ROW_HEIGHT,
  MODEL_DEFAULT_ROW_HEIGHT,
} from '@/lib/gridRowHeights';
import { suppressNativeContextMenu } from '@/lib/nativeContextMenu';
import {
  axisMeasureSignature,
  useSpreadsheetModelGrid,
  type ModelGridCell,
  type GridWindowRect,
  type SheetFreezePanes,
  type SpreadsheetModelGrid,
} from './useSpreadsheetModelGrid';
import { useSpreadsheetCharts } from './useSpreadsheetCharts';
import { ChartEditPanel, SpreadsheetChartCard } from './SpreadsheetChartCard';
import {
  ModelGridCellButton,
  type ModelGridCellHandlers,
} from './ModelGridCellButton';
import { SparklineDialog } from './SparklineDialog';
import {
  SpreadsheetRibbon,
  SpreadsheetRibbonButton,
  SpreadsheetRibbonGroup,
  SpreadsheetRibbonToggle,
  type SpreadsheetRibbonTab,
} from './SpreadsheetRibbon';
import { chartRangeHighlights, type ChartRangeHighlight } from './spreadsheetChartVega';
import {
  DEFAULT_SPARKLINE_OPTIONS,
  defaultSparklineLocation,
  sparklineDialogValueForChart,
  sparklinePlacements,
  sparklineSpec,
  type SparklineDialogValue,
} from '@/lib/sparklineAuthoring';
import {
  buildFormulaDependencyGraph,
  formulaDirectDependents,
  formulaDependencyClosure,
  type ArtifactAnchor,
  type ArtifactImportedSpreadsheetSheet,
  type WorkbenchSession,
  type FormulaCell,
  type SpreadsheetBounds,
} from '@/lib/workbench';
import {
  normalizeCellRef,
  parseCellRef,
  spreadsheetColumnLabel,
} from '@/lib/spreadsheetA1';
import {
  arrowDirection,
  clampPos,
  collapseTo,
  editorKeyAction,
  extendTo,
  headerSelection,
  headerSelectionLabel,
  intersectRect,
  isSingleCell,
  movePos,
  posFromRef,
  rectCellRefs,
  rectSelection,
  refFromPos,
  scanDataEdge,
  samePos,
  selectAllIsStale,
  selectAllRect,
  selectionLabel,
  selectionAreasLabel,
  selectionRect,
  toggleSelectionAreas,
  structuralActions,
  unionRects,
  type GridDirection,
  type GridEditMode,
  type GridPos,
  type GridRect,
  type GridSelection,
  type HeaderAxis,
  type StructuralAction,
} from '@/lib/gridSelection';
import { cn } from '@/lib/utils';
import { showError, showInfo, showWarning } from '@/lib/toast';
import { recordToPaint } from '@/lib/latency';

const SPREADSHEET_COLUMNS = ['Metric', '1Q27E', '2Q27E', '3Q27E', '4Q27E', 'FY27E'];
const SPREADSHEET_ROWS = [
  { metric: 'Revenue - iPhone', values: ['88,679.8', '58,703.8', '45,001.1', '50,243.3', '242,627.9'] },
  { metric: 'iPhone revenue growth', values: ['4.0%', '3.0%', '3.0%', '3.0%', '3.4%'], driver: true },
  { metric: 'Revenue - Mac', values: ['9,308.5', '8,819.0', '10,306.9', '11,452.9', '39,887.2'] },
  { metric: 'Mac revenue growth', values: ['11.0%', '5.0%', '5.0%', '5.0%', '6.3%'], driver: true },
  { metric: 'Total net sales', values: ['152,593.5', '117,327.2', '104,195.3', '114,252.7', '488,368.8'] },
  { metric: 'Gross profit', values: ['72,229.5', '57,941.2', '52,608.8', '57,035.3', '239,814.8'] },
];

const FORMULA_CELLS = [
  { cell: 'D6', formula: '=Rev_1Q27 * RD_Pct_1Q27' },
  { cell: 'D8', formula: '=D7 * D6' },
  { cell: 'E8', formula: '=D8 * E7' },
  { cell: 'F8', formula: '=E8 * F7' },
  { cell: 'G8', formula: '=F8 * G7' },
  { cell: 'H8', formula: '=SUM(D8:G8)' },
];

const MAX_VISIBLE_SPREADSHEET_ROWS = 300;
const MAX_VISIBLE_SPREADSHEET_COLUMNS = 80;

// Virtualized model-backed grid geometry. The default row height matches
// the min-h-9 cells of the fallback tables; the default column width
// matches their 132px template (per-row heights and per-column widths come
// from the model, in px).
const MODEL_ROW_HEIGHT = MODEL_DEFAULT_ROW_HEIGHT;
const MODEL_COL_WIDTH = MODEL_DEFAULT_COL_WIDTH;
/// One shared empty list, so "no highlights" keeps a stable identity across
/// renders. A fresh `[]` is a new prop every time, which is enough on its own
/// to defeat a memoized cell.
const NO_CHART_RANGE_HIGHLIGHTS: ChartRangeHighlight[] = [];

const MODEL_GUTTER_WIDTH = 64;
const MODEL_HEADER_HEIGHT = 32;
// Editable margin rendered beyond the occupied extents, and floors so an
// almost-empty model still presents a workable grid.
const MODEL_EXTRA_ROWS = 24;
const MODEL_EXTRA_COLS = 4;
const MODEL_MIN_ROWS = 1000;
const MODEL_MIN_COLS = 52;
// Chunk added when selection or scroll approaches the virtual edge, so the
// grid feels unbounded like Excel.
const MODEL_GROW_ROWS = 500;
const MODEL_GROW_COLS = 26;
// Distance (rows/cols) from the virtual edge that triggers a growth chunk.
const MODEL_EDGE_MARGIN = 2;
// Every toolbar style action stays one bounded batch (= one undo); matches
// the cells_updated refetch threshold so a style batch never forces one.
const STYLE_BATCH_CELL_LIMIT = 2000;
const MIN_ZOOM_PERCENT = 10;
const MAX_ZOOM_PERCENT = 400;
const ZOOM_STEP_PERCENT = 10;

/** Snap a footer arrow to the adjacent real column boundary. */
function adjacentColumnScrollLeft(
  current: number,
  maximum: number,
  direction: -1 | 1,
  columnCount: number,
  widthAt: (oneBasedColumn: number) => number
): number {
  const position = Math.min(maximum, Math.max(0, current));
  let previous = 0;
  let boundary = 0;
  for (let column = 1; column <= columnCount; column += 1) {
    boundary += widthAt(column);
    if (direction > 0 && boundary > position + 0.5) {
      return Math.min(maximum, boundary);
    }
    if (direction < 0 && boundary >= position - 0.5) {
      return Math.max(0, previous);
    }
    previous = boundary;
  }
  return direction > 0 ? maximum : Math.max(0, previous);
}

interface ImportedSpreadsheetGridCell {
  cell: string;
  value: string;
  formula?: string;
}

interface ImportedSpreadsheetGridRow {
  rowNumber: number;
  cells: ImportedSpreadsheetGridCell[];
}

interface ImportedSpreadsheetGrid {
  sheetName: string;
  columns: string[];
  rows: ImportedSpreadsheetGridRow[];
  totalRows: number;
  totalColumns: number;
  visibleRows: number;
  visibleColumns: number;
  templateColumns: string;
}

export interface SpreadsheetCellCommit {
  cell: string;
  sheetName: string | null;
  formula: string | null;
  importModel: NonNullable<WorkbenchSession['importModel']>;
}

export interface SpreadsheetGridExportData {
  columns: string[];
  rows: SpreadsheetExportRow[];
}

/** Active cell (selection anchor): `row` 1-based, `col` 0-based. */
export interface SpreadsheetGridActiveCell {
  cell: string;
  row: number;
  col: number;
  sheetName: string;
}

export interface SpreadsheetGridHandle {
  handleKeyDown: (event: KeyboardEvent<HTMLDivElement>) => void;
  getExportData: () => SpreadsheetGridExportData;
  /** For the Workmate code panel's "Insert at selection". */
  getActiveCell: () => SpreadsheetGridActiveCell;
  /** Opens the source editor for an exact model-backed cell source. */
  editSource: (cell: string, source: SpreadsheetGridCellSource) => void;
  revealCell: (sheetName: string, cellRef: string) => void;
  liveCellValue: (sheetName: string, cellRef: string) => string | null;
}

interface CellSourceEditorState {
  cell: string;
  source: SpreadsheetGridCellSource | null;
}

interface SpreadsheetEditOrigin {
  revision: { snapshotId: string; ledgerSeq: number } | null;
  sheetName: string;
  cell: string;
  initialValue: string;
}

interface SpreadsheetTransferTarget {
  modelId: string;
  title: string;
  sourcePath?: string | null;
  sheetNames: string[];
}

interface RememberedSheetSelection {
  selection: GridSelection;
  selectionAreas: GridSelection[];
  headerAxis: HeaderAxis | null;
}

interface SheetViewport {
  top: number;
  left: number;
  rows: number;
  cols: number;
}

export interface SpreadsheetGridProps {
  session: WorkbenchSession;
  activeSheetName: string | null;
  /** Exact cell target when opening a spreadsheet citation from Workroom. */
  focusCell?: string | null;
  /** Rendered in the footer row, left of the zoom controls (checks pill). */
  footerAccessory?: React.ReactNode;
  /** Host-owned version/review/source/export commands. They render in the
   * formula row so document lifecycle stays outside the grid API. */
  documentActions?: React.ReactNode;
  onSheetSelect: (sheetName: string) => void;
  onCellCommit: (commit: SpreadsheetCellCommit) => void;
  onAddComment: (body: string, anchor: ArtifactAnchor) => void;
  /** Opens the exact source attached to a model-backed cell. */
  onSourceOpen?: (source: SpreadsheetGridCellSource, cell: string) => void;
  /** True while the host's Workmate code panel is open (styles the toggle). */
  codePanelOpen?: boolean;
  /** Toggles the host's Workmate code panel; absent = no panel (no button). */
  onCodePanelToggle?: () => void;
  /** Reports durable model operations so the host cannot inspect a batch
   *  before it has reached the ledger. */
  onBusyChange?: (busy: boolean) => void;
  onGridVersionChange?: (version: number) => void;
}

interface SpreadsheetHorizontalViewport {
  scrollLeft: number;
  maxScrollLeft: number;
  clientWidth: number;
  scrollWidth: number;
}

export const SpreadsheetGrid = forwardRef<SpreadsheetGridHandle, SpreadsheetGridProps>(function SpreadsheetGrid(
  { session, activeSheetName, focusCell, footerAccessory, documentActions, onSheetSelect, onCellCommit, onAddComment, onSourceOpen, codePanelOpen, onCodePanelToggle, onBusyChange, onGridVersionChange },
  ref
) {
  // Selection is {anchor, focus}: the anchor is the active cell (ring +
  // formula bar), the focus is where Shift+Arrow / drag extended to.
  const [selection, setSelection] = useState<GridSelection>(() => collapseTo({ row: 6, col: 3 }));
  // Ordinary navigation state belongs to a sheet, not to the workbook
  // surface. Restore each sheet's selection AND viewport independently;
  // revisiting a tab is not a request to reveal its active cell. A new
  // sheet starts at A1. Formula pointing must not overwrite its selection.
  const sheetSelectionMemoryRef = useRef<Map<string, RememberedSheetSelection>>(new Map());
  const sheetViewportMemoryRef = useRef<Map<string, SheetViewport>>(new Map());
  const restoredSelectionRef = useRef<GridSelection | null>(null);
  const sheetViewContextRef = useRef<{ workbookKey: string; sheetName: string } | null>(null);
  const skipNextSheetMemorySaveRef = useRef(false);
  // Cmd/Ctrl-click preserves completed areas here while `selection` remains
  // the active/extendable area. Chart authoring consumes the ordered union.
  const [selectionAreas, setSelectionAreas] = useState<GridSelection[]>([]);
  const [flashCell, setFlashCell] = useState<GridPos | null>(null);
  const [gridLensOn, setGridLensOn] = useState(false);
  const gridLensAnchors = useSurfaceSessionStore(
    (state) => state.gridLensAnchors[session.id] ?? []
  );
  useEffect(() => {
    const parsed = focusCell ? parseCellRef(focusCell) : null;
    if (!parsed) return;
    const next = collapseTo({ row: parsed.row, col: parsed.column });
    selectionLiveRef.current = next;
    setSelection(next);
    setSelectionAreas([]);
  }, [focusCell, session.id]);
  const applyReveal = (pos: GridPos) => {
    const next = collapseTo(pos);
    selectionLiveRef.current = next;
    setSelection(next);
    setSelectionAreas([]);
    setFlashCell(next.anchor);
    window.setTimeout(() => setFlashCell(null), 900);
  };
  const pendingRevealRef = useRef<{ sheet: string; pos: GridPos } | null>(null);
  const [formula, setFormula] = useState('=Rev_1Q27 * RD_Pct_1Q27');
  const [cellDraft, setCellDraft] = useState('=Rev_1Q27 * RD_Pct_1Q27');
  const cellDraftLiveRef = useRef(cellDraft);
  cellDraftLiveRef.current = cellDraft;
  // Excel exposes one live edit buffer through both the in-cell editor and
  // the formula bar. Keep the two controlled inputs synchronized before
  // commit, including point-mode clicks/arrows and ordinary F2 typing.
  const updateCellDraft = (value: string) => {
    cellDraftLiveRef.current = value;
    setCellDraft(value);
    setFormula(value);
  };
  // Excel's two cell edit modes ('enter' = type-to-replace, arrows commit;
  // 'edit' = F2/double-click, arrows move the caret); null = navigation.
  const [editMode, setEditMode] = useState<GridEditMode | null>(null);
  // Render-synced mirrors of selection/editMode for handlers that resume
  // after an await (selectAllCells): the closure state is frozen pre-await,
  // so the staleness check reads these to see interleaved user actions.
  const selectionLiveRef = useRef(selection);
  selectionLiveRef.current = selection;
  const selectionAreasLiveRef = useRef(selectionAreas);
  selectionAreasLiveRef.current = selectionAreas;
  const editModeLiveRef = useRef(editMode);
  editModeLiveRef.current = editMode;
  // Virtual extents beyond the occupied cells; grown optimistically on
  // commits past the edge and as selection/scroll approaches the edge.
  const [extentRows, setExtentRows] = useState(MODEL_MIN_ROWS);
  const [extentCols, setExtentCols] = useState(MODEL_MIN_COLS);
  const dragSelectingRef = useRef(false);
  // Existing areas captured at the start of a Cmd/Ctrl gesture. Mouseup
  // toggles the completed candidate against this immutable base, allowing
  // both click-to-deselect and drag-the-same-range-to-deselect semantics.
  const additiveSelectionBaseRef = useRef<GridSelection[] | null>(null);
  const additiveSelectionCandidateRef = useRef<GridSelection | null>(null);
  // Header (full row/column) selection: the AXIS is tracked separately from
  // the anchor/focus geometry so a later extent growth cannot silently turn
  // a full-row selection into a partial one — the structural ops need only
  // the row/col indices. Any regular selection change clears it.
  const [headerAxis, setHeaderAxis] = useState<HeaderAxis | null>(null);
  const headerAxisLiveRef = useRef(headerAxis);
  headerAxisLiveRef.current = headerAxis;
  const headerDragRef = useRef<HeaderAxis | null>(null);
  // Insert/delete context menu, opened by right-clicking a header.
  // Viewport coordinates.
  const [structureMenu, setStructureMenu] = useState<{ x: number; y: number } | null>(null);
  // Cell context menu (Cut/Copy/Paste/Clear/Insert/Delete), opened by
  // right-clicking a cell in model mode. Viewport coordinates.
  const [cellMenu, setCellMenu] = useState<{ x: number; y: number; cell: string } | null>(null);
  const [sourceEditor, setSourceEditor] = useState<CellSourceEditorState | null>(null);
  // Axis chooser for structural edits without a full-row/col selection
  // (Excel's insert/delete dialog, minus shift-cells). Anchored near the
  // active cell; Enter confirms rows, Esc cancels.
  const [structureChooser, setStructureChooser] = useState<{
    x: number;
    y: number;
    kind: 'insert' | 'delete';
  } | null>(null);
  const selectedCell = refFromPos(selection.anchor);
  const editingCell = editMode !== null;
  const [showDependents, setShowDependents] = useState(false);
  const [autoColorEnabled, setAutoColorEnabled] = useState(true);
  const [ribbonTab, setRibbonTab] = useState<SpreadsheetRibbonTab>('home');
  const [showGridlines, setShowGridlines] = useState(true);
  const [showFormulas, setShowFormulas] = useState(false);
  const [functionDialogOpen, setFunctionDialogOpen] = useState(false);
  const [pasteSpecialOpen, setPasteSpecialOpen] = useState(false);
  const [sparklineDialog, setSparklineDialog] = useState<{
    mode: 'create' | 'edit';
    chartId?: string;
    initialValue: SparklineDialogValue;
  } | null>(null);
  const [sparklineDialogBusy, setSparklineDialogBusy] = useState(false);
  const [sparklineDialogError, setSparklineDialogError] = useState<string | null>(null);
  const [filterState, setFilterState] = useState<{
    column: number;
    minRow: number;
    maxRow: number;
  } | null>(null);
  /** Frozen panes shown before the workbook confirms them, by sheet. Without
   *  a linked model there is nothing to confirm, and they stay a view. */
  const [paneOverrides, setPaneOverrides] = useState<Record<string, SheetFreezePanes>>({});
  const [zoomPercent, setZoomPercent] = useState(100);
  const [pendingModelOps, setPendingModelOps] = useState(0);
  const [pendingHistoryCell, setPendingHistoryCell] = useState<string | null>(null);
  const [addingSheet, setAddingSheet] = useState(false);
  const [pendingSheetSelectionName, setPendingSheetSelectionName] = useState<string | null>(null);
  const pendingModelOpsRef = useRef(0);
  const updatePendingModelOps = (delta: 1 | -1) => {
    const next = Math.max(0, pendingModelOpsRef.current + delta);
    pendingModelOpsRef.current = next;
    setPendingModelOps(next);
    // The optimistic cell marker and host toolbar are one operation state.
    // Reporting here (rather than one passive effect later) prevents a
    // visible pending dot from racing ahead of "Applying edit…".
    onBusyChange?.(next > 0);
  };
  useEffect(() => {
    return () => onBusyChange?.(false);
  }, [onBusyChange]);
  const gridRegionRef = useRef<HTMLDivElement | null>(null);
  const modelScrollRef = useRef<HTMLDivElement | null>(null);
  const [horizontalViewport, setHorizontalViewport] = useState<SpreadsheetHorizontalViewport>({
    scrollLeft: 0,
    maxScrollLeft: 0,
    clientWidth: 0,
    scrollWidth: 0,
  });
  const updateHorizontalViewport = useCallback((next: SpreadsheetHorizontalViewport) => {
    setHorizontalViewport((current) =>
      current.scrollLeft === next.scrollLeft
        && current.maxScrollLeft === next.maxScrollLeft
        && current.clientWidth === next.clientWidth
        && current.scrollWidth === next.scrollWidth
        ? current
        : next
    );
  }, []);
  // Cut/copy buffer with Excel semantics: a marching-ants marquee outlines
  // the source; a cut clears its source in the PASTE batch (one undo).
  const [clipboard, setClipboard] = useState<SpreadsheetClipboard | null>(null);
  const clipboardLiveRef = useRef(clipboard);
  clipboardLiveRef.current = clipboard;
  const clipboardCapturePromiseRef = useRef<Promise<void> | null>(null);
  const clipboardOwnershipRef = useRef<string | null>(null);
  const cutsInFlightRef = useRef(new WeakSet<SpreadsheetClipboard>());
  const copyCaptureGenerationRef = useRef(0);
  const clipboardCaptureKindRef = useRef<SpreadsheetClipboard['kind'] | null>(null);
  const cancelClipboardOperation = useCallback(() => {
    // Disarm both the marquee and any asynchronous capture that could re-arm it.
    copyCaptureGenerationRef.current += 1;
    clipboardCaptureKindRef.current = null;
    clipboardCapturePromiseRef.current = null;
    clipboardOwnershipRef.current = null;
    clipboardLiveRef.current = null;
    setClipboard(null);
  }, []);
  // Windows Excel's Paste Special chord is a sequential menu sequence:
  // Alt, then E, then S. Keep the short-lived prefix local to the grid rather
  // than turning keyboard.ts into a state machine.
  const pasteSpecialSequenceRef = useRef<{ stage: 'idle' | 'alt' | 'edit'; deadline: number }>({
    stage: 'idle',
    deadline: 0,
  });
  // The mounted cell editor's input, for formula point mode (caret access).
  const editorInputRef = useRef<HTMLInputElement | null>(null);
  // Formula point mode: the phantom cell cursor (moved by arrows, seeded by
  // clicks) plus the span its ref occupies in the draft. Any other editor
  // keypress locks the ref in and ends the state.
  const [pointState, setPointState] = useState<PointModeState | null>(null);
  const pointStateLiveRef = useRef(pointState);
  pointStateLiveRef.current = pointState;
  const pointJumpGenerationRef = useRef(0);
  // The formula bar shows range-finder colors only while it is being edited.
  const [formulaBarFocused, setFormulaBarFocused] = useState(false);
  // Formula bar input + its colored mirror; the mirror must track the
  // input's horizontal scroll or long formulas render the overlay offset.
  const formulaBarInputRef = useRef<HTMLInputElement | null>(null);
  const formulaBarMirrorRef = useRef<HTMLDivElement | null>(null);
  const formulaBarCancelRef = useRef(false);
  // One-shot guard for the origin editor blur caused by moving a formula
  // draft to another sheet. This is deliberately separate from the broader
  // cross-sheet state so a blur can never race a render/state transition.
  const suppressNextEditorBlurCommitRef = useRef(false);
  // Cross-sheet point mode keeps the formula draft owned by its original
  // cell while another sheet is visible. The formula bar becomes the stable
  // editor because the origin sheet's in-cell input necessarily unmounts.
  const editOriginRef = useRef<SpreadsheetEditOrigin | null>(null);
  const [crossSheetPointing, setCrossSheetPointing] = useState(false);
  // Before a cross-sheet reference is chosen, the target sheet intentionally
  // has no ordinary active cell. Hover paints only a preview ring; clicking
  // promotes that cell into the point cursor and inserts its reference.
  const [crossSheetHoverCell, setCrossSheetHoverCell] = useState<string | null>(null);
  const [crossSheetTargetChosen, setCrossSheetTargetChosen] = useState(false);
  // This ref is the synchronous source of truth for blur/keydown ordering.
  // Do not mirror it from React state during render: unmounting the origin
  // editor can render before its blur event and overwrite a freshly-set
  // `true` with the previous state, committing the partial formula.
  const crossSheetPointingRef = useRef(false);
  const crossSheetCaretRef = useRef<{ start: number; end: number } | null>(null);
  // Runs after every render: value changes move the input's scrollLeft.
  useEffect(() => {
    const input = formulaBarInputRef.current;
    if (formulaBarMirrorRef.current && input) {
      formulaBarMirrorRef.current.scrollLeft = input.scrollLeft;
    }
  });
  // Set on a point-mode mousedown so the button's click (which always
  // follows) must not collapse the selection and unmount the editor.
  const suppressClickRef = useRef(false);
  // Mouse selection happens on mousedown (to support dragging). Its
  // following click must not apply the same additive selection twice.
  const suppressSelectionClickRef = useRef(false);
  // Repeat register (Excel Cmd+Y / F4): ONE template holding the last
  // SUCCESSFUL user-initiated apply from the grid, keyed by modelId so a
  // workbook switch invalidates it. Undo/redo never re-arm it — Excel
  // re-arms repeat only on fresh actions — and neither does a repeat
  // itself. Grid actions without a v1 template (paste, chart delete)
  // DISARM it: replaying an older action after them would be worse than
  // "Nothing to repeat".
  const lastActionRef = useRef<{ modelId: string; template: RepeatTemplate } | null>(null);

  const importSheetTabs = useMemo(
    () => session.importModel?.spreadsheet?.sheets ?? [],
    [session.importModel?.spreadsheet?.sheets]
  );
  const modelId = session.importModel?.spreadsheet?.modelId ?? null;
  const revisionConflictRefreshRef = useRef<() => void>(() => undefined);
  const workbook = useMemo(
    () => (modelId ? openSpreadsheetWorkbook(modelId, () => revisionConflictRefreshRef.current()) : null),
    [modelId]
  );
  const [sheetTransferTargets, setSheetTransferTargets] = useState<SpreadsheetTransferTarget[]>([]);
  const refreshSheetTransferTargets = useCallback(async () => {
    if (!modelId) {
      setSheetTransferTargets([]);
      return;
    }
    try {
      const targets = await workbook!.transferTargets();
      setSheetTransferTargets(targets);
    } catch (error) {
      console.warn('Workbench spreadsheet destinations failed to load', error);
    }
  }, [modelId, workbook]);
  useEffect(() => {
    let cancelled = false;
    if (!modelId) {
      setSheetTransferTargets([]);
      return;
    }
    void workbook!.transferTargets()
      .then((targets) => {
        if (cancelled) return;
        setSheetTransferTargets(targets);
      })
      .catch((error) => {
        if (!cancelled) console.warn('Workbench spreadsheet destinations failed to load', error);
      });
    return () => {
      cancelled = true;
    };
  }, [modelId, workbook]);
  const importSheetIndex = importSheetTabs.findIndex((sheet) => sheet.name === activeSheetName);
  const modelGrid = useSpreadsheetModelGrid(
    modelId,
    activeSheetName,
    importSheetIndex >= 0 ? importSheetIndex : 0,
    showDependents
  );
  revisionConflictRefreshRef.current = modelGrid.refresh;
  /** The workbook state an edit that starts now is based on: what the view
   *  shows or, while it is read again after this user's own edit, that edit. */
  const editRevision = () => modelGrid.revision ?? workbook?.ownRevision ?? null;
  const modelActive = modelGrid.active;
  // Sheet tabs: the event-driven live list is authoritative once present
  // (agent add/rename/delete-sheet ops); the import snapshot only seeds it.
  const sheetTabs =
    modelActive && modelGrid.sheetNames
      ? modelGrid.sheetNames.map((name) => ({
          name,
          tabColor:
            modelGrid.sheetTabColors?.get(name)
            ?? importSheetTabs.find((sheet) => sheet.name === name)?.tabColor
            ?? null,
        }))
      : importSheetTabs;
  // If the active sheet disappeared (agent deleted it), select the first one.
  const liveSheetNames = modelGrid.sheetNames;
  useEffect(() => {
    if (!modelActive || !liveSheetNames || liveSheetNames.length === 0) return;
    if (pendingSheetSelectionName) {
      if (liveSheetNames.includes(pendingSheetSelectionName)) {
        setPendingSheetSelectionName(null);
        onSheetSelect(pendingSheetSelectionName);
      }
      // A sheet-list mutation can report its apply result just before the
      // authoritative list event. Do not let the missing-active-sheet guard
      // select Sheet1 during that small gap.
      return;
    }
    if (activeSheetName && !liveSheetNames.includes(activeSheetName)) {
      onSheetSelect(liveSheetNames[0]);
    }
  }, [
    activeSheetName,
    liveSheetNames,
    modelActive,
    onSheetSelect,
    pendingSheetSelectionName,
  ]);
  const modelCellAt = modelGrid.cellAt;
  const modelCellAtA1 = modelGrid.cellAtA1;
  const modelVersion = modelGrid.version;
  useEffect(() => {
    onGridVersionChange?.(modelVersion);
  }, [modelVersion, onGridVersionChange]);
  const modelSheetName = modelGrid.sheetName ?? activeSheetName ?? sheetTabs[0]?.name ?? 'Sheet1';
  // Settle a deferred cross-sheet reveal once its target sheet is active.
  // The seeded sheet-selection memory already makes the switch land on the
  // target cell; this pass re-asserts it and fires the flash highlight.
  const settleSheetName = activeSheetName ?? modelSheetName;
  useEffect(() => {
    const pending = pendingRevealRef.current;
    if (!pending || pending.sheet !== settleSheetName) return;
    pendingRevealRef.current = null;
    applyReveal(pending.pos);
  }, [settleSheetName]);
  const gridLensHighlights = useMemo(() => {
    if (!gridLensOn || editMode !== null || formulaBarFocused) return [];
    const highlights = new Map<string, {
      reference: string;
      role: string;
      rect: GridRect;
    }>();
    for (const anchor of gridLensAnchors) {
      if (!answerMapAnchorBelongsToSheet(anchor, modelSheetName)) continue;
      const start = parseCellRef(anchor.cellRef);
      const rangeEnd = anchor.rangeRef?.split(':')[1];
      const end = rangeEnd ? parseCellRef(rangeEnd.replace(/^.*!/, '')) : start;
      if (!start || !end) continue;
      const role = anchor.alive ? anchor.role : 'ghost';
      const highlight = {
        reference: anchor.reference,
        role,
        rect: {
          minRow: Math.min(start.row, end.row),
          maxRow: Math.max(start.row, end.row),
          minCol: Math.min(start.column, end.column),
          maxCol: Math.max(start.column, end.column),
        },
      };
      const key = [
        highlight.rect.minRow,
        highlight.rect.maxRow,
        highlight.rect.minCol,
        highlight.rect.maxCol,
        role,
      ].join(':');
      highlights.set(key, highlight);
    }
    return [...highlights.values()];
  }, [editMode, formulaBarFocused, gridLensAnchors, gridLensOn, modelSheetName]);
  const toggleAnswerMap = useCallback(() => {
    const targetSheet = answerMapTargetSheet(
      gridLensAnchors,
      modelSheetName,
      sheetTabs.map((sheet) => sheet.name)
    );
    if (
      targetSheet &&
      targetSheet.localeCompare(modelSheetName, undefined, { sensitivity: 'base' }) !== 0
    ) {
      // Clicking from an unrelated tab is a reveal action even when the
      // lens was already on. Keep it enabled and move to a sheet that can
      // actually render the answer instead of toggling into an empty view.
      setGridLensOn(true);
      onSheetSelect(targetSheet);
      return;
    }
    setGridLensOn((value) => !value);
  }, [gridLensAnchors, modelSheetName, onSheetSelect, sheetTabs]);
  const visibleSheetName = activeSheetName ?? modelSheetName;
  const workbookViewKey = `${session.id}:${modelId ?? 'snapshot'}`;
  // Render-synced: an edit refused after an await must see the sheet on
  // screen now, not the one its closure was committed from.
  const shownSheetRef = useRef({ workbookViewKey, sheetName: visibleSheetName });
  shownSheetRef.current = { workbookViewKey, sheetName: visibleSheetName };
  const sheetViewReady = sheetViewContextRef.current?.workbookKey === workbookViewKey
    && sheetViewContextRef.current.sheetName === visibleSheetName;
  const rememberedViewport = sheetViewContextRef.current?.workbookKey === workbookViewKey
    ? sheetViewportMemoryRef.current.get(visibleSheetName)
    : undefined;
  const crossSheetTargetActive =
    crossSheetPointing &&
    editOriginRef.current !== null &&
    visibleSheetName !== editOriginRef.current.sheetName;
  const ordinarySelectionVisible = !crossSheetTargetActive;
  const activeImportSheet = importSheetTabs.find((sheet) => sheet.name === modelSheetName)
    ?? importSheetTabs[importSheetIndex >= 0 ? importSheetIndex : 0];
  const frozenPanes = paneOverrides[modelSheetName] ?? modelGrid.sheetFreezePanes?.get(modelSheetName);
  const frozenRows = frozenPanes?.rows ?? activeImportSheet?.frozenRows ?? 0;
  const frozenColumns = frozenPanes?.columns ?? activeImportSheet?.frozenColumns ?? 0;
  // Floating chart cards (Track E): model-level list from the charts hook;
  // only the active sheet's charts render, inside the grid scroll content.
  const modelCharts = useSpreadsheetCharts(modelId);
  const activeSheetCharts = useMemo(
    () => modelCharts.charts.filter((chart) => chart.sheetName === modelSheetName),
    [modelCharts.charts, modelSheetName]
  );
  const chartSheetNames = useMemo(
    () => modelGrid.sheetNames ?? importSheetTabs.map((sheet) => sheet.name),
    [modelGrid.sheetNames, importSheetTabs]
  );
  const modelRowCount = Math.max(
    modelGrid.totalRows + MODEL_EXTRA_ROWS,
    sheetViewReady ? extentRows : MODEL_MIN_ROWS,
    rememberedViewport?.rows ?? MODEL_MIN_ROWS
  );
  // A 10% viewport can reveal more columns than the normal 52-column floor.
  // Derive that floor in one render; otherwise edge growth advances 26 cols
  // at a time and makes the zoom transition relayout several times.
  const lowZoomVisibleColumns = zoomPercent <= 20 && gridRegionRef.current
    ? Math.ceil(
        Math.max(
          0,
          gridRegionRef.current.clientWidth / (zoomPercent / 100) - MODEL_GUTTER_WIDTH
        ) / MODEL_COL_WIDTH
      ) + MODEL_EXTRA_COLS
    : 0;
  const modelColCount = Math.max(
    modelGrid.totalCols + MODEL_EXTRA_COLS,
    sheetViewReady ? extentCols : MODEL_MIN_COLS,
    rememberedViewport?.cols ?? MODEL_MIN_COLS,
    lowZoomVisibleColumns
  );
  const scrollSpreadsheetOneColumn = useCallback((direction: -1 | 1) => {
    const scroll = modelScrollRef.current;
    if (!scroll) return;
    const maximum = Math.max(0, scroll.scrollWidth - scroll.clientWidth);
    scroll.scrollLeft = adjacentColumnScrollLeft(
      scroll.scrollLeft,
      maximum,
      direction,
      modelColCount,
      (column) => modelGrid.columnWidth(column) ?? MODEL_COL_WIDTH
    );
  }, [modelColCount, modelGrid]);

  /** Navigable bounds for the active data source (rows 1-based, cols 0-based). */
  const navBounds: GridRect = modelActive
    ? { minRow: 1, maxRow: modelRowCount, minCol: 0, maxCol: modelColCount - 1 }
    : (() => {
        const bounds = spreadsheetBounds(session, activeSheetName);
        return {
          minRow: bounds.minRow,
          maxRow: bounds.maxRow,
          minCol: bounds.minColumn,
          maxCol: bounds.maxColumn,
        };
      })();

  const graph = useMemo(() => {
    if (!showDependents) return null;
    return buildFormulaDependencyGraph(
      modelActive
        ? modelGrid.formulaCells
        : spreadsheetFormulaCells(session, activeSheetName)
    );
  }, [activeSheetName, modelActive, modelGrid.formulaCells, session, showDependents]);
  const mechanics = useMemo(() => {
    if (!graph) return null;
    return {
      direct: formulaDirectDependents(graph, selectedCell),
      downstream: formulaDependencyClosure(graph, selectedCell, 'dependents'),
      precedents: graph.precedentsByCell[selectedCell] ?? [],
    };
  }, [graph, selectedCell]);
  const importedGrid = modelActive ? null : importedSpreadsheetGrid(session, activeSheetName);

  /**
   * The user-input content of a cell: formula first, then the RAW stored
   * value, then the display. Raw beats display so the formula bar and edit
   * drafts round-trip what the engine actually holds — with `v` alone,
   * "5.3" under an integer format showed as "5", edits were committed
   * invisibly, and the no-op guard swallowed attempts to retype the value
   * on screen (Windows round 3 finding #8). Percent formats present the
   * raw fraction in percent form ("5.3%" for 0.053), matching Excel's
   * formula bar and the commit path's divide-by-100 percent entry.
   */
  const rawContentOf = (data: ModelGridCell | undefined): string | undefined => {
    const raw = data?.raw;
    if (raw === undefined || data?.f) return undefined;
    if (data?.t === 'n' && data?.nf?.includes('%')) {
      const numeric = Number(raw);
      if (Number.isFinite(numeric)) {
        return `${Number((numeric * 100).toPrecision(12))}%`;
      }
    }
    return raw;
  };

  /** Formula (preferred) or user-input value for a cell in the active data source. */
  const cellContentFor = (cell: string): string => {
    if (modelActive) {
      const data = modelCellAtA1(cell);
      return data?.f ?? rawContentOf(data) ?? data?.v ?? '';
    }
    return spreadsheetFormulaOrValue(session, cell, activeSheetName);
  };

  // The clipboard must not survive a workbook switch: pasting a cut from
  // model A into model B would write A's cells into B AND clear B's cells
  // under A's source rect. Sheet switches keep the buffer (Excel pastes
  // across sheets), so this keys on session/model only — not the sheet.
  useLayoutEffect(() => {
    cancelClipboardOperation();
  }, [session.id, modelId, cancelClipboardOperation]);

  useEffect(() => {
    const workbookKey = `${session.id}:${modelId ?? 'snapshot'}`;
    const sheetName = activeSheetName ?? modelSheetName;
    const previous = sheetViewContextRef.current;
    if (previous?.workbookKey === workbookKey && previous.sheetName === sheetName) return;

    if (previous?.workbookKey !== workbookKey) {
      sheetSelectionMemoryRef.current.clear();
      sheetViewportMemoryRef.current.clear();
    } else if (previous) {
      const leavingFormulaOrigin =
        crossSheetPointingRef.current &&
        editOriginRef.current?.sheetName === previous.sheetName;
      if (!skipNextSheetMemorySaveRef.current && (!crossSheetPointingRef.current || leavingFormulaOrigin)) {
        sheetSelectionMemoryRef.current.set(previous.sheetName, {
          selection: selectionLiveRef.current,
          selectionAreas: selectionAreasLiveRef.current,
          headerAxis: headerAxisLiveRef.current,
        });
      }
    }
    skipNextSheetMemorySaveRef.current = false;
    sheetViewContextRef.current = { workbookKey, sheetName };
    const viewport = sheetViewportMemoryRef.current.get(sheetName);
    setExtentRows(viewport?.rows ?? MODEL_MIN_ROWS);
    setExtentCols(viewport?.cols ?? MODEL_MIN_COLS);
    setShowDependents(false);
    setCrossSheetHoverCell(null);
    setCrossSheetTargetChosen(false);

    // A formula can point through multiple sheets. Preserve its one live
    // edit buffer and move focus to the persistent formula bar instead of
    // restoring the target sheet's ordinary active cell. Until a target is
    // hovered/clicked, the target sheet intentionally renders no selection.
    if (crossSheetPointingRef.current) {
      setSelectionAreas([]);
      setHeaderAxis(null);
      requestAnimationFrame(() => {
        const input = formulaBarInputRef.current;
        input?.focus({ preventScroll: true });
        const caret = crossSheetCaretRef.current ?? {
          start: cellDraftLiveRef.current.length,
          end: cellDraftLiveRef.current.length,
        };
        input?.setSelectionRange(caret.start, caret.end);
      });
      return;
    }

    const remembered = sheetSelectionMemoryRef.current.get(sheetName);
    const focused = focusCell ? parseCellRef(focusCell) : null;
    const nextSelection =
      focused
        ? collapseTo({ row: focused.row, col: focused.column })
        : remembered?.selection ?? collapseTo({ row: 1, col: 0 });
    // Restoring an active cell is not a navigation request: a user may
    // deliberately have scrolled away from it before switching sheets.
    restoredSelectionRef.current = focused ? null : nextSelection;
    selectionLiveRef.current = nextSelection;
    setSelection(nextSelection);
    const nextAreas = remembered?.selectionAreas ?? [];
    selectionAreasLiveRef.current = nextAreas;
    setSelectionAreas(nextAreas);
    setHeaderAxis(remembered?.headerAxis ?? null);
    const nextCell = refFromPos(nextSelection.anchor);
    const nextValue = modelActive
      ? ''
      : spreadsheetFormulaOrValue(session, nextCell, sheetName);
    setFormula(nextValue);
    setCellDraft(nextValue);
    setEditMode(null);
  }, [activeSheetName, focusCell, modelActive, modelId, modelSheetName, session, session.id]);

  // Keep the formula bar current with the window cache: selection changes,
  // window loads, and live cells_updated patches all land here. Suppressed
  // while ops are in flight so the optimistic commit text does not flash
  // back to the stale pre-commit cache value.
  useEffect(() => {
    if (
      !modelActive ||
      editingCell ||
      crossSheetPointing ||
      pendingModelOps > 0
    ) {
      return;
    }
    // Nor may an edit that settles elsewhere wipe a half-typed bar entry.
    const barEntry = formulaBarFocused ? editOriginRef.current : null;
    if (barEntry?.sheetName === modelSheetName && cellDraftLiveRef.current !== barEntry.initialValue) return;
    const data = modelCellAtA1(selectedCell);
    const content = data?.f ?? rawContentOf(data) ?? data?.v ?? '';
    setFormula(content);
    setCellDraft(content);
  }, [
    modelActive,
    modelCellAtA1,
    modelVersion,
    selectedCell,
    editingCell,
    formulaBarFocused,
    modelSheetName,
    crossSheetPointing,
    pendingModelOps,
  ]);

  // Keep the moving end of the selection (the focus) visible. A header
  // selection's focus sits at the far virtual extent; follow only its own
  // axis (the row of a row selection) so the viewport does not fly away.
  const scrollCell = ordinarySelectionVisible && sheetViewReady
    && (pointState || selection !== restoredSelectionRef.current)
    ? refFromPos(
        pointState?.focus ??
          (headerAxis === 'rows'
            ? { row: selection.focus.row, col: selection.anchor.col }
            : headerAxis === 'cols'
              ? { row: selection.anchor.row, col: selection.focus.col }
              : selection.focus)
      )
    : '';
  useEffect(() => {
    if (modelActive) return; // the virtualized table scrolls via its virtualizers
    const selected = gridRegionRef.current?.querySelector<HTMLElement>(
      `[data-spreadsheet-cell="${scrollCell}"]`
    );
    selected?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }, [activeSheetName, scrollCell, modelActive]);

  // Keyboard-driven selection moves and edit commits drop focus (the cell
  // editor unmounts to <body>); refocus the REGION CONTAINER so the grid
  // keeps receiving keys. Never the active cell button: cell buttons are
  // virtualizer-managed and unmount under any scroll — select-all parks the
  // viewport at the far corner of the used range — and the webview moves
  // focus to <body> WITHOUT a focusout event when the focused element is
  // removed, killing the keyboard until the next click. The container is
  // stable, sits on the same bubble path to the ArtifactModeHost forwarder,
  // and cells carry no :focus styling (the ring tracks selection state), so
  // routing is the only thing focus decides. Never steals focus from inputs
  // outside the grid. `selectedCell` stays a dep deliberately: every commit
  // that moves the anchor must re-run this, because the commit's editor
  // unmount just dropped focus to <body>.
  useEffect(() => {
    // Cross-sheet point mode deliberately transfers focus to the persistent
    // formula bar. Refocusing the grid region here would immediately blur
    // that bar and commit the still-partial formula.
    if (editMode !== null || crossSheetPointingRef.current) return;
    const region = gridRegionRef.current;
    if (!region) return;
    const active = document.activeElement;
    if (active && active !== document.body && !region.contains(active)) return;
    const frame = requestAnimationFrame(() => {
      // Focus ownership can change between scheduling and this frame (for
      // example, the Workmate composer restores its caret while Workbench
      // remounts). Re-check at commit time so a stale grid request cannot
      // steal focus from a newly active control.
      const current = document.activeElement;
      if (current && current !== document.body && !region.contains(current)) return;
      region.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
  }, [selection, selectedCell, editMode, crossSheetPointing]);

  // Session-bind autofocus: when a session mounts, focus usually sits
  // OUTSIDE the ArtifactModeHost — on the Workbench nav tab the user just
  // clicked, or on <body> after the WorkbenchHome card unmounted beneath the
  // click. Keydowns from there never bubble through the host's root
  // forwarder, so the FIRST chord fell through to the webview defaults
  // (mod+A selected the whole window's text; mod+R would reload the app)
  // until the user clicked into the grid. Focusing the region container
  // puts the grid on the bubble path immediately — the container, unlike
  // any cell button, exists on the first paint (the virtualized table
  // renders no cells until it measures its scroll element) and never
  // unmounts while the session is open.
  // Runs per session bind only: focus already inside the host (sheet tabs,
  // toolbar) reaches the grid through the forwarder, and stealing is never
  // acceptable from a text field (the chat composer mid-prompt) or an open
  // overlay (dialogs, menus).
  useEffect(() => {
    const region = gridRegionRef.current;
    if (!region) return;
    const active = document.activeElement;
    if (
      active?.closest(
        'textarea,input,[contenteditable="true"],[role="dialog"],[role="menu"],[role="listbox"]'
      )
    ) {
      return;
    }
    region.focus({ preventScroll: true });
  }, [session.id]);

  /** Collapse/extend the selection and sync the formula bar to the anchor. */
  const applySelection = (next: GridSelection, preserveAreas = false) => {
    selectionLiveRef.current = next;
    setSelection(next);
    if (!preserveAreas) setSelectionAreas([]);
    setHeaderAxis(null);
    setStructureMenu(null);
    setCellMenu(null);
    setStructureChooser(null);
    setEditMode(null);
    if (!crossSheetPointingRef.current) editOriginRef.current = null;
    const nextValue = cellContentFor(refFromPos(next.anchor));
    setFormula(nextValue);
    setCellDraft(nextValue);
  };

  const selectSpreadsheetCell = (cell: string, extend = false, additive = false) => {
    // A point-mode mousedown already handled this press; the click that
    // follows it must not collapse the selection (it would drop the editor).
    if (suppressClickRef.current) {
      suppressClickRef.current = false;
      return;
    }
    if (suppressSelectionClickRef.current) {
      suppressSelectionClickRef.current = false;
      return;
    }
    const pos = posFromRef(cell);
    if (!pos) return;
    if (extend) {
      applySelection(extendTo(selection, pos), selectionAreas.length > 0);
      return;
    }
    if (additive) {
      const next = collapseTo(pos);
      const existing = [...selectionAreasLiveRef.current, selectionLiveRef.current].filter(
        (area, index, areas) =>
          areas.findIndex((candidate) => selectionLabel(candidate) === selectionLabel(area)) === index
      );
      additiveSelectionBaseRef.current = existing;
      additiveSelectionCandidateRef.current = next;
      setSelectionAreas(existing.slice(-15));
      applySelection(next, true);
      return;
    }
    additiveSelectionBaseRef.current = null;
    additiveSelectionCandidateRef.current = null;
    applySelection(collapseTo(pos));
  };

  const activePointInput = () =>
    crossSheetPointingRef.current
      ? formulaBarInputRef.current
      : editorInputRef.current;

  const crossSheetRefPrefix = (): string => {
    const origin = editOriginRef.current;
    const targetSheet = activeSheetName ?? modelSheetName;
    if (!crossSheetPointingRef.current || !origin || targetSheet === origin.sheetName) return '';
    const qualified = qualifyFormulaCellRef(targetSheet, 'A1');
    return qualified.slice(0, -2);
  };

  // Formula point mode: while editing "=..." with the caret after an
  // operator, clicking a cell inserts (or replaces) its reference at the
  // caret instead of committing the edit.
  const tryPointRefInsert = (cell: string): boolean => {
    if (editMode === null && !formulaBarFocused && !crossSheetPointingRef.current) return false;
    const input = activePointInput();
    if (!input) return false;
    const selectionStart = input.selectionStart ?? cellDraft.length;
    const selectionEnd = input.selectionEnd ?? selectionStart;
    const targetSheet = activeSheetName ?? modelSheetName;
    const origin = editOriginRef.current;
    const reference =
      crossSheetPointingRef.current && origin && targetSheet !== origin.sheetName
        ? qualifyFormulaCellRef(targetSheet, normalizeCellRef(cell))
        : normalizeCellRef(cell);
    const insertion = insertPointRef(
      cellDraft,
      selectionStart,
      selectionEnd,
      pointState?.span ?? null,
      reference
    );
    if (!insertion) return false;
    const pos = posFromRef(cell);
    updateCellDraft(insertion.text);
    // On another sheet the formula's origin cell is not visible, so the
    // ordinary active-cell ring must follow the point cursor. Keeping these
    // states separate left the ring parked at the target sheet's initial A1
    // even though the formula correctly referenced (for example) D3.
    // Same-sheet pointing deliberately retains its existing range-finder
    // treatment around the referenced cell.
    if (pos && crossSheetPointingRef.current) {
      const nextSelection = collapseTo(pos);
      selectionLiveRef.current = nextSelection;
      setSelection(nextSelection);
      setSelectionAreas([]);
      setHeaderAxis(null);
      setCrossSheetHoverCell(null);
      setCrossSheetTargetChosen(true);
    }
    // Seed the phantom cursor at the clicked cell so arrow keys continue
    // point mode from there (Excel).
    const nextPointState = pos
      ? { anchor: pos, focus: pos, span: { start: insertion.start, end: insertion.end } }
      : null;
    pointStateLiveRef.current = nextPointState;
    setPointState(nextPointState);
    // The controlled input re-renders with the new value; put the caret
    // right after the inserted ref once that render lands.
    requestAnimationFrame(() => {
      activePointInput()?.setSelectionRange(insertion.end, insertion.end);
    });
    return true;
  };

  // Formula point mode, arrow-key flavor (Excel): in 'enter' mode with the
  // caret in point context (or a phantom cursor already active), arrows move
  // the phantom cell cursor and write its ref into the draft instead of
  // committing the incomplete formula. In 'edit' mode (F2) arrows stay caret
  // moves, so this never consumes them.
  const tryPointArrow = (
    direction: GridDirection,
    extend: boolean,
    dataEdge = false
  ): boolean => {
    if (
      editMode !== 'enter' &&
      !formulaBarFocused &&
      !crossSheetPointingRef.current
    ) {
      return false;
    }
    const input = activePointInput();
    if (!input) return false;
    const caret = input.selectionStart ?? cellDraftLiveRef.current.length;
    const refPrefix = crossSheetRefPrefix();
    if (dataEdge) {
      const state = pointStateLiveRef.current;
      if (!state && !isPointContext(cellDraftLiveRef.current.slice(0, caret))) {
        return false;
      }
      const generation = ++pointJumpGenerationRef.current;
      const origin = state ? (extend ? state.focus : state.anchor) : selection.anchor;
      void (async () => {
        let target: GridPos;
        if (modelActive && workbook) {
          try {
            const edge = await workbook.dataEdge({
              sheetIndex: modelGrid.sheetIndex,
              row: origin.row,
              col: origin.col + 1,
              direction,
            });
            if (!edge.foundData && direction === 'down') {
              target = { row: navBounds.maxRow, col: origin.col };
            } else if (!edge.foundData && direction === 'right') {
              target = { row: origin.row, col: navBounds.maxCol };
            } else {
              target = { row: edge.row, col: edge.col - 1 };
            }
          } catch (error) {
            showError(
              error instanceof Error ? error : new Error(String(error)),
              'Formula range jump failed'
            );
            return;
          }
        } else {
          const occupied = (row: number, col: number) =>
            cellContentFor(refFromPos({ row, col })) !== '';
          target = scanDataEdge(occupied, origin, direction, navBounds).pos;
        }
        if (
          generation !== pointJumpGenerationRef.current ||
          (
            editModeLiveRef.current !== 'enter' &&
            !formulaBarFocused &&
            !crossSheetPointingRef.current
          )
        ) {
          return;
        }
        const currentInput = activePointInput();
        if (!currentInput) return;
        const update = pointModeTarget(
          cellDraftLiveRef.current,
          currentInput.selectionStart ?? cellDraftLiveRef.current.length,
          pointStateLiveRef.current,
          origin,
          clampPos(target, navBounds),
          extend,
          refPrefix
        );
        if (!update) return;
        updateCellDraft(update.text);
        pointStateLiveRef.current = update.state;
        setPointState(update.state);
        requestAnimationFrame(() => {
          activePointInput()?.setSelectionRange(update.caret, update.caret);
        });
      })();
      return true;
    }
    const update = pointModeArrow(
      cellDraftLiveRef.current,
      caret,
      pointStateLiveRef.current,
      selection.anchor,
      direction,
      extend,
      navBounds,
      refPrefix
    );
    if (!update) return false;
    updateCellDraft(update.text);
    pointStateLiveRef.current = update.state;
    setPointState(update.state);
    requestAnimationFrame(() => {
      activePointInput()?.setSelectionRange(update.caret, update.caret);
    });
    return true;
  };

  /** Returns true when the press was consumed by formula point mode — the
   *  table must preventDefault so the cell editor keeps focus. */
  const handleCellMouseDown = (cell: string, shiftKey: boolean, additive: boolean): boolean => {
    suppressClickRef.current = false;
    suppressSelectionClickRef.current = false;
    if (
      (crossSheetPointingRef.current || cell !== selectedCell) &&
      tryPointRefInsert(cell)
    ) {
      suppressClickRef.current = true;
      // Point-mode range selection uses the same drag lifecycle as ordinary
      // selection. The current point-state span owns the formula token; mouse
      // enter extends that span to a range without a second interaction path.
      dragSelectingRef.current = true;
      return true;
    }
    // Selecting here unmounts an open editor before its blur can fire, so an
    // in-flight draft must commit first or it would be lost.
    if (editMode !== null && cell !== selectedCell) {
      void commitSpreadsheetCellEditAsync(selectedCell, cellDraft, false);
    }
    selectSpreadsheetCell(cell, shiftKey, additive);
    suppressSelectionClickRef.current = true;
    if (!shiftKey) dragSelectingRef.current = true;
    return false;
  };

  const handleCellMouseEnter = (cell: string) => {
    if (!dragSelectingRef.current) {
      if (crossSheetTargetActive && pointStateLiveRef.current === null) {
        setCrossSheetHoverCell(cell);
      }
      return;
    }
    const pos = posFromRef(cell);
    if (!pos) return;
    const point = pointStateLiveRef.current;
    if (
      point &&
      (
        editModeLiveRef.current === 'enter' ||
        formulaBarFocused ||
        crossSheetPointingRef.current
      )
    ) {
      const input = activePointInput();
      const update = input
        ? pointModeTarget(
            cellDraftLiveRef.current,
            input.selectionStart ?? cellDraftLiveRef.current.length,
            point,
            point.anchor,
            pos,
            true,
            crossSheetRefPrefix()
          )
        : null;
      if (!update) return;
      updateCellDraft(update.text);
      pointStateLiveRef.current = update.state;
      setPointState(update.state);
      if (crossSheetPointingRef.current) {
        const nextSelection = { anchor: update.state.anchor, focus: update.state.focus };
        selectionLiveRef.current = nextSelection;
        setSelection(nextSelection);
        setSelectionAreas([]);
        setCrossSheetHoverCell(null);
        setCrossSheetTargetChosen(true);
      }
      requestAnimationFrame(() => {
        activePointInput()?.setSelectionRange(update.caret, update.caret);
      });
      return;
    }
    if (samePos(selectionLiveRef.current.focus, pos)) return;
    setSelection((current) => {
      const next = extendTo(current, pos);
      if (additiveSelectionBaseRef.current) additiveSelectionCandidateRef.current = next;
      return next;
    });
  };

  const applySelectionRef = useRef(applySelection);
  applySelectionRef.current = applySelection;

  useEffect(() => {
    const stopDrag = () => {
      dragSelectingRef.current = false;
      headerDragRef.current = null;
      const additiveBase = additiveSelectionBaseRef.current;
      const additiveCandidate = additiveSelectionCandidateRef.current;
      additiveSelectionBaseRef.current = null;
      additiveSelectionCandidateRef.current = null;
      if (additiveBase && additiveCandidate) {
        const toggled = toggleSelectionAreas(additiveBase, additiveCandidate).slice(-16);
        // A spreadsheet always has an active cell. If the user toggles the
        // only selected area, retain the candidate as that active selection;
        // otherwise promote the last surviving area and keep the rest.
        if (toggled.length > 0) {
          const next = toggled[toggled.length - 1];
          setSelectionAreas(toggled.slice(0, -1));
          applySelectionRef.current(next, true);
        } else {
          setSelectionAreas([]);
          applySelectionRef.current(additiveCandidate, true);
        }
      }
      window.setTimeout(() => {
        suppressSelectionClickRef.current = false;
      }, 0);
    };
    window.addEventListener('mouseup', stopDrag);
    return () => window.removeEventListener('mouseup', stopDrag);
  }, []);

  // ── Header (full row/column) selection + structural insert/delete ──

  /** Select full rows/cols from a header click; `extend` keeps the anchor. */
  const selectHeader = (axis: HeaderAxis, index: number, extend: boolean) => {
    const anchorIndex = extend
      ? axis === 'rows'
        ? selection.anchor.row
        : selection.anchor.col
      : index;
    const next = headerSelection(axis, anchorIndex, index, navBounds);
    setSelection(next);
    setSelectionAreas([]);
    setHeaderAxis(axis);
    setStructureMenu(null);
    setCellMenu(null);
    setStructureChooser(null);
    setEditMode(null);
    const content = cellContentFor(refFromPos(next.anchor));
    setFormula(content);
    setCellDraft(content);
  };

  const handleHeaderMouseDown = (axis: HeaderAxis, index: number, shiftKey: boolean) => {
    // An in-flight cell draft must commit before the editor unmounts.
    if (editMode !== null) void commitSpreadsheetCellEditAsync(selectedCell, cellDraft, false);
    selectHeader(axis, index, shiftKey);
    if (!shiftKey) headerDragRef.current = axis;
  };

  const handleHeaderMouseEnter = (axis: HeaderAxis, index: number) => {
    if (headerDragRef.current !== axis) return;
    selectHeader(axis, index, true);
  };

  /** True when the header index lies inside the current header selection. */
  const headerIndexSelected = (axis: HeaderAxis, index: number): boolean => {
    if (headerAxis !== axis) return false;
    const rect = selectionRect(selectionLiveRef.current);
    return axis === 'rows'
      ? index >= rect.minRow && index <= rect.maxRow
      : index >= rect.minCol && index <= rect.maxCol;
  };

  const handleHeaderContextMenu = (axis: HeaderAxis, index: number, x: number, y: number) => {
    // Right-clicking outside the current header selection re-selects first
    // (Excel); inside it the menu targets the whole selected span.
    if (!headerIndexSelected(axis, index)) selectHeader(axis, index, false);
    else setHeaderAxis(axis);
    setStructureMenu({ x, y });
  };

  /**
   * Right-click on a cell (model mode): keep the selection when the press
   * lands inside it, otherwise move the active cell there first (Excel),
   * then open the cell context menu.
   */
  const handleCellContextMenu = (cell: string, x: number, y: number) => {
    const pos = posFromRef(cell);
    if (!pos) return;
    const inside = headerAxis
      ? headerIndexSelected(headerAxis, headerAxis === 'rows' ? pos.row : pos.col)
      : cellInSelection(selectionRect(selection), cell);
    if (!inside) applySelection(collapseTo(pos));
    setStructureMenu(null);
    setStructureChooser(null);
    setCellMenu({ x, y, cell });
  };

  /** Refocus the grid region so keyboard input keeps landing on the grid
   *  (the container, not the active cell button — the button may be
   *  virtualized out of the viewport; see the refocus effect above). */
  const focusActiveCell = () => {
    requestAnimationFrame(() => {
      gridRegionRef.current?.focus({ preventScroll: true });
    });
  };
  const closeStyleMenu = () => {
    setStyleMenu(null);
    focusActiveCell();
  };

  /** Open the row/column axis chooser anchored near the active cell. */
  const openStructureChooser = (kind: 'insert' | 'delete', at?: { x: number; y: number }) => {
    setCellMenu(null);
    setStructureMenu(null);
    if (at) {
      setStructureChooser({ ...at, kind });
      return;
    }
    const region = gridRegionRef.current;
    const anchorElement = region?.querySelector<HTMLElement>(
      `[data-spreadsheet-cell="${selectedCell}"]`
    );
    const rect = (anchorElement ?? region)?.getBoundingClientRect();
    setStructureChooser({
      x: rect ? (anchorElement ? rect.right : rect.left + rect.width / 2) : window.innerWidth / 2,
      y: rect ? (anchorElement ? rect.bottom : rect.top + rect.height / 2) : window.innerHeight / 2,
      kind,
    });
  };

  /** Chooser confirmed: insert before / delete the selection's span on `axis`. */
  const confirmStructureChooser = (axis: HeaderAxis) => {
    const kind = structureChooser?.kind;
    setStructureChooser(null);
    focusActiveCell();
    if (!kind) return;
    const [insertBefore, , deleteSpan] = structuralActions(axis, selection);
    void applyStructuralAction(kind === 'insert' ? insertBefore : deleteSpan);
  };

  /** Cell context-menu entries; Insert/Delete act directly on a full-row/col
   *  selection and defer to the axis chooser otherwise. */
  const cellMenuItems = (at: { x: number; y: number; cell: string }): GridMenuItem[] => {
    const structural = headerAxis ? structuralActions(headerAxis, selection) : null;
    const source = modelCellAtA1(at.cell)?.src ?? null;
    const clickedSparkline = activeSheetCharts.find(
      (chart) =>
        chart.spec.placement === 'cell' &&
        normalizeCellRef(chart.anchorCell.replace(/\$/g, '')) === normalizeCellRef(at.cell)
    );
    const selectedRects = [selection, ...selectionAreas].map(selectionRect);
    const selectedSparklines = activeSheetCharts.filter(
      (chart) =>
        chart.spec.placement === 'cell' &&
        selectedRects.some((rect) =>
          cellInSelection(rect, normalizeCellRef(chart.anchorCell.replace(/\$/g, '')))
        )
    );
    return [
      { label: 'Cut', action: () => void copySelection('cut') },
      { label: 'Copy', action: () => void copySelection('copy') },
      { label: 'Paste', action: () => void pasteClipboard() },
      { label: 'Clear contents', action: () => void clearSelectionContents() },
      ...(clickedSparkline
        ? [{ label: 'Edit sparkline…', action: () => openSparklineEditor(clickedSparkline) }]
        : []),
      ...(selectedSparklines.length > 0
        ? [{
            label: selectedSparklines.length === 1
              ? 'Clear sparkline'
              : `Clear ${selectedSparklines.length} sparklines`,
            action: () => void clearSparklines(selectedSparklines.map((chart) => chart.id)),
          }]
        : []),
      { label: 'Apply AutoColor to selection', action: () => void autoColorSelection() },
      {
        label: source ? 'Edit source…' : 'Attach source…',
        action: () => setSourceEditor({ cell: at.cell, source }),
      },
      ...(source
        ? [{ label: 'Remove source', action: () => void removeCellSource(at.cell) }]
        : []),
      structural
        ? { label: structural[0].label, action: () => void applyStructuralAction(structural[0]) }
        : { label: 'Insert...', action: () => openStructureChooser('insert', at) },
      structural
        ? { label: structural[2].label, action: () => void applyStructuralAction(structural[2]) }
        : { label: 'Delete...', action: () => openStructureChooser('delete', at) },
    ];
  };

  const attachCellSource = async (source: {
    title: string;
    uri?: string;
    excerpt?: string;
  }): Promise<boolean> => {
    const cell = sourceEditor?.cell ?? selectedCell;
    const uri = source.uri?.trim() || null;
    return applyModelOperations([
      {
        type: 'attach_source',
        sheet: modelSheetName,
        cell,
        title: source.title,
        uri,
        source_type: uri ? (/^https?:\/\//i.test(uri) ? 'web' : 'file') : 'note',
        anchor: uri
          ? { kind: 'manual_cell_source', location: uri }
          : { kind: 'manual_cell_source' },
        excerpt: source.excerpt?.trim() || null,
      },
    ]);
  };

  const removeCellSource = (cell: string): Promise<boolean> =>
    applyModelOperations([{ type: 'remove_source', sheet: modelSheetName, cell }]);

  /** One insert/delete row/col op per action = one apply batch = one undo. */
  const applyStructuralAction = async (action: StructuralAction) => {
    setStructureMenu(null);
    setClipboard(null); // shifted cells invalidate the cut/copy source rect
    const op: SpreadsheetOperation =
      action.kind === 'insert_rows'
        ? { type: 'insert_rows', sheet_name: modelSheetName, row: action.index, count: action.count }
        : action.kind === 'delete_rows'
          ? { type: 'delete_rows', sheet_name: modelSheetName, row: action.index, count: action.count }
          : action.kind === 'insert_cols'
            ? { type: 'insert_cols', sheet_name: modelSheetName, col: action.index, count: action.count }
            : { type: 'delete_cols', sheet_name: modelSheetName, col: action.index, count: action.count };
    const applied = await applyModelOperations([op]);
    // Only the op kind is armed: repeat re-derives count and anchor from the
    // selection at repeat time (Excel: select 3 rows, F4 inserts/deletes 3).
    if (applied) armRepeat({ kind: 'structural', action: action.kind });
  };

  /**
   * Commit column resizes: ONE apply batch (= one undo) with one
   * set_column_width op per changed column, widths in px. Resizes do not
   * shift cells, so the clipboard marquee survives (Excel).
   */
  const applyColumnWidths = async (updates: Array<{ col: number; width: number }>) => {
    if (updates.length === 0) return;
    const operations: SpreadsheetOperation[] = updates.map(({ col, width }) => ({
      type: 'set_column_width',
      sheet_name: modelSheetName,
      col,
      width,
    }));
    const applied = await applyModelOperations(operations);
    // Every commit path sends ONE width across its batch (drag, autofit),
    // so any entry carries the size the repeat register replays.
    if (applied) armRepeat({ kind: 'column_width', width: updates[0].width });
  };

  /**
   * Commit row resizes: ONE apply batch (= one undo) with one
   * set_row_height op per changed row, heights in px. Like column resizes,
   * they do not shift cells, so the clipboard marquee survives.
   */
  const applyRowHeights = async (updates: Array<{ row: number; height: number }>) => {
    if (updates.length === 0) return;
    const operations: SpreadsheetOperation[] = updates.map(({ row, height }) => ({
      type: 'set_row_height',
      sheet_name: modelSheetName,
      row,
      height,
    }));
    const applied = await applyModelOperations(operations);
    // Like column widths: one height per batch (drag, double-click reset).
    if (applied) armRepeat({ kind: 'row_height', height: updates[0].height });
  };

  // Leaving/entering an edit session (or re-anchoring) ends any pending
  // point-mode ref replacement. A cross-sheet point cursor is the exception:
  // choosing its first target intentionally moves the visible selection, and
  // that target must remain the anchor while a mouse drag extends the range.
  useEffect(() => {
    if (crossSheetPointingRef.current) return;
    pointStateLiveRef.current = null;
    setPointState(null);
  }, [editMode, selectedCell]);

  /** Any non-arrow editor keypress locks the pointed ref in (ends point mode). */
  const endPointMode = () => setPointState(null);

  // Range-finder highlights for the formula draft being edited (cell editor
  // or formula bar): colored ref text plus border overlays in the grid.
  const draftForHighlights = editingCell || formulaBarFocused ? cellDraft : '';
  const refHighlights = useMemo<FormulaRefHighlight[]>(
    () => (draftForHighlights.startsWith('=') ? formulaReferenceHighlights(draftForHighlights) : []),
    [draftForHighlights]
  );
  const formulaOriginSheetName = editOriginRef.current?.sheetName ?? modelSheetName;
  const visibleRefHighlights = useMemo(
    () =>
      refHighlights.filter((highlight) => {
        const owner = highlight.sheetName ?? formulaOriginSheetName;
        return owner.localeCompare(visibleSheetName, undefined, { sensitivity: 'accent' }) === 0;
      }),
    [formulaOriginSheetName, refHighlights, visibleSheetName]
  );

  const moveReferenceHighlight = (highlight: FormulaRefHighlight, target: GridRect) => {
    if (!highlight.rect) return;
    const moved = moveFormulaReference(
      cellDraft,
      highlight.start,
      highlight.end,
      highlight.rect,
      target
    );
    if (!moved) return;
    updateCellDraft(moved.text);
    setPointState(null);
    requestAnimationFrame(() => {
      editorInputRef.current?.focus({ preventScroll: true });
      editorInputRef.current?.setSelectionRange(moved.end, moved.end);
    });
  };

  /**
   * Preserve an in-progress formula while another sheet becomes visible.
   * The in-cell input belongs to the origin sheet and will unmount, so the
   * formula bar takes over the same draft/caret until commit or Escape.
   */
  const beginCrossSheetPointing = (): boolean => {
    const draft = cellDraftLiveRef.current;
    if (!draft.startsWith('=')) return false;
    const input = activePointInput();
    const end = input?.selectionEnd ?? draft.length;
    crossSheetCaretRef.current = {
      start: input?.selectionStart ?? end,
      end,
    };
    if (!editOriginRef.current) {
      editOriginRef.current = {
        revision: editRevision(),
        sheetName: modelSheetName,
        cell: selectedCell,
        initialValue: cellContentFor(selectedCell),
      };
    }
    crossSheetPointingRef.current = true;
    suppressNextEditorBlurCommitRef.current = true;
    setCrossSheetPointing(true);
    setCrossSheetHoverCell(null);
    setCrossSheetTargetChosen(false);
    setPointState(null);
    pointStateLiveRef.current = null;
    setEditMode(null);
    return true;
  };

  const selectSpreadsheetSheet = (sheetName: string) => {
    if (sheetName === (activeSheetName ?? modelSheetName)) return;
    onSheetSelect(sheetName);
    if (crossSheetPointingRef.current) {
      requestAnimationFrame(() => formulaBarInputRef.current?.focus({ preventScroll: true }));
    }
  };

  const prepareSheetPointerDown = (
    event: MouseEvent<HTMLButtonElement>,
    sheetName: string
  ) => {
    if (sheetName === (activeSheetName ?? modelSheetName)) return;
    if (
      (editModeLiveRef.current !== null || formulaBarFocused || crossSheetPointingRef.current) &&
      beginCrossSheetPointing()
    ) {
      // Prevent the tab button from stealing focus first. In WKWebView that
      // blur commits the partial formula before the click can switch sheets.
      event.preventDefault();
    }
  };

  const navigateSpreadsheetSheet = (delta: -1 | 1) => {
    if (sheetTabs.length < 2) return;
    const currentName = activeSheetName ?? modelSheetName;
    const currentIndex = Math.max(0, sheetTabs.findIndex((sheet) => sheet.name === currentName));
    const nextIndex = Math.max(0, Math.min(sheetTabs.length - 1, currentIndex + delta));
    if (nextIndex === currentIndex) return;
    if (
      editModeLiveRef.current !== null ||
      formulaBarFocused ||
      crossSheetPointingRef.current
    ) {
      beginCrossSheetPointing();
    }
    selectSpreadsheetSheet(sheetTabs[nextIndex].name);
  };

  const startSpreadsheetCellEdit = (
    cell = selectedCell,
    initialDraft?: string,
    mode: GridEditMode = 'edit'
  ) => {
    const pos = posFromRef(cell);
    if (pos) setSelection(collapseTo(pos));
    const nextValue = initialDraft ?? cellContentFor(cell);
    cellDraftLiveRef.current = nextValue;
    setFormula(nextValue);
    setCellDraft(nextValue);
    editOriginRef.current = { revision: editRevision(), sheetName: modelSheetName, cell, initialValue: nextValue };
    crossSheetPointingRef.current = false;
    setCrossSheetPointing(false);
    setCrossSheetTargetChosen(false);
    crossSheetCaretRef.current = null;
    setEditMode(mode);
  };

  const cancelSpreadsheetCellEdit = () => {
    const origin = editOriginRef.current;
    const currentValue = origin?.initialValue ?? cellContentFor(selectedCell);
    cellDraftLiveRef.current = currentValue;
    setFormula(currentValue);
    setCellDraft(currentValue);
    setEditMode(null);
    const wasCrossSheet = crossSheetPointingRef.current;
    crossSheetPointingRef.current = false;
    setCrossSheetPointing(false);
    setCrossSheetTargetChosen(false);
    crossSheetCaretRef.current = null;
    setPointState(null);
    pointStateLiveRef.current = null;
    editOriginRef.current = null;
    if (wasCrossSheet && origin) {
      skipNextSheetMemorySaveRef.current = true;
      onSheetSelect(origin.sheetName);
      requestAnimationFrame(() => {
        const pos = posFromRef(origin.cell);
        if (!pos) return;
        selectionLiveRef.current = collapseTo(pos);
        setSelection(collapseTo(pos));
        setFormula(origin.initialValue);
        setCellDraft(origin.initialValue);
      });
    }
  };

  const commitSpreadsheetCellEdit = (
    cell = selectedCell,
    value = cellDraft,
    move: GridDirection | null = null
  ): Promise<boolean> => {
    const origin = editOriginRef.current;
    const targetCell = origin?.cell ?? cell;
    const targetSheet = origin?.sheetName ?? modelSheetName;
    const wasCrossSheet = crossSheetPointingRef.current;
    const committedValue = editModeLiveRef.current !== null
      ? cellDraftLiveRef.current
      : value;
    const saved = commitSpreadsheetCellEditAsync(targetCell, committedValue, move === null, targetSheet, origin?.revision ?? editRevision());
    crossSheetPointingRef.current = false;
    setCrossSheetPointing(false);
    setCrossSheetTargetChosen(false);
    crossSheetCaretRef.current = null;
    editOriginRef.current = null;
    const originPos = posFromRef(targetCell);
    const nextSelection =
      move && originPos
        ? collapseTo(movePos(originPos, move, navBounds))
        : originPos
          ? collapseTo(originPos)
          : null;
    if (wasCrossSheet && origin) {
      skipNextSheetMemorySaveRef.current = true;
      onSheetSelect(origin.sheetName);
      requestAnimationFrame(() => {
        // A refusal may already have reopened the editor on the origin.
        if (!nextSelection || editModeLiveRef.current !== null) return;
        const next = nextSelection;
        selectionLiveRef.current = next;
        setSelection(next);
        setSelectionAreas([]);
        setHeaderAxis(null);
        setEditMode(null);
      });
      return saved;
    }
    if (move && nextSelection) applySelection(nextSelection);
    return saved;
  };

  /** An editor may disappear only because point mode switched sheets. That
   * blur transfers the draft to the persistent formula bar; it must never
   * commit the partial formula as an edit. */
  const commitSpreadsheetCellEditOnBlur = (
    cell = selectedCell,
    value = cellDraft
  ) => {
    if (suppressNextEditorBlurCommitRef.current) {
      suppressNextEditorBlurCommitRef.current = false;
      return;
    }
    if (crossSheetPointingRef.current) return;
    void commitSpreadsheetCellEdit(cell, value, null);
  };

  /** Store a half-typed entry and wait for the edits already sent, so that a
   *  save holds everything on screen. False when an entry was refused. */
  const finishEdits = async (): Promise<boolean> => {
    const typing = editModeLiveRef.current !== null
      || crossSheetPointingRef.current
      || editOriginRef.current !== null;
    const stored = typing
      ? await commitSpreadsheetCellEdit(selectedCell, cellDraftLiveRef.current)
      : true;
    await workbook?.settled();
    return stored;
  };
  const finishEditsRef = useRef(finishEdits);
  finishEditsRef.current = finishEdits;
  useEffect(
    () => (modelId ? registerPendingEdits(modelId, () => finishEditsRef.current()) : undefined),
    [modelId]
  );

  const toggleCellEditMode = () => {
    setEditMode((mode) => (mode === 'enter' ? 'edit' : mode === 'edit' ? 'enter' : mode));
  };

  /** `syncBar` false = a commit-and-move already synced the formula bar to the new anchor. */
  const commitSpreadsheetCellEditAsync = async (
    cell = selectedCell,
    value = cellDraft,
    syncBar = true,
    targetSheet = editOriginRef.current?.sheetName ?? modelSheetName,
    expectedRevision = editOriginRef.current?.revision ?? editRevision()
  ): Promise<boolean> => {
    if (modelActive) {
      return commitModelCellEdit(cell, value, syncBar, targetSheet, expectedRevision);
    }
    // Unclosed formula drafts auto-close on commit ("=SUM(B3" -> "=SUM(B3)"),
    // as in Excel — an unbalanced formula would evaluate to #ERROR!.
    const trimmedValue = autoCloseFormula(value.trim());
    const formulaValue = trimmedValue.startsWith('=') ? trimmedValue : null;
    // Legacy import-preview path only (no live model bound). IronCalc is the
    // sole calculation authority, so an unbound preview stores the formula
    // text rather than evaluating it through a second engine.
    const displayValue = formulaValue ?? value;
    if (syncBar) {
      setFormula(formulaValue ?? displayValue);
      setCellDraft(formulaValue ?? displayValue);
    }
    setEditMode(null);
    const importModel = updateImportedSpreadsheetCell(
      session.importModel,
      targetSheet,
      cell,
      displayValue,
      formulaValue
    );
    if (importModel) onCellCommit({ cell, sheetName: targetSheet, formula: formulaValue, importModel });
    return true;
  };

  /** Apply an op batch to the linked model as the user; errors surface as toasts.
   *  `pendingCells` gives bulk actions (fill/repeat) the same visible per-cell
   *  progress marker as direct entry while the native batch is in flight. */
  const applyModelOperations = async (
    operations: SpreadsheetOperation[],
    pendingCells: string[] = [],
    expectedRevision = editRevision()
  ): Promise<boolean> => {
    if (!modelId) return false;
    updatePendingModelOps(1);
    const pendingMarkers = pendingCells.flatMap((cellRef) => {
      const position = posFromRef(cellRef);
      if (!position) return [];
      const previous = modelGrid.cellAt(position.row, position.col + 1);
      return [
        modelGrid.optimisticCellUpdate(position.row, position.col + 1, {
          v: previous?.v ?? '',
          ...previous,
          pending: true,
        }),
      ];
    });
    let applied = false;
    const started = performance.now();
    try {
      const response = await workbook!.apply(operations, 'user', expectedRevision);
      const applyMs = performance.now() - started;
      if (Array.isArray(response.sheetNames)) {
        modelGrid.applyAuthoritativeSheetState(
          response.sheetNames,
          response.sheetTabColors ?? [],
          response.sequence,
          response.sheetFreezePanes
        );
      }
      applied = true;
      recordToPaint('sheet', { interaction: 'edit', started, stages: { applyMs } });
      return true;
    } catch (error) {
      showError(spreadsheetEditError(error), 'Spreadsheet edit failed');
      return false;
    } finally {
      for (const marker of pendingMarkers) {
        if (applied) marker.settle();
        else marker.rollback();
      }
      updatePendingModelOps(-1);
    }
  };

  /** Freeze the sheet's first rows and columns, or unfreeze it (0, 0), as an
   *  edit of the workbook, so the setting is saved, undoable and in the file. */
  const freezePanes = async (rows: number, columns: number) => {
    if (rows === frozenRows && columns === frozenColumns) return;
    const sheetName = modelSheetName;
    const shown = { rows, columns };
    setPaneOverrides((current) => ({ ...current, [sheetName]: shown }));
    if (!modelActive) return;
    await applyModelOperations([
      { type: 'set_freeze_panes', sheet_name: sheetName, rows, columns },
    ]);
    setPaneOverrides((current) => {
      if (current[sheetName] !== shown) return current;
      const next = { ...current };
      delete next[sheetName];
      return next;
    });
  };

  /** Arm the repeat register with the action that just applied (see the
   *  lastActionRef comment for the rules). */
  const armRepeat = (template: RepeatTemplate) => {
    if (modelId) lastActionRef.current = { modelId, template };
  };

  const disarmRepeat = () => {
    lastActionRef.current = null;
  };

  const addSpreadsheetSheet = async (insertBeforeActive = false) => {
    if (
      !modelId ||
      addingSheet ||
      pendingSheetSelectionName ||
      pendingModelOpsRef.current > 0 ||
      editModeLiveRef.current !== null ||
      formulaBarFocused ||
      crossSheetPointingRef.current
    ) {
      return;
    }
    // Excel parity: Shift+F11 inserts BEFORE the active sheet; the tab
    // bar's "+" appends (Windows round 3 finding #4).
    const activeIndex = insertBeforeActive
      ? sheetTabs.findIndex((sheet) => sheet.name === activeSheetName)
      : -1;
    setAddingSheet(true);
    updatePendingModelOps(1);
    try {
      // Allocate SheetN from the canonical live workbook while applying the
      // insert. A session import snapshot may predate an earlier successful
      // insert and is deliberately not allowed to mint the name.
      const response = await workbook!.addSheet(activeIndex >= 0 ? activeIndex : undefined, editRevision());
      setPendingSheetSelectionName(response.sheetName);
      modelGrid.applyAuthoritativeSheetState(
        response.apply.sheetNames,
        response.apply.sheetTabColors ?? [],
        response.apply.sequence
      );
      disarmRepeat();
      onSheetSelect(response.sheetName);
    } catch (error) {
      setPendingSheetSelectionName(null);
      showError(
        error instanceof Error ? error : new Error(String(error)),
        'Spreadsheet edit failed'
      );
    } finally {
      updatePendingModelOps(-1);
      setAddingSheet(false);
    }
  };

  const renameSpreadsheetSheet = async (
    previousName: string,
    requestedName: string
  ): Promise<boolean> => {
    const name = requestedName.trim();
    if (!modelId || !name) return false;
    if (name === previousName) return true;
    if (
      pendingSheetSelectionName ||
      pendingModelOpsRef.current > 0 ||
      editModeLiveRef.current !== null ||
      formulaBarFocused ||
      crossSheetPointingRef.current
    ) {
      return false;
    }
    // The live sheet-list event is authoritative. Reserve the renamed name
    // before applying so the missing-active-sheet guard cannot bounce to
    // Sheet1 between the old name disappearing and the new name arriving.
    setPendingSheetSelectionName(name);
    const applied = await applyModelOperations([
      { type: 'rename_sheet', old: previousName, new: name },
    ]);
    if (applied) {
      disarmRepeat();
      if (previousName === (activeSheetName ?? modelSheetName)) {
        sheetSelectionMemoryRef.current.set(previousName, {
          selection: selectionLiveRef.current,
          selectionAreas: selectionAreasLiveRef.current,
          headerAxis: headerAxisLiveRef.current,
        });
      }
      const remembered = sheetSelectionMemoryRef.current.get(previousName);
      if (remembered) {
        sheetSelectionMemoryRef.current.delete(previousName);
        sheetSelectionMemoryRef.current.set(name, remembered);
      }
      const viewport = sheetViewportMemoryRef.current.get(previousName);
      if (viewport) {
        sheetViewportMemoryRef.current.delete(previousName);
        sheetViewportMemoryRef.current.set(name, viewport);
      }
      onSheetSelect(name);
    } else {
      setPendingSheetSelectionName(null);
    }
    return applied;
  };

  const deleteSpreadsheetSheet = async (sheetName: string): Promise<boolean> => {
    if (
      !modelId ||
      sheetTabs.length <= 1 ||
      pendingSheetSelectionName ||
      pendingModelOpsRef.current > 0 ||
      editModeLiveRef.current !== null ||
      formulaBarFocused ||
      crossSheetPointingRef.current
    ) {
      return false;
    }
    const deletingIndex = sheetTabs.findIndex((sheet) => sheet.name === sheetName);
    if (deletingIndex < 0) return false;
    const fallback =
      sheetTabs[deletingIndex + 1]?.name
      ?? sheetTabs[deletingIndex - 1]?.name
      ?? sheetTabs[0]?.name;
    const applied = await applyModelOperations([{ type: 'delete_sheet', name: sheetName }]);
    if (applied) {
      disarmRepeat();
      sheetSelectionMemoryRef.current.delete(sheetName);
      sheetViewportMemoryRef.current.delete(sheetName);
      if (sheetName === (activeSheetName ?? modelSheetName) && fallback) {
        onSheetSelect(fallback);
      }
    }
    return applied;
  };

  const moveOrCopySpreadsheetSheet = async (
    sheetName: string,
    targetModelId: string,
    targetIndex: number,
    copy: boolean
  ): Promise<boolean> => {
    if (
      !modelId ||
      pendingSheetSelectionName ||
      pendingModelOpsRef.current > 0 ||
      editModeLiveRef.current !== null ||
      formulaBarFocused ||
      crossSheetPointingRef.current
    ) {
      return false;
    }
    if (targetModelId !== modelId) {
      updatePendingModelOps(1);
      try {
        const response = await workbook!.transferSheet({
          sourceRevision: editRevision(),
          targetModelId,
          sourceSheetName: sheetName,
          targetIndex: targetIndex < 0 ? null : targetIndex,
          moveSource: !copy,
        });
        setSheetTransferTargets((current) =>
          current.map((target) =>
            target.modelId === targetModelId
              ? { ...target, sheetNames: response.target.sheetNames }
              : target
          )
        );
        if (response.source && Array.isArray(response.source.sheetNames)) {
          modelGrid.applyAuthoritativeSheetState(
            response.source.sheetNames,
            response.source.sheetTabColors ?? [],
            response.source.sequence
          );
          if (!copy && sheetName === (activeSheetName ?? modelSheetName)) {
            const next = response.source.sheetNames[0];
            if (next) onSheetSelect(next);
          }
        }
        disarmRepeat();
        return true;
      } catch (error) {
        showError(
          error instanceof Error ? error : new Error(String(error)),
          'Sheet transfer failed'
        );
        return false;
      } finally {
        updatePendingModelOps(-1);
      }
    }
    const operation: SpreadsheetOperation = copy
      ? {
          type: 'copy_sheet',
          source: sheetName,
          name: nextSpreadsheetSheetCopyName(sheetName, sheetTabs),
          index: targetIndex,
        }
      : { type: 'move_sheet', name: sheetName, index: targetIndex };
    const applied = await applyModelOperations([operation]);
    if (applied) {
      disarmRepeat();
      if (operation.type === 'copy_sheet') onSheetSelect(operation.name);
    }
    return applied;
  };

  const setSpreadsheetSheetTabColor = async (
    sheetName: string,
    color: string | null
  ): Promise<boolean> => {
    const applied = await applyModelOperations([
      { type: 'set_sheet_tab_color', name: sheetName, color },
    ]);
    if (applied) disarmRepeat();
    return applied;
  };

  /** Card menu "Delete": the same user apply path as cell edits, so the
   *  chart op lands in the ledger and undo restores the chart. No v1
   *  repeat template for chart ops — a successful delete disarms repeat. */
  const deleteChart = (chartId: string) => {
    void applyModelOperations([{ type: 'delete_chart', chart_id: chartId }]).then((applied) => {
      if (applied) disarmRepeat();
    });
  };

  /** Cell context-menu Clear. Every selected sparkline is one ledger batch,
   *  so one Undo restores the whole selection. */
  const clearSparklines = async (chartIds: string[]) => {
    if (chartIds.length === 0) return;
    const applied = await applyModelOperations(
      chartIds.map((chartId) => ({ type: 'delete_chart' as const, chart_id: chartId }))
    );
    if (applied) disarmRepeat();
  };

  const closeSparklineDialog = () => {
    if (sparklineDialogBusy) return;
    setSparklineDialog(null);
    setSparklineDialogError(null);
    focusActiveCell();
  };

  /** Insert owns only selection defaults; range validation and row/column
   *  expansion live in the authoring module shared with tests. */
  const openCreateSparklineDialog = () => {
    if (!modelActive || !modelId) return;
    if (selectionAreas.length > 0) {
      showInfo('Choose one contiguous data range for sparklines.');
      return;
    }
    const rect = headerAxis
      ? intersectRect(selectionRect(selection), occupiedExtentsRect())
      : selectionRect(selection);
    if (!rect) {
      showInfo('Choose a data range for sparklines.');
      return;
    }
    setSparklineDialogError(null);
    setSparklineDialog({
      mode: 'create',
      initialValue: {
        dataRange: selectionLabel(rectSelection(rect)),
        locationRange: defaultSparklineLocation(rect),
        ...DEFAULT_SPARKLINE_OPTIONS,
      },
    });
  };

  const openSparklineEditor = (chart: SpreadsheetChartState) => {
    setSparklineDialogError(null);
    setSparklineDialog({
      mode: 'edit',
      chartId: chart.id,
      initialValue: sparklineDialogValueForChart(chart),
    });
  };

  /**
   * Create/edit commit. The dialog may describe a group, but the durable
   * model remains a flat set of independently replaceable cell objects.
   * Applying all operations together makes the group one undo step without
   * inventing a second grouping abstraction.
   */
  const applySparklineDialog = async (value: SparklineDialogValue) => {
    const current = sparklineDialog;
    if (!current || !modelId) return;
    const sheetNames = modelGrid.sheetNames ?? sheetTabs.map((sheet) => sheet.name);
    const resolved = sparklinePlacements(
      value.dataRange,
      value.locationRange,
      modelSheetName,
      sheetNames
    );
    if (!resolved.ok) {
      setSparklineDialogError(resolved.error);
      return;
    }
    if (current.mode === 'edit' && resolved.placements.length !== 1) {
      setSparklineDialogError('Editing one sparkline requires one destination cell.');
      return;
    }

    const positions = resolved.placements
      .map((placement) => posFromRef(placement.anchorCell))
      .filter((position): position is GridPos => position !== null);
    if (positions.length !== resolved.placements.length) {
      setSparklineDialogError('The location range contains an invalid cell.');
      return;
    }
    const locationRect: GridRect = {
      minRow: Math.min(...positions.map((position) => position.row)),
      maxRow: Math.max(...positions.map((position) => position.row)),
      minCol: Math.min(...positions.map((position) => position.col)),
      maxCol: Math.max(...positions.map((position) => position.col)),
    };
    setSparklineDialogBusy(true);
    setSparklineDialogError(null);
    try {
      const loaded = await modelGrid.loadRect(
        locationRect.minRow,
        locationRect.maxRow,
        locationRect.minCol + 1,
        locationRect.maxCol + 1
      );
      if (!loaded) {
        setSparklineDialogError('The destination cells could not be loaded.');
        return;
      }
      const editingChart = current.chartId
        ? activeSheetCharts.find((chart) => chart.id === current.chartId)
        : undefined;
      const existingAnchors = new Map(
        activeSheetCharts
          .filter(
            (chart) => chart.spec.placement === 'cell' && chart.id !== editingChart?.id
          )
          .map((chart) => [
            normalizeCellRef(chart.anchorCell.replace(/\$/g, '')),
            chart.id,
          ])
      );
      for (const placement of resolved.placements) {
        const anchor = normalizeCellRef(placement.anchorCell);
        if (existingAnchors.has(anchor)) {
          setSparklineDialogError(`${anchor} already contains a sparkline.`);
          return;
        }
        const isCurrentAnchor =
          editingChart &&
          normalizeCellRef(editingChart.anchorCell.replace(/\$/g, '')) === anchor;
        if (!isCurrentAnchor && cellContentFor(anchor) !== '') {
          setSparklineDialogError(`${anchor} is not blank. Choose an empty destination cell.`);
          return;
        }
      }

      const options = {
        kind: value.kind,
        color: value.color,
        markers: value.kind === 'line' && value.markers,
        highPoint: value.highPoint,
        lowPoint: value.lowPoint,
        firstPoint: value.firstPoint,
        lastPoint: value.lastPoint,
        negativePoints: value.negativePoints,
        axis: value.axis,
      };
      const operations: SpreadsheetOperation[] = current.mode === 'edit' && current.chartId
        ? [{
            type: 'update_chart',
            chart_id: current.chartId,
            anchor_cell: resolved.placements[0].anchorCell,
            spec: sparklineSpec(resolved.placements[0].values, options),
          }]
        : resolved.placements.map((placement) => ({
            type: 'add_chart',
            sheet_name: modelSheetName,
            anchor_cell: placement.anchorCell,
            spec: sparklineSpec(placement.values, options),
          }));
      const applied = await applyModelOperations(operations);
      if (!applied) return;
      disarmRepeat();
      setSparklineDialog(null);
      focusActiveCell();
    } finally {
      setSparklineDialogBusy(false);
    }
  };

  /** Dragging a selected chart snaps its top-left corner to a cell and
   *  records one update_chart operation, so move is durable and undoable. */
  const moveChart = async (chartId: string, anchorCell: string): Promise<boolean> => {
    const chart = modelCharts.charts.find((entry) => entry.id === chartId);
    if (
      !chart ||
      normalizeCellRef(chart.anchorCell.replace(/\$/g, '')) === normalizeCellRef(anchorCell)
    ) {
      return true;
    }
    const applied = await applyModelOperations([
      { type: 'update_chart', chart_id: chartId, anchor_cell: anchorCell },
    ]);
    if (applied) disarmRepeat();
    return applied;
  };

  /** Corner resize commits chart geometry as one durable, undoable op. */
  const resizeChart = async (
    chartId: string,
    anchorCell: string,
    width: number,
    height: number
  ): Promise<boolean> => {
    const chart = modelCharts.charts.find((entry) => entry.id === chartId);
    if (!chart) return false;
    const nextWidth = Math.round(width);
    const nextHeight = Math.round(height);
    const anchorChanged =
      normalizeCellRef(chart.anchorCell.replace(/\$/g, '')) !== normalizeCellRef(anchorCell);
    if (!anchorChanged && chart.widthPx === nextWidth && chart.heightPx === nextHeight) return true;
    const applied = await applyModelOperations([{
      type: 'update_chart',
      chart_id: chartId,
      ...(anchorChanged ? { anchor_cell: anchorCell } : {}),
      width: nextWidth,
      height: nextHeight,
    }]);
    if (applied) disarmRepeat();
    return applied;
  };

  // Chart edit panel (Track E authoring): opened from a card's overflow
  // menu, anchored beside the card. Viewport coordinates, like the other
  // grid popovers; the chart itself is read fresh from the charts hook so
  // an agent update while the panel is open never applies a stale base.
  const [chartEdit, setChartEdit] = useState<{ chartId: string; x: number; y: number } | null>(
    null
  );
  const chartBeingEdited = chartEdit
    ? modelCharts.charts.find((chart) => chart.id === chartEdit.chartId) ?? null
    : null;

  const closeChartEdit = () => {
    setChartEdit(null);
    focusActiveCell();
  };

  // If the chart disappeared under the panel (agent delete, undo), close it
  // through the same path as a user dismiss — otherwise the popover
  // keyboard guard would stay latched with nothing visible to dismiss it,
  // and focus (dead inside the removed panel) would never return to the
  // grid until a click.
  useEffect(() => {
    if (chartEdit && !chartBeingEdited) closeChartEdit();
    // closeChartEdit is recreated per render; the condition gates the work.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [chartEdit, chartBeingEdited]);

  /** Edit-panel Apply: ONE whole-spec update_chart (the op contract has no
   *  deep merge) through the user apply path — one ledger event, one undo.
   *  Like delete, chart ops carry no v1 repeat template: success disarms. */
  const applyChartSpecEdit = async (chartId: string, spec: SpreadsheetChartSpec) => {
    const applied = await applyModelOperations([
      { type: 'update_chart', chart_id: chartId, spec },
    ]);
    if (!applied) return;
    disarmRepeat();
    closeChartEdit();
  };

  /**
   * Toolbar "Insert chart": infer a spec from the selection (Excel's simple
   * cases — lib/chartAuthoring.ts) and add_chart it anchored right of the
   * selection, past any card rects already there (pixel-aware — cards span
   * several columns), default size and kind. Header selections clamp
   * to the occupied extents like the style actions; the rect must be fully
   * loaded before inference — `cellAt` reads undefined for unfetched blocks,
   * which would classify occupied cells as blanks. One press in flight at a
   * time so a double-click cannot insert two charts.
   */
  const insertChartInFlightRef = useRef(false);

  const toggleSelectionFilter = async () => {
    if (filterState) {
      setFilterState(null);
      return;
    }
    const rect = selectionRect(selection);
    const column = Math.min(rect.maxCol, Math.max(rect.minCol, selection.anchor.col));
    const loaded = await modelGrid.loadRect(rect.minRow, rect.maxRow, column + 1, column + 1);
    if (!loaded) {
      showError(new Error('The selected filter column could not be fully loaded.'), 'Filter cancelled');
      return;
    }
    setFilterState({ column, minRow: rect.minRow, maxRow: rect.maxRow });
  };

  /** Sort the selected rows by the active column as one undoable content +
   * style batch. The UI command stays thin; the durable operation vocabulary
   * is the same set_cells/set_cell_styles interface agents and SDK callers
   * already use. */
  const sortSelection = async (direction: 'ascending' | 'descending') => {
    if (!modelActive || !modelId) return;
    const rect = selectionRect(selection);
    if (rect.maxRow <= rect.minRow) {
      showInfo('Select at least two rows to sort.');
      return;
    }
    const cellCount = (rect.maxRow - rect.minRow + 1) * (rect.maxCol - rect.minCol + 1);
    if (cellCount > STYLE_BATCH_CELL_LIMIT) {
      showInfo(`Sort a range of at most ${STYLE_BATCH_CELL_LIMIT.toLocaleString()} cells.`);
      return;
    }
    const loaded = await modelGrid.loadRect(
      rect.minRow,
      rect.maxRow,
      rect.minCol + 1,
      rect.maxCol + 1
    );
    if (!loaded) {
      showError(new Error('The selected range could not be fully loaded.'), 'Sort cancelled');
      return;
    }
    let rawRows = new Map<string, FormatCycleRow>();
    try {
      const result = await workbook!.query(
        formatCycleQuery(
          modelSheetName,
          rect.minRow,
          rect.maxRow,
          rect.minCol + 1,
          rect.maxCol + 1
        )
      );
      if (!result.truncated) {
        rawRows = new Map(parseFormatCycleRows(result.rows).map((row) => [row.cellRef, row]));
      }
    } catch {
      // Display values remain an honest fallback when the exact-value read fails.
    }
    const sourceRows = Array.from(
      { length: rect.maxRow - rect.minRow + 1 },
      (_, offset) => rect.minRow + offset
    );
    const sortColumn = Math.min(rect.maxCol, Math.max(rect.minCol, selection.anchor.col));
    const keyFor = (row: number) => modelGrid.cellAt(row, sortColumn + 1)?.v ?? '';
    const comparable = (value: string) => {
      const numeric = Number(value.trim().replace(/[$,%\s]/g, '').replace(/^\((.*)\)$/, '-$1'));
      if (value.trim() !== '' && Number.isFinite(numeric)) return { kind: 0, value: numeric };
      const timestamp = Date.parse(value);
      if (value.trim() !== '' && Number.isFinite(timestamp)) return { kind: 1, value: timestamp };
      return { kind: 2, value: value.toLocaleLowerCase() };
    };
    sourceRows.sort((left, right) => {
      const a = comparable(keyFor(left));
      const b = comparable(keyFor(right));
      const compared = a.kind - b.kind || (a.value < b.value ? -1 : a.value > b.value ? 1 : 0);
      return direction === 'ascending' ? compared : -compared;
    });

    const content: SpreadsheetCellEdit[] = [];
    const styles: import('@/lib/ipc/spreadsheet').SpreadsheetCellStyleEdit[] = [];
    sourceRows.forEach((sourceRow, targetOffset) => {
      const targetRow = rect.minRow + targetOffset;
      for (let col = rect.minCol; col <= rect.maxCol; col += 1) {
        const sourceRef = refFromPos({ row: sourceRow, col });
        const targetRef = refFromPos({ row: targetRow, col });
        const source = modelGrid.cellAt(sourceRow, col + 1);
        const raw = rawRows.get(sourceRef);
        const edit: SpreadsheetCellEdit = { cell_ref: targetRef };
        const movedFormula = raw?.formula?.trim() ? raw.formula : source?.f;
        if (movedFormula) {
          // A sort MOVES a row, so relative references must travel with it,
          // exactly as they do on paste (gridClipboard) and fill (gridFill).
          // Writing the formula text verbatim leaves every relative row
          // reference pointing at whichever row the formula landed on.
          edit.formula = rewriteFormulaReferences(movedFormula, targetRow - sourceRow, 0);
        } else {
          const exact = parseFillRawValue(raw?.valueJson ?? null);
          if (exact !== undefined) edit.value = rawEntryValue(exact, raw?.t ?? source?.t);
          else if (source?.v) edit.value = source.t ? rawEntryValue(source.v, source.t) : source.v;
        }
        // A sort replaces destination content and formatting. Omitting a
        // General source format retains the destination's old format. Prefer
        // the exact SQL receipt; windowed cells may omit format metadata.
        edit.number_format = { code: raw ? raw.numberFormat ?? 'General' : source?.nf ?? 'General' };
        content.push(edit);
        const st = source?.st;
        styles.push({
          cell: targetRef,
          font_color: st?.fc ?? null,
          bold: st?.b ?? null,
          italic: st?.i ?? null,
          underline: st?.u ?? null,
          fill_color: st?.bg ?? null,
          align: st?.al ? { h: st.al.h ?? null, v: st.al.v ?? null } : null,
          border: null,
        });
        for (const [edge, border] of Object.entries(st?.bd ?? {})) {
          if (!border) continue;
          styles.push({
            cell: targetRef,
            border: {
              edges: edge === 't' ? 'top' : edge === 'b' ? 'bottom' : edge === 'l' ? 'left' : 'right',
              style: border.s,
              color: border.c,
            },
          });
        }
      }
    });
    const applied = await applyModelOperations([
      { type: 'set_cells', sheet_name: modelSheetName, cells: content },
      { type: 'set_cell_styles', sheet_name: modelSheetName, styles },
    ]);
    if (applied) disarmRepeat();
  };

  const insertChartFromSelection = async (
    requestedKind: SpreadsheetChartKind = 'column'
  ) => {
    if (!modelActive || !modelId || insertChartInFlightRef.current) return;
    const target = headerAxis
      ? [intersectRect(selectionRect(selection), occupiedExtentsRect())].filter(
          (rect): rect is GridRect => rect !== null
        )
      : [...selectionAreas, selection].map(selectionRect);
    if (target.length === 0) return;
    if (target.some(
      (rect) =>
        rect.maxRow - rect.minRow + 1 > CHART_SOURCE_MAX_ROWS ||
        rect.maxCol - rect.minCol + 1 > CHART_SOURCE_MAX_COLS
    )) {
      showError(
        new Error(
          `Chart data can span at most ${CHART_SOURCE_MAX_ROWS} rows and ${CHART_SOURCE_MAX_COLS} columns.`
        ),
        'Insert chart cancelled'
      );
      return;
    }
    insertChartInFlightRef.current = true;
    try {
      const loaded = await Promise.all(
        target.map((rect) =>
          modelGrid.loadRect(rect.minRow, rect.maxRow, rect.minCol + 1, rect.maxCol + 1)
        )
      );
      if (loaded.some((complete) => !complete)) {
        showError(
          new Error('The selected range could not be fully loaded.'),
          'Insert chart cancelled'
        );
        return;
      }
      const cellAt = (row: number, col: number) => {
        const data = modelCellAt(row, col + 1);
        return data ? { v: data.v, ...(data.t ? { t: data.t } : {}) } : undefined;
      };
      const inference =
        target.length > 1
          ? inferChartSpecFromAreas(modelSheetName, target, cellAt)
          : inferChartSpecFromSelection(modelSheetName, target[0], cellAt);
      if (!inference.ok) {
        showInfo(
          inference.reason === 'too-many-series'
            ? `The selection would chart more than ${CHART_MAX_INFERRED_SERIES} series. Select a smaller range.`
            : inference.reason === 'incompatible-areas'
              ? 'For a non-contiguous chart, select aligned single columns or single rows.'
            : 'Select a range with numeric data to insert a chart.'
        );
        return;
      }
      const anchorTarget = unionRects(target);
      if (!anchorTarget) return;
      const anchor = chartAnchorForSelection(
        anchorTarget,
        activeSheetCharts.filter((chart) => chart.spec.placement !== 'cell'),
        {
          columnWidth: (col) => modelGrid.columnWidth(col + 1) ?? MODEL_COL_WIDTH,
          rowHeight: (row) => modelGrid.rowHeight(row) ?? MODEL_ROW_HEIGHT,
        }
      );
      const spec: SpreadsheetChartSpec = {
        ...inference.spec,
        kind: requestedKind,
      };
      const applied = await applyModelOperations([
        {
          type: 'add_chart',
          sheet_name: modelSheetName,
          anchor_cell: anchor,
          spec,
        },
      ]);
      if (applied) disarmRepeat();
    } finally {
      insertChartInFlightRef.current = false;
    }
  };

  // Cell commit through the op ledger. The engine recalculates and the
  // cells_updated event patches the window cache; the workbench session event
  // append (chat transcript) keeps the same payload as the legacy path.
  const commitModelCellEdit = async (
    cell: string,
    value: string,
    syncBar = true,
    targetSheet = modelSheetName,
    expectedRevision = editRevision()
  ): Promise<boolean> => {
    const normalized = normalizeCellRef(cell);
    // Callers clear the origin once this returns its promise; keep the
    // content Escape restores in case the editor has to reopen.
    const initialValue = editOriginRef.current?.initialValue ?? cellContentFor(normalized);
    // Unclosed formula drafts auto-close on commit ("=SUM(B3" -> "=SUM(B3)"),
    // as in Excel — an unbalanced formula would evaluate to #ERROR!.
    const trimmed = autoCloseFormula(value.trim());
    const formulaValue = trimmed.startsWith('=') ? trimmed : null;
    // No-op commits (formula-bar blur without changes) must not append
    // ledger events or grow the undo stack.
    if (
      targetSheet === modelSheetName &&
      (formulaValue ?? value) === cellContentFor(normalized)
    ) {
      setEditMode(null);
      return true;
    }
    setClipboard(null); // any edit drops the cut/copy marquee (Excel)
    const edit: SpreadsheetCellEdit = { cell_ref: normalized };
    if (formulaValue) {
      edit.formula = formulaValue;
    } else if (trimmed !== '') {
      // Excel percent-entry semantics: typing a bare number into a
      // percent-formatted cell enters it AS a percent — 3 means 3%, not
      // 300%. A trailing '%' means the same thing in any cell.
      const entryPos = posFromRef(normalized);
      const entryCell = entryPos && targetSheet === modelSheetName
        ? modelGrid.cellAt(entryPos.row, entryPos.col + 1)
        : undefined;
      const percentFormatted = Boolean(entryCell?.nf?.includes('%'));
      const percentTyped = /^-?[\d,]*\.?\d+\s*%$/.test(trimmed);
      const bareNumber = /^-?[\d,]*\.?\d+$/.test(trimmed)
        ? Number(trimmed.replace(/,/g, ''))
        : null;
      if (percentTyped) {
        const numeric = Number(trimmed.replace(/[%,\s]/g, ''));
        edit.value = Number.isFinite(numeric) ? numeric / 100 : value;
      } else if (percentFormatted && bareNumber !== null && Number.isFinite(bareNumber)) {
        edit.value = bareNumber / 100;
      } else {
        edit.value = value;
      }
    }
    // Both omitted -> the op clears the cell.
    if (syncBar) {
      setFormula(formulaValue ?? value);
      setCellDraft(formulaValue ?? value);
    }
    setEditMode(null);
    // Grow the virtual extents the moment an edit commits beyond them — no
    // waiting for the cells_updated round trip.
    const committedPos = posFromRef(normalized);
    if (committedPos) {
      setExtentRows((rows) => Math.max(rows, committedPos.row + MODEL_EXTRA_ROWS));
      setExtentCols((cols) => Math.max(cols, committedPos.col + 1 + MODEL_EXTRA_COLS));
    }
    // A large workbook can need a few seconds to recalculate and project.
    // Patch the visible cache immediately so a successful Enter never looks
    // like it erased the draft. The ledger event replaces this provisional
    // state; a failed command rolls it back iff no newer event/edit won.
    const targetIsVisible = targetSheet === modelSheetName;
    const previousVisibleCell = committedPos && targetIsVisible
      ? modelGrid.cellAt(committedPos.row, committedPos.col + 1)
      : undefined;
    const optimisticEdit = committedPos && targetIsVisible
      ? modelGrid.optimisticCellUpdate(committedPos.row, committedPos.col + 1, {
          ...previousVisibleCell,
          v: formulaValue ? (previousVisibleCell?.v || '…') : value,
          f: formulaValue ?? undefined,
          pending: true,
        })
      : { rollback: () => undefined, settle: () => undefined };
    const applied = await applyModelOperations([
      { type: 'set_cells', sheet_name: targetSheet, cells: [edit] },
    ], [], expectedRevision);
    if (!applied) {
      optimisticEdit.rollback();
      const text = formulaValue ?? value;
      const shown = shownSheetRef.current;
      const workbookShown = gridRegionRef.current !== null && shown.workbookViewKey === workbookViewKey;
      // The user may be on another sheet, in another workbook or typing
      // another entry by now. Reopening this one would write it there, so
      // leave the grid alone and name what was lost. A warning, because
      // showError swaps text that reads like a known failure ("file").
      if (
        !workbookShown ||
        shown.sheetName !== targetSheet ||
        editModeLiveRef.current !== null ||
        editOriginRef.current !== null ||
        crossSheetPointingRef.current
      ) {
        const place = `${normalized} on ${targetSheet}${workbookShown ? '' : ` of ${session.title}`}`;
        showWarning('Entry not saved', `"${text}" was not saved in ${place}. Enter it again.`, { duration: 6000 });
        return false;
      }
      // Reopen the editor on the failed cell (selection may have moved on).
      if (committedPos) setSelection(collapseTo(committedPos));
      setFormula(text);
      setCellDraft(text);
      // No revision: the retry is based on what the grid shows when it is
      // entered, since the one this entry was drafted on was refused.
      editOriginRef.current = { revision: null, sheetName: targetSheet, cell: normalized, initialValue };
      setEditMode('edit');
      return false;
    }
    optimisticEdit.settle();
    // Arm repeat (Cmd+Y) with the committed content: it replays into the
    // active cell, relative formula refs rewritten by (active - origin).
    armRepeat({
      kind: 'set_content',
      content: formulaValue ?? (trimmed !== '' ? value : ''),
      origin: normalized,
    });
    const currentImportModel = session.importModel;
    if (!currentImportModel) return true;
    const importModel =
      updateImportedSpreadsheetCell(currentImportModel, targetSheet, normalized, value, formulaValue) ??
      currentImportModel;
    onCellCommit({ cell: normalized, sheetName: targetSheet, formula: formulaValue, importModel });
    return true;
  };

  // Copy/cut the selected RANGE: TSV to the system clipboard (best effort)
  // plus a formula-preserving internal buffer. Excel semantics: cut only
  // MARKS the source (marquee) — the source clears ride in the paste batch.
  // The rect must be fully loaded before capture: the window cache reads
  // undefined for unfetched blocks, which would snapshot as blanks and turn
  // a cut-paste into silent data loss. The window cache carries only
  // formatted displays (re-entering "10%" for 0.1049 on paste would destroy
  // precision), so raw values come from the same read-only projection query
  // the fill/format paths use, merged AFTER the synchronous snapshot — a
  // failed or truncated read degrades to display-string re-entry.
  //
  // Latest capture wins: two quick chords overlap on the awaited reads and
  // can resolve out of order — a stale first capture must never commit
  // (worst case a stale CUT overwrites the newer buffer AND the OS
  // clipboard, so the next paste moves the wrong range). Same ref
  // discipline as formatCycleInFlightRef, but a generation counter because
  // captures may overlap; only the newest one may commit.
  // The signed Mac webview cannot reliably read plain text through the
  // Clipboard API. Use the native pasteboard for explicit clipboard actions.
  const macPasteboard = macSpreadsheetClipboard.available();
  // After switching apps we cannot assume our Cut still owns the pasteboard.
  // Disarm the move rather than silently clearing cells on an external paste.
  useEffect(() => {
    const cancelCutOnBlur = () => {
      if (clipboardCaptureKindRef.current === 'cut' || clipboardLiveRef.current?.kind === 'cut') {
        cancelClipboardOperation();
      }
    };
    window.addEventListener('blur', cancelCutOnBlur);
    return () => window.removeEventListener('blur', cancelCutOnBlur);
  }, [cancelClipboardOperation]);
  const copySelection = (kind: 'copy' | 'cut'): Promise<void> => {
    const generation = ++copyCaptureGenerationRef.current;
    clipboardCaptureKindRef.current = kind;
    const stale = () => generation !== copyCaptureGenerationRef.current;
    const rect = selectionRect(selection);
    const run = (async () => {
      // Take the baseline at the user's gesture, before loading a range.
      // A copy in another application during that read must not be overwritten.
      const baseline = macPasteboard
        ? await macSpreadsheetClipboard.generation().catch(() => null)
        : null;
      if (stale()) return;
      if (modelActive) {
      const loaded = await modelGrid.loadRect(rect.minRow, rect.maxRow, rect.minCol + 1, rect.maxCol + 1);
      if (stale()) return;
      if (!loaded) {
        showError(
          new Error('The selected range could not be fully loaded.'),
          kind === 'cut' ? 'Cut cancelled' : 'Copy cancelled'
        );
        return;
      }
      }
      let buffer = captureClipboard(kind, rect, modelSheetName, (row, col) =>
        modelCellAt(row, col + 1)
      );
      if (modelActive && modelId) {
      try {
        const result = await workbook!.query(
          formatCycleQuery(
            modelSheetName,
            rect.minRow,
            rect.maxRow,
            rect.minCol + 1,
            rect.maxCol + 1
          )
        );
        if (!result.truncated) {
          const rawRows = new Map(
            parseFormatCycleRows(result.rows).map((row) => [row.cellRef, row])
          );
          buffer = mergeClipboardRawContent(buffer, (cellRef) => rawRows.get(cellRef));
        }
      } catch {
        // Degraded copy: paste re-enters display strings (raw read failed).
      }
      }
      // A newer capture committed while this one awaited: drop it — never
      // let a stale buffer reach the internal clipboard or the OS clipboard.
      if (stale()) return;
      if (macPasteboard) {
        const owned = baseline === null ? null : await macSpreadsheetClipboard.write(buffer.text, baseline).catch(() => null);
        if (stale()) return;
        if (owned === null) {
          clipboardOwnershipRef.current = null;
          clipboardLiveRef.current = null;
          setClipboard(null);
          showInfo('The clipboard changed or is unavailable. Copy or cut the cells again.');
          return;
        }
        clipboardOwnershipRef.current = owned;
      } else {
        // Other webviews keep their existing immediate in-app clipboard path.
        void navigator.clipboard.writeText(buffer.text).catch(() => {
          // Clipboard access denied: the internal buffer still serves in-app paste.
        });
      }
      clipboardLiveRef.current = buffer;
      setClipboard(buffer);
    })();
    clipboardCapturePromiseRef.current = run;
    void run.finally(() => {
      if (clipboardCapturePromiseRef.current === run) {
        clipboardCaptureKindRef.current = null;
        clipboardCapturePromiseRef.current = null;
      }
    });
    return run;
  };

  // Resolve both Paste and Paste Special through the same ownership check.
  // On Mac the internal formula/style buffer is usable only while its native
  // write still owns the pasteboard. An identical external string is NOT
  // ownership. No polling, and an ambiguous/failed check cannot clear cells.
  const resolveClipboardForPaste = async () => {
    const capture = copyCaptureGenerationRef.current;
    await clipboardCapturePromiseRef.current;
    if (capture !== copyCaptureGenerationRef.current) return null;
    const buffer = clipboardLiveRef.current;
    if (macPasteboard) {
      const result = await macSpreadsheetClipboard.read(
        buffer ? clipboardOwnershipRef.current : null,
      ).catch(() => null);
      if (capture !== copyCaptureGenerationRef.current) return null;
      if (result?.owned && buffer && clipboardOwnershipRef.current !== null) {
        return { buffer, external: null, generation: capture };
      }
      if (buffer) cancelClipboardOperation();
      if (!result) showInfo('The clipboard could not be read.');
      return { buffer: null, external: result?.text ?? null, generation: copyCaptureGenerationRef.current };
    }
    if (buffer) return { buffer, external: null, generation: capture };
    const external = await navigator.clipboard.readText().catch(() => null);
    if (capture !== copyCaptureGenerationRef.current) return null;
    return { buffer: null, external, generation: capture };
  };

  const applyClipboardOperations = async (
    operations: SpreadsheetOperation[],
    buffer: SpreadsheetClipboard | null,
    generation: number,
    endClipboardOp = false,
  ) => {
    if (generation !== copyCaptureGenerationRef.current) return false;
    const cut = buffer?.kind === 'cut' ? buffer : null;
    if (cut && cutsInFlightRef.current.has(cut)) return false;
    if (cut) cutsInFlightRef.current.add(cut);
    try {
      const applied = await applyModelOperations(operations);
      // Consume before releasing the reservation: a second Cmd+V that
      // already checked ownership must not submit the same source clear.
      if (applied && generation === copyCaptureGenerationRef.current && (cut || endClipboardOp)) {
        cancelClipboardOperation();
      }
      return applied;
    } finally {
      if (cut) cutsInFlightRef.current.delete(cut);
    }
  };

  // Paste anchored at the active cell in ONE apply batch (= one undo).
  const pasteClipboard = async (endClipboardOp = false) => {
    const anchor = selectionLiveRef.current.anchor;
    const resolved = await resolveClipboardForPaste();
    if (!resolved || resolved.generation !== copyCaptureGenerationRef.current) return;
    const { buffer, external } = resolved;
    let operations: SpreadsheetOperation[];
    if (buffer) {
      const sameSheet = buffer.sheetName === modelSheetName;
      const { dest, sourceClears } = buildPasteEdits(buffer, anchor, sameSheet);
      operations =
        sourceClears.length > 0 && !sameSheet
          ? [
              { type: 'set_cells', sheet_name: buffer.sheetName, cells: sourceClears },
              { type: 'set_cells', sheet_name: modelSheetName, cells: dest },
            ]
          : [
              {
                type: 'set_cells',
                sheet_name: modelSheetName,
                cells: [...sourceClears, ...dest],
              },
            ];
    } else if (external) {
      const cells: SpreadsheetCellEdit[] = [];
      parseTsv(external).forEach((row, rowOffset) => {
        row.forEach((text, colOffset) => {
          const edit: SpreadsheetCellEdit = {
            cell_ref: refFromPos({ row: anchor.row + rowOffset, col: anchor.col + colOffset }),
          };
          if (text.startsWith('=')) edit.formula = text;
          else if (text) edit.value = text; // empty -> clear
          cells.push(edit);
        });
      });
      operations = [{ type: 'set_cells', sheet_name: modelSheetName, cells }];
    } else {
      return;
    }
    const applied = await applyClipboardOperations(operations, buffer, resolved.generation, endClipboardOp);
    // No v1 repeat template for paste (Excel would repeat the paste);
    // disarm so Cmd+Y cannot replay an OLDER action after it.
    if (applied) disarmRepeat();
  };

  const pasteClipboardSpecial = async (options: PasteSpecialOptions) => {
    const selectedRect = selectionRect(selectionLiveRef.current);
    const anchor = { row: selectedRect.minRow, col: selectedRect.minCol };
    const resolved = await resolveClipboardForPaste();
    if (!resolved || resolved.generation !== copyCaptureGenerationRef.current) return;
    let { buffer } = resolved;
    if (!buffer) {
      const text = resolved.external;
      if (!text) return;
      const rows = parseTsv(text);
      if (rows.length === 0) return;
      buffer = {
        kind: 'copy',
        sheetName: modelSheetName,
        rect: {
          minRow: anchor.row,
          maxRow: anchor.row + rows.length - 1,
          minCol: anchor.col,
          maxCol: anchor.col + Math.max(0, ...rows.map((row) => row.length - 1)),
        },
        text,
        cells: rows.map((row) => row.map((value) => ({
          v: value,
          ...(value.startsWith('=') ? { f: value } : {}),
        }))),
      };
    }
    const sourceRows = options.transpose ? buffer.cells[0]?.length ?? 0 : buffer.cells.length;
    const sourceCols = options.transpose ? buffer.cells.length : buffer.cells[0]?.length ?? 0;
    const selectedRows = selectedRect.maxRow - selectedRect.minRow + 1;
    const selectedCols = selectedRect.maxCol - selectedRect.minCol + 1;
    const fillsSelection = buffer.kind === 'copy'
      && sourceRows > 0
      && sourceCols > 0
      && selectedRows >= sourceRows
      && selectedCols >= sourceCols
      && selectedRows % sourceRows === 0
      && selectedCols % sourceCols === 0;
    const rows = fillsSelection ? selectedRows : sourceRows;
    const cols = fillsSelection ? selectedCols : sourceCols;
    if (rows > 0 && cols > 0) {
      await modelGrid.loadRect(anchor.row, anchor.row + rows - 1, anchor.col + 1, anchor.col + cols);
    }
    if (resolved.generation !== copyCaptureGenerationRef.current) return;
    // Paste Special may await destination hydration. Recheck native Cut
    // ownership before applying a move if another app copied during that wait.
    if (macPasteboard && buffer.kind === 'cut') {
      const result = await macSpreadsheetClipboard.read(clipboardOwnershipRef.current).catch(() => null);
      if (resolved.generation !== copyCaptureGenerationRef.current) return;
      if (!result?.owned) {
        cancelClipboardOperation();
        showInfo('The clipboard changed. Paste Special again to use its contents.');
        return;
      }
    }
    const sameSheet = buffer.sheetName === modelSheetName;
    const { dest, sourceClears, styles } = buildPasteSpecialEdits(
      buffer,
      anchor,
      sameSheet,
      options,
      (row, col) => modelGrid.cellAt(row, col + 1),
      selectedRect
    );
    const operations: SpreadsheetOperation[] = [];
    if (sourceClears.length > 0 && !sameSheet) {
      operations.push({ type: 'set_cells', sheet_name: buffer.sheetName, cells: sourceClears });
      operations.push({ type: 'set_cells', sheet_name: modelSheetName, cells: dest });
    } else if (dest.length > 0 || sourceClears.length > 0) {
      operations.push({
        type: 'set_cells',
        sheet_name: modelSheetName,
        cells: [...sourceClears, ...dest],
      });
    }
    if (styles.length > 0) {
      operations.push({ type: 'set_cell_styles', sheet_name: modelSheetName, styles });
    }
    if (operations.length === 0) return;
    const applied = await applyClipboardOperations(operations, buffer, resolved.generation);
    if (applied) {
      disarmRepeat();
      setPasteSpecialOpen(false);
    }
  };

  // mod+D / mod+R Excel fill: copy the selection's top row / left column
  // into the rest of the selection — or, for a flat selection, copy the
  // line directly above/left of it (the single-cell fill-from-neighbor,
  // generalized). Fill IS copy-source-then-paste-to-rest: formulas rewrite
  // relative refs per target exactly like mod+C/mod+V, values re-enter,
  // blanks clear, all as ONE set_cells batch (= one undo). Source raw
  // values and number formats ride along: the window cache carries only
  // formatted displays (re-entering "10%" for 0.1049 would destroy
  // precision), so both come from the same read-only projection query the
  // format cycle uses; a failed or truncated read degrades to a
  // display-string, formatless fill (target formats left alone) rather
  // than guessing.

  /** Shared fill body (Cmd+Y repeat re-runs it without re-arming).
   *  Returns true when a batch applied. */
  const runFill = async (direction: FillDirection): Promise<boolean> => {
    if (!modelActive || !modelId) return false;
    const rects = fillRects(selectionRect(selection), direction);
    if (!rects) return false; // no line above/left to fill from: quiet no-op
    const { source, targets } = rects;
    // Source + targets must be cached before the snapshot — the window
    // cache reads undefined for unfetched blocks, which would fill blanks.
    const loaded = await modelGrid.loadRect(
      source.minRow,
      targets.maxRow,
      source.minCol + 1,
      targets.maxCol + 1
    );
    if (!loaded) {
      showError(new Error('The fill range could not be fully loaded.'), 'Fill cancelled');
      return false;
    }
    // Snapshot the source line NOW, before the raw read below awaits: the
    // window cache is shared mutable state, and a concurrent invalidation
    // during that await would make late cellAt reads see undefined and
    // turn the fill into silent clears.
    const sourceCells = snapshotFillSource(
      (row, col) => modelCellAt(row, col + 1),
      selection,
      direction
    );
    let rawRows: Map<string, FormatCycleRow> | null = null;
    try {
      const result = await workbook!.query(
        formatCycleQuery(
          modelSheetName,
          source.minRow,
          source.maxRow,
          source.minCol + 1,
          source.maxCol + 1
        )
      );
      if (!result.truncated) {
        rawRows = new Map(parseFormatCycleRows(result.rows).map((row) => [row.cellRef, row]));
      }
    } catch {
      rawRows = null; // degraded fill: display re-entry, formats left alone
    }
    const edits = buildFillEdits(
      (row, col) => {
        const ref = refFromPos({ row, col });
        const data = sourceCells.get(ref);
        // Degraded no-SQL path: display-string re-entry straight from the
        // snapshot, no raw or format claims (keep the degradation honest).
        if (!rawRows) return data;
        const rowData = rawRows.get(ref);
        // Query-covered but absent = an occupied-cells query miss: the
        // source cell has no raw/format row, so the fill keeps the
        // snapshot content and resets the target's format (nf null =
        // known General).
        if (!rowData) {
          return {
            v: data?.v ?? '',
            ...(data?.f !== undefined ? { f: data.f } : {}),
            ...(data?.t !== undefined ? { t: data.t } : {}),
            nf: null,
          };
        }
        // The query row is the authoritative raw read: formulas resend
        // their text, constants their typed value_json — never the
        // formatted display. Legacy rows (formula and value_json both
        // null) keep the snapshot's display string as the fallback.
        const raw = parseFillRawValue(rowData.valueJson);
        return {
          v: data?.v ?? '',
          ...((rowData.t ?? data?.t) !== undefined ? { t: rowData.t ?? data?.t } : {}),
          ...(rowData.formula?.trim() ? { f: rowData.formula } : {}),
          ...(raw !== undefined ? { raw } : {}),
          nf: rowData.numberFormat,
        };
      },
      selection,
      direction
    );
    if (edits.length === 0) return false;
    setClipboard(null); // any edit drops the cut/copy marquee (Excel)
    return applyModelOperations(
      [{ type: 'set_cells', sheet_name: modelSheetName, cells: edits }],
      edits.map((edit) => edit.cell_ref)
    );
  };

  const fillSelection = async (direction: FillDirection) => {
    if (await runFill(direction)) armRepeat({ kind: 'fill', direction });
  };

  // Delete/Backspace in navigation mode: clear the selected range as ONE
  // set_cells batch (model mode) or one import-model commit (fallback). The
  // range is intersected with the occupied extents so clearing a selection
  // that runs into empty virtual space stays a bounded batch.

  /** Model-mode clear body, shared with Cmd+Y repeat (which must not
   *  re-arm the register). Returns true when a batch applied. */
  const runClearContents = async (): Promise<boolean> => {
    const target = intersectRect(selectionRect(selection), occupiedExtentsRect());
    if (!target) return false;
    setClipboard(null); // any edit drops the cut/copy marquee (Excel)
    const cells: SpreadsheetCellEdit[] = rectCellRefs(target).map((cell_ref) => ({ cell_ref }));
    const applied = await applyModelOperations([
      { type: 'set_cells', sheet_name: modelSheetName, cells },
    ]);
    if (applied) {
      setFormula('');
      setCellDraft('');
    }
    return applied;
  };

  const clearSelectionContents = async () => {
    if (modelActive) {
      if (await runClearContents()) armRepeat({ kind: 'clear_contents' });
      return;
    }
    const rect = selectionRect(selection);
    const target = intersectRect(rect, navBounds);
    if (!target) return;
    let importModel = session.importModel;
    let changed = false;
    for (const ref of rectCellRefs(target)) {
      const next = updateImportedSpreadsheetCell(importModel, activeSheetName, ref, '', null);
      if (next) {
        importModel = next;
        changed = true;
      }
    }
    if (!changed || !importModel) return;
    setFormula('');
    setCellDraft('');
    onCellCommit({
      cell: refFromPos({ row: target.minRow, col: target.minCol }),
      sheetName: activeSheetName,
      formula: null,
      importModel,
    });
  };

  /** Occupied extents of the model sheet (rows 1-based, cols 0-based) —
   *  bounds selection-driven batches so a full-row/col selection running
   *  into empty virtual space stays a bounded batch. */
  const occupiedExtentsRect = (): GridRect => ({
    minRow: 1,
    maxRow: Math.max(modelGrid.totalRows, 1),
    minCol: 0,
    maxCol: Math.max(modelGrid.totalCols - 1, 0),
  });

  /**
   * AutoColor (Track D): classify the SELECTION's occupied cells from the
   * window cache (formula presence, cross-sheet '!', external '[', numeric
   * constants via the `t` discriminant — see lib/autoColor.ts) and apply
   * the banker font colors as ONE `set_cell_styles` batch (= one undo,
   * exported with the styles). Selection only — a single-cell selection
   * colors just that cell, with no used-range expansion. `runAutoColor` is
   * the shared body Cmd+Y repeat re-runs on the current selection (without
   * re-arming); `autoColorSelection` is the user entry point that arms.
   */
  const runAutoColor = async (): Promise<boolean> => {
    if (!modelActive) return false;
    const target = intersectRect(selectionRect(selection), occupiedExtentsRect());
    if (!target) return false;
    // The rect must be fully cached before classifying: `cellAt` reads
    // undefined for unfetched blocks, which would silently skip cells.
    const loaded = await modelGrid.loadRect(
      target.minRow,
      target.maxRow,
      target.minCol + 1,
      target.maxCol + 1
    );
    if (!loaded) {
      showError(new Error('The selected range could not be fully loaded.'), 'AutoColor cancelled');
      return false;
    }
    const cells: AutoColorCell[] = [];
    for (let row = target.minRow; row <= target.maxRow; row += 1) {
      for (let col = target.minCol; col <= target.maxCol; col += 1) {
        const data = modelCellAt(row, col + 1);
        if (!data) continue;
        cells.push({ cell: refFromPos({ row, col }), v: data.v, f: data.f, t: data.t });
      }
    }
    const styles = buildAutoColorStyles(cells);
    if (styles.length === 0) {
      showInfo('No inputs or formulas to color in the selection.');
      return false;
    }
    return applyModelOperations([
      { type: 'set_cell_styles', sheet_name: modelSheetName, styles },
    ]);
  };

  const autoColorSelection = async () => {
    if (await runAutoColor()) armRepeat({ kind: 'auto_color' });
  };

  // ── Style toolbar (Track D slice 2): bold / colors / borders / align ──

  // One open style popover at a time (swatch pickers, borders menu),
  // anchored below its toolbar button. Viewport coordinates.
  const [styleMenu, setStyleMenu] = useState<{
    kind: 'font_color' | 'fill_color' | 'borders' | 'number_format';
    x: number;
    y: number;
  } | null>(null);
  const [borderStyle, setBorderStyle] = useState<SpreadsheetBorderStyle>('thin');

  const openStyleMenu = (
    kind: 'font_color' | 'fill_color' | 'borders' | 'number_format',
    button: HTMLElement
  ) => {
    const rect = button.getBoundingClientRect();
    setStyleMenu((current) =>
      current?.kind === kind ? null : { kind, x: rect.left, y: rect.bottom + 4 }
    );
  };

  /**
   * The rect a style action targets. Header (full row/col) selections run
   * into empty virtual space, so they clamp to the occupied extents like
   * clear-contents; a normal drag rect styles empty cells too (a fill or
   * outline over a blank band is legitimate) but must stay bounded. The
   * cap bounds the EMITTED batch (unique cells the action writes), not
   * the rect area: outline/single-edge borders touch only the perimeter,
   * so a 45x45 outline is 176 cells, not 2025.
   */
  const styleTargetRect = (action: StyleAction): GridRect | null => {
    const rect = headerAxis
      ? intersectRect(selectionRect(selection), occupiedExtentsRect())
      : selectionRect(selection);
    if (!rect) return null;
    if (styleActionCellCount(action, rect) > STYLE_BATCH_CELL_LIMIT) {
      showError(
        new Error(`The selection exceeds the ${STYLE_BATCH_CELL_LIMIT}-cell style limit.`),
        'Style cancelled'
      );
      return null;
    }
    return rect;
  };

  /** Shared style-action body (Cmd+Y repeat re-runs it without re-arming):
   *  ONE set_cell_styles batch over the current selection. */
  const runStyleAction = async (action: StyleAction): Promise<boolean> => {
    if (!modelActive) return false;
    const rect = styleTargetRect(action);
    if (!rect) return false;
    const styles = buildStyleActionEdits(action, rect);
    if (styles.length === 0) return false;
    return applyModelOperations([
      { type: 'set_cell_styles', sheet_name: modelSheetName, styles },
    ]);
  };

  const applyStyleAction = async (action: StyleAction): Promise<boolean> => {
    const applied = await runStyleAction(action);
    if (applied) armRepeat({ kind: 'styles', action });
    return applied;
  };

  // Anchor-cell styles, for cheap toolbar state (bold pressed, active
  // alignment). Recomputed per render; version bumps re-render the grid.
  const anchorStyles =
    modelActive ? modelCellAtA1(selectedCell)?.st : undefined;

  // Font emphasis toggles derive their result from the anchor cell. Keep one
  // in-flight guard per aspect so a rapid second press cannot read stale
  // projection state and reapply the same value.
  const fontToggleInFlightRef = useRef(new Set<'bold' | 'italic' | 'underline'>());

  const toggleSelectionFontStyle = (kind: 'bold' | 'italic' | 'underline') => {
    if (fontToggleInFlightRef.current.has(kind)) return;
    fontToggleInFlightRef.current.add(kind);
    const nextValue =
      kind === 'bold'
        ? !anchorStyles?.b
        : kind === 'italic'
          ? !anchorStyles?.i
          : !anchorStyles?.u;
    const action: StyleAction =
      kind === 'bold'
        ? { kind, bold: nextValue }
        : kind === 'italic'
          ? { kind, italic: nextValue }
          : { kind, underline: nextValue };
    const rect = styleTargetRect(action);
    if (!rect) {
      fontToggleInFlightRef.current.delete(kind);
      return;
    }
    const wireKey = kind === 'bold' ? 'b' : kind === 'italic' ? 'i' : 'u';
    const optimistic = rectCellRefs(rect).map((cellRef) => {
      const position = posFromRef(cellRef);
      if (!position) return null;
      const previous = modelGrid.cellAt(position.row, position.col + 1);
      return modelGrid.optimisticCellUpdate(position.row, position.col + 1, {
        v: previous?.v ?? '',
        ...previous,
        st: { ...previous?.st, [wireKey]: nextValue },
        pending: true,
      });
    }).filter((marker): marker is NonNullable<typeof marker> => marker !== null);
    void applyStyleAction(action)
      .then((applied) => {
        for (const marker of optimistic) {
          if (applied) marker.settle();
          else marker.rollback();
        }
      })
      .finally(() => {
        fontToggleInFlightRef.current.delete(kind);
      });
  };

  // One format-cycle press in flight at a time: a second chord before the
  // first apply lands would re-derive from the pre-press format and repeat
  // the same step instead of walking the list.
  const formatCycleInFlightRef = useRef(false);

  /**
   * Number-format cycle (Track D v0, mod+Shift+N): walk the selection's
   * number format through the fixed banker list, position derived from the
   * ANCHOR cell's current projection format — real state, never a hidden
   * counter. The ledger has no format-only edit (a `set_cells` entry
   * without content CLEARS the cell) and resending cached DISPLAY values
   * would destroy precision, so the cycle reads raw `value_json`/`formula`
   * through the existing read-only `spreadsheet_sql_run` command and
   * resends exact content with the next format in ONE `set_cells` batch
   * (= one undo; inverse edits restore the prior formats).
   *
   * `applySelectionNumberFormat` is the shared body: it reads the current
   * selection, resolves the target format from the rows, and applies it.
   * The cycle resolves the anchor's NEXT banker step and arms the repeat
   * register with the applied format; Cmd+Y repeat resolves to the SAME
   * captured format (Excel repeats the format, not the cycle press).
   */
  const applySelectionNumberFormat = async (
    resolveFormat: (rows: FormatCycleRow[]) => string
  ): Promise<string | null> => {
    if (!modelActive || !modelId || formatCycleInFlightRef.current) return null;
    const target = intersectRect(selectionRect(selection), occupiedExtentsRect());
    if (!target) return null;
    formatCycleInFlightRef.current = true;
    try {
      const result = await workbook!.query(
        formatCycleQuery(
          modelSheetName,
          target.minRow,
          target.maxRow,
          target.minCol + 1,
          target.maxCol + 1
        )
      );
      if (result.truncated) {
        showError(
          new Error('The selection exceeds the 500-cell format-cycle limit.'),
          'Format cycle cancelled'
        );
        return null;
      }
      const rows = parseFormatCycleRows(result.rows);
      const format = resolveFormat(rows);
      const edits = buildFormatCycleEdits(rows, format);
      if (edits.length === 0) {
        showInfo('No numeric cells to format in the selection.');
        return null;
      }
      const applied = await applyModelOperations([
        { type: 'set_cells', sheet_name: modelSheetName, cells: edits },
      ]);
      return applied ? format : null;
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Format cycle failed');
      return null;
    } finally {
      formatCycleInFlightRef.current = false;
    }
  };

  const cycleSelectionNumberFormat = async () => {
    const applied = await applySelectionNumberFormat((rows) =>
      nextBankerFormat(projectedAnchorNumberFormat(rows, selectedCell))
    );
    if (applied) armRepeat({ kind: 'number_format', format: applied });
  };

  const chooseSelectionNumberFormat = async (format: string) => {
    const applied = await applySelectionNumberFormat(() => format);
    if (applied) armRepeat({ kind: 'number_format', format: applied });
  };

  // mod+Arrow data-edge jump (Excel Ctrl/Cmd+Arrow). Model mode asks the
  // backend; fallback mode scans the snapshot locally. `extend` (Shift held)
  // moves the selection focus instead of collapsing.
  const jumpToDataEdge = async (direction: GridDirection, extend: boolean) => {
    const origin = extend ? selection.focus : selection.anchor;
    let target: GridPos;
    if (modelActive && workbook) {
      let edge;
      try {
        edge = await workbook.dataEdge({
          sheetIndex: modelGrid.sheetIndex,
          row: origin.row,
          col: origin.col + 1,
          direction,
        });
      } catch (error) {
        showError(error instanceof Error ? error : new Error(String(error)), 'Data edge jump failed');
        return;
      }
      if (!edge.foundData && direction === 'down') {
        target = { row: navBounds.maxRow, col: origin.col };
      } else if (!edge.foundData && direction === 'right') {
        target = { row: origin.row, col: navBounds.maxCol };
      } else {
        // Occupied target, or the returned line start for up/left misses.
        target = { row: edge.row, col: edge.col - 1 };
      }
    } else {
      const occupied = (row: number, col: number) =>
        cellContentFor(refFromPos({ row, col })) !== '';
      target = scanDataEdge(occupied, origin, direction, navBounds).pos;
    }
    target = clampPos(target, navBounds);
    if (extend) setSelection((current) => extendTo(current, target));
    else applySelection(collapseTo(target));
  };

  // mod+A select-all (Excel Ctrl/Cmd+A): the first press selects the data
  // region around the active cell (blank active cell = used range); a second
  // consecutive press expands to the used range (selectAllRect in
  // lib/gridSelection.ts). Model mode loads the used range into the window
  // cache first — `cellAt` reads undefined for unfetched blocks, which the
  // region scan would silently treat as blanks. When the sheet exceeds the
  // loadRect cap (or a block fetch fails) the used range is selected
  // directly: still a correct, bounded target. Selecting the used range
  // never triggers extent growth (MODEL_EXTRA_ROWS/COLS > MODEL_EDGE_MARGIN).
  const selectAllCells = async () => {
    // Resolve against the selection captured BEFORE the window fetch. If the
    // user clicked, typed, or started an edit during the await, applying the
    // pre-fetch result would stomp that action (and applySelection's edit
    // reset would discard an in-progress draft) — bail instead
    // (selectAllIsStale in lib/gridSelection.ts).
    const captured = selection;
    let used: GridRect;
    let occupied: (row: number, col: number) => boolean;
    if (modelActive) {
      used = occupiedExtentsRect();
      const loaded = await modelGrid.loadRect(
        used.minRow,
        used.maxRow,
        used.minCol + 1,
        used.maxCol + 1
      );
      if (selectAllIsStale(captured, selectionLiveRef.current, editModeLiveRef.current !== null)) {
        return;
      }
      if (!loaded) {
        applySelection(rectSelection(used));
        return;
      }
      occupied = (row, col) => {
        const data = modelCellAt(row, col + 1);
        // Style-only cells (empty content carrying `st`) are not data.
        return data !== undefined && (data.v !== '' || data.f !== undefined);
      };
    } else {
      used = navBounds;
      occupied = (row, col) => cellContentFor(refFromPos({ row, col })) !== '';
    }
    applySelection(rectSelection(selectAllRect(occupied, captured, used)));
  };

  // Approaching the virtual edge (selection within ~2 rows/cols) grows the
  // extents by another chunk so the grid feels unbounded like Excel. Header
  // selections span an extent by design and must not trigger growth — each
  // header click would otherwise creep the grid another chunk wider.
  useEffect(() => {
    if (!modelActive || headerAxis !== null) return;
    const rect = selectionRect(selection);
    if (rect.maxRow >= modelRowCount - MODEL_EDGE_MARGIN) {
      setExtentRows((rows) => Math.max(rows, modelRowCount) + MODEL_GROW_ROWS);
    }
    if (rect.maxCol >= modelColCount - 1 - MODEL_EDGE_MARGIN) {
      setExtentCols((cols) => Math.max(cols, modelColCount) + MODEL_GROW_COLS);
    }
  }, [selection, headerAxis, modelActive, modelRowCount, modelColCount]);

  /** Scroll-driven growth reported by the virtualized table. */
  const growGridExtents = (axis: 'rows' | 'cols') => {
    if (axis === 'rows') setExtentRows((rows) => Math.max(rows, modelRowCount) + MODEL_GROW_ROWS);
    else setExtentCols((cols) => Math.max(cols, modelColCount) + MODEL_GROW_COLS);
  };

  // An empty stack is a status, not a failure — but swallowing it outright
  // made a dead chord indistinguishable from a no-op, so it gets a quiet
  // info toast instead of the error treatment.
  const undoModel = async () => {
    if (!modelId) return;
    setPendingHistoryCell(selectedCell);
    updatePendingModelOps(1);
    try {
      const response = await workbook!.undo(editRevision());
      if (Array.isArray(response.sheetNames)) {
        modelGrid.applyAuthoritativeSheetState(
          response.sheetNames,
          response.sheetTabColors ?? [],
          response.sequence,
          response.sheetFreezePanes
        );
      }
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      // Shared stable id with redo: chord repeats replace the toast
      // instead of stacking a column of "Nothing to undo".
      if (/nothing to undo/i.test(message))
        showInfo('Nothing to undo', undefined, { id: 'spreadsheet-history-empty' });
      else showError(spreadsheetEditError(error), 'Undo failed');
    } finally {
      updatePendingModelOps(-1);
      setPendingHistoryCell(null);
    }
  };

  const redoModel = async () => {
    if (!modelId) return;
    setPendingHistoryCell(selectedCell);
    updatePendingModelOps(1);
    try {
      const response = await workbook!.redo(editRevision());
      if (Array.isArray(response.sheetNames)) {
        modelGrid.applyAuthoritativeSheetState(
          response.sheetNames,
          response.sheetTabColors ?? [],
          response.sequence,
          response.sheetFreezePanes
        );
      }
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      if (/nothing to redo/i.test(message))
        showInfo('Nothing to redo', undefined, { id: 'spreadsheet-history-empty' });
      else showError(spreadsheetEditError(error), 'Redo failed');
    } finally {
      updatePendingModelOps(-1);
      setPendingHistoryCell(null);
    }
  };

  /** Replay the repeat register at the current selection through the normal
   *  apply path: one batch = one undo step, and no re-arming (a repeat
   *  leaves the register exactly as it was, like Excel). */
  const repeatLastAction = async () => {
    const armed = lastActionRef.current;
    if (!armed || armed.modelId !== modelId) {
      // Same stable id as undo/redo: chord repeats replace the toast.
      showInfo('Nothing to repeat', undefined, { id: 'spreadsheet-history-empty' });
      return;
    }
    const template = armed.template;
    switch (template.kind) {
      case 'set_content':
        setClipboard(null); // any edit drops the cut/copy marquee (Excel)
        await applyModelOperations([
          {
            type: 'set_cells',
            sheet_name: modelSheetName,
            cells: [repeatContentEdit(template, selectedCell)],
          },
        ]);
        return;
      case 'number_format':
        await applySelectionNumberFormat(() => template.format);
        return;
      case 'auto_color':
        await runAutoColor();
        return;
      case 'styles':
        // Same directive, CURRENT selection: border geometry (outline,
        // edge lines) re-derives from the new rect inside runStyleAction.
        await runStyleAction(template.action);
        return;
      case 'clear_contents':
        await runClearContents();
        return;
      case 'fill':
        // Re-runs the captured direction over the CURRENT selection; the
        // source line re-derives from it (runFill drops the marquee itself).
        await runFill(template.direction);
        return;
      case 'structural':
        setClipboard(null); // shifted cells invalidate the cut/copy source rect
        await applyModelOperations([
          repeatStructuralOperation(template, modelSheetName, selectionRect(selection)),
        ]);
        return;
      case 'column_width':
        await applyModelOperations(
          repeatColumnWidthOperations(template, modelSheetName, selectionRect(selection))
        );
        return;
      case 'row_height':
        await applyModelOperations(
          repeatRowHeightOperations(template, modelSheetName, selectionRect(selection))
        );
        return;
    }
  };

  /**
   * Excel's Cmd+Y / F4 state machine: redo consumes backend history first;
   * only when the redo stack is empty does the chord REPEAT the register at
   * the current selection. Each repeat runs through the normal apply path,
   * so it is undoable and pressing the chord N times repeats N times.
   */
  const redoOrRepeat = async () => {
    if (!modelId) return;
    setPendingHistoryCell(selectedCell);
    updatePendingModelOps(1);
    try {
      const response = await workbook!.redo(editRevision());
      if (Array.isArray(response.sheetNames)) {
        modelGrid.applyAuthoritativeSheetState(
          response.sheetNames,
          response.sheetTabColors ?? [],
          response.sequence,
          response.sheetFreezePanes
        );
      }
      return;
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      if (!/nothing to redo/i.test(message)) {
        showError(spreadsheetEditError(error), 'Redo failed');
        return;
      }
    } finally {
      updatePendingModelOps(-1);
      setPendingHistoryCell(null);
    }
    await repeatLastAction();
  };

  const commitFormulaBar = (move: GridDirection | null = null) =>
    commitSpreadsheetCellEdit(selectedCell, cellDraftLiveRef.current, move);

  const handleKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const target = event.target as HTMLElement | null;
    const key = event.key.toLowerCase();
    // mod+D / mod+R (Excel Fill Down / Fill Right) are the ONLY chords
    // hoisted ABOVE the text-field early-return: in the
    // embedded webview mod+R is PAGE RELOAD and mod+D is bookmark, and
    // reloading the app while a model is open is never desirable. The
    // chord is therefore swallowed (preventDefault + stopPropagation) on
    // EVERY press that reaches the Workbench surface — keydowns bubble here
    // through the ArtifactModeHost root forwarder whenever a spreadsheet
    // session is mounted, chat composer and grid editors included, and
    // neither editor stops propagation of these chords — while the FILL
    // itself runs only when a model grid is active AND focus sits outside
    // every text field (the composer, the cell editor, and the formula
    // bar never fill; Excel's Ctrl+D does nothing while editing).
    // While a grid popover is open (style swatches, borders menu, cell
    // context menu, header insert/delete menu) the popover owns the
    // keyboard: printable keys must not start a cell edit and arrows must
    // not move the selection underneath it. Escape still closes the
    // popover through its own window listener (and only that — it must
    // not also drop the clipboard marquee below). The chord swallow keeps
    // running above this guard so mod+D/mod+R can never reach the
    // webview's bookmark/PAGE RELOAD defaults.
    const popoverOpen =
      styleMenu !== null ||
      cellMenu !== null ||
      structureMenu !== null ||
      chartEdit !== null ||
      sparklineDialog !== null ||
      sourceEditor !== null;
    // Excel's new-sheet shortcut. Keep this above the text-field guard so
    // the webview never handles F11 itself, while addSpreadsheetSheet's
    // explicit edit/busy guards prevent a partial formula from being lost.
    if (
      event.shiftKey &&
      !mod(event) &&
      !event.altKey &&
      key === 'f11'
    ) {
      event.preventDefault();
      event.stopPropagation();
      if (!popoverOpen && !event.repeat) void addSpreadsheetSheet(true);
      return;
    }
    // Excel sheet navigation. `mod()` gives Cmd on macOS and Ctrl on
    // Windows/Linux; this is intentionally above the text-field return so
    // it also switches sheets while a formula editor owns focus.
    if (mod(event) && !event.shiftKey && (key === 'pageup' || key === 'pagedown')) {
      event.preventDefault();
      event.stopPropagation();
      if (!popoverOpen && !event.repeat) {
        navigateSpreadsheetSheet(key === 'pageup' ? -1 : 1);
      }
      return;
    }
    if (mustSwallowWebviewChord(event)) {
      event.preventDefault();
      event.stopPropagation();
      if (!modelActive || popoverOpen) return;
      if (target?.closest('textarea,input,[contenteditable="true"]')) return;
      // Auto-repeat (held chord) must not queue overlapping fill batches.
      if (!event.repeat) void fillSelection(key === 'd' ? 'down' : 'right');
      return;
    }
    if (popoverOpen) return;
    if (target?.closest('textarea,input,[contenteditable="true"]')) return;
    // mod+A select-all, grid-only like every chord below the text-field
    // early-return (the composer, cell editor, and formula bar keep the
    // native input select-all). Without preventDefault the webview default
    // selects the entire window's TEXT — toolbar, chat dock and all. Works
    // in both model and fallback modes; Excel semantics live in
    // selectAllCells above.
    if (mod(event) && !event.shiftKey && key === 'a') {
      event.preventDefault();
      if (!event.repeat) void selectAllCells();
      return;
    }
    // Clipboard and undo/redo route through the op ledger only when a model
    // is linked; without one the browser default must stay intact.
    if (modelActive) {
      const pasteSpecialSequence = pasteSpecialSequenceRef.current;
      if (pasteSpecialSequence.deadline < Date.now()) {
        pasteSpecialSequence.stage = 'idle';
        pasteSpecialSequence.deadline = 0;
      }
      if (
        !isMac &&
        pasteSpecialSequence.stage === 'edit' &&
        !event.metaKey &&
        !event.ctrlKey &&
        !event.altKey &&
        !event.shiftKey &&
        key === 's'
      ) {
        event.preventDefault();
        event.stopPropagation();
        pasteSpecialSequence.stage = 'idle';
        pasteSpecialSequence.deadline = 0;
        if (!event.repeat) setPasteSpecialOpen(true);
        return;
      }
      if (
        !isMac &&
        pasteSpecialSequence.stage === 'alt' &&
        !event.altKey &&
        !event.metaKey &&
        !event.ctrlKey &&
        !event.shiftKey &&
        key === 'e'
      ) {
        event.preventDefault();
        event.stopPropagation();
        pasteSpecialSequence.stage = 'edit';
        pasteSpecialSequence.deadline = Date.now() + 1_500;
        return;
      }
      if (
        !isMac &&
        key === 'alt' &&
        !event.metaKey &&
        !event.ctrlKey &&
        !event.shiftKey
      ) {
        event.preventDefault();
        event.stopPropagation();
        pasteSpecialSequence.stage = 'alt';
        pasteSpecialSequence.deadline = Date.now() + 1_500;
        return;
      }
      if (!['control', 'meta', 'shift'].includes(key)) {
        pasteSpecialSequence.stage = 'idle';
        pasteSpecialSequence.deadline = 0;
      }
      if (isPasteSpecialDirectChord(event)) {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) setPasteSpecialOpen(true);
        return;
      }
      if (mod(event) && !event.altKey && !event.shiftKey && key === '`') {
        event.preventDefault();
        if (!event.repeat) setShowFormulas((value) => !value);
        return;
      }
      if (mod(event) && !event.shiftKey && !event.altKey && ['b', 'i', 'u'].includes(key)) {
        event.preventDefault();
        if (!event.repeat) {
          toggleSelectionFontStyle(
            key === 'b' ? 'bold' : key === 'i' ? 'italic' : 'underline'
          );
        }
        return;
      }
      if (mod(event) && !event.shiftKey && key === 'c') {
        event.preventDefault();
        void copySelection('copy');
        return;
      }
      if (mod(event) && !event.shiftKey && key === 'x') {
        event.preventDefault();
        void copySelection('cut');
        return;
      }
      if (mod(event) && !event.shiftKey && !event.altKey && key === 'v') {
        event.preventDefault();
        void pasteClipboard();
        return;
      }
      if (mod(event) && !event.shiftKey && key === 'z') {
        event.preventDefault();
        if (!event.repeat) void undoModel();
        return;
      }
      // Grid-only redo alias, below the text-field early-return like mod+Z.
      if (mod(event) && event.shiftKey && key === 'z') {
        event.preventDefault();
        if (!event.repeat) void redoModel();
        return;
      }
      // mod+Y (Excel redo/repeat) is grid-only, like every chord in this
      // block: while focus sits in a text field (chat composer, cell
      // editor, formula bar) the early-return above leaves the chord to
      // the field's NATIVE handling (typing-redo on Windows/Linux). Redo
      // tries backend history first; with an empty redo stack it REPEATS
      // the last action at the selection (F4 below shares the handler).
      if (mod(event) && key === 'y') {
        event.preventDefault();
        // Auto-repeat (held chord) must not spam apply calls and toasts.
        if (!event.repeat) void redoOrRepeat();
        return;
      }
      // mod+Shift+N: banker number-format cycle (Track D). N is unclaimed
      // across the grid and host forwarders (checked 2026-07), so the
      // contract's primary chord stands — no mod+Alt+N fallback needed.
      if (mod(event) && event.shiftKey && key === 'n') {
        event.preventDefault();
        void cycleSelectionNumberFormat();
        return;
      }
      // mod+Shift+Plus inserts and mod+Minus deletes the selected full
      // rows/cols. Without a full-row/col selection, Excel asks for a
      // direction — we open a rows/columns chooser anchored at the active
      // cell (Enter = rows, Esc = cancel) instead of guessing an axis.
      // Shift+'=' produces '+' on most layouts; both spellings match.
      const insertChord = key === '+' || (event.shiftKey && key === '=');
      const deleteChord = !event.shiftKey && key === '-';
      if (mod(event) && (insertChord || deleteChord)) {
        event.preventDefault();
        if (!headerAxis) {
          openStructureChooser(insertChord ? 'insert' : 'delete');
          return;
        }
        const [insertAbove, , deleteSpan] = structuralActions(headerAxis, selection);
        void applyStructuralAction(insertChord ? insertAbove : deleteSpan);
        return;
      }
    }
    // Esc in navigation mode drops the cut/copy marquee (Excel).
    if (event.key === 'Escape') {
      if (clipboardLiveRef.current || clipboardCapturePromiseRef.current) {
        event.preventDefault();
        cancelClipboardOperation();
      }
      return;
    }
    if (event.key === 'F2' && event.shiftKey) {
      event.preventDefault();
      onAddComment(`Comment added to ${selectedCell}.`, {
        kind: 'cell',
        artifactId: session.id,
        sheetId: activeSheetName ?? 'Sheet1',
        cell: selectedCell,
      });
      return;
    }
    if (event.key === 'F2') {
      event.preventDefault();
      startSpreadsheetCellEdit(selectedCell, undefined, 'edit');
      return;
    }
    // F4 in navigation = redo-or-repeat, Excel's binding (same handler as
    // mod+Y). $-anchor cycling lives where Excel has it: F4 INSIDE the cell
    // editor / formula bar (see their onKeyDown handlers).
    if (event.key === 'F4') {
      event.preventDefault();
      if (modelActive && !event.repeat) void redoOrRepeat();
      return;
    }
    // Excel navigation: Enter moves down (Shift up), Tab right (Shift left).
    // With an active cut/copy marquee, plain Enter pastes at the active cell
    // and ENDS the clipboard op instead (one-shot, Excel).
    if (event.key === 'Enter' || event.key === 'Tab') {
      event.preventDefault();
      if (
        event.key === 'Enter' &&
        !event.shiftKey &&
        (clipboardLiveRef.current || clipboardCapturePromiseRef.current)
      ) {
        void pasteClipboard(true);
        return;
      }
      const direction: GridDirection =
        event.key === 'Enter' ? (event.shiftKey ? 'up' : 'down') : event.shiftKey ? 'left' : 'right';
      applySelection(collapseTo(movePos(selection.anchor, direction, navBounds)));
      return;
    }
    if (event.key === 'Delete' || event.key === 'Backspace') {
      event.preventDefault();
      void clearSelectionContents();
      return;
    }
    const direction = arrowDirection(event.key);
    if (direction) {
      event.preventDefault();
      if (mod(event)) {
        // mod+Arrow = data-edge jump; with Shift it extends the focus.
        void jumpToDataEdge(direction, event.shiftKey);
        return;
      }
      if (event.shiftKey) {
        const focus = movePos(selection.focus, direction, navBounds);
        setSelection((current) => extendTo(current, focus));
        return;
      }
      applySelection(collapseTo(movePos(selection.anchor, direction, navBounds)));
      return;
    }
    // Excel row/column chords: Shift+Space selects the active row,
    // Ctrl+Space the active column. Handled BEFORE the printable branch —
    // Shift+Space used to fall through as a literal " " and open the cell
    // editor with a leading space (Windows round 3 finding #9).
    if (event.key === ' ' && (event.shiftKey || event.ctrlKey) && !event.metaKey) {
      event.preventDefault();
      if (event.shiftKey && !event.ctrlKey) {
        selectHeader('rows', selection.anchor.row, false);
      } else if (event.ctrlKey && !event.shiftKey) {
        selectHeader('cols', selection.anchor.col, false);
      }
      return;
    }
    // Typing on a selected cell starts Enter mode: the draft replaces the
    // content and arrow keys will commit-and-move.
    if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      startSpreadsheetCellEdit(selectedCell, event.key, 'enter');
    }
  };

  // Window-level shortcut fallback: keydowns whose target sits OUTSIDE the
  // ArtifactModeHost (document.body, the top nav tabs, app chrome) never
  // bubble through the host's root forwarder. That lets mod+A run the
  // webview's native whole-window select-all and lets mod+R reload the app
  // (mod+D opens a bookmark UI) instead of filling the selected range. The
  // session-bind autofocus makes this rare, but any later click on chrome
  // outside the host reopens the gap.
  // Bubble phase, NOT capture, so the React tree stays the primary path:
  // chords it consumed arrive here defaultPrevented (the grid handler
  // preventDefaults every chord it takes), and elements that own their
  // keyboard (the code panel, grid popovers) stopPropagation before the
  // event ever reaches window. Text fields keep the native input
  // select-all, and targets inside portaled overlays (dialogs, menus,
  // comboboxes — the Settings panel, the general chat popup) are left
  // alone. The handler reads fresh state through a render-synced ref (the
  // selectionLiveRef pattern) so the listener binds once per model
  // activation.
  const windowShortcutRef = useRef<(event: globalThis.KeyboardEvent) => void>(() => {});
  windowShortcutRef.current = (event) => {
    if (event.defaultPrevented) return;
    const target = event.target instanceof Element ? event.target : null;
    if (mustSwallowWebviewChord(event)) {
      // Suppress the dangerous webview default everywhere while a model is
      // active. Only app chrome/body focus performs the fill; text fields,
      // menus, and dialogs own their current interaction and get a no-op.
      event.preventDefault();
      if (event.repeat) return;
      if (target?.closest('textarea,input,[contenteditable="true"]')) return;
      if (target?.closest('[role="dialog"],[role="menu"],[role="listbox"]')) return;
      if (document.querySelector('[role="dialog"][aria-modal="true"]')) return;
      if (styleMenu !== null || cellMenu !== null || structureMenu !== null) return;
      if (structureChooser !== null || chartEdit !== null || sourceEditor !== null) return;
      const key = event.key.toLowerCase();
      void fillSelection(key === 'd' ? 'down' : 'right');
      return;
    }
    if (!mod(event) || event.shiftKey || event.key.toLowerCase() !== 'a') return;
    if (target?.closest('textarea,input,[contenteditable="true"]')) return;
    if (target?.closest('[role="dialog"],[role="menu"],[role="listbox"]')) return;
    // A MODAL dialog (Settings) owns the window while open even when focus
    // sits on body — target scoping alone would still select grid cells
    // underneath it. Standing down is all this handler does: SettingsOverlay's
    // modal guard preventDefaults the chord so the webview's native
    // select-all cannot highlight the app behind the overlay.
    if (document.querySelector('[role="dialog"][aria-modal="true"]')) return;
    // Grid popovers own the keyboard while open (same guard as the grid
    // handler, plus the axis chooser — its autofocus usually routes the
    // event into the role="menu" branch, but focus can sit on body).
    if (styleMenu !== null || cellMenu !== null || structureMenu !== null) return;
    if (structureChooser !== null || chartEdit !== null) return;
    event.preventDefault();
    if (!event.repeat) void selectAllCells();
  };
  useEffect(() => {
    if (!modelActive) return;
    const listener = (event: globalThis.KeyboardEvent) => windowShortcutRef.current(event);
    window.addEventListener('keydown', listener);
    return () => window.removeEventListener('keydown', listener);
  }, [modelActive]);

  // Capture Escape before WebKit/macOS can interpret it as "exit native
  // fullscreen". The spreadsheet claims it only while a copy/cut operation
  // is live; editors, dialogs and popovers retain their own Escape behavior.
  // Capture phase also closes the focus gap when the user clicked app chrome
  // outside the ArtifactModeHost after copying.
  const windowClipboardEscapeRef = useRef<(event: globalThis.KeyboardEvent) => void>(() => {});
  windowClipboardEscapeRef.current = (event) => {
    if (event.key !== 'Escape') return;
    if (!clipboardLiveRef.current && !clipboardCapturePromiseRef.current) return;
    const target = event.target instanceof Element ? event.target : null;
    if (editMode !== null || formulaBarFocused) return;
    if (target?.closest('textarea,input,[contenteditable="true"]')) return;
    if (target?.closest('[role="dialog"],[role="menu"],[role="listbox"]')) return;
    if (document.querySelector('[role="dialog"][aria-modal="true"]')) return;
    if (styleMenu !== null || cellMenu !== null || structureMenu !== null) return;
    if (structureChooser !== null || chartEdit !== null || sourceEditor !== null) return;
    event.preventDefault();
    event.stopPropagation();
    cancelClipboardOperation();
  };
  useEffect(() => {
    if (!modelActive) return;
    const listener = (event: globalThis.KeyboardEvent) => windowClipboardEscapeRef.current(event);
    window.addEventListener('keydown', listener, true);
    return () => window.removeEventListener('keydown', listener, true);
  }, [modelActive]);

  useImperativeHandle(ref, () => ({
    handleKeyDown,
    getExportData: () => ({
      columns: spreadsheetExportColumns(session, activeSheetName),
      rows: buildSpreadsheetExportRows(session, formula, activeSheetName),
    }),
    getActiveCell: () => ({
      cell: refFromPos(selection.anchor),
      row: selection.anchor.row,
      col: selection.anchor.col,
      sheetName: modelSheetName,
    }),
    editSource: (cell, source) => setSourceEditor({ cell, source }),
    liveCellValue: (sheetName, cellRef) => {
      if (sheetName !== modelSheetName) return null;
      return modelCellAtA1(cellRef)?.v ?? null;
    },
    revealCell: (sheetName, cellRef) => {
      const parsed = parseCellRef(cellRef);
      if (!parsed) return;
      const pos = { row: parsed.row, col: parsed.column };
      if (sheetName && sheetName !== modelSheetName) {
        // Cross-sheet: the sheet-switch effect restores the TARGET sheet's
        // remembered selection after the switch, so a same-tick
        // setSelection loses to it (the "first click lands on the old
        // cell" bug — twice). Seed that memory with the reveal target so
        // the restore itself lands on our cell, and keep the pending
        // reveal for the flash highlight.
        sheetSelectionMemoryRef.current.set(sheetName, {
          selection: collapseTo(pos),
          selectionAreas: [],
          headerAxis: null,
        });
        pendingRevealRef.current = { sheet: sheetName, pos };
        onSheetSelect(sheetName);
        return;
      }
      applyReveal(pos);
    },
  }));

  return (
    // The webview's native context menu (Reload / Inspect Element) must never
    // appear anywhere in the workspace — grid, toolbar, formula bar, sheet
    // tabs. Headers and cells open their own menus (their handlers run before
    // the event bubbles here); text inputs keep the native edit menu (see
    // lib/nativeContextMenu.ts).
    <div
      onContextMenu={suppressNativeContextMenu}
      className="flex h-full min-h-0 min-w-[920px] flex-col px-4 pb-4"
    >
      <SpreadsheetRibbon
        activeTab={ribbonTab}
        onTabChange={setRibbonTab}
        panels={{
          home: (
            <>
              <SpreadsheetRibbonGroup label="Clipboard">
                <SpreadsheetRibbonButton
                  icon={<ClipboardPaste className="h-4 w-4" />}
                  label="Paste Special"
                  title={`Paste Special (${pasteSpecialShortcutLabel()})`}
                  testId="spreadsheet-paste-special"
                  disabled={!modelActive}
                  onClick={() => setPasteSpecialOpen(true)}
                />
              </SpreadsheetRibbonGroup>
              <SpreadsheetRibbonGroup label="Font">
                <StyleToolbarButton
                  testId="spreadsheet-style-bold"
                  title="Bold the selection (Cmd/Ctrl+B)"
                  pressed={anchorStyles?.b === true}
                  onClick={() => toggleSelectionFontStyle('bold')}
                ><Bold className="h-4 w-4" /></StyleToolbarButton>
                <StyleToolbarButton
                  testId="spreadsheet-style-italic"
                  title="Italicize the selection (Cmd/Ctrl+I)"
                  pressed={anchorStyles?.i === true}
                  onClick={() => toggleSelectionFontStyle('italic')}
                ><Italic className="h-4 w-4" /></StyleToolbarButton>
                <StyleToolbarButton
                  testId="spreadsheet-style-underline"
                  title="Underline the selection (Cmd/Ctrl+U)"
                  pressed={anchorStyles?.u === true}
                  onClick={() => toggleSelectionFontStyle('underline')}
                ><Underline className="h-4 w-4" /></StyleToolbarButton>
                <StyleToolbarButton
                  testId="spreadsheet-style-font-color"
                  title="Font color"
                  pressed={styleMenu?.kind === 'font_color'}
                  onClick={(event) => openStyleMenu('font_color', event.currentTarget)}
                ><Baseline className="h-4 w-4" /></StyleToolbarButton>
                <StyleToolbarButton
                  testId="spreadsheet-style-fill-color"
                  title="Fill color"
                  pressed={styleMenu?.kind === 'fill_color'}
                  onClick={(event) => openStyleMenu('fill_color', event.currentTarget)}
                ><PaintBucket className="h-4 w-4" /></StyleToolbarButton>
                <StyleToolbarButton
                  testId="spreadsheet-style-borders"
                  title="Borders"
                  pressed={styleMenu?.kind === 'borders'}
                  onClick={(event) => openStyleMenu('borders', event.currentTarget)}
                ><Grid2x2 className="h-4 w-4" /></StyleToolbarButton>
              </SpreadsheetRibbonGroup>
              <SpreadsheetRibbonGroup label="Alignment">
                <StyleToolbarButton
                  testId="spreadsheet-style-align-left"
                  title="Align left"
                  pressed={anchorStyles?.al?.h === 'left'}
                  onClick={() => void applyStyleAction({ kind: 'align', h: 'left' })}
                ><AlignLeft className="h-4 w-4" /></StyleToolbarButton>
                <StyleToolbarButton
                  testId="spreadsheet-style-align-center"
                  title="Align center"
                  pressed={anchorStyles?.al?.h === 'center'}
                  onClick={() => void applyStyleAction({ kind: 'align', h: 'center' })}
                ><AlignCenter className="h-4 w-4" /></StyleToolbarButton>
                <StyleToolbarButton
                  testId="spreadsheet-style-align-right"
                  title="Align right"
                  pressed={anchorStyles?.al?.h === 'right'}
                  onClick={() => void applyStyleAction({ kind: 'align', h: 'right' })}
                ><AlignRight className="h-4 w-4" /></StyleToolbarButton>
              </SpreadsheetRibbonGroup>
              <SpreadsheetRibbonGroup label="Number">
                <SpreadsheetRibbonButton
                  icon={<Hash className="h-4 w-4" />}
                  label="Format"
                  title="Choose a number format (Cmd/Ctrl+Shift+N cycles common formats)"
                  pressed={styleMenu?.kind === 'number_format'}
                  testId="spreadsheet-style-number-format"
                  onClick={() => {
                    const anchor = formulaBarInputRef.current?.getBoundingClientRect();
                    setStyleMenu({
                      kind: 'number_format',
                      x: anchor?.left ?? 16,
                      y: anchor?.bottom ?? 120,
                    });
                  }}
                />
              </SpreadsheetRibbonGroup>
              <SpreadsheetRibbonGroup label="Intelligence">
                <label className="flex h-11 cursor-pointer flex-col items-center justify-center gap-1 rounded-md px-2 text-[10px] text-foreground-secondary hover:bg-background-hover hover:text-foreground">
                  <Switch
                    checked={autoColorEnabled}
                    onCheckedChange={setAutoColorEnabled}
                    data-testid="spreadsheet-autocolor"
                    aria-label="AutoColor"
                    className="h-4 w-7 border-0 data-[state=checked]:bg-[#5fbf76] data-[state=unchecked]:bg-foreground-muted/40 [&>span]:!h-3 [&>span]:!w-3 [&>span[data-state=checked]]:!translate-x-3 [&>span[data-state=unchecked]]:!translate-x-0"
                  />
                  AutoColor
                </label>
              </SpreadsheetRibbonGroup>
            </>
          ),
          insert: (
            <>
              <SpreadsheetRibbonGroup label="Charts">
                <SpreadsheetRibbonButton icon={<BarChart3 className="h-4 w-4" />} label="Bar" testId="spreadsheet-insert-bar-chart" onClick={() => void insertChartFromSelection('bar')} />
                <SpreadsheetRibbonButton icon={<LineChart className="h-4 w-4" />} label="Line" testId="spreadsheet-insert-line-chart" onClick={() => void insertChartFromSelection('line')} />
                <SpreadsheetRibbonButton icon={<PieChart className="h-4 w-4" />} label="Pie" testId="spreadsheet-insert-pie-chart" onClick={() => void insertChartFromSelection('pie')} />
              </SpreadsheetRibbonGroup>
              <SpreadsheetRibbonGroup label="Sparklines">
                <SpreadsheetRibbonButton icon={<AreaChart className="h-4 w-4" />} label="Sparkline" testId="spreadsheet-insert-sparkline" onClick={openCreateSparklineDialog} />
              </SpreadsheetRibbonGroup>
            </>
          ),
          page_layout: (
            <SpreadsheetRibbonGroup label="Sheet Options">
              <SpreadsheetRibbonToggle label="View Gridlines" checked={showGridlines} onChange={setShowGridlines} testId="spreadsheet-view-gridlines" />
            </SpreadsheetRibbonGroup>
          ),
          formulas: (
            <>
              <SpreadsheetRibbonGroup label="Functions">
                <SpreadsheetRibbonButton icon={<FunctionSquare className="h-4 w-4" />} label="Insert Function" onClick={() => setFunctionDialogOpen(true)} testId="spreadsheet-insert-function" />
              </SpreadsheetRibbonGroup>
              <SpreadsheetRibbonGroup label="Formula Auditing">
                <SpreadsheetRibbonButton icon={<Sigma className="h-4 w-4" />} label="Dependents" pressed={showDependents} onClick={() => setShowDependents((value) => !value)} testId="spreadsheet-dependents" title="Show precedents, direct dependents, and downstream affected cells" />
                <SpreadsheetRibbonButton icon={<Eye className="h-4 w-4" />} label="Show Formulas" pressed={showFormulas} onClick={() => setShowFormulas((value) => !value)} testId="spreadsheet-show-formulas" title="Show formulas instead of calculated values (Cmd/Ctrl+`)" />
              </SpreadsheetRibbonGroup>
            </>
          ),
          data: (
            <SpreadsheetRibbonGroup label="Sort & Filter">
              <SpreadsheetRibbonButton icon={<SortAsc className="h-4 w-4" />} label="Sort A–Z" onClick={() => void sortSelection('ascending')} testId="spreadsheet-sort-ascending" />
              <SpreadsheetRibbonButton icon={<SortDesc className="h-4 w-4" />} label="Sort Z–A" onClick={() => void sortSelection('descending')} testId="spreadsheet-sort-descending" />
              <SpreadsheetRibbonButton icon={<Filter className="h-4 w-4" />} label="Filter" pressed={filterState !== null} onClick={() => void toggleSelectionFilter()} testId="spreadsheet-filter-toggle" title="Show nonblank rows in the selected range; click again to clear" />
            </SpreadsheetRibbonGroup>
          ),
          view: (
            <SpreadsheetRibbonGroup label="Window">
              <SpreadsheetRibbonButton
                icon={<Snowflake className="h-4 w-4" />}
                label="Freeze Panes"
                testId="spreadsheet-freeze-panes"
                title="Freeze rows above and columns left of the active cell"
                onClick={() => void freezePanes(
                  Math.max(0, selection.anchor.row - 1),
                  Math.max(0, selection.anchor.col)
                )}
              />
              <SpreadsheetRibbonButton
                icon={<Eye className="h-4 w-4" />}
                label="Freeze Top Row"
                testId="spreadsheet-freeze-top-row"
                onClick={() => void freezePanes(1, frozenColumns)}
              />
              <SpreadsheetRibbonButton
                icon={<Eye className="h-4 w-4 rotate-90" />}
                label="Freeze First Column"
                testId="spreadsheet-freeze-first-column"
                onClick={() => void freezePanes(frozenRows, 1)}
              />
              <SpreadsheetRibbonButton
                icon={<X className="h-4 w-4" />}
                label="Unfreeze"
                testId="spreadsheet-unfreeze-panes"
                disabled={frozenRows === 0 && frozenColumns === 0}
                onClick={() => void freezePanes(0, 0)}
              />
            </SpreadsheetRibbonGroup>
          ),
          developer: (
            <SpreadsheetRibbonGroup label="Developer Tools">
              <SpreadsheetRibbonButton
                icon={<Code2 className="h-4 w-4" />}
                label="Code"
                pressed={codePanelOpen}
                disabled={!onCodePanelToggle}
                onClick={() => onCodePanelToggle?.()}
                testId="workmate-code-toggle"
                title={codePanelOpen ? 'Close the SQL / Python code panel' : 'Open the SQL / Python code panel'}
              />
            </SpreadsheetRibbonGroup>
          ),
        }}
      />
      {/* Formula row: selection address, real edit controls, shared formula
          buffer, then host-owned document lifecycle actions. */}
      <div
        className="sticky top-0 z-20 mb-2 flex h-10 shrink-0 items-center gap-1 border-b border-border bg-solid-base"
        data-testid="spreadsheet-toolbar"
      >
        <div
          className="shrink-0 truncate pr-3 text-right font-mono text-xs text-foreground"
          data-testid="spreadsheet-selection-label"
          title="Selection"
          style={{ width: MODEL_GUTTER_WIDTH }}
        >
          {ordinarySelectionVisible || crossSheetTargetChosen
            ? headerAxis
              ? headerSelectionLabel(headerAxis, selection)
              : selectionAreas.length > 0
                ? selectionAreasLabel([...selectionAreas, selection])
                : selectionLabel(selection)
            : ''}
        </div>
        <button
          type="button"
          aria-label="Cancel cell edit"
          title="Cancel cell edit (Escape)"
          disabled={!editingCell && !formulaBarFocused}
          data-testid="spreadsheet-formula-cancel"
          onMouseDown={(event) => event.preventDefault()}
          onClick={() => {
            formulaBarCancelRef.current = true;
            cancelSpreadsheetCellEdit();
            formulaBarInputRef.current?.blur();
          }}
          className="flex h-7 w-7 items-center justify-center rounded text-muted-foreground hover:bg-background-hover hover:text-status-red disabled:opacity-30"
        >
          <X className="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          aria-label="Accept cell edit"
          title="Accept cell edit (Enter)"
          disabled={!editingCell && !formulaBarFocused}
          data-testid="spreadsheet-formula-accept"
          onMouseDown={(event) => event.preventDefault()}
          onClick={() => {
            formulaBarCancelRef.current = true;
            setFormulaBarFocused(false);
            formulaBarInputRef.current?.blur();
            commitFormulaBar(null);
            // The checkmark is an edit-commit action, not a persistent
            // focus destination. Return keyboard ownership to the grid so
            // an immediate Cmd/Ctrl+Z reaches workbook history (and queues
            // behind the in-flight commit) exactly like pressing Enter.
            requestAnimationFrame(() => gridRegionRef.current?.focus({ preventScroll: true }));
          }}
          className="flex h-7 w-7 items-center justify-center rounded text-muted-foreground hover:bg-background-hover hover:text-status-green disabled:opacity-30"
        >
          <Check className="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          aria-label="Insert function"
          title="Insert function"
          data-testid="spreadsheet-formula-insert-function"
          onClick={() => setFunctionDialogOpen(true)}
          className="flex h-7 w-7 items-center justify-center rounded font-serif text-sm italic text-primary hover:bg-background-hover"
        >
          fx
        </button>
        <div className="min-w-0 flex-1 text-xs">
          {/* Range-finder colors: while editing a formula the input text goes
              transparent and a mirror renders the refs colored beneath the
              caret. */}
          <div className="relative">
            <input
              ref={formulaBarInputRef}
              aria-label="Formula"
              value={formula}
              onChange={(event) => updateCellDraft(event.target.value)}
              onScroll={(event) => {
                if (formulaBarMirrorRef.current) {
                  formulaBarMirrorRef.current.scrollLeft = event.currentTarget.scrollLeft;
                }
              }}
              onFocus={() => {
                // If the origin input unmounted without dispatching blur,
                // the transfer has still completed and the one-shot guard
                // must not leak into a future, unrelated cell edit.
                suppressNextEditorBlurCommitRef.current = false;
                formulaBarCancelRef.current = false;
                if (!editOriginRef.current) {
                  editOriginRef.current = {
                    revision: editRevision(),
                    sheetName: modelSheetName,
                    cell: selectedCell,
                    initialValue: cellContentFor(selectedCell),
                  };
                }
                setFormulaBarFocused(true);
              }}
              onBlur={() => {
                setFormulaBarFocused(false);
                if (formulaBarCancelRef.current) {
                  formulaBarCancelRef.current = false;
                  return;
                }
                commitFormulaBar();
              }}
              onKeyDownCapture={(event) => {
                const key = event.key.toLowerCase();
                if (mod(event) && !event.shiftKey && (key === 'pageup' || key === 'pagedown')) {
                  event.preventDefault();
                  event.stopPropagation();
                  if (!event.repeat) navigateSpreadsheetSheet(key === 'pageup' ? -1 : 1);
                }
              }}
              onKeyDown={(event) => {
                const direction = arrowDirection(event.key);
                if (direction && tryPointArrow(direction, event.shiftKey, mod(event))) {
                  event.preventDefault();
                  return;
                }
                if (event.key === 'Enter') {
                  event.preventDefault();
                  // Commit exactly once, leave text-edit focus, and advance
                  // from the edit's origin (including cross-sheet pointing).
                  // The blur generated here is deliberately suppressed.
                  formulaBarCancelRef.current = true;
                  setFormulaBarFocused(false);
                  event.currentTarget.blur();
                  // Excel parity: Ctrl+Enter commits without moving,
                  // Shift+Enter moves up, plain Enter moves down.
                  commitFormulaBar(
                    event.ctrlKey || event.metaKey
                      ? null
                      : event.shiftKey
                        ? 'up'
                        : 'down'
                  );
                  return;
                }
                if (event.key === 'Escape') {
                  event.preventDefault();
                  formulaBarCancelRef.current = true;
                  cancelSpreadsheetCellEdit();
                  setFormulaBarFocused(false);
                  event.currentTarget.blur();
                  return;
                }
                // Excel's F4 while editing: cycle the caret's reference
                // A1 -> $A$1 -> A$1 -> $A1 (navigation F4 = redo/repeat).
                if (event.key === 'F4') {
                  event.preventDefault();
                  const input = event.currentTarget;
                  const cycled = cycleReferenceAnchors(formula, input.selectionStart ?? formula.length);
                  if (!cycled) return;
                  updateCellDraft(cycled.text);
                  requestAnimationFrame(() => {
                    input.setSelectionRange(cycled.caret, cycled.caret);
                  });
                }
              }}
              className={cn(
                'w-full bg-transparent font-mono caret-foreground text-foreground outline-none',
                (editingCell || formulaBarFocused) && formula.startsWith('=')
                  ? 'text-transparent'
                  : editingCell && 'text-primary'
              )}
            />
            {(editingCell || formulaBarFocused) && formula.startsWith('=') && (
              <div
                ref={formulaBarMirrorRef}
                aria-hidden
                className="pointer-events-none absolute inset-0 overflow-hidden whitespace-pre font-mono text-foreground"
              >
                <FormulaRefText value={formula} />
              </div>
            )}
          </div>
        </div>
        {gridLensAnchors.length > 0 && (() => {
          const answerMapButton = (
            <button
              type="button"
              aria-pressed={gridLensOn}
              data-testid="spreadsheet-grid-lens-toggle"
              title="Show the cells referenced by the latest Workbench answer"
              onClick={toggleAnswerMap}
              className={cn(
                'h-7 rounded-md border px-2 text-xs font-medium',
                gridLensOn ? 'border-primary text-primary' : 'border-border text-muted-foreground'
              )}
            >
              Answer map
            </button>
          );
          // The lens toggle shares the formula row with the host document
          // actions; its sheet-reveal logic stays here with the grid state
          // it needs.
          return answerMapButton;
        })()}
        {documentActions && <div className="flex shrink-0 items-center gap-1">{documentActions}</div>}
      </div>
      {(session.importModel?.convertedFrom || session.importModel?.format.toLowerCase() === 'xls') && (
        <p
          role="note"
          data-testid="spreadsheet-legacy-xls-notice"
          title={session.importModel?.convertedFrom ? `Original file: ${session.importModel.convertedFrom}` : undefined}
          className="mb-2 shrink-0 text-xs leading-relaxed text-status-yellow"
        >
          {session.importModel?.convertedFrom ? 'Converted from XLS. Original file unchanged. ' : 'Legacy XLS: Values and formulas imported. '}
          Original formatting, charts, macros and other workbook features are not retained.
          {!session.importModel?.convertedFrom && ' Save changes as a new .xlsx file.'}
        </p>
      )}
      <div
        ref={gridRegionRef}
        data-testid="spreadsheet-grid-region"
        // Programmatic focus target for the session-bind autofocus (not in
        // the tab order); keydowns bubble from here through the host's root
        // forwarder before any click lands in the grid.
        tabIndex={-1}
        className="relative min-h-[320px] flex-1 overflow-hidden rounded-lg border border-border bg-background-secondary outline-none"
      >
        <div
          className="h-full w-full origin-top-left"
          data-testid="spreadsheet-zoom-canvas"
          data-zoom-percent={zoomPercent}
          style={{
            zoom: zoomPercent / 100,
          }}
        >
        {modelActive ? (
          <ModelSpreadsheetTable
            key={`${workbookViewKey}:${visibleSheetName}`}
            initialViewport={rememberedViewport}
            onViewportChange={(viewport) => {
              sheetViewportMemoryRef.current.set(visibleSheetName, viewport);
            }}
            scrollRef={modelScrollRef}
            onHorizontalViewportChange={updateHorizontalViewport}
            zoomPercent={zoomPercent}
            loadWarningHost={gridRegionRef}
            grid={modelGrid}
            autoColorEnabled={autoColorEnabled}
            showGridlines={showGridlines}
            showFormulas={showFormulas}
            filterState={filterState}
            modelId={modelId}
            charts={activeSheetCharts}
            chartSheetNames={chartSheetNames}
            chartSheetName={modelSheetName}
            chartsDataVersion={modelCharts.dataVersion}
            onChartDelete={deleteChart}
            onChartMove={moveChart}
            onChartResize={resizeChart}
            onChartEdit={(chartId, at) => setChartEdit({ chartId, ...at })}
            rowCount={modelRowCount}
            colCount={modelColCount}
            frozenRows={frozenRows}
            frozenColumns={frozenColumns}
            pendingHistoryCell={pendingHistoryCell}
            flashCell={flashCell}
            gridLensHighlights={gridLensHighlights}
            scrollCell={scrollCell}
            onApproachEdge={growGridExtents}
            marquee={clipboard && clipboard.sheetName === modelSheetName ? clipboard.rect : null}
            // Unqualified references in the draft belong to the formula's
            // origin sheet. Painting them on a temporary target sheet made
            // the old origin cell look like a second active cell.
            refHighlights={visibleRefHighlights}
            onReferenceMove={moveReferenceHighlight}
            headerAxis={headerAxis}
            onHeaderMouseDown={handleHeaderMouseDown}
            onHeaderMouseEnter={handleHeaderMouseEnter}
            onHeaderContextMenu={handleHeaderContextMenu}
            onCellContextMenu={handleCellContextMenu}
            onSourceOpen={onSourceOpen}
            onColumnWidthsCommit={(updates) => void applyColumnWidths(updates)}
            onRowHeightsCommit={(updates) => void applyRowHeights(updates)}
            selection={selection}
            selectionAreas={selectionAreas}
            selectionVisible={ordinarySelectionVisible}
            pointingHoverCell={crossSheetTargetActive ? crossSheetHoverCell : null}
            pointingTargetCell={
              crossSheetTargetActive && crossSheetTargetChosen
                ? refFromPos(selection.anchor)
                : null
            }
            editMode={editMode}
            cellDraft={cellDraft}
            onCellSelect={selectSpreadsheetCell}
            onCellMouseDown={handleCellMouseDown}
            onCellMouseEnter={handleCellMouseEnter}
            onCellEditStart={(cell) => {
              if (zoomPercent <= 20) setZoomPercent(30);
              startSpreadsheetCellEdit(cell);
            }}
            onCellDraftChange={updateCellDraft}
            onCellCommit={commitSpreadsheetCellEdit}
            onCellBlurCommit={commitSpreadsheetCellEditOnBlur}
            onCellEditCancel={cancelSpreadsheetCellEdit}
            onEditModeToggle={toggleCellEditMode}
            editorInputRef={editorInputRef}
            onEditorKey={endPointMode}
            onPointArrow={tryPointArrow}
            onSheetNavigate={navigateSpreadsheetSheet}
          />
        ) : importedGrid ? (
          <ImportedSpreadsheetTable
            key={`${workbookViewKey}:${visibleSheetName}`}
            initialViewport={rememberedViewport}
            onViewportChange={(viewport) => {
              sheetViewportMemoryRef.current.set(visibleSheetName, viewport);
            }}
            grid={importedGrid}
            selection={selection}
            selectionAreas={selectionAreas}
            editMode={editMode}
            cellDraft={cellDraft}
            onCellSelect={selectSpreadsheetCell}
            onCellMouseDown={handleCellMouseDown}
            onCellMouseEnter={handleCellMouseEnter}
            onCellEditStart={startSpreadsheetCellEdit}
            onCellDraftChange={updateCellDraft}
            onCellCommit={commitSpreadsheetCellEdit}
            onCellBlurCommit={commitSpreadsheetCellEditOnBlur}
            onCellEditCancel={cancelSpreadsheetCellEdit}
            onEditModeToggle={toggleCellEditMode}
            editorInputRef={editorInputRef}
            onEditorKey={endPointMode}
            onPointArrow={tryPointArrow}
            onSheetNavigate={navigateSpreadsheetSheet}
          />
        ) : (
          <DemoSpreadsheetTable
            selection={selection}
            selectionAreas={selectionAreas}
            editMode={editMode}
            cellDraft={cellDraft}
            onCellSelect={selectSpreadsheetCell}
            onCellMouseDown={handleCellMouseDown}
            onCellMouseEnter={handleCellMouseEnter}
            onCellEditStart={startSpreadsheetCellEdit}
            onCellDraftChange={updateCellDraft}
            onCellCommit={commitSpreadsheetCellEdit}
            onCellBlurCommit={commitSpreadsheetCellEditOnBlur}
            onCellEditCancel={cancelSpreadsheetCellEdit}
            onEditModeToggle={toggleCellEditMode}
            editorInputRef={editorInputRef}
            onEditorKey={endPointMode}
            onPointArrow={tryPointArrow}
            onSheetNavigate={navigateSpreadsheetSheet}
          />
        )}
        </div>
      </div>
      {/* Keep the footer's zoom controls clear of the floating Workmate button. */}
      <div className="flex min-w-0 shrink-0 items-center justify-between gap-3 pr-16">
        {sheetTabs.length > 0 ? (
          <SpreadsheetSheetTabs
            sheets={sheetTabs}
            activeSheetName={activeSheetName}
            onSheetPointerDown={prepareSheetPointerDown}
            onSheetSelect={selectSpreadsheetSheet}
            onSheetAdd={() => void addSpreadsheetSheet()}
            onSheetRename={renameSpreadsheetSheet}
            onSheetDelete={deleteSpreadsheetSheet}
            onSheetMoveOrCopy={moveOrCopySpreadsheetSheet}
            onSheetTabColor={setSpreadsheetSheetTabColor}
            currentWorkbook={{
              modelId: modelId ?? '',
              title: session.title || session.sourcePath?.split(/[\\/]/).pop() || 'Current spreadsheet',
              sourcePath: session.sourcePath,
              sheetNames: sheetTabs.map((sheet) => sheet.name),
            }}
            transferTargets={sheetTransferTargets}
            onTransferTargetsRefresh={refreshSheetTransferTargets}
            addingSheet={addingSheet}
            addDisabled={
              !modelId ||
              !modelGrid.sheetNames ||
              addingSheet ||
              Boolean(pendingSheetSelectionName) ||
              pendingModelOps > 0 ||
              editingCell ||
              formulaBarFocused ||
              crossSheetPointing
            }
            renameDisabled={
              !modelId ||
              Boolean(pendingSheetSelectionName) ||
              pendingModelOps > 0 ||
              editingCell ||
              formulaBarFocused ||
              crossSheetPointing
            }
            structureDisabled={
              !modelId ||
              Boolean(pendingSheetSelectionName) ||
              pendingModelOps > 0 ||
              editingCell ||
              formulaBarFocused ||
              crossSheetPointing
            }
          />
        ) : <span />}
        {modelActive && (
          <SpreadsheetHorizontalScrollControls
            viewport={horizontalViewport}
            onScroll={(scrollLeft) => {
              if (modelScrollRef.current) modelScrollRef.current.scrollLeft = scrollLeft;
            }}
            onStep={scrollSpreadsheetOneColumn}
          />
        )}
        <div className="flex shrink-0 items-center gap-3">
          {footerAccessory}
          <SpreadsheetZoomControls
            value={zoomPercent}
            onChange={setZoomPercent}
          />
        </div>
      </div>
      {importedGrid && (importedGrid.visibleRows < importedGrid.totalRows || importedGrid.visibleColumns < importedGrid.totalColumns) && (
        <div className="mt-2 text-xs text-muted-foreground">
          Showing {importedGrid.visibleRows} of {importedGrid.totalRows} rows and {importedGrid.visibleColumns} of {importedGrid.totalColumns} columns.
        </div>
      )}
      {mechanics && (
        <div className="mt-3 rounded-lg border border-primary/35 bg-primary/10 p-3 text-xs">
          <div className="font-semibold text-foreground">Formula mechanics for {selectedCell}</div>
          <div className="mt-2 grid gap-2 md:grid-cols-3">
            <div>Precedents: {mechanics.precedents.length ? mechanics.precedents.join(', ') : 'No parsed precedents'}</div>
            <div>
              Direct dependents:{' '}
              {mechanics.direct.length ? mechanics.direct.join(', ') : 'No parsed dependents'}
            </div>
            <div>
              All downstream:{' '}
              {mechanics.downstream.length
                ? mechanics.downstream.join(', ')
                : 'No affected cells'}
            </div>
          </div>
        </div>
      )}
      {structureMenu && headerAxis && (
        <GridContextMenu
          x={structureMenu.x}
          y={structureMenu.y}
          testId="spreadsheet-structure-menu"
          items={structuralActions(headerAxis, selection).map((action) => ({
            label: action.label,
            action: () => void applyStructuralAction(action),
          }))}
          onClose={() => setStructureMenu(null)}
        />
      )}
      {cellMenu && (
        <GridContextMenu
          x={cellMenu.x}
          y={cellMenu.y}
          testId="spreadsheet-cell-menu"
          items={cellMenuItems(cellMenu)}
          onClose={() => setCellMenu(null)}
        />
      )}
      {styleMenu?.kind === 'borders' && (
        <BorderStyleMenu
          x={styleMenu.x}
          y={styleMenu.y}
          style={borderStyle}
          onStyleChange={setBorderStyle}
          onApply={(action) => void applyStyleAction(action)}
          onClose={closeStyleMenu}
        />
      )}
      {styleMenu?.kind === 'number_format' && (
        <NumberFormatMenu
          x={styleMenu.x}
          y={styleMenu.y}
          currentFormat={modelCellAtA1(selectedCell)?.nf ?? 'General'}
          onApply={(format) => void chooseSelectionNumberFormat(format)}
          onClose={closeStyleMenu}
        />
      )}
      {styleMenu && (styleMenu.kind === 'font_color' || styleMenu.kind === 'fill_color') && (
        <PaletteSwatchMenu
          x={styleMenu.x}
          y={styleMenu.y}
          testId={
            styleMenu.kind === 'font_color'
              ? 'spreadsheet-font-color-menu'
              : 'spreadsheet-fill-color-menu'
          }
          clearLabel={styleMenu.kind === 'font_color' ? 'Automatic' : 'No fill'}
          onPick={(hex) =>
            void applyStyleAction(
              styleMenu.kind === 'font_color'
                ? { kind: 'font_color', color: hex }
                : { kind: 'fill_color', color: hex }
            )
          }
          onClear={() =>
            void applyStyleAction(
              styleMenu.kind === 'font_color'
                ? { kind: 'font_color', color: null }
                : { kind: 'fill_color', color: null }
            )
          }
          onClose={closeStyleMenu}
        />
      )}
      {structureChooser && (
        <StructureAxisChooser
          x={structureChooser.x}
          y={structureChooser.y}
          kind={structureChooser.kind}
          onPick={confirmStructureChooser}
          onClose={() => {
            setStructureChooser(null);
            focusActiveCell();
          }}
        />
      )}
      {chartEdit && chartBeingEdited && (
        <ChartEditPanel
          key={chartEdit.chartId}
          x={chartEdit.x}
          y={chartEdit.y}
          chart={chartBeingEdited}
          onApply={(spec) => void applyChartSpecEdit(chartEdit.chartId, spec)}
          onClose={closeChartEdit}
        />
      )}
      <InsertFunctionDialog
        open={functionDialogOpen}
        onClose={() => setFunctionDialogOpen(false)}
        onInsert={(name) => {
          const input = formulaBarInputRef.current;
          const current = formula.startsWith('=') ? formula : '=';
          // A non-formula cell can leave the input caret at position zero.
          // Function insertion always preserves Excel's leading `=` and
          // clamps a stale DOM caret to the canonical formula draft.
          const caret = Math.max(1, Math.min(input?.selectionStart ?? current.length, current.length));
          const text = `${current.slice(0, caret)}${name}(${current.slice(caret)}`;
          const nextCaret = caret + name.length + 1;
          updateCellDraft(text);
          setEditMode('edit');
          setFunctionDialogOpen(false);
          requestAnimationFrame(() => {
            input?.focus();
            input?.setSelectionRange(nextCaret, nextCaret);
          });
        }}
      />
      <PasteSpecialDialog
        open={pasteSpecialOpen}
        onClose={() => setPasteSpecialOpen(false)}
        onPaste={(options) => void pasteClipboardSpecial(options)}
      />
      {sparklineDialog && (
        <SparklineDialog
          key={`${sparklineDialog.mode}:${sparklineDialog.chartId ?? 'new'}`}
          mode={sparklineDialog.mode}
          initialValue={sparklineDialog.initialValue}
          busy={sparklineDialogBusy}
          error={sparklineDialogError}
          onClose={closeSparklineDialog}
          onSubmit={(value) => void applySparklineDialog(value)}
        />
      )}
      <CellSourceDialog
        key={sourceEditor ? `${sourceEditor.cell}:${sourceEditor.source?.id ?? 'new'}` : 'closed'}
        open={sourceEditor !== null}
        sheetName={modelSheetName}
        cell={sourceEditor?.cell ?? selectedCell}
        source={sourceEditor?.source ?? null}
        onAttach={attachCellSource}
        onRemove={removeCellSource}
        onClose={() => {
          setSourceEditor(null);
          focusActiveCell();
        }}
      />
    </div>
  );
});

function InsertFunctionDialog({
  open,
  onClose,
  onInsert,
}: {
  open: boolean;
  onClose: () => void;
  onInsert: (name: string) => void;
}) {
  const [query, setQuery] = useState('');
  const matches = FORMULA_FUNCTIONS.filter((name) =>
    name.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase())
  ).slice(0, 40);
  return (
    <Dialog open={open} onOpenChange={(next) => !next && onClose()}>
      <DialogContent className="border-border bg-[var(--gw-solid-base)] sm:max-w-md" data-testid="spreadsheet-function-dialog">
        <DialogHeader>
          <DialogTitle>Insert Function</DialogTitle>
          <DialogDescription>Choose an engine-supported function to insert at the formula-bar caret.</DialogDescription>
        </DialogHeader>
        <Input
          autoFocus
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          placeholder="Search functions"
          aria-label="Search functions"
        />
        <div className="max-h-64 overflow-y-auto rounded-md border border-border p-1">
          {matches.map((name) => (
            <button
              key={name}
              type="button"
              onClick={() => onInsert(name)}
              className="flex h-8 w-full items-center rounded px-2 font-mono text-xs text-foreground-secondary hover:bg-background-hover hover:text-foreground"
            >
              {name}
            </button>
          ))}
          {matches.length === 0 && <div className="p-3 text-xs text-muted-foreground">No matching function.</div>}
        </div>
      </DialogContent>
    </Dialog>
  );
}

function PasteSpecialDialog({
  open,
  onClose,
  onPaste,
}: {
  open: boolean;
  onClose: () => void;
  onPaste: (options: PasteSpecialOptions) => void;
}) {
  const [type, setType] = useState<PasteSpecialOptions['type']>('all');
  const [operation, setOperation] = useState<PasteSpecialOptions['operation']>('none');
  const [skipBlanks, setSkipBlanks] = useState(false);
  const [transpose, setTranspose] = useState(false);
  useEffect(() => {
    if (!open) return;
    setType('all');
    setOperation('none');
    setSkipBlanks(false);
    setTranspose(false);
  }, [open]);
  const submit = () => onPaste({ type, operation, skipBlanks, transpose });
  const typeOptions: Array<[PasteSpecialOptions['type'], string, string]> = [
    ['all', 'A', 'All'],
    ['formulas', 'F', 'Formulas'],
    ['values', 'V', 'Values'],
    ['formats', 'T', 'Formats'],
  ];
  const operationOptions: Array<[PasteSpecialOptions['operation'], string, string]> = [
    ['none', 'N', 'None'],
    ['add', '+', 'Add'],
    ['subtract', '−', 'Subtract'],
    ['multiply', '×', 'Multiply'],
    ['divide', '÷', 'Divide'],
  ];
  return (
    <Dialog open={open} onOpenChange={(next) => !next && onClose()}>
      <DialogContent
        className="border-border bg-[var(--gw-solid-base)] sm:max-w-lg"
        data-testid="spreadsheet-paste-special-dialog"
        onKeyDown={(event) => {
          if (event.key === 'Enter') {
            event.preventDefault();
            submit();
            return;
          }
          if (event.metaKey || event.ctrlKey || event.altKey) return;
          const key = event.key === '-' ? '−' : event.key === '*' ? '×' : event.key === '/' ? '÷' : event.key.toUpperCase();
          const selectedType = typeOptions.find(([, shortcut]) => shortcut === key)?.[0];
          const selectedOperation = operationOptions.find(([, shortcut]) => shortcut === key)?.[0];
          if (selectedType) setType(selectedType);
          else if (selectedOperation) setOperation(selectedOperation);
          else if (key === 'B') setSkipBlanks((value) => !value);
          else if (key === 'R') setTranspose((value) => !value);
          else return;
          event.preventDefault();
        }}
      >
        <DialogHeader>
          <DialogTitle>Paste Special</DialogTitle>
          <DialogDescription>{pasteSpecialShortcutLabel()} opens this dialog. Press the shown letter, then Enter.</DialogDescription>
        </DialogHeader>
        <div className="grid gap-5 sm:grid-cols-2">
          <fieldset className="space-y-1">
            <legend className="mb-2 text-xs font-semibold text-foreground">Paste</legend>
            {typeOptions.map(([value, shortcut, label]) => (
              <label key={value} className="flex h-8 items-center gap-2 rounded px-2 text-xs text-foreground-secondary hover:bg-background-hover">
                <input type="radio" name="paste-type" checked={type === value} onChange={() => setType(value)} className="accent-primary" />
                <kbd className="w-4 font-mono text-primary">{shortcut}</kbd>{label}
              </label>
            ))}
          </fieldset>
          <fieldset className="space-y-1">
            <legend className="mb-2 text-xs font-semibold text-foreground">Operation</legend>
            {operationOptions.map(([value, shortcut, label]) => (
              <label key={value} className="flex h-8 items-center gap-2 rounded px-2 text-xs text-foreground-secondary hover:bg-background-hover">
                <input type="radio" name="paste-operation" checked={operation === value} onChange={() => setOperation(value)} className="accent-primary" />
                <kbd className="w-4 font-mono text-primary">{shortcut}</kbd>{label}
              </label>
            ))}
          </fieldset>
        </div>
        <div className="flex gap-6 border-t border-border pt-3 text-xs text-foreground-secondary">
          <label className="flex items-center gap-2"><input type="checkbox" checked={skipBlanks} onChange={(event) => setSkipBlanks(event.target.checked)} className="accent-primary" /><kbd className="font-mono text-primary">B</kbd> Skip blanks</label>
          <label className="flex items-center gap-2"><input type="checkbox" checked={transpose} onChange={(event) => setTranspose(event.target.checked)} className="accent-primary" /><kbd className="font-mono text-primary">R</kbd> Transpose</label>
        </div>
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>Cancel</Button>
          <Button type="button" onClick={submit} data-testid="spreadsheet-paste-special-apply">Paste</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** One entry of a grid context menu: a label plus what clicking it does. */
interface GridMenuItem {
  label: string;
  action: () => void;
}

function CellSourceDialog({
  open,
  sheetName,
  cell,
  source,
  onAttach,
  onRemove,
  onClose,
}: {
  open: boolean;
  sheetName: string;
  cell: string;
  source: SpreadsheetGridCellSource | null;
  onAttach: (source: { title: string; uri?: string; excerpt?: string }) => Promise<boolean>;
  onRemove: (cell: string) => Promise<boolean>;
  onClose: () => void;
}) {
  const [title, setTitle] = useState(source?.title ?? '');
  const [uri, setUri] = useState(source?.uri ?? '');
  const [excerpt, setExcerpt] = useState(source?.excerpt ?? '');
  const [saving, setSaving] = useState(false);
  const canAttach = title.trim().length > 0 && !saving;
  const editing = source !== null;

  return (
    <Dialog open={open} onOpenChange={(next) => !next && onClose()}>
      <DialogContent
        className="border-border bg-[var(--gw-solid-base)] sm:max-w-md"
        data-testid="spreadsheet-source-dialog"
      >
        <DialogHeader>
          <DialogTitle>{editing ? 'Edit' : 'Attach'} source for {cell}</DialogTitle>
          <DialogDescription>
            Save a source name and an optional quote or link with {sheetName}!{cell}.
          </DialogDescription>
        </DialogHeader>
        <form
          className="space-y-4"
          onSubmit={(event) => {
            event.preventDefault();
            if (!canAttach) return;
            setSaving(true);
            void onAttach({
              title: title.trim(),
              uri: uri.trim(),
              excerpt: excerpt.trim() || undefined,
            }).then((attached) => {
              setSaving(false);
              if (attached) onClose();
            });
          }}
        >
          <label className="block space-y-1 text-xs font-medium text-foreground">
            <span>Source title</span>
            <Input
              value={title}
              onChange={(event) => setTitle(event.target.value)}
              placeholder="FY26 10-K"
              autoFocus
              data-testid="spreadsheet-source-title"
            />
          </label>
          <label className="block space-y-1 text-xs font-medium text-foreground">
            <span>URL or file path (optional)</span>
            <Input
              value={uri}
              onChange={(event) => setUri(event.target.value)}
              placeholder="https://example.com/report"
              data-testid="spreadsheet-source-uri"
            />
          </label>
          <label className="block space-y-1 text-xs font-medium text-foreground">
            <span>Supporting excerpt (optional)</span>
            <Textarea
              value={excerpt}
              onChange={(event) => setExcerpt(event.target.value)}
              rows={3}
              placeholder="The exact sentence or figure supporting this cell"
              data-testid="spreadsheet-source-excerpt"
            />
          </label>
          <DialogFooter className="sm:justify-between">
            {editing ? (
              <Button
                type="button"
                variant="destructive"
                disabled={saving}
                data-testid="spreadsheet-source-remove"
                onClick={() => {
                  setSaving(true);
                  void onRemove(cell).then((removed) => {
                    setSaving(false);
                    if (removed) onClose();
                  });
                }}
              >
                Remove source
              </Button>
            ) : <span />}
            <div className="flex justify-end gap-2">
              <Button type="button" variant="outline" onClick={onClose} disabled={saving}>
                Cancel
              </Button>
              <Button type="submit" disabled={!canAttach} data-testid="spreadsheet-source-attach">
                {saving ? 'Saving…' : editing ? 'Save source' : 'Attach source'}
              </Button>
            </div>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

const GRID_MENU_ITEM_CLASSES =
  'flex w-full select-none items-center rounded-sm px-2 py-1.5 text-left text-sm outline-none hover:bg-accent hover:text-accent-foreground focus:bg-accent focus:text-accent-foreground';

/**
 * Minimal right-click menu (header structural edits, cell Cut/Copy/...),
 * styled on the dropdown-menu tokens (no @radix-ui/react-context-menu in
 * the tree). Picking an item runs it and closes the menu; a full-viewport
 * backdrop closes it on any outside press; Escape too.
 */
function GridContextMenu({
  x,
  y,
  items,
  testId,
  onClose,
}: {
  x: number;
  y: number;
  items: GridMenuItem[];
  testId: string;
  onClose: () => void;
}) {
  useEffect(() => {
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);
  return (
    <>
      <div
        className="fixed inset-0 z-40"
        onMouseDown={onClose}
        onContextMenu={(event) => {
          event.preventDefault();
          onClose();
        }}
      />
      <div
        role="menu"
        data-testid={testId}
        className="fixed z-50 min-w-[12rem] overflow-hidden rounded-md border border-border bg-popover p-1 text-popover-foreground shadow-md"
        style={{
          top: Math.min(y, window.innerHeight - items.length * 34 - 16),
          left: Math.min(x, window.innerWidth - 208),
        }}
      >
        {items.map((item) => (
          <button
            type="button"
            role="menuitem"
            key={item.label}
            onClick={() => {
              item.action();
              onClose();
            }}
            className={GRID_MENU_ITEM_CLASSES}
          >
            {item.label}
          </button>
        ))}
      </div>
    </>
  );
}

const BORDER_STYLE_CHOICES: Array<{ value: SpreadsheetBorderStyle; label: string }> = [
  { value: 'thin', label: 'Thin' },
  { value: 'medium', label: 'Medium' },
  { value: 'thick', label: 'Thick' },
  { value: 'double', label: 'Double' },
];

type BorderPreviewKind =
  | 'all'
  | 'outline'
  | 'top'
  | 'bottom'
  | 'left'
  | 'right'
  | 'none'
  | 'top_bottom'
  | 'top_thick_bottom'
  | 'bottom_double';

/** Track D slice 3 border popover: line style is sticky for the ordinary
 * edge commands; compound Excel presets carry their named fixed styles.
 * Every pick still routes through one `set_cell_styles` batch. */
function BorderStyleMenu({
  x,
  y,
  style,
  onStyleChange,
  onApply,
  onClose,
}: {
  x: number;
  y: number;
  style: SpreadsheetBorderStyle;
  onStyleChange: (style: SpreadsheetBorderStyle) => void;
  onApply: (action: StyleAction) => void;
  onClose: () => void;
}) {
  useEffect(() => {
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);

  const apply = (action: StyleAction) => {
    onApply(action);
    onClose();
  };
  const ordinary: Array<{
    label: string;
    preview: BorderPreviewKind;
    edges: Extract<StyleAction, { kind: 'border' }>['edges'];
  }> = [
    { label: 'All borders', preview: 'all', edges: 'all' },
    { label: 'Outline', preview: 'outline', edges: 'outline' },
    { label: 'Top border', preview: 'top', edges: 'top' },
    { label: 'Bottom border', preview: 'bottom', edges: 'bottom' },
    { label: 'Left border', preview: 'left', edges: 'left' },
    { label: 'Right border', preview: 'right', edges: 'right' },
    { label: 'No borders', preview: 'none', edges: 'none' },
  ];
  const compound: Array<{
    label: string;
    preview: BorderPreviewKind;
    preset: Extract<StyleAction, { kind: 'border_compound' }>['preset'];
  }> = [
    { label: 'Top and Bottom Border', preview: 'top_bottom', preset: 'top_bottom' },
    {
      label: 'Top and Thick Bottom Border',
      preview: 'top_thick_bottom',
      preset: 'top_thick_bottom',
    },
    { label: 'Bottom Double Border', preview: 'bottom_double', preset: 'bottom_double' },
  ];

  return (
    <>
      <div
        className="fixed inset-0 z-40"
        onMouseDown={onClose}
        onContextMenu={(event) => {
          event.preventDefault();
          onClose();
        }}
      />
      <div
        role="menu"
        data-testid="spreadsheet-borders-menu"
        className="fixed z-50 max-h-[calc(100vh-1rem)] w-60 overflow-y-auto rounded-md border border-border bg-popover p-1 text-popover-foreground shadow-md"
        style={{
          top: Math.max(8, Math.min(y, window.innerHeight - 504)),
          left: Math.max(8, Math.min(x, window.innerWidth - 248)),
        }}
        onKeyDown={(event) => {
          if (mustSwallowWebviewChord(event)) event.preventDefault();
          event.stopPropagation();
          if (event.key === 'Escape') {
            event.preventDefault();
            onClose();
            return;
          }
          if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
          event.preventDefault();
          const options = Array.from(
            event.currentTarget.querySelectorAll<HTMLElement>(
              '[role="menuitem"], [role="menuitemradio"]'
            )
          );
          const focused = options.indexOf(document.activeElement as HTMLElement);
          const offset = event.key === 'ArrowDown' ? 1 : -1;
          options[(focused + offset + options.length) % options.length]?.focus();
        }}
      >
        <div className="px-2 pb-1 pt-1 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
          Line style
        </div>
        <div className="grid grid-cols-2 gap-1 px-1 pb-1">
          {BORDER_STYLE_CHOICES.map((choice) => (
            <button
              type="button"
              role="menuitemradio"
              aria-checked={style === choice.value}
              autoFocus={style === choice.value}
              data-testid={`spreadsheet-border-style-${choice.value}`}
              key={choice.value}
              onClick={() => onStyleChange(choice.value)}
              className={cn(
                'flex h-7 items-center gap-2 rounded-sm px-2 text-xs hover:bg-accent focus:bg-accent focus:outline-none',
                style === choice.value && 'bg-accent text-accent-foreground'
              )}
            >
              <BorderLineSample style={choice.value} />
              {choice.label}
            </button>
          ))}
        </div>
        <div role="separator" className="my-1 border-t border-border" />
        {ordinary.map((item) => (
          <button
            type="button"
            role="menuitem"
            key={item.label}
            data-testid={`spreadsheet-border-command-${item.preview}`}
            onClick={() =>
              apply({
                kind: 'border',
                edges: item.edges,
                ...(item.edges === 'none' ? {} : { style }),
              })
            }
            className={cn(GRID_MENU_ITEM_CLASSES, 'gap-2')}
          >
            <BorderPreview kind={item.preview} style={style} />
            {item.label}
          </button>
        ))}
        <div role="separator" className="my-1 border-t border-border" />
        <div className="px-2 pb-1 pt-0.5 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
          Compound
        </div>
        {compound.map((item) => (
          <button
            type="button"
            role="menuitem"
            key={item.label}
            data-testid={`spreadsheet-border-command-${item.preview}`}
            onClick={() => apply({ kind: 'border_compound', preset: item.preset })}
            className={cn(GRID_MENU_ITEM_CLASSES, 'gap-2')}
          >
            <BorderPreview kind={item.preview} style={style} />
            {item.label}
          </button>
        ))}
      </div>
    </>
  );
}

function borderPreviewWidth(style: SpreadsheetBorderStyle): number {
  return style === 'thin' ? 1 : style === 'medium' ? 2 : 3;
}

function BorderLineSample({ style }: { style: SpreadsheetBorderStyle }) {
  return (
    <span
      aria-hidden
      className="block w-7 shrink-0"
      style={{
        height: style === 'double' ? 3 : borderPreviewWidth(style),
        borderTop: style === 'double' ? '3px double currentColor' : undefined,
        backgroundColor: style === 'double' ? undefined : 'currentColor',
      }}
    />
  );
}

function BorderPreview({
  kind,
  style,
}: {
  kind: BorderPreviewKind;
  style: SpreadsheetBorderStyle;
}) {
  const edges = (() => {
    switch (kind) {
      case 'all':
        return { top: style, bottom: style, left: style, right: style, horizontal: style, vertical: style };
      case 'outline':
        return { top: style, bottom: style, left: style, right: style };
      case 'top':
        return { top: style };
      case 'bottom':
        return { bottom: style };
      case 'left':
        return { left: style };
      case 'right':
        return { right: style };
      case 'top_bottom':
        return { top: 'thin' as const, bottom: 'thin' as const };
      case 'top_thick_bottom':
        return { top: 'thin' as const, bottom: 'thick' as const };
      case 'bottom_double':
        return { bottom: 'double' as const };
      case 'none':
        return {};
    }
  })();
  return (
    <span
      aria-hidden
      data-testid={`spreadsheet-border-preview-${kind}`}
      className="relative block h-4 w-5 shrink-0 border border-muted-foreground/35"
    >
      {(['top', 'bottom', 'left', 'right', 'horizontal', 'vertical'] as const).map((edge) => {
        const edgeStyle = edges[edge];
        if (!edgeStyle) return null;
        const width = borderPreviewWidth(edgeStyle);
        const horizontal = edge === 'top' || edge === 'bottom' || edge === 'horizontal';
        const position: CSSProperties =
          edge === 'top'
            ? { top: -1, left: -1, right: -1 }
            : edge === 'bottom'
              ? { bottom: -1, left: -1, right: -1 }
              : edge === 'left'
                ? { left: -1, top: -1, bottom: -1 }
                : edge === 'right'
                  ? { right: -1, top: -1, bottom: -1 }
                  : edge === 'horizontal'
                    ? { left: 0, right: 0, top: '50%' }
                    : { top: 0, bottom: 0, left: '50%' };
        return (
          <span
            key={edge}
            className="absolute block text-foreground"
            style={{
              ...position,
              ...(edgeStyle === 'double'
                ? horizontal
                  ? { height: 3, borderTop: '3px double currentColor' }
                  : { width: 3, borderLeft: '3px double currentColor' }
                : horizontal
                  ? { height: width, backgroundColor: 'currentColor' }
                  : { width, backgroundColor: 'currentColor' }),
            }}
          />
        );
      })}
      {kind === 'none' && (
        <>
          <span className="absolute left-0 top-1/2 h-px w-full rotate-[35deg] bg-status-red" />
          <span className="absolute left-0 top-1/2 h-px w-full -rotate-[35deg] bg-status-red" />
        </>
      )}
    </span>
  );
}

/**
 * One compact (8x8) icon button of the style toolbar. `pressed` renders the
 * toggle state (bold on the anchor, the open popover's trigger) and lands
 * in aria-pressed for tests and assistive tech.
 */
function StyleToolbarButton({
  testId,
  title,
  pressed,
  onClick,
  children,
}: {
  testId: string;
  title: string;
  pressed: boolean;
  onClick: (event: MouseEvent<HTMLButtonElement>) => void;
  children: ReactNode;
}) {
  return (
    <Button
      type="button"
      variant="ghost"
      size="sm"
      data-testid={testId}
      title={title}
      aria-pressed={pressed}
      onClick={onClick}
      className={cn(
        'h-8 w-8 shrink-0 p-0 text-foreground-secondary hover:bg-background-hover hover:text-foreground',
        pressed && 'bg-background-hover text-foreground'
      )}
    >
      {children}
    </Button>
  );
}

/**
 * One compact chooser over the canonical Excel-compatible format catalog.
 * Presets and custom codes both leave through the same `onApply(code)`
 * interface; persistence, undo, charts, and export therefore see identical
 * format strings instead of UI-specific enums.
 */
function NumberFormatMenu({
  x,
  y,
  currentFormat,
  onApply,
  onClose,
}: {
  x: number;
  y: number;
  currentFormat: string;
  onApply: (format: string) => void;
  onClose: () => void;
}) {
  const initialCategory = chooserCategoryForNumberFormat(currentFormat);
  const [category, setCategory] = useState<SpreadsheetNumberFormatCategory>(initialCategory);
  const [customCode, setCustomCode] = useState(
    initialCategory === 'custom' ? currentFormat : '#,##0.00'
  );
  const categoryDefinition = SPREADSHEET_NUMBER_FORMAT_CATEGORIES.find(
    (candidate) => candidate.id === category
  ) ?? SPREADSHEET_NUMBER_FORMAT_CATEGORIES[0];
  const customError = category === 'custom'
    ? spreadsheetNumberFormatCodeError(customCode)
    : null;

  useEffect(() => {
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);

  const apply = (format: string) => {
    onApply(format.trim() || 'General');
    onClose();
  };

  return (
    <>
      <div
        className="fixed inset-0 z-40"
        onMouseDown={onClose}
        onContextMenu={(event) => {
          event.preventDefault();
          onClose();
        }}
      />
      <div
        role="dialog"
        aria-label="Number format"
        data-testid="spreadsheet-number-format-menu"
        className="fixed z-50 flex max-h-[min(34rem,calc(100vh-1rem))] w-[22rem] flex-col overflow-hidden rounded-md border border-border bg-popover text-popover-foreground shadow-md"
        style={{
          top: Math.max(8, Math.min(y, window.innerHeight - 552)),
          left: Math.max(8, Math.min(x, window.innerWidth - 360)),
        }}
        onKeyDown={(event) => {
          if (mustSwallowWebviewChord(event)) event.preventDefault();
          event.stopPropagation();
        }}
      >
        <div className="border-b border-border p-3">
          <div className="mb-2 text-xs font-semibold text-foreground">Number format</div>
          <Select
            value={category}
            onValueChange={(value) => setCategory(value as SpreadsheetNumberFormatCategory)}
          >
            <SelectTrigger
              className="h-8 text-xs"
              data-testid="spreadsheet-number-format-category"
              aria-label="Format category"
            >
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {SPREADSHEET_NUMBER_FORMAT_CATEGORIES.map((candidate) => (
                <SelectItem key={candidate.id} value={candidate.id} className="text-xs">
                  {candidate.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>

        {category === 'custom' ? (
          <div className="space-y-3 p-3">
            <label className="block text-[11px] font-medium text-muted-foreground" htmlFor="spreadsheet-custom-number-format">
              Excel-compatible format code
            </label>
            <Input
              id="spreadsheet-custom-number-format"
              data-testid="spreadsheet-custom-number-format"
              value={customCode}
              onChange={(event) => setCustomCode(event.target.value)}
              className="h-8 font-mono text-xs"
              autoFocus
            />
            <div className="rounded border border-border bg-background/40 px-2 py-2 text-xs">
              <span className="text-muted-foreground">Sample </span>
              <span className="font-mono text-foreground">
                {customError ? '—' : formatSpreadsheetDisplayValue(-1234.5, customCode)}
              </span>
            </div>
            {customError && <div className="text-[11px] text-destructive">{customError}</div>}
            <div className="flex justify-end gap-2">
              <Button type="button" variant="ghost" size="sm" onClick={onClose}>Cancel</Button>
              <Button
                type="button"
                size="sm"
                disabled={customError !== null}
                onClick={() => apply(customCode)}
                data-testid="spreadsheet-custom-number-format-apply"
              >
                Apply
              </Button>
            </div>
          </div>
        ) : (
          <div className="overflow-y-auto p-1.5">
            {categoryDefinition.presets.map((choice) => (
              <button
                type="button"
                key={choice.id}
                className={cn(
                  'grid w-full grid-cols-[minmax(0,1fr)_7rem] items-center gap-3 rounded-sm px-2 py-2 text-left text-xs hover:bg-accent focus:bg-accent focus:outline-none',
                  currentFormat === choice.code && 'bg-accent text-accent-foreground'
                )}
                onClick={() => apply(choice.code)}
                data-testid={`spreadsheet-number-format-${choice.id}`}
              >
                <span className="min-w-0">
                  <span className="block truncate font-medium">{choice.label}</span>
                  <span className="block truncate font-mono text-[10px] text-muted-foreground">
                    {choice.code}
                  </span>
                </span>
                <span className="truncate text-right font-mono text-[11px] text-foreground">
                  {formatSpreadsheetDisplayValue(choice.sample, choice.code)}
                </span>
              </button>
            ))}
          </div>
        )}
      </div>
    </>
  );
}

/**
 * Swatch popover for the font/fill color pickers: the ten BANKER_PALETTE
 * swatches (Track J groundwork) plus a clear entry ("Automatic" / "No
 * fill"). Same backdrop/Escape pattern as GridContextMenu; picking always
 * closes.
 */
function PaletteSwatchMenu({
  x,
  y,
  testId,
  clearLabel,
  onPick,
  onClear,
  onClose,
}: {
  x: number;
  y: number;
  testId: string;
  clearLabel: string;
  onPick: (hex: string) => void;
  onClear: () => void;
  onClose: () => void;
}) {
  useEffect(() => {
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);
  return (
    <>
      <div
        className="fixed inset-0 z-40"
        onMouseDown={onClose}
        onContextMenu={(event) => {
          event.preventDefault();
          onClose();
        }}
      />
      <div
        role="menu"
        data-testid={testId}
        className="fixed z-50 rounded-md border border-border bg-popover p-2 text-popover-foreground shadow-md"
        style={{
          top: Math.min(y, window.innerHeight - 96),
          left: Math.min(x, window.innerWidth - 148),
        }}
      >
        <div className="grid grid-cols-5 gap-1">
          {BANKER_PALETTE.map((swatch) => (
            <button
              type="button"
              role="menuitem"
              key={swatch.hex}
              title={swatch.name}
              data-swatch={swatch.hex}
              onClick={() => {
                onPick(swatch.hex);
                onClose();
              }}
              className="h-5 w-5 rounded-sm border border-border hover:ring-2 hover:ring-ring"
              style={{ backgroundColor: swatch.hex }}
            />
          ))}
        </div>
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onClear();
            onClose();
          }}
          className={cn(GRID_MENU_ITEM_CLASSES, 'mt-1 text-xs')}
        >
          {clearLabel}
        </button>
      </div>
    </>
  );
}

/**
 * Axis chooser for structural shortcuts fired without a full-row/col
 * selection — Excel's insert/delete dialog minus the shift-cells options.
 * The rows option takes focus, so Enter confirms the default (rows),
 * ArrowUp/Down move between the options, and Escape cancels.
 */
function StructureAxisChooser({
  x,
  y,
  kind,
  onPick,
  onClose,
}: {
  x: number;
  y: number;
  kind: 'insert' | 'delete';
  onPick: (axis: HeaderAxis) => void;
  onClose: () => void;
}) {
  const verb = kind === 'insert' ? 'Insert' : 'Delete';
  useEffect(() => {
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);
  return (
    <>
      <div
        className="fixed inset-0 z-40"
        onMouseDown={onClose}
        onContextMenu={(event) => {
          event.preventDefault();
          onClose();
        }}
      />
      <div
        role="menu"
        data-testid="spreadsheet-structure-chooser"
        className="fixed z-50 min-w-[12rem] overflow-hidden rounded-md border border-border bg-popover p-1 text-popover-foreground shadow-md"
        style={{
          top: Math.min(y, window.innerHeight - 2 * 34 - 16),
          left: Math.min(x, window.innerWidth - 208),
        }}
        onKeyDown={(event) => {
          // The workspace root forwards keydowns to the grid handler; keys
          // pressed while the chooser holds focus must never move the
          // selection or start a cell edit underneath it. That stop also
          // starves the grid's mod+D/mod+R swallow (webview bookmark and
          // PAGE RELOAD), so the chooser must preventDefault those itself.
          if (mustSwallowWebviewChord(event)) event.preventDefault();
          event.stopPropagation();
          if (event.key === 'Escape') {
            event.preventDefault();
            onClose();
            return;
          }
          if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
          event.preventDefault();
          const options = Array.from(
            event.currentTarget.querySelectorAll<HTMLElement>('[role="menuitem"]')
          );
          const focused = options.indexOf(document.activeElement as HTMLElement);
          options[(focused + 1) % options.length]?.focus();
        }}
      >
        <button type="button" role="menuitem" autoFocus onClick={() => onPick('rows')} className={GRID_MENU_ITEM_CLASSES}>
          {verb} entire row(s)
        </button>
        <button type="button" role="menuitem" onClick={() => onPick('cols')} className={GRID_MENU_ITEM_CLASSES}>
          {verb} entire column(s)
        </button>
      </div>
    </>
  );
}

/** Selection/editing wiring shared by every table variant. */
interface GridInteractionProps {
  selection: GridSelection;
  selectionAreas?: GridSelection[];
  editMode: GridEditMode | null;
  cellDraft: string;
  onCellSelect: (cell: string, extend?: boolean, additive?: boolean) => void;
  /** Returns true when formula point mode consumed the press — the table
   *  must preventDefault so the cell editor keeps focus. */
  onCellMouseDown: (cell: string, shiftKey: boolean, additive: boolean) => boolean;
  onCellMouseEnter: (cell: string) => void;
  onCellEditStart: (cell?: string) => void;
  onCellDraftChange: (value: string) => void;
  onCellCommit: (cell?: string, value?: string, move?: GridDirection | null) => void;
  /** Blur-only commit path. Cross-sheet point mode suppresses the blur that
   * transfers editing from an in-cell input to the persistent formula bar. */
  onCellBlurCommit: (cell?: string, value?: string) => void;
  onCellEditCancel: () => void;
  onEditModeToggle: () => void;
  /** The mounted editor input (formula point mode reads the caret). */
  editorInputRef: MutableRefObject<HTMLInputElement | null>;
  /** Any editor keypress: ends the pending point-mode ref replacement. */
  onEditorKey: () => void;
  /** Arrow key in the editor; returns true when point mode consumed it. */
  onPointArrow: (direction: GridDirection, extend: boolean, dataEdge?: boolean) => boolean;
  /** Cmd/Ctrl+PageUp/PageDown while the in-cell editor owns focus. */
  onSheetNavigate: (delta: -1 | 1) => void;
}

/** True when the 1-based-row/0-based-col ref lies inside the selection rect. */
function cellInSelection(rect: GridRect, cell: string): boolean {
  const pos = posFromRef(cell);
  if (!pos) return false;
  return pos.row >= rect.minRow && pos.row <= rect.maxRow && pos.col >= rect.minCol && pos.col <= rect.maxCol;
}

function ImportedSpreadsheetTable({
  initialViewport,
  onViewportChange,
  grid,
  selection,
  selectionAreas = [],
  editMode,
  cellDraft,
  onCellSelect,
  onCellMouseDown,
  onCellMouseEnter,
  onCellEditStart,
  onCellDraftChange,
  onCellCommit,
  onCellBlurCommit,
  onCellEditCancel,
  onEditModeToggle,
  editorInputRef,
  onEditorKey,
  onPointArrow,
  onSheetNavigate,
}: GridInteractionProps & {
  initialViewport?: SheetViewport;
  onViewportChange: (viewport: SheetViewport) => void;
  grid: ImportedSpreadsheetGrid;
}) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const initialViewportRef = useRef(initialViewport);
  useLayoutEffect(() => {
    const scroll = scrollRef.current;
    if (!scroll) return;
    scroll.scrollTop = initialViewportRef.current?.top ?? 0;
    scroll.scrollLeft = initialViewportRef.current?.left ?? 0;
  }, []);
  const anchorRef = refFromPos(selection.anchor);
  const rect = selectionRect(selection);
  const rangeActive = !isSingleCell(selection);
  return (
    <div
      ref={scrollRef}
      className="h-full overflow-auto"
      onScroll={(event) => onViewportChange({
        top: event.currentTarget.scrollTop,
        left: event.currentTarget.scrollLeft,
        rows: grid.rows.length,
        cols: grid.visibleColumns,
      })}
    >
      {/* Excel-paper background for the data area; the sticky header and
          gutter cells are opaque bg-solid-base and paint over it. */}
      <div className="min-w-full bg-sheet-paper" style={{ width: `${64 + grid.visibleColumns * 132}px` }}>
        <div
          className="sticky top-0 z-30 grid border-b border-border bg-solid-base text-xs font-semibold text-muted-foreground"
          style={{ gridTemplateColumns: grid.templateColumns }}
        >
          {/* Corner junction: blank like Excel — the sheet name lives in the tabs. */}
          <div className="sticky left-0 z-40 border-r border-border bg-solid-base px-3 py-2" />
          {grid.columns.map((column) => (
            <div key={column} className="border-r border-border px-3 py-2 text-center last:border-r-0">
              {column}
            </div>
          ))}
        </div>
        {grid.rows.map((row) => (
          <div
            key={row.rowNumber}
            className="grid last:[&>*]:border-b-0"
            style={{ gridTemplateColumns: grid.templateColumns }}
          >
            <div className="sticky left-0 z-20 border-b border-r border-border bg-solid-base px-3 py-2 text-right font-mono text-xs text-muted-foreground">
              {row.rowNumber}
            </div>
            {row.cells.map((cell) => {
              const isActive = cell.cell === anchorRef;
              const inRange =
                (rangeActive && cellInSelection(rect, cell.cell)) ||
                selectionAreas.some((area) => cellInSelection(selectionRect(area), cell.cell));
              if (isActive && editMode !== null) {
                return (
                  <SpreadsheetCellEditor
                    key={cell.cell}
                    cell={cell.cell}
                    value={cellDraft}
                    mode={editMode}
                    inputRef={editorInputRef}
                    onAnyKey={onEditorKey}
                    onPointArrow={onPointArrow}
                    onSheetNavigate={onSheetNavigate}
                    onChange={onCellDraftChange}
                    onCommit={onCellCommit}
                    onBlurCommit={onCellBlurCommit}
                    onCancel={onCellEditCancel}
                    onModeToggle={onEditModeToggle}
                  />
                );
              }
              return (
                <button
                  type="button"
                  key={cell.cell}
                  data-spreadsheet-cell={cell.cell}
                  tabIndex={isActive ? 0 : -1}
                  onClick={(event) => onCellSelect(cell.cell, event.shiftKey, mod(event))}
                  onMouseDown={(event) => {
                    if (
                      event.button === 0 &&
                      onCellMouseDown(cell.cell, event.shiftKey, mod(event))
                    ) {
                      event.preventDefault();
                    }
                  }}
                  onMouseEnter={() => onCellMouseEnter(cell.cell)}
                  onMouseMove={(event) => {
                    if ((event.buttons & 1) !== 0) onCellMouseEnter(cell.cell);
                  }}
                  onDoubleClick={() => onCellEditStart(cell.cell)}
                  className={cn(
                    'relative min-h-9 truncate border-b border-r border-sheet-grid px-3 py-2 text-left font-mono text-xs text-sheet-ink last:border-r-0 hover:bg-sheet-hover focus:outline-none',
                    inRange && 'bg-primary/10',
                    isActive && 'z-10 ring-2 ring-inset ring-[#4472C4]/80',
                    cellTextClass(cell.value, cell.formula)
                  )}
                  title={cell.formula ? `${cell.cell}: ${cell.formula}` : `${cell.cell}: ${cell.value}`}
                >
                  {cell.value || <span className="text-muted-foreground/40">&nbsp;</span>}
                </button>
              );
            })}
          </div>
        ))}
      </div>
    </div>
  );
}

const pinnedRangeExtractor = (pinnedCount: number, editingIndex: number | null) =>
  (range: Range) => {
    const indexes = new Set(defaultRangeExtractor(range));
    for (let index = 0; index < Math.min(pinnedCount, range.count); index += 1) {
      indexes.add(index);
    }
    // Point-mode navigation may scroll the referenced range far away from
    // the edited cell. Keep that one editor row/column mounted so its input
    // retains focus and the next Shift/Cmd+Shift+Arrow continues the same
    // formula session instead of becoming ordinary grid navigation.
    if (editingIndex !== null && editingIndex >= 0 && editingIndex < range.count) {
      indexes.add(editingIndex);
    }
    return [...indexes].sort((left, right) => left - right);
  };

/**
 * Virtualized grid for sessions with a linked spreadsheet model. Rows and
 * columns virtualize over the full model extents (no 300x80 caps); data
 * comes from block-aligned `spreadsheet_grid_fetch_range` windows served by
 * the shared cache in `useSpreadsheetModelGrid`.
 */
function ModelSpreadsheetTable({
  initialViewport,
  onViewportChange,
  scrollRef,
  onHorizontalViewportChange,
  zoomPercent,
  loadWarningHost,
  grid,
  autoColorEnabled,
  showGridlines,
  showFormulas,
  filterState,
  modelId,
  charts,
  chartSheetNames,
  chartSheetName,
  chartsDataVersion,
  onChartDelete,
  onChartMove,
  onChartResize,
  onChartEdit,
  rowCount,
  colCount,
  frozenRows,
  frozenColumns,
  pendingHistoryCell,
  flashCell,
  gridLensHighlights,
  scrollCell,
  onApproachEdge,
  marquee,
  refHighlights,
  onReferenceMove,
  headerAxis,
  onHeaderMouseDown,
  onHeaderMouseEnter,
  onHeaderContextMenu,
  onCellContextMenu,
  onSourceOpen,
  onColumnWidthsCommit,
  onRowHeightsCommit,
  selection,
  selectionAreas = [],
  selectionVisible,
  pointingHoverCell,
  pointingTargetCell,
  editMode,
  cellDraft,
  onCellSelect,
  onCellMouseDown,
  onCellMouseEnter,
  onCellEditStart,
  onCellDraftChange,
  onCellCommit,
  onCellBlurCommit,
  onCellEditCancel,
  onEditModeToggle,
  editorInputRef,
  onEditorKey,
  onPointArrow,
  onSheetNavigate,
}: GridInteractionProps & {
  initialViewport?: SheetViewport;
  onViewportChange: (viewport: SheetViewport) => void;
  scrollRef: MutableRefObject<HTMLDivElement | null>;
  onHorizontalViewportChange: (viewport: SpreadsheetHorizontalViewport) => void;
  /** Visual zoom; 10-20% uses a sparse overview instead of thousands of controls. */
  zoomPercent: number;
  /** Unscaled viewport layer keeps recovery controls legible at every sheet zoom. */
  loadWarningHost: MutableRefObject<HTMLDivElement | null>;
  grid: SpreadsheetModelGrid;
  /** Whether automatic banker color cues are visible in unstyled cells. */
  autoColorEnabled: boolean;
  /** Workbook view toggles owned by the spreadsheet surface. */
  showGridlines: boolean;
  showFormulas: boolean;
  /** Nonblank filter over one bounded selected range. */
  filterState: { column: number; minRow: number; maxRow: number } | null;
  /** Linked model id (the table only mounts in model mode). */
  modelId: string | null;
  /** Charts anchored on the ACTIVE sheet; floated over the scroll content. */
  charts: SpreadsheetChartState[];
  /** Canonical sheet order for chart range resolution (name -> ordinal). */
  chartSheetNames: string[];
  /** Active sheet whose visible cells can receive source-range outlines. */
  chartSheetName: string;
  /** Bumps (debounced) when cell data changed; cards re-resolve ranges. */
  chartsDataVersion: number;
  /** Chart card menu "Delete" -> delete_chart op via the user apply path. */
  onChartDelete: (chartId: string) => void;
  /** Selected chart drag -> one update_chart anchor operation. */
  onChartMove: (chartId: string, anchorCell: string) => Promise<boolean>;
  /** Selected chart corner resize -> one update_chart geometry operation. */
  onChartResize: (
    chartId: string,
    anchorCell: string,
    width: number,
    height: number
  ) => Promise<boolean>;
  /** Chart card menu "Edit chart" -> opens the grid's edit panel at (x, y). */
  onChartEdit: (chartId: string, at: { x: number; y: number }) => void;
  rowCount: number;
  colCount: number;
  /** Imported XLSX pane split. Frozen leading rows/columns remain mounted
   *  and sticky while the virtualized remainder scrolls. */
  frozenRows: number;
  frozenColumns: number;
  /** Active cell shown as pending while undo/redo awaits the ledger. */
  pendingHistoryCell: string | null;
  /** Answer-anchor target briefly emphasized after navigation. */
  flashCell: GridPos | null;
  gridLensHighlights: Array<{
    reference: string;
    role: string;
    rect: GridRect;
  }>;
  /** Cell to keep visible: the selection focus (anchor when collapsed). */
  scrollCell: string;
  /** Scroll approached the last virtual row/col; parent grows the extents. */
  onApproachEdge: (axis: 'rows' | 'cols') => void;
  /** Cut/copy source rect on this sheet; outlined with marching ants. */
  marquee: GridRect | null;
  /** Range-finder refs of the formula draft; same-sheet rects get borders. */
  refHighlights: FormulaRefHighlight[];
  /** Dragging a range-finder border rewrites that exact formula token. */
  onReferenceMove: (highlight: FormulaRefHighlight, target: GridRect) => void;
  /** Axis of the active header (full row/col) selection, if any. */
  headerAxis: HeaderAxis | null;
  /** Row-number/column-letter header press: selects the full row/col.
   *  Indices follow GridPos (rows 1-based, cols 0-based). */
  onHeaderMouseDown: (axis: HeaderAxis, index: number, shiftKey: boolean) => void;
  /** Drag across headers extends the header selection. */
  onHeaderMouseEnter: (axis: HeaderAxis, index: number) => void;
  /** Right-click on a header: opens the insert/delete menu at (x, y). */
  onHeaderContextMenu: (axis: HeaderAxis, index: number, x: number, y: number) => void;
  /** Right-click on a cell: opens the cell context menu at (x, y). */
  onCellContextMenu: (cell: string, x: number, y: number) => void;
  /** Click a provenance chip without changing the cell selection. */
  onSourceOpen?: (source: SpreadsheetGridCellSource, cell: string) => void;
  /** Drag/autofit released: 1-based cols with their new widths in px. */
  onColumnWidthsCommit: (updates: Array<{ col: number; width: number }>) => void;
  /** Drag released: 1-based rows with their new heights in px. */
  onRowHeightsCommit: (updates: Array<{ row: number; height: number }>) => void;
  /** False while cross-sheet point mode has not chosen a target cell yet. */
  selectionVisible: boolean;
  /** Formula-pointing hover preview; it is not an ordinary active cell. */
  pointingHoverCell: string | null;
  /**
   * Chosen cross-sheet formula target. It activates the row/column headers
   * without painting an ordinary blue ring over the token-colored border.
   */
  pointingTargetCell: string | null;
}) {
  const [referenceDragPreview, setReferenceDragPreview] = useState<{
    key: string;
    target: GridRect;
  } | null>(null);
  const referenceDragRef = useRef<{
    key: string;
    highlight: FormulaRefHighlight;
    grabRow: number;
    grabCol: number;
    target: GridRect;
  } | null>(null);
  const [selectedChartId, setSelectedChartId] = useState<string | null>(null);
  useEffect(() => {
    if (selectedChartId && !charts.some((chart) => chart.id === selectedChartId)) {
      setSelectedChartId(null);
    }
  }, [charts, selectedChartId]);
  const selectedChartRangeHighlights = useMemo(() => {
    const selectedChart = charts.find(
      (chart) => chart.id === selectedChartId && chart.spec.placement !== 'cell'
    );
    return selectedChart
      ? chartRangeHighlights(selectedChart.spec, chartSheetName)
      : NO_CHART_RANGE_HIGHLIGHTS;
  }, [chartSheetName, charts, selectedChartId]);
  const cellSparklines = useMemo(
    () => new Map(
      charts
        .filter((chart) => chart.spec.placement === 'cell')
        .map((chart) => [normalizeCellRef(chart.anchorCell.replace(/\$/g, '')), chart])
    ),
    [charts]
  );
  // Column resize: live preview while dragging the header edge (index is
  // the 0-based column), committed as ops on release.
  const [resizePreview, setResizePreview] = useState<{ index: number; width: number } | null>(
    null
  );
  const resizeDragRef = useRef<{
    index: number;
    startX: number;
    startWidth: number;
    /** Latest clamped drag width; the commit source of truth. */
    width: number;
  } | null>(null);
  const gridColumnWidth = grid.columnWidth;
  /** Rendered width of a 0-based column: preview > model width > default. */
  const widthFor = (index: number): number => {
    if (resizePreview?.index === index) return resizePreview.width;
    return gridColumnWidth(index + 1) ?? MODEL_COL_WIDTH;
  };
  // Row resize: same shape as the column machinery, indexed by the 0-based
  // virtual row (the 1-based sheet row minus one).
  const [rowResizePreview, setRowResizePreview] = useState<{ index: number; height: number } | null>(
    null
  );
  const rowResizeDragRef = useRef<{
    index: number;
    startY: number;
    startHeight: number;
    /** Latest clamped drag height; the commit source of truth. */
    height: number;
  } | null>(null);
  const gridRowHeight = grid.rowHeight;

  // A stable handler bundle for the memoized cell.
  //
  // None of the six cell handlers is wrapped in useCallback, and wrapping
  // them inside this 4,400-line component would be a dependency audit, not a
  // refactor. The latest-ref pattern gets the same result: the bundle's
  // identity never changes, and each call reads the current handler at event
  // time. This file already uses it for cellDraftLiveRef and selectionLiveRef.
  const cellHandlersLiveRef = useRef({
    onCellSelect,
    onCellMouseDown,
    onCellMouseEnter,
    onCellEditStart,
    onCellContextMenu,
    onSourceOpen,
  });
  cellHandlersLiveRef.current = {
    onCellSelect,
    onCellMouseDown,
    onCellMouseEnter,
    onCellEditStart,
    onCellContextMenu,
    onSourceOpen,
  };
  const cellHandlers = useMemo<ModelGridCellHandlers>(
    () => ({
      select: (cell, extend, additive) =>
        cellHandlersLiveRef.current.onCellSelect(cell, extend, additive),
      mouseDown: (cell, shiftKey, additive) =>
        cellHandlersLiveRef.current.onCellMouseDown(cell, shiftKey, additive),
      mouseEnter: (cell) => cellHandlersLiveRef.current.onCellMouseEnter(cell),
      editStart: (cell) => cellHandlersLiveRef.current.onCellEditStart(cell),
      contextMenu: (cell, x, y) =>
        cellHandlersLiveRef.current.onCellContextMenu(cell, x, y),
      sourceOpen: (source, cell) =>
        cellHandlersLiveRef.current.onSourceOpen?.(source, cell),
    }),
    []
  );
  /** Rendered height of a 0-based row: preview > model height > default. */
  const heightFor = (index: number): number => {
    const row = index + 1;
    if (
      filterState
      && row > filterState.minRow
      && row <= filterState.maxRow
      && !(grid.cellAt(row, filterState.column + 1)?.v)
    ) return 0;
    if (rowResizePreview?.index === index) return rowResizePreview.height;
    return gridRowHeight(index + 1) ?? MODEL_ROW_HEIGHT;
  };
  const editingRowIndex = editMode !== null ? selection.anchor.row - 1 : null;
  const editingColIndex = editMode !== null ? selection.anchor.col : null;
  const rowRangeExtractor = useMemo(
    () => pinnedRangeExtractor(frozenRows, editingRowIndex),
    [frozenRows, editingRowIndex]
  );
  const colRangeExtractor = useMemo(
    () => pinnedRangeExtractor(frozenColumns, editingColIndex),
    [frozenColumns, editingColIndex]
  );
  const rowVirtualizer = useVirtualizer({
    count: rowCount,
    initialOffset: initialViewport?.top ?? 0,
    getScrollElement: () => scrollRef.current,
    estimateSize: heightFor,
    overscan: 8,
    rangeExtractor: rowRangeExtractor,
  });
  const colVirtualizer = useVirtualizer({
    horizontal: true,
    count: colCount,
    initialOffset: initialViewport?.left ?? 0,
    getScrollElement: () => scrollRef.current,
    estimateSize: widthFor,
    overscan: 3,
    rangeExtractor: colRangeExtractor,
  });
  // The virtualizers cache measurements; size changes (custom width/height
  // updates and drag previews) must invalidate them or rows/columns keep
  // their old sizes. Sheet switches remount with that sheet's saved offsets.
  // Keyed on the size-content signatures, NOT grid.version: the
  // version bumps on every batch, and dropping the measurement cache per
  // keystroke re-laid-out the whole grid on plain cell edits.
  const widthsSignature = axisMeasureSignature(
    grid.sheetIndex,
    grid.columnWidthsSignature,
    resizePreview ? { index: resizePreview.index, size: resizePreview.width } : null
  );
  useEffect(() => {
    colVirtualizer.measure();
  }, [widthsSignature, colVirtualizer]);
  const heightsSignature = axisMeasureSignature(
    grid.sheetIndex,
    `${grid.rowHeightsSignature}|filter:${filterState ? `${filterState.column}:${filterState.minRow}:${filterState.maxRow}:${grid.version}` : 'off'}`,
    rowResizePreview ? { index: rowResizePreview.index, size: rowResizePreview.height } : null
  );
  useEffect(() => {
    rowVirtualizer.measure();
  }, [heightsSignature, rowVirtualizer]);
  // A filtered row still has a virtual index and offset, but no row header or cells.
  const measuredRows = rowVirtualizer.getVirtualItems();
  const virtualRows = useMemo(() => measuredRows.filter((row) => row.size > 0), [measuredRows]);
  const virtualCols = colVirtualizer.getVirtualItems();
  const lowDetailOverview = zoomPercent <= 20;
  useEffect(() => {
    const scroll = scrollRef.current;
    if (!scroll) return;
    const report = () => onHorizontalViewportChange({
      scrollLeft: Math.round(scroll.scrollLeft),
      maxScrollLeft: Math.max(0, Math.round(scroll.scrollWidth - scroll.clientWidth)),
      clientWidth: Math.round(scroll.clientWidth),
      scrollWidth: Math.round(scroll.scrollWidth),
    });
    const frame = requestAnimationFrame(report);
    scroll.addEventListener('scroll', report, { passive: true });
    const observer = new ResizeObserver(report);
    observer.observe(scroll);
    if (scroll.firstElementChild) observer.observe(scroll.firstElementChild);
    return () => {
      cancelAnimationFrame(frame);
      scroll.removeEventListener('scroll', report);
      observer.disconnect();
    };
  }, [colCount, onHorizontalViewportChange, scrollRef, widthsSignature]);

  // Overlay geometry (selection range, marquee, ref highlights) needs
  // absolute offsets for columns that may not be rendered. Custom widths
  // are sparse, so offsets are the uniform default plus per-column deltas.
  const customWidthDeltas = useMemo(() => {
    const deltas: Array<[number, number]> = [];
    for (let index = 0; index < colCount; index += 1) {
      const width =
        resizePreview?.index === index
          ? resizePreview.width
          : gridColumnWidth(index + 1) ?? MODEL_COL_WIDTH;
      if (width !== MODEL_COL_WIDTH) deltas.push([index, width - MODEL_COL_WIDTH]);
    }
    return deltas;
    // grid.version tracks width-cache changes behind the stable accessor.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [colCount, gridColumnWidth, grid.version, resizePreview]);
  /** Left edge of a 0-based column in the scrollable content, sans gutter. */
  const colOffset = useCallback((index: number): number => {
    let extra = 0;
    for (const [deltaIndex, delta] of customWidthDeltas) {
      if (deltaIndex < index) extra += delta;
      else break;
    }
    return index * MODEL_COL_WIDTH + extra;
  }, [customWidthDeltas]);
  /** Total width of the inclusive 0-based column span. */
  const colSpanWidth = (minCol: number, maxCol: number): number =>
    colOffset(maxCol + 1) - colOffset(minCol);

  // Vertical mirror of the column-offset math: custom row heights are
  // sparse, so offsets are the uniform default plus per-row deltas.
  const customHeightDeltas = useMemo(() => {
    const deltas: Array<[number, number]> = [];
    for (let index = 0; index < rowCount; index += 1) {
      const height = heightFor(index);
      if (height !== MODEL_ROW_HEIGHT) deltas.push([index, height - MODEL_ROW_HEIGHT]);
    }
    return deltas;
    // grid.version tracks height-cache changes behind the stable accessor.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rowCount, gridRowHeight, grid.version, rowResizePreview, filterState]);
  /** Top edge of a 1-based row in the scrollable content, sans header. */
  const rowOffset = (row: number): number => {
    let extra = 0;
    for (const [deltaIndex, delta] of customHeightDeltas) {
      if (deltaIndex < row - 1) extra += delta;
      else break;
    }
    return (row - 1) * MODEL_ROW_HEIGHT + extra;
  };
  /** Total height of the inclusive 1-based row span. */
  const rowSpanHeight = (minRow: number, maxRow: number): number =>
    rowOffset(maxRow + 1) - rowOffset(minRow);

  const referenceCellAtPoint = (clientX: number, clientY: number): GridPos | null => {
    const scroll = scrollRef.current;
    if (!scroll || rowCount < 1 || colCount < 1) return null;
    const bounds = scroll.getBoundingClientRect();
    const scale = zoomPercent / 100;
    const x = (clientX - bounds.left) / scale + scroll.scrollLeft - MODEL_GUTTER_WIDTH;
    const y = (clientY - bounds.top) / scale + scroll.scrollTop - MODEL_HEADER_HEIGHT;
    if (x < 0 || y < 0) return null;
    const containingIndex = (
      value: number,
      count: number,
      offset: (index: number) => number
    ) => {
      let low = 0;
      let high = Math.max(0, count - 1);
      while (low < high) {
        const mid = Math.ceil((low + high) / 2);
        if (offset(mid) <= value) low = mid;
        else high = mid - 1;
      }
      return low;
    };
    return {
      row: containingIndex(y, rowCount, (index) => rowOffset(index + 1)) + 1,
      col: containingIndex(x, colCount, colOffset),
    };
  };

  const startReferenceDrag = (
    event: PointerEvent<HTMLDivElement>,
    highlight: FormulaRefHighlight,
    source: GridRect
  ) => {
    if (event.button !== 0) return;
    event.preventDefault(); // keep the in-cell editor focused; blur would commit
    event.stopPropagation();
    const pointer = referenceCellAtPoint(event.clientX, event.clientY);
    if (!pointer) return;
    const key = `${highlight.start}-${highlight.end}`;
    const target = { ...source };
    referenceDragRef.current = {
      key,
      highlight,
      grabRow: Math.max(0, Math.min(source.maxRow - source.minRow, pointer.row - source.minRow)),
      grabCol: Math.max(0, Math.min(source.maxCol - source.minCol, pointer.col - source.minCol)),
      target,
    };
    setReferenceDragPreview({ key, target });
    event.currentTarget.setPointerCapture(event.pointerId);
  };

  const moveReferenceDrag = (event: PointerEvent<HTMLDivElement>) => {
    const drag = referenceDragRef.current;
    if (!drag) return;
    event.preventDefault();
    event.stopPropagation();
    const pointer = referenceCellAtPoint(event.clientX, event.clientY);
    if (!pointer) return;
    const source = drag.highlight.rect;
    if (!source) return;
    const rows = source.maxRow - source.minRow;
    const cols = source.maxCol - source.minCol;
    const minRow = Math.max(1, Math.min(rowCount - rows, pointer.row - drag.grabRow));
    const minCol = Math.max(0, Math.min(colCount - 1 - cols, pointer.col - drag.grabCol));
    drag.target = {
      minRow,
      maxRow: minRow + rows,
      minCol,
      maxCol: minCol + cols,
    };
    setReferenceDragPreview({ key: drag.key, target: drag.target });
  };

  const finishReferenceDrag = (event: PointerEvent<HTMLDivElement>) => {
    const drag = referenceDragRef.current;
    referenceDragRef.current = null;
    setReferenceDragPreview(null);
    if (!drag) return;
    event.preventDefault();
    event.stopPropagation();
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    const source = drag.highlight.rect;
    if (
      !source ||
      (source.minRow === drag.target.minRow &&
        source.maxRow === drag.target.maxRow &&
        source.minCol === drag.target.minCol &&
        source.maxCol === drag.target.maxCol)
    ) {
      return;
    }
    onReferenceMove(drag.highlight, drag.target);
  };

  const cancelReferenceDrag = () => {
    referenceDragRef.current = null;
    setReferenceDragPreview(null);
  };

  const chartAnchorAtPoint = (point: { top: number; left: number }): string => {
    const nearestIndex = (
      value: number,
      count: number,
      offset: (index: number) => number,
      size: (index: number) => number
    ) => {
      let low = 0;
      let high = Math.max(0, count - 1);
      while (low < high) {
        const mid = Math.ceil((low + high) / 2);
        if (offset(mid) <= value) low = mid;
        else high = mid - 1;
      }
      return Math.min(count - 1, low + (value - offset(low) > size(low) / 2 ? 1 : 0));
    };
    const col = nearestIndex(
      Math.max(0, point.left - MODEL_GUTTER_WIDTH),
      colCount,
      colOffset,
      widthFor
    );
    const rowIndex = nearestIndex(
      Math.max(0, point.top),
      rowCount,
      (index) => rowOffset(index + 1),
      heightFor
    );
    return refFromPos({ row: rowIndex + 1, col });
  };

  /** Columns a resize of `index` applies to: the whole header selection
   *  when the dragged column is inside one (Excel), else just itself. */
  const resizeTargets = (index: number): number[] => {
    if (headerAxis === 'cols') {
      const rect = selectionRect(selection);
      if (index >= rect.minCol && index <= rect.maxCol) {
        const cols: number[] = [];
        for (let col = rect.minCol; col <= rect.maxCol; col += 1) cols.push(col);
        return cols;
      }
    }
    return [index];
  };

  // NOTE: no preventDefault here — canceling pointerdown would suppress the
  // compatibility mouse events, including the dblclick that drives autofit.
  // stopPropagation (plus the grip's own onMouseDown stop) keeps the header
  // from turning the press into a column selection.
  const startColumnResize = (event: PointerEvent<HTMLDivElement>, index: number) => {
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    const startWidth = widthFor(index);
    // `width` lives in the ref (not just preview state) so a pointerup that
    // lands before React re-renders still commits the final drag position.
    resizeDragRef.current = { index, startX: event.clientX, startWidth, width: startWidth };
    setResizePreview({ index, width: startWidth });
  };

  const moveColumnResize = (event: PointerEvent<HTMLDivElement>) => {
    const drag = resizeDragRef.current;
    if (!drag) return;
    const width = clampColumnWidth(drag.startWidth + (event.clientX - drag.startX));
    drag.width = width;
    setResizePreview({ index: drag.index, width });
  };

  const finishColumnResize = () => {
    const drag = resizeDragRef.current;
    resizeDragRef.current = null;
    setResizePreview(null);
    if (!drag || drag.width === drag.startWidth) return;
    onColumnWidthsCommit(
      resizeTargets(drag.index).map((index) => ({ col: index + 1, width: drag.width }))
    );
  };

  /** Double-click the handle: fit the column to its widest cached cell. */
  const autofitColumn = (index: number) => {
    const width = autofitColumnWidth(grid.columnContentMaxChars(index + 1));
    if (width === widthFor(index)) return;
    onColumnWidthsCommit([{ col: index + 1, width }]);
  };

  /** Rows a resize of 0-based `index` applies to: the whole header
   *  selection when the dragged row is inside one (Excel), else itself. */
  const rowResizeTargets = (index: number): number[] => {
    if (headerAxis === 'rows') {
      const rect = selectionRect(selection);
      if (index + 1 >= rect.minRow && index + 1 <= rect.maxRow) {
        const rows: number[] = [];
        for (let row = rect.minRow; row <= rect.maxRow; row += 1) rows.push(row - 1);
        return rows;
      }
    }
    return [index];
  };

  // Row-resize grip on the row-number header's bottom edge; the same
  // pointer-capture pattern as the column grip (see the NOTE above
  // startColumnResize for why pointerdown is not preventDefault-ed).
  const startRowResize = (event: PointerEvent<HTMLDivElement>, index: number) => {
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    const startHeight = heightFor(index);
    // `height` lives in the ref (not just preview state) so a pointerup
    // that lands before React re-renders still commits the final position.
    rowResizeDragRef.current = { index, startY: event.clientY, startHeight, height: startHeight };
    setRowResizePreview({ index, height: startHeight });
  };

  const moveRowResize = (event: PointerEvent<HTMLDivElement>) => {
    const drag = rowResizeDragRef.current;
    if (!drag) return;
    const height = clampRowHeight(drag.startHeight + (event.clientY - drag.startY));
    drag.height = height;
    setRowResizePreview({ index: drag.index, height });
  };

  const finishRowResize = () => {
    const drag = rowResizeDragRef.current;
    rowResizeDragRef.current = null;
    setRowResizePreview(null);
    if (!drag || drag.height === drag.startHeight) return;
    // Commit through draggedRowHeight: 28px is the engine-default sentinel
    // that CLEARS the custom height (the row would snap to the 36px grid
    // default), so a drag landing on 28 nudges to 28.5. Double-click below
    // remains the intentional reset that sends the bare sentinel.
    const height = draggedRowHeight(drag.height);
    onRowHeightsCommit(
      rowResizeTargets(drag.index).map((index) => ({ row: index + 1, height }))
    );
  };

  /** Double-click the handle: back to the default height. Sending the
   *  ENGINE default clears the custom entry (see lib/gridRowHeights.ts),
   *  so the row falls back to the grid default via a null delta. */
  const resetRowHeight = (index: number) => {
    if (gridRowHeight(index + 1) === undefined) return; // already default
    onRowHeightsCommit([{ row: index + 1, height: ENGINE_DEFAULT_ROW_HEIGHT }]);
  };

  // `virtualRows`/`virtualCols` also contain frozen panes and the offscreen
  // editor pins above. Fetch from the virtualizer's real viewport range so
  // a row-20 editor plus a row-2002 point target does not request the entire
  // rectangle between them.
  const firstRow = Math.max(0, (rowVirtualizer.range?.startIndex ?? 0) - 8);
  const lastRow = Math.min(rowCount - 1, (rowVirtualizer.range?.endIndex ?? 0) + 8);
  const firstCol = Math.max(0, (colVirtualizer.range?.startIndex ?? 0) - 3);
  const lastCol = Math.min(colCount - 1, (colVirtualizer.range?.endIndex ?? 0) + 3);
  const visibleWindows = useMemo((): GridWindowRect[] => {
    const windows: GridWindowRect[] = [
      { rowStart: firstRow + 1, rowEnd: lastRow + 1, colStart: firstCol + 1, colEnd: lastCol + 1 },
    ];
    if (frozenRows > 0) windows.push({
      rowStart: 1, rowEnd: frozenRows, colStart: firstCol + 1, colEnd: lastCol + 1,
    });
    if (frozenColumns > 0) windows.push({
      rowStart: firstRow + 1, rowEnd: lastRow + 1, colStart: 1, colEnd: frozenColumns,
    });
    if (frozenRows > 0 && frozenColumns > 0) windows.push({
      rowStart: 1, rowEnd: frozenRows, colStart: 1, colEnd: frozenColumns,
    });
    return windows;
  }, [firstRow, lastRow, firstCol, lastCol, frozenRows, frozenColumns]);
  const ensureWindow = grid.ensureWindow;
  const gridVersion = grid.version;
  const visibleLoadFailed = visibleWindows.some(grid.hasFailedWindow);

  // Fetch the visible window (dedupe happens in the cache); gridVersion
  // retriggers after an invalidation so the refetch covers what is on screen.
  useEffect(() => {
    for (const { rowStart, rowEnd, colStart, colEnd } of visibleWindows) {
      ensureWindow(rowStart, rowEnd, colStart, colEnd);
    }
    if (editingRowIndex !== null && editingColIndex !== null) {
      ensureWindow(
        editingRowIndex + 1,
        editingRowIndex + 1,
        editingColIndex + 1,
        editingColIndex + 1
      );
    }
  }, [
    ensureWindow,
    editingRowIndex,
    editingColIndex,
    gridVersion,
    visibleWindows,
  ]);

  // Scrolling near the last virtual row/col grows the extents by a chunk so
  // the grid never presents a hard bottom-right edge.
  useEffect(() => {
    if (lastRow >= rowCount - 1 - MODEL_EDGE_MARGIN) onApproachEdge('rows');
    if (lastCol >= colCount - 1 - MODEL_EDGE_MARGIN) onApproachEdge('cols');
  }, [lastRow, lastCol, rowCount, colCount, onApproachEdge]);

  // Keyboard navigation can move the selection outside the rendered window;
  // follow the focus end (its window fetch comes from the effect above).
  // Each new `scrollCell` starts one reveal. It stays pending until a pass
  // finds the target in view, or the follow-up frame re-asserts a target
  // inside the extents; a target beyond them waits for growth to re-run
  // this effect. A finished reveal never scrolls again, so neither extent
  // growth (wheeling past the edge) nor that frame can undo a user scroll.
  const revealRef = useRef({ cell: '', pending: false });
  useEffect(() => {
    if (revealRef.current.cell !== scrollCell) {
      revealRef.current = { cell: scrollCell, pending: true };
    }
    const parsed = parseCellRef(scrollCell);
    if (!parsed || !revealRef.current.pending) return;
    const withinExtent = parsed.row <= rowCount && parsed.column < colCount;
    /** Scrolls toward the target; true when it was already fully in view. */
    const keepFullyVisible = () => {
      const scroll = scrollRef.current;
      if (!scroll) return false;
      let inView = withinExtent;
      if (parsed.row >= 1 && parsed.row <= rowCount) {
        const targetTop = MODEL_HEADER_HEIGHT + rowOffset(parsed.row);
        const targetBottom = targetTop + heightFor(parsed.row - 1);
        const frozenBottom =
          scroll.scrollTop + MODEL_HEADER_HEIGHT + rowSpanHeight(1, Math.max(1, frozenRows));
        const visibleTop = frozenRows > 0 ? frozenBottom : scroll.scrollTop + MODEL_HEADER_HEIGHT;
        const visibleBottom = scroll.scrollTop + scroll.clientHeight;
        if (targetBottom > visibleBottom) {
          scroll.scrollTop += targetBottom - visibleBottom;
          inView = false;
        } else if (targetTop < visibleTop && parsed.row > frozenRows) {
          scroll.scrollTop = Math.max(0, targetTop - MODEL_HEADER_HEIGHT - (frozenRows > 0 ? rowSpanHeight(1, frozenRows) : 0));
          inView = false;
        }
      }
      if (parsed.column >= 0 && parsed.column < colCount) {
        const targetLeft = MODEL_GUTTER_WIDTH + colOffset(parsed.column);
        const targetRight = targetLeft + widthFor(parsed.column);
        const frozenWidth = frozenColumns > 0 ? colSpanWidth(0, frozenColumns - 1) : 0;
        const visibleLeft = scroll.scrollLeft + MODEL_GUTTER_WIDTH + frozenWidth;
        const visibleRight = scroll.scrollLeft + scroll.clientWidth;
        if (targetRight > visibleRight) {
          scroll.scrollLeft += targetRight - visibleRight;
          inView = false;
        } else if (targetLeft < visibleLeft && parsed.column >= frozenColumns) {
          scroll.scrollLeft = Math.max(0, targetLeft - MODEL_GUTTER_WIDTH - frozenWidth);
          inView = false;
        }
      }
      return inView;
    };
    if (keepFullyVisible()) {
      revealRef.current.pending = false;
      return;
    }
    const frame = requestAnimationFrame(() => {
      keepFullyVisible();
      if (withinExtent) revealRef.current.pending = false;
    });
    return () => cancelAnimationFrame(frame);
    // Geometry helpers are render-local views of the size signatures above;
    // those signatures re-render this component and `scrollCell` drives the
    // actual visibility work. Depending on function identities would rerun
    // this effect after every cache patch.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scrollCell, rowCount, colCount, frozenRows, frozenColumns]);

  const anchorRef = selectionVisible ? refFromPos(selection.anchor) : null;
  const pointingTarget = pointingTargetCell ? posFromRef(pointingTargetCell) : null;
  const activeRow = selectionVisible ? selection.anchor.row : pointingTarget?.row ?? -1;
  const activeCol = selectionVisible ? selection.anchor.col : pointingTarget?.col ?? -1;
  const rect = selectionRect(selection);
  const rangeActive = selectionVisible && !isSingleCell(selection);
  // A header selection paints across the FULL current extents even after
  // scroll growth — its geometry froze at click time, but visually the
  // whole row/column stays selected (the ops need only the indices).
  const overlayRect: GridRect =
    headerAxis === 'rows'
      ? { ...rect, minCol: 0, maxCol: colCount - 1 }
      : headerAxis === 'cols'
        ? { ...rect, minRow: 1, maxRow: rowCount }
        : rect;
  const headerIndexSelected = (axis: HeaderAxis, index: number) =>
    headerAxis === axis &&
    (axis === 'rows'
      ? index >= rect.minRow && index <= rect.maxRow
      : index >= rect.minCol && index <= rect.maxCol);
  // At 10-20%, text is physically unreadable. Keep the sheet's structure
  // and meaningful fills, but do not reconcile a full control for every
  // visible cell (which can exceed 15,000 nodes at Excel's 10% floor).
  const overviewFills = lowDetailOverview
    ? virtualRows.flatMap((row) => virtualCols.flatMap((col) => {
        const fill = grid.cellAt(row.index + 1, col.index + 1)?.st?.bg;
        const normalized = fill?.toUpperCase();
        if (!fill || normalized === '#FFFFFF' || normalized === '#FFF') return [];
        return [{
          key: `${row.key}:${col.key}`,
          top: row.start,
          left: MODEL_GUTTER_WIDTH + col.start,
          width: col.size,
          height: row.size,
          fill,
        }];
      }))
    : [];

  const cellAt = grid.cellAt;
  const editingCell = editMode !== null ? anchorRef : null;
  // A drag changes the selection focus, not the cells. Keep cell element
  // construction behind the same explicit data/geometry boundary as cell
  // rendering; otherwise JSX creation and neighbor scans still scale with
  // the viewport even when ModelGridCellButton itself skips its render.
  const cellRows = useMemo(() => {
    const rows = new Map<number, ReactNode[]>();
    if (lowDetailOverview) return rows;
    /**
     * Excel lets left-aligned text paint through consecutive empty cells, but
     * stops at the first occupied neighbor. Cap the scan so a long label does
     * not turn one visible-cell render into an unbounded row walk.
     */
    const textOverflowWidth = (row: number, col: number): number | null => {
      let lastEmpty = col;
      const limit = Math.min(colCount - 1, col + 32);
      for (let next = col + 1; next <= limit; next += 1) {
        const neighbor = cellAt(row, next + 1);
        if (neighbor && (neighbor.f || neighbor.v !== '')) break;
        lastEmpty = next;
      }
      return lastEmpty > col ? colOffset(lastEmpty + 1) - colOffset(col) : null;
    };

    for (const row of virtualRows) {
      rows.set(row.index, virtualCols.map((col) => {
        const cellRef = `${spreadsheetColumnLabel(col.index)}${row.index + 1}`;
        const data = cellAt(row.index + 1, col.index + 1);
        const displayedValue = showFormulas && data?.f ? data.f : data?.v;
        const sparkline = cellSparklines.get(cellRef);
        const isActive = cellRef === anchorRef;
        const isPointingHover = cellRef === pointingHoverCell;
        // The range-level chart outline sits below cells so it
        // never steals interaction. Frozen cells are intentionally
        // opaque, however, so paint only their portion again inside
        // the cell. This keeps a selected chart's category range
        // visible in a frozen label column without lifting the
        // complete overlay above frozen panes or chart cards.
        // A fresh [] every render would give the memoized cell a new
        // prop identity on every keystroke, defeating the whole
        // boundary. Both branches produce an empty list today, so
        // only the identity changes.
        const matchedChartHighlights =
          (row.index < frozenRows || col.index < frozenColumns)
          && selectedChartRangeHighlights.length > 0
            ? selectedChartRangeHighlights.filter(({ rect }) =>
                row.index + 1 >= rect.minRow
                && row.index + 1 <= rect.maxRow
                && col.index >= rect.minCol
                && col.index <= rect.maxCol
              )
            : NO_CHART_RANGE_HIGHLIGHTS;
        const frozenChartCellHighlights =
          matchedChartHighlights.length > 0
            ? matchedChartHighlights
            : NO_CHART_RANGE_HIGHLIGHTS;
        if (cellRef === editingCell) return null;
        return (
          <ModelGridCellButton
            key={col.key}
            cellRef={cellRef}
            rowIndex={row.index}
            colIndex={col.index}
            data={data}
            displayedValue={displayedValue}
            // Computed here on purpose: the cell must not read the
            // measurement cache or `grid` during its own render, or
            // memoizing it would be unsound.
            overflowWidth={textOverflowWidth(row.index + 1, col.index)}
            borderAbove={cellAt(row.index, col.index + 1)?.st?.bd}
            borderBelow={cellAt(row.index + 2, col.index + 1)?.st?.bd}
            borderLeftNeighbor={cellAt(row.index + 1, col.index)?.st?.bd}
            borderRightNeighbor={cellAt(row.index + 1, col.index + 2)?.st?.bd}
            left={MODEL_GUTTER_WIDTH + col.start}
            width={col.size}
            isFrozenRow={row.index < frozenRows}
            isFrozenColumn={col.index < frozenColumns}
            isFreezeRowBoundary={frozenRows > 0 && row.index === frozenRows - 1}
            isFreezeColumnBoundary={
              frozenColumns > 0 && col.index === frozenColumns - 1
            }
            frozenChartCellHighlights={frozenChartCellHighlights}
            sparkline={sparkline}
            modelId={modelId}
            chartSheetNames={chartSheetNames}
            chartsDataVersion={chartsDataVersion}
            isActive={isActive}
            isPointingHover={isPointingHover}
            isPending={Boolean(data?.pending) || pendingHistoryCell === cellRef}
            showGridlines={showGridlines}
            showFormulas={showFormulas}
            autoColorEnabled={autoColorEnabled}
            handlers={cellHandlers}
          />
        );
      }));
    }
    return rows;
    // The stable cell accessor reads a mutable cache; version and sheetIndex
    // explicitly invalidate values, formatting, borders and provenance.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    cellAt, grid.version, grid.sheetIndex, virtualRows, virtualCols,
    lowDetailOverview, colOffset, colCount, anchorRef, editingCell,
    pointingHoverCell, cellSparklines, frozenRows, frozenColumns,
    selectedChartRangeHighlights, pendingHistoryCell, modelId, chartSheetNames,
    chartsDataVersion, showGridlines, showFormulas, autoColorEnabled, cellHandlers,
  ]);

  return (
    <div
      ref={scrollRef}
      tabIndex={-1}
      className="h-full overflow-auto outline-none"
      data-testid="spreadsheet-model-scroll"
      data-render-detail={lowDetailOverview ? 'overview' : 'full'}
      onScroll={(event) => onViewportChange({
        top: event.currentTarget.scrollTop,
        left: event.currentTarget.scrollLeft,
        rows: rowCount,
        cols: colCount,
      })}
    >
      {visibleLoadFailed && loadWarningHost.current && createPortal(
        <div
          className="absolute left-3 right-3 top-10 z-50 flex w-fit max-w-[calc(100%-1.5rem)] items-center gap-3 rounded-md border border-status-yellow/50 bg-solid-base px-3 py-2 text-xs text-foreground shadow-md"
          data-testid="spreadsheet-grid-load-warning"
          role="alert"
        >
          <span className="min-w-0">Some cells could not load and may appear blank.</span>
          <button
            type="button"
            className="h-7 shrink-0 rounded border border-border px-2 font-semibold text-accent hover:bg-background-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"
            onKeyDown={(event) => event.stopPropagation()}
            onClick={() => grid.retryFailedWindows(visibleWindows)}
          >
            Retry
          </button>
        </div>,
        loadWarningHost.current
      )}
      <div
        className="relative"
        style={{
          width: MODEL_GUTTER_WIDTH + colVirtualizer.getTotalSize(),
          height: MODEL_HEADER_HEIGHT + rowVirtualizer.getTotalSize(),
        }}
      >
        {/* Sticky chrome is opaque (bg-solid-base): cells scrolling beneath
            the header and gutter must never bleed through. */}
        <div
          className="sticky top-0 z-30 flex border-b border-border bg-solid-base text-xs font-semibold text-muted-foreground"
          style={{ height: MODEL_HEADER_HEIGHT }}
        >
          {/* Corner (row/column-header junction): blank like Excel — the
              sheet name lives in the tabs below the grid. */}
          <div
            data-testid="spreadsheet-corner-cell"
            className="sticky left-0 z-40 shrink-0 border-r border-border bg-solid-base"
            style={{ width: MODEL_GUTTER_WIDTH, height: '100%' }}
          />
          {virtualCols.map((col) => (
            <div
              key={col.key}
              data-spreadsheet-col-header={spreadsheetColumnLabel(col.index)}
              data-active={col.index === activeCol ? 'true' : undefined}
              onMouseDown={(event) => {
                if (event.button === 0) onHeaderMouseDown('cols', col.index, event.shiftKey);
              }}
              onMouseEnter={() => onHeaderMouseEnter('cols', col.index)}
              onContextMenu={(event) => {
                event.preventDefault();
                onHeaderContextMenu('cols', col.index, event.clientX, event.clientY);
              }}
              className={cn(
                'absolute top-0 flex shrink-0 cursor-pointer select-none items-center justify-center border-r border-border px-3',
                col.index === activeCol
                  ? 'bg-[#203455] text-[#d9e3f7]'
                  : col.index < frozenColumns && 'bg-solid-base',
                headerIndexSelected('cols', col.index) && 'font-semibold text-primary'
              )}
              style={{
                position: col.index < frozenColumns ? 'sticky' : 'absolute',
                left: MODEL_GUTTER_WIDTH + col.start,
                width: col.size,
                height: '100%',
                zIndex: col.index < frozenColumns ? 45 : undefined,
              }}
            >
              {spreadsheetColumnLabel(col.index)}
              {filterState?.column === col.index && (
                <Filter
                  aria-label={`Filter active on column ${spreadsheetColumnLabel(col.index)}`}
                  data-testid="spreadsheet-active-filter"
                  className="absolute right-1 h-3 w-3 text-primary"
                />
              )}
              {frozenColumns > 0 && col.index === frozenColumns - 1 && (
                <span
                  aria-hidden="true"
                  data-testid="spreadsheet-freeze-column-boundary"
                  className="pointer-events-none absolute inset-y-0 right-0 z-20 w-px bg-[#8793a8]"
                />
              )}
              {/* Resize grip on the column's right edge: drag previews the
                  width live and commits ops on release; double-click
                  autofits to the widest cached cell. Pointer/mouse downs
                  stop here so the header does not also select the column. */}
              <div
                data-spreadsheet-col-resize={spreadsheetColumnLabel(col.index)}
                onPointerDown={(event) => startColumnResize(event, col.index)}
                onPointerMove={moveColumnResize}
                onPointerUp={finishColumnResize}
                onPointerCancel={finishColumnResize}
                onMouseDown={(event) => event.stopPropagation()}
                onDoubleClick={(event) => {
                  event.stopPropagation();
                  autofitColumn(col.index);
                }}
                className="absolute -right-0.5 top-0 z-10 h-full w-1 cursor-col-resize touch-none hover:bg-primary/60"
              />
            </div>
          ))}
        </div>
        <div
          className="relative"
          style={{ height: rowVirtualizer.getTotalSize() }}
          onMouseDown={(event) => {
            if (!(event.target as HTMLElement).closest('[data-spreadsheet-chart]')) {
              setSelectedChartId(null);
            }
            if (!lowDetailOverview || event.button !== 0) return;
            if ((event.target as HTMLElement).closest('[data-spreadsheet-chart], [data-spreadsheet-ref-drag-handle]')) return;
            const cell = referenceCellAtPoint(event.clientX, event.clientY);
            if (!cell) return;
            scrollRef.current?.focus({ preventScroll: true });
            if (onCellMouseDown(refFromPos(cell), event.shiftKey, mod(event))) {
              event.preventDefault();
            }
          }}
          onClick={(event) => {
            if (!lowDetailOverview) return;
            if ((event.target as HTMLElement).closest('[data-spreadsheet-chart]')) return;
            const cell = referenceCellAtPoint(event.clientX, event.clientY);
            if (cell) onCellSelect(refFromPos(cell), event.shiftKey, mod(event));
          }}
          onMouseMove={(event) => {
            if (!lowDetailOverview || (event.buttons & 1) === 0) return;
            const cell = referenceCellAtPoint(event.clientX, event.clientY);
            if (cell) onCellMouseEnter(refFromPos(cell));
          }}
          onDoubleClick={(event) => {
            if (!lowDetailOverview) return;
            const cell = referenceCellAtPoint(event.clientX, event.clientY);
            if (cell) onCellEditStart(refFromPos(cell));
          }}
          onContextMenu={(event) => {
            if (!lowDetailOverview) return;
            const cell = referenceCellAtPoint(event.clientX, event.clientY);
            if (!cell) return;
            event.preventDefault();
            onCellContextMenu(refFromPos(cell), event.clientX, event.clientY);
          }}
        >
          {/* Excel-paper underlay: the DATA area is white regardless of app
              theme (headers/gutter/tabs stay themed). One opaque div for the
              full virtual extent, left edge at the gutter, so vibrancy never
              bleeds through and virtualization gaps never flash dark during
              fast scroll. Paints below the z-[5]/z-[6] overlays and cells. */}
          <div
            className="absolute inset-y-0 right-0 bg-sheet-paper"
            style={{ left: MODEL_GUTTER_WIDTH }}
          />
          {lowDetailOverview && virtualCols.map((col) => (
            <div
              key={`overview-column-${col.key}`}
              aria-hidden="true"
              className="pointer-events-none absolute inset-y-0 border-r border-sheet-grid"
              style={{
                left: MODEL_GUTTER_WIDTH + col.start,
                width: col.size,
                borderRightColor:
                  frozenColumns > 0 && col.index === frozenColumns - 1
                    ? '#8793a8'
                    : undefined,
              }}
            />
          ))}
          {overviewFills.map((cell) => (
            <div
              key={cell.key}
              aria-hidden="true"
              className="pointer-events-none absolute"
              style={{
                top: cell.top,
                left: cell.left,
                width: cell.width,
                height: cell.height,
                backgroundColor: cell.fill,
              }}
            />
          ))}
          {lowDetailOverview && selectionVisible && (
            <div
              aria-hidden="true"
              className="pointer-events-none absolute z-10 ring-2 ring-inset ring-[#4472C4]/80"
              style={{
                top: rowOffset(selection.anchor.row),
                left: MODEL_GUTTER_WIDTH + colOffset(selection.anchor.col),
                width: widthFor(selection.anchor.col),
                height: heightFor(selection.anchor.row - 1),
              }}
            />
          )}
          {marquee && (
            <ClipboardMarquee
              top={rowOffset(marquee.minRow)}
              left={MODEL_GUTTER_WIDTH + colOffset(marquee.minCol)}
              width={colSpanWidth(marquee.minCol, marquee.maxCol)}
              height={rowSpanHeight(marquee.minRow, marquee.maxRow)}
            />
          )}
          {selectedChartRangeHighlights.map((highlight) => {
            const rect = highlight.rect;
            if (rect.minRow > rowCount || rect.minCol > colCount - 1) return null;
            const maxRow = Math.min(rect.maxRow, rowCount);
            const maxCol = Math.min(rect.maxCol, colCount - 1);
            return (
              <div
                key={highlight.reference}
                data-testid="spreadsheet-chart-range-highlight"
                data-reference={highlight.reference}
                className="pointer-events-none absolute z-[6]"
                style={{
                  top: rowOffset(rect.minRow),
                  left: MODEL_GUTTER_WIDTH + colOffset(rect.minCol),
                  width: colSpanWidth(rect.minCol, maxCol),
                  height: rowSpanHeight(rect.minRow, maxRow),
                  border: `2px solid ${highlight.color}`,
                  backgroundColor: `${highlight.color}12`,
                }}
              />
            );
          })}
          {flashCell && (
            <div
              className="pointer-events-none absolute z-[7] animate-pulse border-2 border-yellow-400 shadow-[0_0_12px_rgba(232,194,102,.55)]"
              style={{
                top: rowOffset(flashCell.row),
                left: MODEL_GUTTER_WIDTH + colOffset(flashCell.col),
                width: colSpanWidth(flashCell.col, flashCell.col),
                height: rowSpanHeight(flashCell.row, flashCell.row),
              }}
            />
          )}
          {gridLensHighlights.map((highlight) => {
            const color = ROLE_COLORS[highlight.role as keyof typeof ROLE_COLORS]
              ?? ROLE_COLORS.ghost;
            return (
              <div
                key={`${highlight.reference}-${highlight.role}`}
                data-testid="spreadsheet-grid-lens-highlight"
                data-role={highlight.role}
                className="pointer-events-none absolute z-[6]"
                style={{
                  top: rowOffset(highlight.rect.minRow),
                  left: MODEL_GUTTER_WIDTH + colOffset(highlight.rect.minCol),
                  width: colSpanWidth(highlight.rect.minCol, highlight.rect.maxCol),
                  height: rowSpanHeight(highlight.rect.minRow, highlight.rect.maxRow),
                  border: `2px ${highlight.role === 'ghost' ? 'dashed' : 'solid'} ${color}`,
                  backgroundColor: `${color}16`,
                }}
              />
            );
          })}
          {refHighlights.map((highlight, index) => {
            const rect = highlight.rect;
            // Clamp to the virtual extents so a far ref cannot stretch the
            // scrollable area (absolute children grow the scroll size).
            if (!rect || rect.minRow > rowCount || rect.minCol > colCount - 1) return null;
            const key = `${highlight.start}-${highlight.end}`;
            const displayRect = referenceDragPreview?.key === key
              ? referenceDragPreview.target
              : rect;
            const maxRow = Math.min(displayRect.maxRow, rowCount);
            const maxCol = Math.min(displayRect.maxCol, colCount - 1);
            return (
              <div
                key={`${highlight.start}-${index}`}
                data-testid="spreadsheet-ref-highlight"
                data-reference={highlight.text}
                className="pointer-events-none absolute z-[6]"
                style={{
                  top: rowOffset(displayRect.minRow),
                  left: MODEL_GUTTER_WIDTH + colOffset(displayRect.minCol),
                  width: colSpanWidth(displayRect.minCol, maxCol),
                  height: rowSpanHeight(displayRect.minRow, maxRow),
                  border: `2px solid ${highlight.color}`,
                }}
              >
                {[
                  'left-0 right-0 -top-1 h-2',
                  'left-0 right-0 -bottom-1 h-2',
                  '-left-1 top-0 bottom-0 w-2',
                  '-right-1 top-0 bottom-0 w-2',
                ].map((classes, edge) => (
                  <div
                    key={edge}
                    data-testid="spreadsheet-ref-drag-handle"
                    onPointerDown={(event) => startReferenceDrag(event, highlight, rect)}
                    onPointerMove={moveReferenceDrag}
                    onPointerUp={finishReferenceDrag}
                    onPointerCancel={cancelReferenceDrag}
                    className={`pointer-events-auto absolute cursor-move touch-none ${classes}`}
                  />
                ))}
              </div>
            );
          })}
          {selectionVisible && selectionAreas.map((area, index) => {
            const areaRect = selectionRect(area);
            return (
              <div
                key={`${selectionLabel(area)}-${index}`}
                data-testid="spreadsheet-selection-area"
                className="pointer-events-none absolute z-[5] border border-[#4472C4]/70 bg-[#4472C4]/10"
                style={{
                  top: rowOffset(areaRect.minRow),
                  left: MODEL_GUTTER_WIDTH + colOffset(areaRect.minCol),
                  width: colSpanWidth(areaRect.minCol, areaRect.maxCol),
                  height: rowSpanHeight(areaRect.minRow, areaRect.maxRow),
                }}
              />
            );
          })}
          {selectionVisible && (rangeActive || headerAxis !== null) && (
            <div
              data-testid="spreadsheet-selection-range"
              className="pointer-events-none absolute z-[5] border border-[#4472C4]/70 bg-[#4472C4]/10"
              style={{
                top: rowOffset(overlayRect.minRow),
                left: MODEL_GUTTER_WIDTH + colOffset(overlayRect.minCol),
                width: colSpanWidth(overlayRect.minCol, overlayRect.maxCol),
                height: rowSpanHeight(overlayRect.minRow, overlayRect.maxRow),
              }}
            />
          )}
          {virtualRows.map((row) => (
            <div
              key={row.key}
              className={cn(
                'flex w-full',
                lowDetailOverview && 'border-b border-sheet-grid',
                lowDetailOverview
                  && frozenRows > 0
                  && row.index === frozenRows - 1
                  && 'border-b-[#8793a8]'
              )}
              style={{
                position: row.index < frozenRows ? 'sticky' : 'absolute',
                // A frozen ROW stays vertical-only. Giving its wrapper
                // `left: 0` also froze it horizontally, so its columns no
                // longer lined up with the scrolling body below.
                left: row.index < frozenRows ? undefined : 0,
                top: row.index < frozenRows
                  ? MODEL_HEADER_HEIGHT + rowOffset(row.index + 1)
                  : row.start,
                height: row.size,
                // Keep the frozen row's own row-number header above the
                // virtual rows scrolling underneath it.
                zIndex: row.index < frozenRows ? 25 : undefined,
              }}
            >
              <div
                data-spreadsheet-row-header={row.index + 1}
                data-active={row.index + 1 === activeRow ? 'true' : undefined}
                onMouseDown={(event) => {
                  if (event.button === 0) onHeaderMouseDown('rows', row.index + 1, event.shiftKey);
                }}
                onMouseEnter={() => onHeaderMouseEnter('rows', row.index + 1)}
                onContextMenu={(event) => {
                  event.preventDefault();
                  onHeaderContextMenu('rows', row.index + 1, event.clientX, event.clientY);
                }}
                className={cn(
                  'sticky left-0 z-20 flex shrink-0 cursor-pointer select-none items-center justify-end border-b border-r border-border px-3 font-mono text-xs',
                  row.index + 1 === activeRow ? 'bg-[#203455]' : 'bg-solid-base',
                  headerIndexSelected('rows', row.index + 1)
                    ? 'font-semibold text-primary'
                    : row.index + 1 === activeRow
                      ? 'text-[#d9e3f7]'
                      : 'text-muted-foreground'
                )}
                style={{ width: MODEL_GUTTER_WIDTH, height: '100%' }}
              >
                {row.index + 1}
                {frozenRows > 0 && row.index === frozenRows - 1 && (
                  <span
                    aria-hidden="true"
                    data-testid="spreadsheet-freeze-row-boundary"
                    className="pointer-events-none absolute inset-x-0 bottom-0 z-20 h-px bg-[#8793a8]"
                  />
                )}
                {/* Resize grip on the row's bottom edge: drag previews the
                    height live and commits ops on release; double-click
                    resets to the default height. Pointer/mouse downs stop
                    here so the header does not also select the row. */}
                <div
                  data-spreadsheet-row-resize={row.index + 1}
                  onPointerDown={(event) => startRowResize(event, row.index)}
                  onPointerMove={moveRowResize}
                  onPointerUp={finishRowResize}
                  onPointerCancel={finishRowResize}
                  onMouseDown={(event) => event.stopPropagation()}
                  onDoubleClick={(event) => {
                    event.stopPropagation();
                    resetRowHeight(row.index);
                  }}
                  className="absolute -bottom-0.5 left-0 z-10 h-1 w-full cursor-row-resize touch-none hover:bg-primary/60"
                />
              </div>
              {!lowDetailOverview && editingCell !== null && editMode !== null
                && row.index + 1 === selection.anchor.row
                ? virtualCols.map((col, index) => {
                  // A frozen column is a sticky flex item: preserve its
                  // original slot when swapping its button for the editor.
                  if (col.index !== selection.anchor.col) return cellRows.get(row.index)?.[index];
                  const cellStyle: CSSProperties = {
                    position: col.index < frozenColumns ? 'sticky' : 'absolute',
                    top: 0,
                    left: MODEL_GUTTER_WIDTH + col.start,
                    width: col.size,
                    height: '100%',
                    zIndex: col.index < frozenColumns
                      ? row.index < frozenRows ? 24 : 16
                      : undefined,
                  };
                  return (
                    <SpreadsheetCellEditor
                      key={col.key}
                      cell={editingCell}
                      value={cellDraft}
                      mode={editMode}
                      inputRef={editorInputRef}
                      onAnyKey={onEditorKey}
                      onPointArrow={onPointArrow}
                      onSheetNavigate={onSheetNavigate}
                      onChange={onCellDraftChange}
                      onCommit={onCellCommit}
                      onBlurCommit={onCellBlurCommit}
                      onCancel={onCellEditCancel}
                      onModeToggle={onEditModeToggle}
                      style={cellStyle}
                    />
                  );
                }) : cellRows.get(row.index)}
            </div>
          ))}
          {/* Floating chart cards: positioned from their anchor cell with
              the same offset math as the selection overlay, so they scroll
              with the grid content and track custom row/col sizes. */}
          {modelId &&
            charts.filter((chart) => chart.spec.placement !== 'cell').map((chart) => {
              // Anchors can persist in absolute form ("$H$2") — the backend
              // normalizes new writes, but older ledgers still carry '$',
              // and parseCellRef rejects it. Strip here so a chart never
              // silently vanishes over anchor formatting.
              const anchor = parseCellRef(chart.anchorCell.replace(/\$/g, ''));
              if (!anchor) return null;
              return (
                <SpreadsheetChartCard
                  key={chart.id}
                  modelId={modelId}
                  chart={chart}
                  sheetNames={chartSheetNames}
                  dataVersion={chartsDataVersion}
                  top={rowOffset(anchor.row)}
                  left={MODEL_GUTTER_WIDTH + colOffset(anchor.column)}
                  onDelete={onChartDelete}
                  selected={selectedChartId === chart.id}
                  onSelect={setSelectedChartId}
                  onMove={(chartId, point) =>
                    onChartMove(chartId, chartAnchorAtPoint(point))
                  }
                  onResize={(chartId, geometry) =>
                    onChartResize(
                      chartId,
                      chartAnchorAtPoint(geometry),
                      geometry.width,
                      geometry.height
                    )
                  }
                  onEdit={onChartEdit}
                />
              );
            })}
        </div>
      </div>
    </div>
  );
}

function DemoSpreadsheetTable({
  selection,
  selectionAreas = [],
  editMode,
  cellDraft,
  onCellSelect,
  onCellMouseDown,
  onCellMouseEnter,
  onCellEditStart,
  onCellDraftChange,
  onCellCommit,
  onCellBlurCommit,
  onCellEditCancel,
  onEditModeToggle,
  editorInputRef,
  onEditorKey,
  onPointArrow,
  onSheetNavigate,
}: GridInteractionProps) {
  const anchorRef = refFromPos(selection.anchor);
  const rect = selectionRect(selection);
  const rangeActive = !isSingleCell(selection);
  return (
    <>
      <div className="sticky top-0 z-30 grid grid-cols-[220px_repeat(5,minmax(120px,1fr))] border-b border-border bg-solid-base text-xs font-semibold text-muted-foreground">
        {SPREADSHEET_COLUMNS.map((column) => (
          <div key={column} className="border-r border-border px-3 py-2 last:border-r-0">
            {column}
          </div>
        ))}
      </div>
      {SPREADSHEET_ROWS.map((row, rowIndex) => (
        <div key={row.metric} className="grid grid-cols-[220px_repeat(5,minmax(120px,1fr))] border-b border-sheet-grid bg-sheet-paper last:border-b-0">
          <div className={cn('border-r border-sheet-grid px-3 py-2 text-sm text-sheet-ink', !row.driver && 'font-semibold')}>
            {row.metric}
          </div>
          {row.values.map((value, valueIndex) => {
            const cell = `${spreadsheetColumnLabel(3 + valueIndex)}${6 + rowIndex}`;
            const isActive = cell === anchorRef;
            const inRange =
              (rangeActive && cellInSelection(rect, cell)) ||
              selectionAreas.some((area) => cellInSelection(selectionRect(area), cell));
            const isChanged = cell === 'D7' || cell === 'D6';
            if (isActive && editMode !== null) {
              return (
                <SpreadsheetCellEditor
                  key={cell}
                  cell={cell}
                  value={cellDraft}
                  mode={editMode}
                  inputRef={editorInputRef}
                  onAnyKey={onEditorKey}
                  onPointArrow={onPointArrow}
                  onSheetNavigate={onSheetNavigate}
                  onChange={onCellDraftChange}
                  onCommit={onCellCommit}
                  onBlurCommit={onCellBlurCommit}
                  onCancel={onCellEditCancel}
                  onModeToggle={onEditModeToggle}
                />
              );
            }
            return (
              <button
                type="button"
                key={cell}
                data-spreadsheet-cell={cell}
                tabIndex={isActive ? 0 : -1}
                onClick={(event) => onCellSelect(cell, event.shiftKey, mod(event))}
                onMouseDown={(event) => {
                  if (event.button === 0 && onCellMouseDown(cell, event.shiftKey, mod(event))) {
                    event.preventDefault();
                  }
                }}
                onMouseEnter={() => onCellMouseEnter(cell)}
                onMouseMove={(event) => {
                  if ((event.buttons & 1) !== 0) onCellMouseEnter(cell);
                }}
                onDoubleClick={() => onCellEditStart(cell)}
                className={cn(
                  'relative border-r border-sheet-grid px-3 py-2 text-right font-mono text-sm last:border-r-0 hover:bg-sheet-hover focus:outline-none',
                  row.driver ? 'text-sheet-ink-muted' : 'font-semibold text-sheet-ink',
                  cellTextClass(value, FORMULA_CELLS.find((item) => item.cell === cell)?.formula),
                  inRange && 'bg-primary/10',
                  isActive && 'z-10 ring-2 ring-inset ring-[#4472C4]/80',
                  isChanged && 'bg-status-green/10 text-sheet-cross-sheet'
                )}
              >
                {isChanged && (
                  <span className="absolute right-1 top-1 h-0 w-0 border-l-[6px] border-t-[6px] border-l-transparent border-t-status-yellow" />
                )}
                {cell === 'D6' && <span className="mr-1 text-sheet-ink-muted line-through">3.0%</span>}
                {value}
              </button>
            );
          })}
        </div>
      ))}
    </>
  );
}

/**
 * Marching-ants marquee outlining the cut/copy source range in the model
 * table. SMIL animates the dash offset so no global CSS keyframes are
 * needed; geometry mirrors the selection-range overlay above it. All
 * geometry comes from the caller: only the table knows per-column widths
 * and per-row heights.
 */
function ClipboardMarquee({
  top,
  left,
  width,
  height,
}: {
  top: number;
  left: number;
  width: number;
  height: number;
}) {
  return (
    <svg
      data-testid="spreadsheet-clipboard-marquee"
      // Excel's range-finder blue: the themed primary (#6ca5f7) is ~2.2:1
      // on the white sheet paper.
      className="pointer-events-none absolute z-[6] text-[#4472C4]"
      width={width}
      height={height}
      style={{ top, left }}
    >
      <rect
        x={1}
        y={1}
        width={width - 2}
        height={height - 2}
        fill="none"
        stroke="currentColor"
        strokeWidth={2}
        strokeDasharray="6 4"
      >
        <animate attributeName="stroke-dashoffset" from="0" to="-20" dur="0.8s" repeatCount="indefinite" />
      </rect>
    </svg>
  );
}

/** Formula text with each cell/range reference colored (range finder). */
function FormulaRefText({ value }: { value: string }) {
  const highlights = useMemo(() => formulaReferenceHighlights(value), [value]);
  const nodes: ReactNode[] = [];
  let last = 0;
  for (const highlight of highlights) {
    if (highlight.start > last) nodes.push(value.slice(last, highlight.start));
    nodes.push(
      <span key={highlight.start} style={{ color: highlight.color }}>
        {highlight.text}
      </span>
    );
    last = highlight.end;
  }
  nodes.push(value.slice(last));
  return <>{nodes}</>;
}

/**
 * Cell editor input. Key handling follows the active edit mode: in 'enter'
 * mode arrows first try formula point mode (phantom ref cursor), then
 * commit the draft and move the selection; in 'edit' mode they move the
 * text caret. Enter/Tab commit-and-move in both modes (Tab first tries
 * function autocomplete inside a formula), Esc cancels, F2 toggles between
 * the modes. While the draft is a formula, the input text goes transparent
 * and a mirror renders the refs in range-finder colors.
 */
function SpreadsheetCellEditor({
  cell,
  value,
  mode,
  inputRef,
  onAnyKey,
  onPointArrow,
  onSheetNavigate,
  onChange,
  onCommit,
  onBlurCommit,
  onCancel,
  onModeToggle,
  style,
}: {
  cell: string;
  value: string;
  mode: GridEditMode;
  inputRef: MutableRefObject<HTMLInputElement | null>;
  /** Fired on every keydown (ends the point-mode ref replacement window). */
  onAnyKey: () => void;
  /** Arrow keydown; returns true when formula point mode consumed it. */
  onPointArrow: (direction: GridDirection, extend: boolean, dataEdge?: boolean) => boolean;
  onSheetNavigate: (delta: -1 | 1) => void;
  onChange: (value: string) => void;
  onCommit: (cell?: string, value?: string, move?: GridDirection | null) => void;
  onBlurCommit: (cell?: string, value?: string) => void;
  onCancel: () => void;
  onModeToggle: () => void;
  style?: CSSProperties;
}) {
  const isFormula = value.startsWith('=');
  const mirrorRef = useRef<HTMLDivElement | null>(null);
  // Keep the colored mirror aligned when the input scrolls horizontally
  // (long formulas); runs after every render since value changes move it.
  useEffect(() => {
    const input = inputRef.current;
    if (mirrorRef.current && input) mirrorRef.current.scrollLeft = input.scrollLeft;
  });
  return (
    <div style={style} className="relative min-h-9">
      <input
        autoFocus
        ref={inputRef}
        data-spreadsheet-cell={cell}
        data-edit-mode={mode}
        value={value}
        onChange={(event) => onChange(event.target.value)}
        onScroll={(event) => {
          if (mirrorRef.current) mirrorRef.current.scrollLeft = event.currentTarget.scrollLeft;
        }}
        onFocus={(event) => {
          const input = event.currentTarget;
          input.setSelectionRange(input.value.length, input.value.length);
        }}
        onBlur={() => onBlurCommit(cell, value)}
        onKeyDownCapture={(event) => {
          const key = event.key.toLowerCase();
          if (mod(event) && !event.shiftKey && (key === 'pageup' || key === 'pagedown')) {
            event.preventDefault();
            event.stopPropagation();
            if (!event.repeat) onSheetNavigate(key === 'pageup' ? -1 : 1);
          }
        }}
        onKeyDown={(event) => {
          // A bare modifier press (the Shift of Shift+Arrow) is not a
          // keystroke: it must not end the point-mode ref replacement.
          if (['Shift', 'Control', 'Alt', 'Meta'].includes(event.key)) return;
          // Arrows first: point mode must see the pending phantom-ref state
          // before onAnyKey clears it.
          const direction = arrowDirection(event.key);
          if (direction && onPointArrow(direction, event.shiftKey, mod(event))) {
            event.preventDefault();
            return;
          }
          onAnyKey();
          // Excel's F4 while editing: cycle the reference at the caret
          // A1 -> $A$1 -> A$1 -> $A1 (navigation-mode F4 = redo/repeat).
          if (event.key === 'F4') {
            event.preventDefault();
            const input = event.currentTarget;
            const cycled = cycleReferenceAnchors(value, input.selectionStart ?? value.length);
            if (cycled) {
              onChange(cycled.text);
              requestAnimationFrame(() => {
                input.setSelectionRange(cycled.caret, cycled.caret);
              });
            }
            return;
          }
          // Tab inside a formula: complete the function name ("=su" -> "=SUM(")
          // with the caret inside the parens, instead of committing.
          if (event.key === 'Tab' && !event.shiftKey) {
            const input = event.currentTarget;
            const completion = completeFormulaFunction(value, input.selectionStart ?? value.length);
            if (completion) {
              event.preventDefault();
              onChange(completion.text);
              requestAnimationFrame(() => {
                input.setSelectionRange(completion.caret, completion.caret);
              });
              return;
            }
          }
          const action = editorKeyAction(
            mode,
            event.key,
            event.shiftKey,
            event.ctrlKey || event.metaKey
          );
          if (action.kind === 'commit') {
            event.preventDefault();
            onCommit(cell, value, action.move);
          } else if (action.kind === 'cancel') {
            event.preventDefault();
            onCancel();
          } else if (action.kind === 'toggleMode') {
            event.preventDefault();
            onModeToggle();
          }
          // 'caret': let the input handle the key.
        }}
        className={cn(
          // Editor sits on the sheet paper: white background, black ink and
          // caret (the themed glass bg/light ink would vanish on white).
          'absolute inset-0 border-r border-[#4472C4] bg-sheet-paper px-3 py-2 font-mono text-xs caret-sheet-ink outline-none ring-2 ring-inset ring-[#4472C4]/90',
          isFormula ? 'text-transparent' : 'text-sheet-ink'
        )}
      />
      {isFormula && (
        <div
          ref={mirrorRef}
          aria-hidden
          className="pointer-events-none absolute inset-0 flex items-center overflow-hidden border-r border-transparent px-3 font-mono text-xs text-sheet-ink"
        >
          <span className="whitespace-pre">
            <FormulaRefText value={value} />
          </span>
        </div>
      )}
    </div>
  );
}

function nextSpreadsheetSheetCopyName(
  sourceName: string,
  sheets: Array<{ name: string }>
): string {
  const names = new Set(sheets.map((sheet) => sheet.name.toLocaleLowerCase()));
  let copyIndex = 2;
  let candidate = `${sourceName} (${copyIndex})`;
  while (names.has(candidate.toLocaleLowerCase())) {
    copyIndex += 1;
    candidate = `${sourceName} (${copyIndex})`;
  }
  return candidate;
}

function SpreadsheetSheetTabs({
  sheets,
  activeSheetName,
  onSheetPointerDown,
  onSheetSelect,
  onSheetAdd,
  onSheetRename,
  onSheetDelete,
  onSheetMoveOrCopy,
  onSheetTabColor,
  currentWorkbook,
  transferTargets,
  onTransferTargetsRefresh,
  addingSheet,
  addDisabled,
  renameDisabled,
  structureDisabled,
}: {
  sheets: Array<{ name: string; tabColor?: string | null }>;
  activeSheetName: string | null;
  onSheetPointerDown: (event: MouseEvent<HTMLButtonElement>, sheetName: string) => void;
  onSheetSelect: (sheetName: string) => void;
  onSheetAdd: () => void;
  onSheetRename: (previousName: string, requestedName: string) => Promise<boolean>;
  onSheetDelete: (sheetName: string) => Promise<boolean>;
  onSheetMoveOrCopy: (
    sheetName: string,
    targetModelId: string,
    targetIndex: number,
    copy: boolean
  ) => Promise<boolean>;
  onSheetTabColor: (sheetName: string, color: string | null) => Promise<boolean>;
  currentWorkbook: SpreadsheetTransferTarget;
  transferTargets: SpreadsheetTransferTarget[];
  onTransferTargetsRefresh: () => Promise<void>;
  addingSheet: boolean;
  addDisabled: boolean;
  renameDisabled: boolean;
  structureDisabled: boolean;
}) {
  const [renamingSheet, setRenamingSheet] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState('');
  const [renamePending, setRenamePending] = useState(false);
  const tabStripRef = useRef<HTMLDivElement | null>(null);
  // Keep the ACTIVE tab visible: PgUp/PgDn sheet navigation and Shift+F11
  // inserts move the selection without a click, and the strip used to sit
  // still — the user could not see which sheet they were on (Windows
  // round 3 finding #3).
  const activeTabRef = useRef<HTMLButtonElement | null>(null);
  useEffect(() => {
    const strip = tabStripRef.current;
    const activeTab = activeTabRef.current;
    if (!strip || !activeTab) return;
    const stripBounds = strip.getBoundingClientRect();
    const tabBounds = activeTab.getBoundingClientRect();
    if (tabBounds.left < stripBounds.left) {
      strip.scrollLeft -= stripBounds.left - tabBounds.left;
    } else if (tabBounds.right > stripBounds.right) {
      strip.scrollLeft += tabBounds.right - stripBounds.right;
    }
  }, [activeSheetName, sheets.length]);
  const [contextMenu, setContextMenu] = useState<{
    sheetName: string;
    x: number;
    y: number;
  } | null>(null);
  const [deleteSheet, setDeleteSheet] = useState<string | null>(null);
  const [deletePending, setDeletePending] = useState(false);
  const [moveCopy, setMoveCopy] = useState<{
    sheetName: string;
    copy: boolean;
    targetModelId: string;
    targetIndex: number;
  } | null>(null);
  const [moveCopyPending, setMoveCopyPending] = useState(false);
  const [draggedSheet, setDraggedSheet] = useState<string | null>(null);
  const [sheetDrop, setSheetDrop] = useState<{
    sheetName: string;
    placement: 'before' | 'after';
  } | null>(null);
  const sheetDragRef = useRef<{
    sourceSheet: string;
    startX: number;
    startY: number;
    dragged: boolean;
    targetSheet: string | null;
    placement: 'before' | 'after';
  } | null>(null);
  const sheetDragCleanupRef = useRef<(() => void) | null>(null);
  const suppressSheetClickRef = useRef(false);
  const [tabColorMenu, setTabColorMenu] = useState<{
    sheetName: string;
    x: number;
    y: number;
  } | null>(null);
  const renamePendingRef = useRef(false);

  const beginRename = (sheetName: string) => {
    if (renameDisabled || renamePendingRef.current) return;
    setRenamingSheet(sheetName);
    setRenameDraft(sheetName);
  };

  const finishRename = async () => {
    const previousName = renamingSheet;
    if (!previousName || renamePendingRef.current) return;
    const requestedName = renameDraft.trim();
    if (!requestedName || requestedName === previousName) {
      setRenamingSheet(null);
      setRenameDraft('');
      return;
    }
    renamePendingRef.current = true;
    setRenamePending(true);
    const renamed = await onSheetRename(previousName, requestedName);
    renamePendingRef.current = false;
    setRenamePending(false);
    if (renamed) {
      setRenamingSheet(null);
      setRenameDraft('');
    }
  };

  const confirmDelete = async () => {
    if (!deleteSheet || deletePending || sheets.length <= 1) return;
    setDeletePending(true);
    const deleted = await onSheetDelete(deleteSheet);
    setDeletePending(false);
    if (deleted) setDeleteSheet(null);
  };

  const confirmMoveOrCopy = async () => {
    if (!moveCopy || moveCopyPending) return;
    setMoveCopyPending(true);
    const applied = await onSheetMoveOrCopy(
      moveCopy.sheetName,
      moveCopy.targetModelId,
      moveCopy.targetIndex,
      moveCopy.copy
    );
    setMoveCopyPending(false);
    if (applied) setMoveCopy(null);
  };

  useEffect(() => () => sheetDragCleanupRef.current?.(), []);

  const finishSheetDrag = (commit: boolean) => {
    sheetDragCleanupRef.current?.();
    sheetDragCleanupRef.current = null;
    const drag = sheetDragRef.current;
    sheetDragRef.current = null;
    setDraggedSheet(null);
    setSheetDrop(null);
    if (!drag?.dragged) return;
    suppressSheetClickRef.current = true;
    window.setTimeout(() => {
      suppressSheetClickRef.current = false;
    }, 0);
    if (!commit || !drag.targetSheet || drag.sourceSheet === drag.targetSheet) return;
    const remaining = sheets.filter((sheet) => sheet.name !== drag.sourceSheet);
    const targetIndex = remaining.findIndex((sheet) => sheet.name === drag.targetSheet);
    if (targetIndex < 0) return;
    void onSheetMoveOrCopy(
      drag.sourceSheet,
      currentWorkbook.modelId,
      targetIndex + (drag.placement === 'after' ? 1 : 0),
      false,
    );
  };

  const startSheetDrag = (event: PointerEvent<HTMLButtonElement>, sourceSheet: string) => {
    if (event.button !== 0 || structureDisabled) return;
    sheetDragCleanupRef.current?.();
    sheetDragRef.current = {
      sourceSheet,
      startX: event.clientX,
      startY: event.clientY,
      dragged: false,
      targetSheet: null,
      placement: 'before',
    };
    const onMove = (moveEvent: globalThis.PointerEvent) => {
      const drag = sheetDragRef.current;
      if (!drag) return;
      if (
        !drag.dragged &&
        Math.abs(moveEvent.clientX - drag.startX) <= 5 &&
        Math.abs(moveEvent.clientY - drag.startY) <= 5
      ) {
        return;
      }
      if (!drag.dragged) {
        drag.dragged = true;
        setDraggedSheet(drag.sourceSheet);
      }
      const target = document
        .elementFromPoint(moveEvent.clientX, moveEvent.clientY)
        ?.closest<HTMLButtonElement>('[data-sheet-name]');
      const targetSheet = target?.dataset.sheetName ?? null;
      if (!target || !targetSheet || targetSheet === drag.sourceSheet) {
        drag.targetSheet = null;
        setSheetDrop(null);
        return;
      }
      const bounds = target.getBoundingClientRect();
      drag.targetSheet = targetSheet;
      drag.placement = moveEvent.clientX < bounds.left + bounds.width / 2 ? 'before' : 'after';
      setSheetDrop({ sheetName: targetSheet, placement: drag.placement });
    };
    const onUp = () => finishSheetDrag(true);
    const onCancel = () => finishSheetDrag(false);
    window.addEventListener('pointermove', onMove, true);
    window.addEventListener('pointerup', onUp, true);
    window.addEventListener('pointercancel', onCancel, true);
    sheetDragCleanupRef.current = () => {
      window.removeEventListener('pointermove', onMove, true);
      window.removeEventListener('pointerup', onUp, true);
      window.removeEventListener('pointercancel', onCancel, true);
    };
  };

  const moveCopyDestinations = (() => {
    if (!moveCopy) return [];
    const targetSheetNames =
      moveCopy.targetModelId === currentWorkbook.modelId
        ? sheets.map((sheet) => sheet.name)
        : transferTargets.find((target) => target.modelId === moveCopy.targetModelId)
          ?.sheetNames ?? [];
    if (moveCopy.targetModelId !== currentWorkbook.modelId) {
      return [
        ...targetSheetNames.map((sheetName, index) => ({
          index,
          label: `Before ${sheetName}`,
        })),
        { index: targetSheetNames.length, label: '(move to end)' },
      ];
    }
    if (moveCopy.copy) {
      return [
        ...sheets.map((sheet, index) => ({ index, label: `Before ${sheet.name}` })),
        { index: sheets.length, label: '(move to end)' },
      ];
    }
    const remaining = sheets.filter((sheet) => sheet.name !== moveCopy.sheetName);
    return [
      ...remaining.map((sheet, index) => ({ index, label: `Before ${sheet.name}` })),
      { index: remaining.length, label: '(move to end)' },
    ];
  })();

  return (
    <>
      <div
        className="flex min-w-0 flex-1 select-none items-center bg-transparent py-1"
        data-testid="spreadsheet-sheet-tabs"
      >
        <div className="flex shrink-0 items-center border-r border-border/70 px-1">
          <button
            type="button"
            aria-label="Scroll sheet tabs left"
            onClick={() => tabStripRef.current?.scrollBy({ left: -240, behavior: 'smooth' })}
            className="flex h-8 w-7 items-center justify-center rounded text-muted-foreground hover:bg-background-hover hover:text-foreground"
          >
            <ChevronLeft className="h-3.5 w-3.5" aria-hidden />
          </button>
          <button
            type="button"
            aria-label="Scroll sheet tabs right"
            onClick={() => tabStripRef.current?.scrollBy({ left: 240, behavior: 'smooth' })}
            className="flex h-8 w-7 items-center justify-center rounded text-muted-foreground hover:bg-background-hover hover:text-foreground"
          >
            <ChevronRight className="h-3.5 w-3.5" aria-hidden />
          </button>
        </div>
        <div
          ref={tabStripRef}
          className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto px-2 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
          data-testid="spreadsheet-sheet-tab-strip"
        >
      {sheets.map((sheet) => {
        const active = sheet.name === activeSheetName || (!activeSheetName && sheet === sheets[0]);
        if (renamingSheet === sheet.name) {
          return (
            <input
              key={sheet.name}
              aria-label={`Rename sheet ${sheet.name}`}
              autoFocus
              disabled={renamePending}
              value={renameDraft}
              onChange={(event) => setRenameDraft(event.target.value)}
              onFocus={(event) => event.currentTarget.select()}
              onBlur={() => void finishRename()}
              onKeyDown={(event) => {
                if (event.key === 'Enter') {
                  event.preventDefault();
                  void finishRename();
                } else if (event.key === 'Escape') {
                  event.preventDefault();
                  setRenamingSheet(null);
                  setRenameDraft('');
                }
              }}
              className={cn(
                'h-8 min-w-20 max-w-48 shrink-0 rounded-md border px-3 text-xs font-medium outline-none',
                'border-primary/60 bg-background text-foreground ring-1 ring-primary/50',
                'disabled:cursor-wait disabled:opacity-60'
              )}
            />
          );
        }
        return (
          <button
            type="button"
            key={sheet.name}
            data-sheet-name={sheet.name}
            ref={active ? activeTabRef : undefined}
            onPointerDown={(event) => startSheetDrag(event, sheet.name)}
            onMouseDown={(event) => {
              if (event.button === 0) onSheetPointerDown(event, sheet.name);
            }}
            onClick={() => {
              if (!suppressSheetClickRef.current) onSheetSelect(sheet.name);
            }}
            onDoubleClick={() => beginRename(sheet.name)}
            onContextMenu={(event) => {
              event.preventDefault();
              event.stopPropagation();
              window.getSelection()?.removeAllRanges();
              setContextMenu({
                sheetName: sheet.name,
                x: event.clientX,
                y: event.clientY,
              });
            }}
            className={cn(
              'relative h-8 shrink-0 touch-none select-none rounded-md border px-3 text-xs font-medium',
              'focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-primary',
              active
                ? 'border-primary/50 bg-primary/15 text-primary'
                : 'border-transparent text-muted-foreground hover:border-border hover:bg-background-hover hover:text-foreground',
              draggedSheet === sheet.name && 'opacity-45',
              sheetDrop?.sheetName === sheet.name
                && sheetDrop.placement === 'before'
                && 'before:absolute before:-left-1 before:inset-y-1 before:w-0.5 before:rounded before:bg-primary',
              sheetDrop?.sheetName === sheet.name
                && sheetDrop.placement === 'after'
                && 'after:absolute after:-right-1 after:inset-y-1 after:w-0.5 after:rounded after:bg-primary'
            )}
          >
            {sheet.name}
            {sheet.tabColor && (
              <span
                aria-hidden
                className="absolute inset-x-1 bottom-0 h-0.5 rounded-full"
                style={{ backgroundColor: sheet.tabColor }}
              />
            )}
          </button>
        );
      })}
        </div>
        <div className="flex shrink-0 items-center border-l border-border/70 px-1">
          <TooltipProvider delayDuration={200}>
            <Tooltip>
              <TooltipTrigger asChild>
                <button
                  type="button"
                  aria-label="Insert Sheet"
                  disabled={addDisabled}
                  onClick={onSheetAdd}
                  className={cn(
                    'flex h-8 w-8 shrink-0 items-center justify-center rounded-md border border-transparent',
                    'text-muted-foreground hover:border-border hover:bg-background-hover hover:text-foreground',
                    'focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-primary',
                    'disabled:cursor-not-allowed disabled:opacity-45'
                  )}
                >
                  {addingSheet ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden />
                  ) : (
                    <Plus className="h-3.5 w-3.5" aria-hidden />
                  )}
                </button>
              </TooltipTrigger>
              <TooltipContent role="tooltip" side="top" className="px-2 py-1 text-xs">
                <span className="flex items-center gap-2">
                  Insert Sheet
                  <kbd className="flex items-center font-mono text-muted-foreground">
                    <span className="text-[17.5px] leading-none">⇧</span>
                    <span className="text-[10px]">F11</span>
                  </kbd>
                </span>
              </TooltipContent>
            </Tooltip>
          </TooltipProvider>
        </div>
      </div>
      {contextMenu && (
        <GridContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          testId="spreadsheet-sheet-context-menu"
          items={[
            {
              label: 'Delete',
              action: () => {
                if (!structureDisabled && sheets.length > 1) {
                  setDeleteSheet(contextMenu.sheetName);
                }
              },
            },
            {
              label: 'Rename',
              action: () => beginRename(contextMenu.sheetName),
            },
            {
              label: 'Move or Copy',
              action: () => {
                if (structureDisabled) return;
                void onTransferTargetsRefresh();
                setMoveCopy({
                  sheetName: contextMenu.sheetName,
                  copy: false,
                  targetModelId: currentWorkbook.modelId,
                  targetIndex: Math.max(
                    0,
                    sheets.findIndex((sheet) => sheet.name === contextMenu.sheetName)
                  ),
                });
              },
            },
            {
              label: 'Tab Color',
              action: () => {
                if (structureDisabled) return;
                setTabColorMenu({
                  sheetName: contextMenu.sheetName,
                  x: contextMenu.x,
                  y: contextMenu.y,
                });
              },
            },
          ]}
          onClose={() => setContextMenu(null)}
        />
      )}
      {tabColorMenu && (
        <PaletteSwatchMenu
          x={tabColorMenu.x}
          y={tabColorMenu.y}
          testId="spreadsheet-tab-color-menu"
          clearLabel="No color"
          onPick={(color) => void onSheetTabColor(tabColorMenu.sheetName, color)}
          onClear={() => void onSheetTabColor(tabColorMenu.sheetName, null)}
          onClose={() => setTabColorMenu(null)}
        />
      )}
      <Dialog open={Boolean(deleteSheet)} onOpenChange={(open) => !open && setDeleteSheet(null)}>
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle>Delete {deleteSheet}</DialogTitle>
            <DialogDescription>
              This removes the sheet and its contents. You can reverse it from Inspect changes.
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              disabled={deletePending}
              onClick={() => setDeleteSheet(null)}
            >
              Cancel
            </Button>
            <Button
              type="button"
              variant="destructive"
              disabled={deletePending || sheets.length <= 1}
              onClick={() => void confirmDelete()}
            >
              {deletePending ? 'Deleting…' : 'Delete'}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
      <Dialog open={Boolean(moveCopy)} onOpenChange={(open) => !open && setMoveCopy(null)}>
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle>Move or Copy {moveCopy?.sheetName}</DialogTitle>
            <DialogDescription>
              Choose the sheet position. Select “Create a copy” to keep the original in place.
            </DialogDescription>
          </DialogHeader>
          {moveCopy && (
            <div className="grid gap-4">
              <div className="grid gap-1.5 text-sm">
                <span className="font-medium text-foreground">To workbook</span>
                <Select
                  value={moveCopy.targetModelId}
                  disabled={moveCopyPending}
                  onValueChange={(targetModelId) =>
                    setMoveCopy((current) =>
                      current ? {
                        ...current,
                        targetModelId,
                        targetIndex:
                          targetModelId === currentWorkbook.modelId
                            ? Math.max(
                              0,
                              sheets.findIndex((sheet) => sheet.name === current.sheetName)
                            )
                            : transferTargets.find((target) => target.modelId === targetModelId)
                              ?.sheetNames.length ?? 0,
                      } : current
                    )
                  }
                >
                  <SelectTrigger aria-label="To workbook" className="h-9 bg-background/80">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={currentWorkbook.modelId}>
                      {currentWorkbook.title} (current)
                    </SelectItem>
                    {transferTargets.map((target) => (
                      <SelectItem key={target.modelId} value={target.modelId}>
                        {target.title}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
              <div className="grid gap-1.5 text-sm">
                <span className="font-medium text-foreground">Before sheet</span>
                <Select
                  value={String(moveCopy.targetIndex)}
                  disabled={moveCopyPending}
                  onValueChange={(value) =>
                    setMoveCopy((current) =>
                      current
                        ? { ...current, targetIndex: Number(value) }
                        : current
                    )
                  }
                >
                  <SelectTrigger aria-label="Before sheet" className="h-9 bg-background/80">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {moveCopyDestinations.map((destination) => (
                      <SelectItem
                        key={`${destination.index}:${destination.label}`}
                        value={String(destination.index)}
                      >
                        {destination.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
              <label className="flex items-center gap-2 text-sm text-foreground">
                <input
                  type="checkbox"
                  checked={moveCopy.copy}
                  disabled={moveCopyPending}
                  onChange={(event) => {
                    const copy = event.currentTarget.checked;
                    setMoveCopy((current) =>
                      current
                        ? {
                            ...current,
                            copy,
                            targetIndex: Math.min(
                              current.targetIndex,
                              current.targetModelId === currentWorkbook.modelId
                                ? copy
                                  ? sheets.length
                                  : sheets.length - 1
                                : transferTargets.find(
                                  (target) => target.modelId === current.targetModelId
                                )?.sheetNames.length ?? 0
                            ),
                          }
                        : current
                    );
                  }}
                  className="accent-primary"
                />
                Create a copy
              </label>
            </div>
          )}
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              disabled={moveCopyPending}
              onClick={() => setMoveCopy(null)}
            >
              Cancel
            </Button>
            <Button
              type="button"
              disabled={moveCopyPending}
              onClick={() => void confirmMoveOrCopy()}
            >
              {moveCopyPending ? 'Applying…' : moveCopy?.copy ? 'Copy' : 'Move'}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}

function SpreadsheetHorizontalScrollControls({
  viewport,
  onScroll,
  onStep,
}: {
  viewport: SpreadsheetHorizontalViewport;
  onScroll: (scrollLeft: number) => void;
  onStep: (direction: -1 | 1) => void;
}) {
  const trackRef = useRef<HTMLDivElement | null>(null);
  const dragRef = useRef<{ pointerId: number; startX: number; startScroll: number } | null>(null);
  const [trackWidth, setTrackWidth] = useState(0);
  const maximum = Math.max(0, viewport.maxScrollLeft);
  const value = Math.min(maximum, Math.max(0, viewport.scrollLeft));
  const visibleFraction = viewport.scrollWidth > 0
    ? Math.min(1, viewport.clientWidth / viewport.scrollWidth)
    : 1;
  const thumbWidth = maximum > 0
    ? Math.min(trackWidth, Math.max(28, trackWidth * visibleFraction))
    : trackWidth;
  const thumbTravel = Math.max(0, trackWidth - thumbWidth);
  const thumbLeft = maximum > 0 ? (value / maximum) * thumbTravel : 0;
  useEffect(() => {
    const track = trackRef.current;
    if (!track) return;
    const report = () => setTrackWidth(track.clientWidth);
    report();
    const observer = new ResizeObserver(report);
    observer.observe(track);
    return () => observer.disconnect();
  }, []);
  return (
    <div
      className="flex h-7 w-[clamp(10rem,26vw,30rem)] shrink-0 items-center rounded-full border border-border/70 bg-background/55 px-1"
      data-testid="spreadsheet-horizontal-scroll-controls"
    >
      <button
        type="button"
        aria-label="Scroll sheet left one column"
        title="Scroll left one column"
        disabled={value <= 0}
        onClick={() => onStep(-1)}
        className="flex h-5 w-6 shrink-0 items-center justify-center rounded-full text-muted-foreground hover:bg-background-hover hover:text-foreground disabled:opacity-35"
      >
        <ChevronLeft className="h-4 w-4" aria-hidden />
      </button>
      <div
        ref={trackRef}
        role="scrollbar"
        aria-label="Scroll sheet horizontally"
        aria-orientation="horizontal"
        aria-valuemin={0}
        aria-valuemax={maximum}
        aria-valuenow={value}
        tabIndex={0}
        onKeyDown={(event) => {
          if (event.key === 'ArrowLeft') {
            event.preventDefault();
            onStep(-1);
          } else if (event.key === 'ArrowRight') {
            event.preventDefault();
            onStep(1);
          }
        }}
        onPointerDown={(event) => {
          if ((event.target as HTMLElement).closest('[data-scroll-thumb]')) return;
          const track = event.currentTarget.getBoundingClientRect();
          if (maximum === 0 || thumbTravel === 0) return;
          const nextLeft = Math.min(
            thumbTravel,
            Math.max(0, event.clientX - track.left - thumbWidth / 2)
          );
          onScroll((nextLeft / thumbTravel) * maximum);
        }}
        className="relative h-4 min-w-0 flex-1 cursor-pointer rounded-full bg-muted/70 outline-none ring-offset-background focus-visible:ring-1 focus-visible:ring-primary"
        data-testid="spreadsheet-horizontal-scrollbar"
      >
        <div
          data-scroll-thumb
          className="absolute inset-y-0 rounded-full bg-muted-foreground/60 shadow-sm hover:bg-muted-foreground/80"
          style={{ left: thumbLeft, width: thumbWidth }}
          onPointerDown={(event) => {
            event.preventDefault();
            event.stopPropagation();
            event.currentTarget.setPointerCapture(event.pointerId);
            dragRef.current = {
              pointerId: event.pointerId,
              startX: event.clientX,
              startScroll: value,
            };
          }}
          onPointerMove={(event) => {
            const drag = dragRef.current;
            if (!drag || drag.pointerId !== event.pointerId || thumbTravel === 0) return;
            onScroll(drag.startScroll + ((event.clientX - drag.startX) / thumbTravel) * maximum);
          }}
          onPointerUp={(event) => {
            if (dragRef.current?.pointerId === event.pointerId) dragRef.current = null;
            if (event.currentTarget.hasPointerCapture(event.pointerId)) {
              event.currentTarget.releasePointerCapture(event.pointerId);
            }
          }}
          onPointerCancel={() => {
            dragRef.current = null;
          }}
        />
      </div>
      <button
        type="button"
        aria-label="Scroll sheet right one column"
        title="Scroll right one column"
        disabled={value >= maximum}
        onClick={() => onStep(1)}
        className="flex h-5 w-6 shrink-0 items-center justify-center rounded-full text-muted-foreground hover:bg-background-hover hover:text-foreground disabled:opacity-35"
      >
        <ChevronRight className="h-4 w-4" aria-hidden />
      </button>
    </div>
  );
}

function SpreadsheetZoomControls({
  value,
  onChange,
}: {
  value: number;
  onChange: (value: number) => void;
}) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(String(value));
  const update = (next: number) => {
    const clamped = Math.min(MAX_ZOOM_PERCENT, Math.max(MIN_ZOOM_PERCENT, Math.round(next)));
    onChange(clamped);
    setDraft(String(clamped));
  };
  const commitDraft = () => {
    const parsed = Number(draft.replace('%', '').trim());
    if (Number.isFinite(parsed)) update(parsed);
    else setDraft(String(value));
    setEditing(false);
  };
  return (
    <div
      className="flex h-9 shrink-0 items-center gap-1 px-2 text-xs text-muted-foreground"
      data-testid="spreadsheet-zoom-controls"
    >
      <button
        type="button"
        className="flex h-6 w-6 items-center justify-center rounded text-base leading-none hover:bg-background-hover hover:text-foreground disabled:opacity-40"
        aria-label="Zoom out"
        title="Zoom out"
        onClick={() => update(value - ZOOM_STEP_PERCENT)}
        disabled={value <= MIN_ZOOM_PERCENT}
      >
        −
      </button>
      {editing ? (
        <input
          type="number"
          min={MIN_ZOOM_PERCENT}
          max={MAX_ZOOM_PERCENT}
          step={ZOOM_STEP_PERCENT}
          autoFocus
          aria-label="Zoom level"
          value={draft}
          onFocus={(event) => event.currentTarget.select()}
          onChange={(event) => setDraft(event.currentTarget.value)}
          onBlur={commitDraft}
          onKeyDown={(event) => {
            if (event.key === 'Enter' || event.key === 'Escape') {
              event.preventDefault();
            }
          }}
          onKeyUp={(event) => {
            if (event.key === 'Enter') {
              commitDraft();
            } else if (event.key === 'Escape') {
              setDraft(String(value));
              setEditing(false);
            }
          }}
          className="h-6 w-12 appearance-none rounded border border-primary/60 bg-background px-1 text-center text-xs tabular-nums text-foreground outline-none ring-1 ring-primary/30 [&::-webkit-inner-spin-button]:appearance-none [&::-webkit-outer-spin-button]:appearance-none"
          data-testid="spreadsheet-zoom-input"
        />
      ) : (
        <button
          type="button"
          className="min-w-12 rounded px-1 py-1 tabular-nums text-foreground-secondary hover:bg-background-hover hover:text-foreground"
          onClick={() => {
            setDraft(String(value));
            setEditing(true);
          }}
          title="Zoom level: Click to edit"
          data-testid="spreadsheet-zoom-value"
        >
          {value}%
        </button>
      )}
      <button
        type="button"
        className="flex h-6 w-6 items-center justify-center rounded text-base leading-none hover:bg-background-hover hover:text-foreground disabled:opacity-40"
        aria-label="Zoom in"
        title="Zoom in"
        onClick={() => update(value + ZOOM_STEP_PERCENT)}
        disabled={value >= MAX_ZOOM_PERCENT}
      >
        +
      </button>
    </div>
  );
}

function firstImportedSpreadsheetSheet(
  session: WorkbenchSession | undefined,
  sheetName?: string | null
): ArtifactImportedSpreadsheetSheet | null {
  const sheets = session?.importModel?.spreadsheet?.sheets;
  if (!sheets?.length) return null;
  return sheets.find((sheet) => sheet.name === sheetName) ?? sheets[0];
}

function importedSpreadsheetGrid(session: WorkbenchSession, sheetName?: string | null): ImportedSpreadsheetGrid | null {
  const sheet = firstImportedSpreadsheetSheet(session, sheetName);
  if (!sheet || sheet.rows.length === 0) return null;
  const startRow = sheet.startRow ?? 1;
  const startColumn = sheet.startColumn ?? 1;
  const totalRows = sheet.rows.length;
  const totalColumns = Math.max(1, ...sheet.rows.map((row) => row.length));
  const visibleRows = Math.min(totalRows, MAX_VISIBLE_SPREADSHEET_ROWS);
  const visibleColumns = Math.min(totalColumns, MAX_VISIBLE_SPREADSHEET_COLUMNS);
  const columns = Array.from({ length: visibleColumns }, (_value, index) =>
    spreadsheetColumnLabel(startColumn - 1 + index)
  );
  const rows = sheet.rows.slice(0, visibleRows).map((row, rowIndex) => {
    const rowNumber = startRow + rowIndex;
    return {
      rowNumber,
      cells: Array.from({ length: visibleColumns }, (_value, columnIndex) => {
        const cell = `${spreadsheetColumnLabel(startColumn - 1 + columnIndex)}${rowNumber}`;
        const formula = sheet.formulas?.[cell];
        return {
          cell,
          value: row[columnIndex] || formula || '',
          formula,
        };
      }),
    };
  });

  return {
    sheetName: sheet.name,
    columns,
    rows,
    totalRows,
    totalColumns,
    visibleRows,
    visibleColumns,
    templateColumns: `64px repeat(${visibleColumns}, minmax(112px, 132px))`,
  };
}

function importedSpreadsheetCellValue(sheet: ArtifactImportedSpreadsheetSheet, cell: string): string {
  const parsed = parseCellRef(cell);
  if (!parsed) return '';
  const startRow = sheet.startRow ?? 1;
  const startColumn = sheet.startColumn ?? 1;
  const rowIndex = parsed.row - startRow;
  const columnIndex = parsed.column - (startColumn - 1);
  if (rowIndex < 0 || columnIndex < 0) return '';
  return sheet.rows[rowIndex]?.[columnIndex] ?? '';
}

function spreadsheetFormulaOrValue(session: WorkbenchSession, cell: string, sheetName?: string | null): string {
  const normalized = normalizeCellRef(cell);
  const imported = firstImportedSpreadsheetSheet(session, sheetName);
  if (imported) {
    const formula = imported.formulas?.[normalized];
    if (formula) return formula;
    return importedSpreadsheetCellValue(imported, normalized);
  }
  return FORMULA_CELLS.find((item) => item.cell === normalized)?.formula ?? '';
}

function spreadsheetFormulaCells(session: WorkbenchSession | undefined, sheetName?: string | null): FormulaCell[] {
  const imported = firstImportedSpreadsheetSheet(session, sheetName);
  if (!imported) return FORMULA_CELLS;
  return Object.entries(imported.formulas ?? {}).map(([cell, formula]) => ({ cell, formula }));
}

function updateImportedSpreadsheetCell(
  importModel: WorkbenchSession['importModel'],
  sheetName: string | null,
  cell: string,
  displayValue: string,
  formulaValue?: string | null
): WorkbenchSession['importModel'] | null {
  const sheets = importModel?.spreadsheet?.sheets;
  if (!importModel || !sheets?.length) return null;
  const normalized = normalizeCellRef(cell);
  const parsed = parseCellRef(normalized);
  if (!parsed) return null;
  const targetIndex = sheets.findIndex((sheet) => sheet.name === sheetName);
  const sheetIndex = targetIndex >= 0 ? targetIndex : 0;

  const nextSheets = sheets.map((sheet, index) => {
    if (index !== sheetIndex) return sheet;
    const startRow = sheet.startRow ?? 1;
    const startColumn = sheet.startColumn ?? 1;
    const rowIndex = parsed.row - startRow;
    const columnIndex = parsed.column - (startColumn - 1);
    if (rowIndex < 0 || columnIndex < 0) return sheet;

    const rows = sheet.rows.map((row) => [...row]);
    while (rows.length <= rowIndex) rows.push([]);
    while (rows[rowIndex].length <= columnIndex) rows[rowIndex].push('');
    rows[rowIndex][columnIndex] = displayValue;

    const formulas = { ...(sheet.formulas ?? {}) };
    if (formulaValue) {
      formulas[normalized] = formulaValue;
    } else {
      delete formulas[normalized];
    }

    return { ...sheet, rows, formulas };
  });

  return {
    ...importModel,
    spreadsheet: {
      ...(importModel.spreadsheet ?? { sheets: [] }),
      sheets: nextSheets,
    },
  };
}

function spreadsheetBounds(session: WorkbenchSession, sheetName?: string | null): SpreadsheetBounds {
  const imported = firstImportedSpreadsheetSheet(session, sheetName);
  if (imported && imported.rows.length > 0) {
    const minRow = imported.startRow ?? 1;
    const minColumn = (imported.startColumn ?? 1) - 1;
    const totalRows = Math.min(imported.rows.length, MAX_VISIBLE_SPREADSHEET_ROWS);
    const totalColumns = Math.min(
      Math.max(1, ...imported.rows.map((row) => row.length)),
      MAX_VISIBLE_SPREADSHEET_COLUMNS
    );
    return {
      minColumn,
      maxColumn: minColumn + totalColumns - 1,
      minRow,
      maxRow: minRow + totalRows - 1,
    };
  }
  return { minColumn: 3, maxColumn: 7, minRow: 6, maxRow: 6 + SPREADSHEET_ROWS.length - 1 };
}

function buildSpreadsheetExportRows(
  session: WorkbenchSession,
  formula: string,
  sheetName?: string | null
): SpreadsheetExportRow[] {
  const importedSheet = firstImportedSpreadsheetSheet(session, sheetName);
  const importedRows = importedSheet?.rows;
  if (importedRows && importedRows.length > 1) {
    const startRow = importedSheet?.startRow ?? 1;
    const startColumn = importedSheet?.startColumn ?? 1;
    return importedRows.slice(1).map((row, rowIndex) => ({
      label: row[0] || `Row ${rowIndex + 1}`,
      cells: row.slice(1).map((value, valueIndex) => {
        const cellRef = `${spreadsheetColumnLabel(startColumn + valueIndex)}${startRow + rowIndex + 1}`;
        const comment = session.comments.find((item) => item.anchor.cell === cellRef);
        const provenance = session.provenance.find((item) => item.anchor.cell === cellRef);
        const importedFormula = importedSheet?.formulas?.[cellRef];
        return {
          value,
          formula: importedFormula ?? (value.trim().startsWith('=') ? value : null),
          numberFormat: value.endsWith('%') ? 'percent' : 'number',
          comment: comment?.body ?? null,
          provenanceLabel: provenance?.displayLabel ?? null,
        };
      }),
    }));
  }
  return SPREADSHEET_ROWS.map((row, rowIndex) => ({
    label: row.metric,
    cells: row.values.map((value, valueIndex) => {
      const cellRef = `${String.fromCharCode(68 + valueIndex)}${6 + rowIndex}`;
      const comment = session.comments.find((item) => item.anchor.cell === cellRef);
      const provenance = session.provenance.find((item) => item.anchor.cell === cellRef);
      return {
        value,
        formula: cellRef === 'D6' ? formula : null,
        numberFormat: value.endsWith('%') ? 'percent' : 'number',
        comment: comment?.body ?? null,
        provenanceLabel: provenance?.displayLabel ?? null,
      };
    }),
  }));
}

function spreadsheetExportColumns(session: WorkbenchSession, sheetName?: string | null): string[] {
  const importedHeader = firstImportedSpreadsheetSheet(session, sheetName)?.rows[0];
  return importedHeader?.length ? importedHeader : SPREADSHEET_COLUMNS;
}
