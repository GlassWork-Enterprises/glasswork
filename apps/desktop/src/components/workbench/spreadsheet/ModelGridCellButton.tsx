import { memo, type CSSProperties } from 'react';
import { Link2, Loader2 } from 'lucide-react';
import type {
  SpreadsheetCellBorders,
  SpreadsheetChartState,
  SpreadsheetGridCellSource,
} from '@/lib/ipc/spreadsheet';
import { cn } from '@/lib/utils';
import { autoColorClassFor } from '@/lib/autoColor';
import { isNumericInput } from '@/lib/cellTextColor';
import { spreadsheetNumberFormatColor } from '@/lib/spreadsheetNumberFormat';
import { resolveCellBorders } from '@/lib/cellBorders';
import { mod } from '@/lib/keyboard';
import type { ModelGridCell } from './useSpreadsheetModelGrid';
import type { ChartRangeHighlight } from './spreadsheetChartVega';
import { SpreadsheetSparkline } from './SpreadsheetSparkline';

/**
 * One cell of the live model grid, memoized.
 *
 * This is the first React.memo boundary in the desktop frontend, and it
 * exists for one measurable reason: the cell used to be an inline closure in
 * ModelSpreadsheetTable, so every keystroke in the in-cell editor re-rendered
 * every visible cell, each doing its own border and colour resolution.
 *
 * Two rules keep it working. Every prop must be a primitive or a stable
 * reference — the parent computes the four neighbour borders and the overflow
 * width precisely so this component never touches `grid` or the measurement
 * cache during render. And the editing state (cellDraft, editMode) must NEVER
 * be passed in: the active cell swaps to SpreadsheetCellEditor in the parent,
 * so a cell that is not being edited has no reason to know a draft changed.
 */
export interface ModelGridCellHandlers {
  select: (cell: string, extend: boolean, additive: boolean) => void;
  mouseDown: (cell: string, shiftKey: boolean, additive: boolean) => boolean;
  mouseEnter: (cell: string) => void;
  editStart: (cell: string) => void;
  contextMenu: (cell: string, x: number, y: number) => void;
  sourceOpen: (source: SpreadsheetGridCellSource, cell: string) => void;
}

export interface ModelGridCellButtonProps {
  cellRef: string;
  rowIndex: number;
  colIndex: number;
  data: ModelGridCell | undefined;
  displayedValue: string | undefined;
  /** Precomputed by the parent: reading the measurement cache here would
   *  make this component impure. */
  overflowWidth: number | null;
  borderAbove: SpreadsheetCellBorders | undefined;
  borderBelow: SpreadsheetCellBorders | undefined;
  borderLeftNeighbor: SpreadsheetCellBorders | undefined;
  borderRightNeighbor: SpreadsheetCellBorders | undefined;
  /** Primitive geometry keeps selection-only renders inside the memo boundary. */
  left: number;
  width: number;
  isFrozenRow: boolean;
  isFrozenColumn: boolean;
  isFreezeRowBoundary: boolean;
  isFreezeColumnBoundary: boolean;
  frozenChartCellHighlights: ChartRangeHighlight[];
  sparkline: SpreadsheetChartState | undefined;
  modelId: string | null;
  chartSheetNames: string[];
  chartsDataVersion: number;
  isActive: boolean;
  isPointingHover: boolean;
  isPending: boolean;
  showGridlines: boolean;
  showFormulas: boolean;
  autoColorEnabled: boolean;
  handlers: ModelGridCellHandlers;
}

