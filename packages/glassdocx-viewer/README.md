# @glasswork/glassdocx-viewer

Framework-independent browser viewer for retained GlassDocx documents. Accepts document bytes and a core-inspected public descriptor; exposes page navigation, zoom, anchors, selection, links, and revision-bound browser render evidence.

```ts
import { GlassDocxViewerSession } from '@glasswork/glassdocx-viewer';
import '@glasswork/glassdocx-viewer/styles.css';

const viewer = await GlassDocxViewerSession.render(element, bytes, descriptor, {
  openExternalUrl: (url) => host.openAuthorizedUrl(url),
});
const evidence = viewer.renderEvidence();
viewer.dispose();
```

Rendering uses `docx-preview` with source-declared pagination. Browser measurements do not claim Word visual fidelity. Core must inspect and validate a package before rendering. The host owns file policy, UI controls, and authorized link opening.

Build: `corepack pnpm build`. Browser checks: `corepack pnpm test:browser` (requires the sibling Rust SDK, its public corpus, and Playwright's Chromium and WebKit; `corepack pnpm test:browser --project=chromium` runs Chromium only). Independent packed-package gate: `corepack pnpm test:package`.

See the repository's `packages/glassdocx/docs/viewer.md`, `accessibility.md`, and `rendering.md` for contracts, matrices, and evidence.
