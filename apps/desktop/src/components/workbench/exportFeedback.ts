import type { ArtifactModeExportResponse } from '@/lib/ipc/artifacts';
import { api } from '@/lib/tauri';
import { showError, showSuccess, showWarning, showWithAction } from '@/lib/toast';

// Hide only the writer's known plain-success boilerplate. Unknown XLSX
// messages remain visible: new fidelity/calculation notes must not disappear.
const plainRetainedExport = /^Lossless in-place export: patched the original workbook package\. (?:All \d+ worksheets? are byte-identical\.|\d+ (?:worksheet was|worksheets were) rewritten from the model with formatting kept\.|\d+ of \d+ worksheets rewritten from the model with formatting kept; the other \d+ (?:is|are) byte-identical\.) Macros, media, and other unmodeled parts are preserved byte-for-byte\./;

function exportNotes(response: ArtifactModeExportResponse): string | undefined {
  if (response.format !== 'xlsx') return undefined;
  const message = response.message.trim();
  if (message === 'Spreadsheet exported with formulas, formatting, comments, and provenance metadata.' || message === 'Exported') return undefined;
  const plain = plainRetainedExport.exec(message);
  return (plain ? message.slice(plain[0].length).trim() : message) || undefined;
}

/** A save is routine: one short line, and more only when the writer has
 *  something to say about what the file holds. */
export function showWorkbookSavedFeedback(response: ArtifactModeExportResponse): void {
  const name = response.path?.split(/[\\/]/).pop() ?? 'the spreadsheet';
  if (response.message.startsWith('Rebuilt workbook')) {
    showWarning(`Saved ${name} with reduced fidelity`, response.message);
    return;
  }
  const notes = exportNotes(response);
  if (notes) showWarning(`Saved ${name}, with notes`, notes);
  else showSuccess(`Saved ${name}`);
}

export const showArtifactExportFeedback = (response: ArtifactModeExportResponse): void => {
    if (response.status === 'cancelled') return; // user dismissed the save dialog — no toast
    const path = response.path;
    // A rebuilt export lost the original's formatting; the message says
    // exactly what survived and must read as a warning, not a success.
    if (response.message.startsWith('Rebuilt workbook')) {
      showWarning('Exported with reduced fidelity', path ? `${response.message} Saved to ${path}` : response.message);
      return;
    }
    if (path) {
      const notes = exportNotes(response);
      showWithAction(
        notes ? 'Exported — review notes' : 'Exported',
        notes,
        'Open file',
        () => {
          // Filesystem paths must open through the Rust-side command — the
          // JS shell open() scope only admits URLs (see artifact_export_open).
          api.artifactExportOpen(path).catch((error) => {
            showError(error instanceof Error ? error : new Error(String(error)), 'Could not open file');
          });
        },
        {
          label: 'Reveal in Finder',
          onClick: () => {
            api.artifactExportReveal(path).catch((error) => {
              showError(error instanceof Error ? error : new Error(String(error)), 'Could not reveal file');
            });
          },
        }
      );
    } else {
      showSuccess(response.message);
    }
  };