export const ModelGridCellButton = memo(function ModelGridCellButton({
  cellRef,
  rowIndex,
  colIndex,
  data,
  displayedValue,
  overflowWidth,
  borderAbove,
  borderBelow,
  borderLeftNeighbor,
  borderRightNeighbor,
  left,
  width,
  isFrozenRow,
  isFrozenColumn,
  isFreezeRowBoundary,
  isFreezeColumnBoundary,
  frozenChartCellHighlights,
  sparkline,
  modelId,
  chartSheetNames,
  chartsDataVersion,
  isActive,
  isPointingHover,
  isPending,
  showGridlines,
  showFormulas,
  autoColorEnabled,
  handlers: cellHandlers,
}: ModelGridCellButtonProps) {
  // AutoColor is a display lens: while enabled it owns the
  // visible font color for classifiable constants/formulas
  // when the cell carries no meaningful explicit color —
  // imported workbooks stamp explicit BLACK everywhere, so
  // black stays lens-colored, but any other user-picked color
  // wins (Windows round 3 finding #7: the lens's !important
  // class was painting over deliberate color choices).
  // Turning the lens off reveals the persisted workbook
  // style unchanged; exports continue to use that exact style.
  const st = data?.st;
  const numberFormatColor = spreadsheetNumberFormatColor(
    data?.raw ?? data?.v,
    data?.nf
  );
  const automaticFontClass =
    autoColorEnabled && data && !numberFormatColor && (!st?.fc || st.fc === '#000000')
      ? autoColorClassFor(data)
      : null;
  const textCanOverflow =
    (!data?.f || showFormulas) &&
    displayedValue !== undefined &&
    displayedValue !== '' &&
    (showFormulas || data?.t === 's' || (data?.t === undefined && !isNumericInput(displayedValue)));
  // `textCanOverflow` still gates the visual treatment; the measurement
  // itself came from the parent, which owns the cache.
  const effectiveOverflowWidth = textCanOverflow && !st?.al?.h ? overflowWidth : null;
  const styledCellStyle: CSSProperties = {
    position: isFrozenColumn ? 'sticky' : 'absolute',
    top: 0,
    left,
    width,
    height: '100%',
    zIndex: isFrozenColumn ? isFrozenRow ? 24 : 16 : undefined,
  };
  if (st?.fc) styledCellStyle.color = st.fc;
  else if (numberFormatColor) styledCellStyle.color = numberFormatColor;
  if (st?.b) styledCellStyle.fontWeight = 700;
  if (st?.i) styledCellStyle.fontStyle = 'italic';
  if (st?.u) styledCellStyle.textDecorationLine = 'underline';
  if (st?.bg) styledCellStyle.backgroundColor = st.bg;
  // Explicit border edges (st.bd): an inline edge REPLACES
  // the sheet hairline on that edge (inline values beat the
  // border-sheet-grid classes), and every SHARED edge paints
  // exactly once — resolveCellBorders yields this cell's t/l
  // to a neighbor's b/r and suppresses this cell's hairline
  // ('none') under a neighbor's explicit t/l. Neighbors come
  // from the same window cache; an uncached neighbor reads
  // as unstyled, which safely paints this cell's own edges.
  const resolvedBorders = resolveCellBorders(st?.bd, {
    above: borderAbove,
    below: borderBelow,
    left: borderLeftNeighbor,
    right: borderRightNeighbor,
  });
  if (resolvedBorders.top) styledCellStyle.borderTop = resolvedBorders.top;
  if (resolvedBorders.bottom) styledCellStyle.borderBottom = resolvedBorders.bottom;
  if (resolvedBorders.left) styledCellStyle.borderLeft = resolvedBorders.left;
  if (resolvedBorders.right) styledCellStyle.borderRight = resolvedBorders.right;
  // Alignment: h maps to text-align; v needs flex (and then
  // justifyContent carries h — text-align cannot move an
  // anonymous flex item).
  if (st?.al?.h) styledCellStyle.textAlign = st.al.h;
  // Every ordinary cell shares the same vertically-centered
  // flex path as overflow text. Previously only long labels
  // used flex while other values relied on py-2; sub-100% CSS
  // zoom rounded those two line boxes differently and clipped
  // ordinary values below the row.
  styledCellStyle.display = 'flex';
  styledCellStyle.alignItems = 'center';
  if (st?.al?.v) {
    styledCellStyle.alignItems =
      st.al.v === 'top' ? 'flex-start' : st.al.v === 'bottom' ? 'flex-end' : 'center';
  }
  if (st?.al?.h) {
    styledCellStyle.justifyContent =
      st.al.h === 'left'
        ? 'flex-start'
        : st.al.h === 'right'
          ? 'flex-end'
          : 'center';
  }
  return (
    <button
      type="button"
      key={cellRef}
      data-spreadsheet-cell={cellRef}
      data-edit-pending={
        isPending ? 'true' : undefined
      }
      tabIndex={isActive ? 0 : -1}
      onClick={(event) =>
        cellHandlers.select(cellRef, event.shiftKey, mod(event))
      }
      onMouseDown={(event) => {
        if (
          event.button === 0 &&
          cellHandlers.mouseDown(cellRef, event.shiftKey, mod(event))
        ) {
          event.preventDefault();
        }
      }}
      onMouseEnter={() => cellHandlers.mouseEnter(cellRef)}
      onMouseMove={(event) => {
        if ((event.buttons & 1) !== 0) cellHandlers.mouseEnter(cellRef);
      }}
      onDoubleClick={() => cellHandlers.editStart(cellRef)}
      onContextMenu={(event) => {
        // The grid container suppresses the native menu; this
        // opens the cell menu (Cut/Copy/Paste/Clear/...).
        event.preventDefault();
        cellHandlers.contextMenu(cellRef, event.clientX, event.clientY);
      }}
      className={cn(
        // No min-height: custom row heights may be shorter
        // than the 36px default, and the row owns the height.
        'relative border-b border-r px-3 py-2 text-left font-mono text-xs text-sheet-ink last:border-r-0 hover:bg-sheet-hover focus:outline-none',
        showGridlines ? 'border-sheet-grid' : 'border-transparent',
        (isFrozenRow || isFrozenColumn) && 'bg-sheet-paper',
        effectiveOverflowWidth ? 'z-[4] overflow-visible' : 'truncate',
        // Frozen panes own the pixels above/to the left of
        // their separators. Keeping the active cell below the
        // pane layers clips partially scrolled selections just
        // like Excel instead of letting a blue ring leak over
        // the frozen content.
        (isActive || isPointingHover) && 'z-10 ring-2 ring-inset ring-[#4472C4]/80',
        automaticFontClass
      )}
      style={styledCellStyle}
      title={data?.f ? `${cellRef}: ${data.f}` : `${cellRef}: ${data?.v ?? ''}`}
    >
      {sparkline && modelId && (
        <SpreadsheetSparkline
          modelId={modelId}
          chart={sparkline}
          sheetNames={chartSheetNames}
          dataVersion={chartsDataVersion}
        />
      )}
      {isFreezeColumnBoundary && (
        <span
          aria-hidden="true"
          data-cell-freeze-column-boundary="true"
          className="pointer-events-none absolute inset-y-0 right-0 z-30 w-px bg-[#8793a8]"
        />
      )}
      {isFreezeRowBoundary && (
        <span
          aria-hidden="true"
          data-cell-freeze-row-boundary="true"
          className="pointer-events-none absolute inset-x-0 bottom-0 z-30 h-px bg-[#8793a8]"
        />
      )}
      {frozenChartCellHighlights.map((highlight) => (
        <span
          key={`chart-range-${highlight.reference}`}
          aria-hidden="true"
          data-chart-range-cell={highlight.reference}
          className="pointer-events-none absolute inset-0 z-20"
          style={{
            borderTop:
              rowIndex + 1 === highlight.rect.minRow
                ? `2px solid ${highlight.color}`
                : undefined,
            borderBottom:
              rowIndex + 1 === highlight.rect.maxRow
                ? `2px solid ${highlight.color}`
                : undefined,
            borderLeft:
              colIndex === highlight.rect.minCol
                ? `2px solid ${highlight.color}`
                : undefined,
            borderRight:
              colIndex === highlight.rect.maxCol
                ? `2px solid ${highlight.color}`
                : undefined,
            backgroundColor: `${highlight.color}12`,
          }}
        />
      ))}
      {!sparkline && effectiveOverflowWidth && displayedValue ? (
        <span
          data-testid={`spreadsheet-cell-overflow-${cellRef}`}
          className="pointer-events-none absolute inset-y-0 left-3 flex items-center overflow-hidden whitespace-nowrap"
          style={{ width: Math.max(0, effectiveOverflowWidth - 12) }}
        >
          {displayedValue}
        </span>
      ) : !sparkline ? (
        displayedValue || <span className="text-muted-foreground/40">&nbsp;</span>
      ) : null}
      {data?.src && (
        <span
          role="button"
          tabIndex={0}
          data-testid={`spreadsheet-cell-source-${cellRef}`}
          aria-label={`Open source for ${cellRef}: ${data.src.title}`}
          title={`Source: ${data.src.title}`}
          onMouseDown={(event) => {
            event.preventDefault();
            event.stopPropagation();
          }}
          onClick={(event) => {
            event.preventDefault();
            event.stopPropagation();
            cellHandlers.sourceOpen(data.src!, cellRef);
          }}
          onKeyDown={(event) => {
            if (event.key !== 'Enter' && event.key !== ' ') return;
            event.preventDefault();
            event.stopPropagation();
            cellHandlers.sourceOpen(data.src!, cellRef);
          }}
          className="absolute right-0.5 top-0.5 inline-flex h-4 w-4 items-center justify-center rounded-sm bg-primary/10 text-primary hover:bg-primary/20"
        >
          <Link2 className="h-2.5 w-2.5" />
        </span>
      )}
      {(isPending) && (
        <span
          aria-label={`Applying edit to ${cellRef}`}
          title="Applying spreadsheet edit…"
          data-edit-spinner="true"
          className="pointer-events-none absolute bottom-0.5 right-0.5 z-30 inline-flex h-3.5 w-3.5 items-center justify-center rounded-full bg-sheet-paper/85 text-primary"
        >
          <Loader2 aria-hidden="true" className="h-3 w-3 animate-spin" />
        </span>
      )}
    </button>
  );
});
