import { useEffect, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { documentTableService } from '@/lib/services/documentTableService';
import type { DocumentTableListResponse } from '@/lib/ipc/documentTables';
import { showError } from '@/lib/toast';

export function TableInsertMenu({ point, close, children }: {
  point: { x: number; y: number };
  close: () => void;
  children: ReactNode;
}) {
  const panel = useRef<HTMLDivElement>(null);
  useEffect(() => { panel.current?.focus(); }, []);
  return createPortal(
    <div className="fixed inset-0 z-[100]" onPointerDown={close}
      onContextMenu={(event) => { event.preventDefault(); close(); }}
      onKeyDown={(event) => { if (event.key === 'Escape') close(); }}>
      <div ref={panel} role="dialog" aria-label="Insert into table" tabIndex={-1}
        className="absolute max-h-64 w-64 overflow-auto rounded border border-border bg-background p-1 text-xs shadow-lg outline-none [&_button]:block [&_button]:w-full [&_button]:rounded [&_button]:p-2 [&_button]:text-left [&_button:hover]:bg-background-hover [&_button:disabled]:opacity-50"
        style={{ left: Math.max(0, Math.min(innerWidth - 264, point.x)), top: Math.max(0, Math.min(innerHeight - 264, point.y)) }}
        onPointerDown={(event) => event.stopPropagation()}>
        {children}
      </div>
    </div>, document.body
  );
}

// A PDF page stores positioned marks. Only expose edits to tables that
// GlassPDF actually recognizes, and leave the source untouched.
export function PdfTableInsertMenu({ point, path, projectId, close }: {
  point: { x: number; y: number; page: number };
  path: string;
  projectId: string | null;
  close: () => void;
}) {
  const [listing, setListing] = useState<DocumentTableListResponse>();
  const [error, setError] = useState('');
  useEffect(() => {
    let active = true;
    void documentTableService.list(path).then((result) => {
      if (active) setListing(result);
    }).catch((cause) => { if (active) setError(String(cause)); });
    return () => { active = false; };
  }, [path]);
  const tables = listing?.tables.filter((table) => table.anchor.pageNumber === point.page);
  const insert = (tableId: string, position: { row: number } | { column: number }) => {
    if (!listing) return;
    close();
    void documentTableService.exportAndOpen({ path, tableId, expectedSourceHash: listing.sourceHash, insert: position }, projectId)
      .catch((cause) => showError(cause, 'Could not create the editable table'));
  };
  return <TableInsertMenu point={point} close={close}>
    <p className="p-2 text-foreground-secondary">{error || (!tables ? 'Looking for tables…' : tables.length
      ? 'Edit an Excel copy in GlassSheet. The PDF stays unchanged.' : 'No table detected on this page.')}</p>
    {tables?.map((table) => <div key={table.id} className="border-t border-border">
      <p className="p-2" title={table.extractionNote}>{table.label} · {Math.round(table.confidence * 100)}% confidence</p>
      {(['row', 'column'] as const).map((axis) => {
        const end = (axis === 'row' ? table.rowCount : table.columnCount) + 1;
        return <form key={axis} className="flex items-center gap-1 pr-2" onSubmit={(event) => {
          event.preventDefault();
          const index = Number(new FormData(event.currentTarget).get('position')) - 1;
          insert(table.id, axis === 'row' ? { row: index } : { column: index });
        }}>
          <button type="submit">Insert {axis} at position</button>
          <input name="position" aria-label={`New ${axis} position`} type="number" required min={1} max={end}
            defaultValue={end} className="w-16 rounded border border-border bg-transparent px-1 py-1" />
        </form>;
      })}
    </div>)}
  </TableInsertMenu>;
}
