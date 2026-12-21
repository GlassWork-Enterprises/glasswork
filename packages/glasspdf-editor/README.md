# @glasswork/glasspdf-editor

Framework-independent GlassPDF edit builders and receipt review models, typed with the public `@glasswork/glasspdf/types` contract. It does not render pages, call a host or write files.

```ts
import { buildTransaction, stickyNoteAt, verificationFailures } from '@glasswork/glasspdf-editor';

const transaction = buildTransaction(revision, [stickyNoteAt(1, [72, 700], 'Check this figure.')]);
// Apply it through the core or a host adapter, then read the receipt:
if (!receipt.verification.passed) show(verificationFailures(receipt).buckets);
```

A transaction keeps the exact revision it was composed against; the core refuses it once the file has changed. `fillChanges` sends only the fields whose value differs from the file's: the core measures ink in every field it is sent, so an untouched blank, or an option picked and then picked back, would fail verification and refuse the whole write. `fieldControl` names how a panel sets each widget (text, a checkbox toggle, `turn_on` for a lone radio button, which can only be turned on, a `choiceValue` for a single-select combo or list box, a `groupOptionValue` for a radio-group widget) or null when `fill_form` cannot; `fillChanges` never sends `false` for a radio button, which the core refuses with the whole fill; `fieldShows` is what that control displays. `removeComment` and `updateCommentContents` address a listed annotation by its page and `/Annots` position, which the pinned revision keeps fixed; `contentsEditable` is false for a `free_text` or a stamp, whose text the core refuses to change because it is drawn into the appearance. `overlayTextAt` draws one line into the page content, not a comment. The package exports only what GlassWork's PDF reader uses today.

Build: `corepack pnpm build`. Independent ESM consumer tests and the import-boundary check: `corepack pnpm test`.
