import { trackConversion } from '@/lib/documentConversionRecovery';
import type { GlassDocxOpenResponse } from '@/lib/ipc/glassDocx';
import type { GlassPdfOpenResponse } from '@/lib/ipc/glassPdf';
import type { PdfDocxMode } from '@/lib/ipc/documentConversion';
import { api } from '@/lib/tauri';
import { prepareDocxPdf } from '@/lib/glassDocxPdf';
import { glassDocxService } from './glassDocxService';
import { handleFailure, toWireFileRevision } from './glassPdfService';

/** Known refusals are preconditions, not ambiguous interrupted effects.
 * The host still rechecks permissions and source revision before publication. */
export function pdfConversionBlocker(permissions: GlassPdfOpenResponse['permissions'], mode: PdfDocxMode): string | null {
  if (!permissions) return "This PDF's extraction permissions cannot be read. Conversion is unavailable.";
  if (!permissions.extract) return 'This PDF does not permit copying or extracting content.';
  if (mode === 'page_images' && !permissions.print) return 'This PDF does not permit printing. Editable text is available when copying is allowed.';
  return null;
}

export const documentConversionService = {
  async pdfToDocx(descriptor: GlassPdfOpenResponse, mode: PdfDocxMode) {
    try {
      const blocker = pdfConversionBlocker(descriptor.permissions, mode);
      if (blocker) throw new Error(blocker);
      return await trackConversion(descriptor.path, 'docx', mode, () => api.documentConvertPdfToDocx({
        pdf_id: descriptor.pdfId,
        expected_revision: toWireFileRevision(descriptor.revision),
        mode,
      }));
    } catch (error) {
      throw new Error(handleFailure(error).message);
    }
  },

  async docxToPdf(descriptor: GlassDocxOpenResponse) {
    const source = await glassDocxService.readSource(descriptor);
    const snapshot = await prepareDocxPdf(source, descriptor);
    const result = await trackConversion(descriptor.path, 'pdf', 'editable_text', () => api.glassDocxExportPdf({
      path: descriptor.path,
      expected_revision: {
        byte_size: descriptor.revision.byteSize,
        modified_millis: descriptor.revision.modifiedMillis,
        content_hash: descriptor.revision.contentHash,
      },
      ...snapshot,
    }));
    return {
      ...result,
      warnings: [...new Set([...result.warnings, ...descriptor.readerCompatibility.fidelityWarnings])],
    };
  },
};
