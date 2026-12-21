# Editor package

`@glasswork/glasspdf-editor` builds GlassPDF edits and reads their receipts
for a UI. It is framework-free and typed with `@glasswork/glasspdf/types`.
It renders nothing, calls no host and writes no file. GlassWork's PDF reader
(`apps/desktop/src/components/workbench/PdfReaderWorkspace.tsx`) imports it
directly and builds no edit of its own.

The reader and the agent send the same operations: a note the reader adds
and a note the agent adds are the same `annotate` edit, applied by the same
core and verified by the same receipt.

## Building edits

| Export | Builds |
|---|---|
| `buildTransaction(revision, edits)` | A `PdfTransaction` pinned to the exact revision it was composed against; the core refuses it once the file has changed |
| `stickyNoteAt`, `highlightFromRects` | An `annotate` edit at a page point, or over the rects of a text selection |
| `overlayTextAt` | One line drawn into the page content (not a comment) |
| `removeComment`, `updateCommentContents` | Remove or re-word a listed annotation by page and `/Annots` position, which the pinned revision keeps fixed |
| `fillChanges` | A `fill_form` edit with only the fields whose value differs from the file's |

`fillChanges` sends only changed fields because the core measures ink in
every field it is sent: an untouched blank, or an option picked and then
picked back, would fail verification and refuse the whole write. It never
sends `false` for a radio button, which the core refuses.

`fieldControl` names how a panel sets each field (`text`, `toggle`,
`turn_on` for a lone radio button, `choice` for a single-select combo or list
box, `group_option` for a radio-group widget) or `null` when `fill_form`
cannot set it (a push button, a signature, a multi-select box, or a name
several widgets share without being one radio group); `fieldShows` is what
that control displays.
`contentsEditable` is false for a `free_text` or a Stamp, whose text is drawn
into its appearance.

## Reading receipts

`verificationFailures(receipt)` sorts a receipt's failed and unrun checks
into labeled buckets in a fixed order (overlay texts, form fields,
annotations, page edits, watermarks and stamps, redaction, then pages and
fields the edit did not touch but changed), with the overlay collision count.
Its label table is a total record over the core's check lists, so a list the
core adds fails to compile until it has a label. It reads the receipt as
the core wrote it and does not decide whether an edit passed.
`editSummary(transaction)` describes a transaction in one line, by counts,
for a version list.

## Limits

- The package covers what the reader offers: notes, highlights, overlay
  text, comment edits and form fills. Page operations, watermarks, stamps
  and redaction are agent edits; the package builds none of them.
- A multi-select list box, a push button and a signature field get no
  control.

## Tests

`pnpm --dir packages/glasspdf-editor test` builds the package and runs
independent ESM consumer tests and the import-boundary check (no import but
its own modules and `@glasswork/glasspdf`).
