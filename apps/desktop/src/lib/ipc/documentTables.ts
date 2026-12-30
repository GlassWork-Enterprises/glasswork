export type TableSourceKind = 'pdf' | 'docx';

export interface TableAnchor {
  sourceKind: TableSourceKind;
  pageNumber?: number | null;
  bbox?: [number, number, number, number] | null;
  part?: string | null;
  tableOrdinal?: number | null;
}

export interface TableCandidate {
  id: string;
  sourceKind: TableSourceKind;
  label: string;
  anchor: TableAnchor;
  rowCount: number;
  columnCount: number;
  confidence: number;
  extractionNote: string;
  preview: string[][];
}

export interface DocumentTableListRequest {
  path: string;
}

export interface DocumentTableListResponse {
  sourceHash: string;
  tables: TableCandidate[];
}

export interface DocumentTableExportRequest {
  path: string;
  tableId: string;
  expectedSourceHash: string;
  insert?: { row: number } | { column: number };
}

export interface DocumentTableExportResponse {
  export: {
    status: 'exported' | 'cancelled' | 'unavailable' | string;
    path?: string | null;
    format: string;
    message: string;
  };
  table: TableCandidate;
  sourceHash: string;
}
