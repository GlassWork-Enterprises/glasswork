import { useState } from 'react';
import { Loader2, Trash2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { Textarea } from '@/components/ui/textarea';
import type { DocxParagraph, DocxRevision, DocxTransaction } from '@/lib/ipc/glassDocx';
import { deleteParagraphTransaction, insertParagraphTransaction, replaceParagraphTransaction, textRangeTransaction, type DocxTextRange } from '@/lib/glassDocxTransactions';

/** The target is captured when the command opens, before focus leaves the page.
 * Edits go through the retained core; this is not a second document model. */
export function DocxParagraphEditor({ mode, paragraph, range, revision, blocker, applying, onApply, onClose }: {
  mode: 'edit' | 'insert';
  paragraph: DocxParagraph | null;
  range?: DocxTextRange;
  revision: DocxRevision;
  blocker: string | null;
  applying: boolean;
  onApply: (transaction: DocxTransaction, summary: string) => Promise<boolean>;
  onClose: () => void;
}) {
  const deleteBlocker = !range && paragraph?.parentParagraphId ? 'Deleting a text-box paragraph is not supported; edit its text instead' : null;
  const originalText = range?.expectedText ?? paragraph?.text ?? '';
  const [text, setText] = useState(mode === 'edit' ? originalText : '');
  const [trackChanges, setTrackChanges] = useState(true);
  const submit = async (remove = false) => {
    if (blocker || applying || (remove && deleteBlocker) || (mode === 'edit' && !paragraph)) return;
    const transaction = range && paragraph
      ? textRangeTransaction({ revision, anchor: paragraph.anchor, range, text: remove ? '' : text, trackChanges })
      : remove && paragraph
      ? deleteParagraphTransaction({ revision, anchor: paragraph.anchor, trackChanges })
      : mode === 'edit' && paragraph
        ? replaceParagraphTransaction({ revision, anchor: paragraph.anchor, text, trackChanges })
        : insertParagraphTransaction({ revision, after: paragraph?.anchor ?? null, text, trackChanges });
    if (await onApply(transaction, range ? 'Edited selected text' : remove ? 'Deleted a paragraph' : mode === 'edit' ? 'Edited a paragraph' : 'Inserted a paragraph')) onClose();
  };
  return (
    <Dialog open onOpenChange={(open) => { if (!open && !applying) onClose(); }}>
      <DialogContent className="max-w-xl" data-testid="glass-docx-paragraph-editor">
        <DialogHeader>
          <DialogTitle>{range ? 'Edit selected text' : mode === 'edit' ? 'Edit paragraph' : 'Insert paragraph'}</DialogTitle>
          <DialogDescription>
            {range ? 'Replace only the selected text. Surrounding text and formatting stay in place.' : mode === 'edit'
              ? 'Replace the whole paragraph. New text uses its first text run’s formatting.'
              : paragraph ? 'Insert after the selected paragraph.' : 'Append to the end of the document.'}
            {' '}Changes save as a new version; the source stays available in Versions.
          </DialogDescription>
        </DialogHeader>
        <Textarea aria-label={range ? 'Selected text' : 'Paragraph text'} autoFocus value={text} disabled={applying}
          onChange={(event) => setText(event.target.value)} className="min-h-40 text-sm"
          onKeyDown={(event) => {
            if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
              event.preventDefault();
              if (mode === 'edit' ? text !== originalText : text.trim()) void submit();
            }
          }} />
        <label className="flex items-center gap-2 text-xs text-foreground-secondary">
          <input type="checkbox" className="accent-primary" checked={trackChanges} disabled={applying}
            onChange={(event) => setTrackChanges(event.target.checked)} />
          Track changes
        </label>
        {blocker && !applying && <p role="status" className="text-xs text-status-yellow">{blocker}</p>}
        <DialogFooter className="gap-2 sm:justify-between">
          {mode === 'edit' && paragraph ? (
            <Button variant="ghost" size="sm" className="text-status-red" title={deleteBlocker ?? undefined} disabled={Boolean(blocker || deleteBlocker) || applying} onClick={() => void submit(true)}>
              <Trash2 className="mr-1.5 h-3.5 w-3.5" />{range ? 'Delete selected text' : 'Delete paragraph'}
            </Button>
          ) : <span />}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" size="sm" disabled={applying} onClick={onClose}>Cancel</Button>
            <Button size="sm" disabled={Boolean(blocker) || (mode === 'insert' ? !text.trim() : text === originalText)} onClick={() => void submit()}>
              {applying && <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />}
              {range ? 'Save selected text' : mode === 'edit' ? 'Save paragraph' : 'Insert paragraph'}
            </Button>
          </div>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
