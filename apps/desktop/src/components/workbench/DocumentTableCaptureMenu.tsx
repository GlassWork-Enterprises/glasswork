import { Loader2, Sheet } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { Button } from '@/components/ui/button';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import type { DocumentTableListResponse, TableCandidate } from '@/lib/ipc/documentTables';
import { documentTableService } from '@/lib/services/documentTableService';
import { showError, showSuccess } from '@/lib/toast';

export function DocumentTableCaptureMenu({
  path,
  projectId,
  showLabel = false,
}: {
  path: string;
  projectId: string | null;
  showLabel?: boolean;
}) {
  const [listing, setListing] = useState<{ path: string; result: DocumentTableListResponse } | null>(null);
  const context = useRef({ path, serial: 0 });
  if (context.current.path !== path) context.current = { path, serial: context.current.serial + 1 };
  const tables = listing?.path === path ? listing.result.tables : null;
  const [loading, setLoading] = useState(false);
  const [exporting, setExporting] = useState<string | null>(null);

  useEffect(() => {
    setListing(null);
    setLoading(false);
    setExporting(null);
  }, [path]);

  const load = useCallback(async () => {
    const requested = { path, serial: ++context.current.serial };
    setLoading(true);
    setListing(null);
    const current = () => context.current.path === requested.path && context.current.serial === requested.serial;
    try {
      const result = await documentTableService.list(path);
      if (current()) setListing({ path, result });
    } catch (error) {
      if (current()) showError(error, 'Could not find document tables', { force: true });
    } finally {
      if (current()) setLoading(false);
    }
  }, [path]);

  const exportTable = useCallback(async (table: TableCandidate, openInSheet: boolean) => {
    if (!listing || listing.path !== path) return;
    const selection = { path, tableId: table.id, expectedSourceHash: listing.result.sourceHash };
    setExporting(table.id);
    try {
      const exported = openInSheet
        ? await documentTableService.exportAndOpen(selection, projectId)
        : await documentTableService.export(selection);
      if (exported) {
        showSuccess(
          openInSheet ? 'Opened in GlassSheet' : 'Table exported',
          openInSheet ? 'The versioned XLSX export is now open in Workbench.' : `Saved ${exported}`,
          { force: true }
        );
      }
    } catch (error) {
      setListing(null);
      showError(error, 'Could not export table', { force: true });
    } finally {
      setExporting(null);
    }
  }, [listing, path, projectId]);

  return (
    <DropdownMenu onOpenChange={(open) => { if (open) void load(); }}>
      <DropdownMenuTrigger asChild>
        <Button
          variant="ghost"
          size={showLabel ? 'sm' : 'icon'}
          className={showLabel ? 'h-11 flex-col gap-0.5 px-2 text-[10px] text-foreground-secondary' : undefined}
          aria-label="Extract table to spreadsheet"
          title="Extract table to spreadsheet"
          data-testid="document-table-capture"
        >
          {loading ? <Loader2 className="h-4 w-4 animate-spin" /> : <Sheet className="h-4 w-4" />}
          {showLabel && <span>Extract table</span>}
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-72">
        <DropdownMenuLabel>Extract table to spreadsheet</DropdownMenuLabel>
        <DropdownMenuSeparator />
        {loading && <DropdownMenuItem disabled>Looking for structural tables…</DropdownMenuItem>}
        {!loading && tables?.length === 0 && (
          <DropdownMenuItem disabled>
            No exportable tables found. Scanned and ambiguous PDF tables are not guessed.
          </DropdownMenuItem>
        )}
        {tables?.map((table) => (
          <DropdownMenuSub key={table.id}>
            <DropdownMenuSubTrigger disabled={Boolean(exporting)}>
              <span className="min-w-0 flex-1">
                <span className="block truncate">{table.label}</span>
                <span className="block truncate text-xs text-muted-foreground">
                  {table.preview.find((row) => row.some((cell) => cell.trim()))
                    ?.slice(0, 3).map((cell) => cell.trim().slice(0, 80)).join(' · ')}
                </span>
              </span>
              <span className="ml-3 text-xs text-muted-foreground">{table.rowCount} × {table.columnCount}</span>
            </DropdownMenuSubTrigger>
            <DropdownMenuSubContent className="w-64">
              <DropdownMenuLabel className="text-xs font-normal text-muted-foreground">
                {table.sourceKind === 'pdf'
                  ? `${Math.round(table.confidence * 100)}% text-layout confidence`
                  : 'Structural DOCX table'}
              </DropdownMenuLabel>
              <DropdownMenuItem disabled={Boolean(exporting)} onSelect={() => { void exportTable(table, true); }}>
                {exporting === table.id ? 'Exporting…' : 'Open in GlassSheet'}
              </DropdownMenuItem>
              <DropdownMenuItem disabled={Boolean(exporting)} onSelect={() => { void exportTable(table, false); }}>
                Download XLSX
              </DropdownMenuItem>
            </DropdownMenuSubContent>
          </DropdownMenuSub>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
