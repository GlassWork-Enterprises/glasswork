import { describe, expect, it, vi } from 'vitest';
import type { GlassDocxOpenResponse } from '@/lib/ipc/glassDocx';
import type { GlassPdfOpenResponse } from '@/lib/ipc/glassPdf';
import { api } from '@/lib/tauri';
import { prepareDocxPdf } from '@/lib/glassDocxPdf';
import { glassDocxService } from './glassDocxService';
import { documentConversionService } from './documentConversionService';

vi.mock('@/lib/documentConversionRecovery', () => ({ trackConversion: (_path: string, _target: string, _mode: string, convert: () => Promise<unknown>) => convert() }));

vi.mock('@/lib/tauri', () => ({ api: { documentConvertPdfToDocx: vi.fn(), glassDocxExportPdf: vi.fn() } }));
vi.mock('@/lib/glassDocxPdf', () => ({ prepareDocxPdf: vi.fn() }));
vi.mock('./glassDocxService', () => ({ glassDocxService: { readSource: vi.fn() } }));

describe('document conversion boundary', () => {
  const revision = { byteSize: 123, modifiedMillis: 45, contentHash: 'shown-revision' };
  const pdf = { path: '/work/source.pdf', pdfId: 'held-password-handle', revision, permissions: { extract: true, print: true } } as GlassPdfOpenResponse;
  const docx = { path: '/work/report_v03.docx', revision,
    readerCompatibility: { fidelityWarnings: ['Unsupported drawing preview'] } } as GlassDocxOpenResponse;

  it.each(['editable_text', 'page_images'] as const)('converts %s from the exact open PDF handle', async (mode) => {
    vi.mocked(api.documentConvertPdfToDocx).mockResolvedValue({ path: '/work/copy.docx', source_path: '/work/source.pdf', page_count: 1, warnings: [], fidelity: mode });
    await documentConversionService.pdfToDocx(pdf, mode);
    expect(api.documentConvertPdfToDocx).toHaveBeenCalledWith({ pdf_id: 'held-password-handle', mode,
      expected_revision: { byte_size: 123, modified_millis: 45, content_hash: 'shown-revision' } });
  });

  it.each(['editable_text', 'page_images'] as const)('refuses %s before dispatch when copying is denied', async (mode) => {
    await expect(documentConversionService.pdfToDocx({ ...pdf, permissions: { ...pdf.permissions!, extract: false } }, mode)).rejects.toThrow('does not permit copying');
    expect(api.documentConvertPdfToDocx).not.toHaveBeenCalled();
  });

  it('refuses unreadable permissions and printing without sending a conversion', async () => {
    await expect(documentConversionService.pdfToDocx({ ...pdf, permissions: null }, 'editable_text')).rejects.toThrow('permissions cannot be read');
    await expect(documentConversionService.pdfToDocx({ ...pdf, permissions: { ...pdf.permissions!, print: false } }, 'page_images')).rejects.toThrow('does not permit printing');
    expect(api.documentConvertPdfToDocx).not.toHaveBeenCalled();
  });

  it('renders fresh saved DOCX bytes, keeping the revision guard through publication', async () => {
    const bytes = new Uint8Array([1, 2, 3]);
    const snapshot = { html: '<p>Current text</p>', pages: [{ width_points: 612, height_points: 792 }], expected_text: ['Current text'] };
    vi.mocked(glassDocxService.readSource).mockResolvedValue(bytes);
    vi.mocked(prepareDocxPdf).mockResolvedValue(snapshot);
    vi.mocked(api.glassDocxExportPdf).mockResolvedValue({ path: '/work/report_v03.pdf', source_path: docx.path, page_count: 1, warnings: ['Browser layout'], fidelity: 'glassdocx_browser_layout' });
    const result = await documentConversionService.docxToPdf(docx);
    expect(result.warnings).toEqual(['Browser layout', 'Unsupported drawing preview']);
    expect(glassDocxService.readSource).toHaveBeenCalledWith(docx);
    expect(prepareDocxPdf).toHaveBeenCalledWith(bytes, docx);
    expect(api.glassDocxExportPdf).toHaveBeenCalledWith({ path: docx.path,
      expected_revision: { byte_size: 123, modified_millis: 45, content_hash: 'shown-revision' }, ...snapshot });
  });

  it('does not export when saved bytes or their rendering cannot be obtained', async () => {
    vi.mocked(glassDocxService.readSource).mockRejectedValue(new Error('source changed'));
    await expect(documentConversionService.docxToPdf(docx)).rejects.toThrow('source changed');
    expect(api.glassDocxExportPdf).not.toHaveBeenCalled();
    expect(prepareDocxPdf).not.toHaveBeenCalled();
  });

  it('translates unit PDF handle errors into actionable messages', async () => {
    vi.mocked(api.documentConvertPdfToDocx).mockRejectedValue({ kind: 'password_released' });
    await expect(documentConversionService.pdfToDocx(pdf, 'editable_text')).rejects.toThrow('Enter the password to reopen it');
  });
});
