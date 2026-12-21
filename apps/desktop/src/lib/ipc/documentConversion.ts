import type { WireDocxFileRevision } from './glassDocx';
import type { WirePdfFileRevision } from './glassPdf';

export type PdfDocxMode = 'editable_text' | 'page_images';

export interface DocumentConversionResult {
  path: string;
  source_path: string;
  page_count: number;
  warnings: string[];
  fidelity: string;
}

export interface PdfToDocxRequest {
  pdf_id: string;
  expected_revision: WirePdfFileRevision;
  mode: PdfDocxMode;
}

export interface DocxToPdfRequest {
  path: string;
  expected_revision: WireDocxFileRevision;
  html: string;
  pages: { width_points: number; height_points: number }[];
  expected_text: string[];
}
