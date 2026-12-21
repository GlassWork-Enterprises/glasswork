# Viewer accessibility evidence

The viewer supplies readable browser document content and a labeled region for each rendered page. The host supplies navigation controls, toolbar/tab semantics, status announcements, layout, and focus ownership. The viewer never adds a hidden editor or captures typing globally.

Every standalone browser result below was computed in Chromium. CI also runs those tests in WebKit on macOS; no WebKit run has been made yet, so no row claims WebKit.

| Workflow | Evidence | Scope |
| --- | --- | --- |
| Page navigation by keyboard | Standalone browser test focuses Single page and Next page, activates with Enter, checks page visibility and pressed state | HTML host |
| Links by keyboard | Standalone test focuses a real corpus HTTPS link, activates with Enter, checks the host callback | Unsafe/non-supported URL schemes are not opened by the viewer |
| Revision/comment controls | Desktop E2E covers exact change actions, nested comments, reply input focus, refusal draft retention, resolve/reopen, and disabled unsafe mutations | GlassWork host controls |
| Ribbon tab keyboard behavior | Desktop E2E checks ArrowRight, Home, End, one roving tab stop, selected state and connected panel | Shared Workbench ribbon |
| Exact text selection | Desktop and standalone browser tests map native selections to retained anchors; nested textbox test checks inner identity | Unsupported mappings return a blocker |
| Narrow desktop workspace | Desktop E2E verifies reader and review panel remain within 1024px width | Horizontal document viewport can scroll large source pages |
| Tracked-change authors and kinds | Standalone browser test checks every change `review.docx` draws against the page in emulated light and dark schemes: 4.5:1 or better, one colour per author; the eight default colours measure 5.33 to 6.54 on white. The kind of change is drawn without colour (underline, strike, double line for moves) | Author identity on the page is colour plus a hover-only title, which keyboard and screen-reader users do not reliably get; the GlassWork review panel names each change's author in text and filters by author. Screen-reader speech is not tested |
| Teardown | Standalone browser test closes a session and checks the render container is empty | Event listener and highlight cleanup belongs to the viewer |
| Automated WCAG 2.1 A/AA scan, viewer | `packages/glassdocx-viewer/tests/browser/a11y.spec.ts` runs axe-core 4.12.1 (tags `wcag2a`, `wcag2aa`, `wcag21a`, `wcag21aa`) over the render root of `report.docx`, `review.docx` and `header-and-images.docx` (the native case whose pictures carry alt text), read-only and with the editing host on, each in emulated light and dark schemes: 12 scans. Each must report exactly the known findings below, so a new violation and a fixed one both fail | The page controls around the render root belong to the test host and are not scanned. Neither the viewer nor `docx-preview` 0.4.0 styles a colour scheme today, so the dark scans render the same CSS as the light ones and guard a future dark style rather than test a different rendering |
| Keyboard focus order, viewer | Same spec, on `report.docx` (one link), `review.docx` (three) and `notes-fields.docx` (two table-of-contents links): from the host's last control, Tab reaches every visible link in DOM order and then leaves the document; Shift+Tab retraces the route and every enabled host control; nothing has a positive tabindex. While editing, the editing host is one stop and Tab in it types nothing. The one exception is Word's: when the host implements `onListLevel`, Tab and Shift+Tab with the caret at the start of a list item move the item a list level, but only after the caret was placed in the page (a click, an arrow key or typing). A Tab that arrives with focus, or follows Escape, moves focus on as before, and so do Tab at the deepest level and Shift+Tab at the top (`editing.spec.ts`); a link in an editable paragraph is text in the host, not a stop, but a link in a paragraph the host keeps read-only (the table-of-contents entries, `review.docx`'s third link) stays a stop after it | WebKit on macOS walks the route with Option+Tab (Playwright `Alt+Tab`): its plain Tab skips links and buttons unless the embedder turns on `WKPreferences.tabFocusesLinks`, which Playwright's WebKit leaves off and GlassWork's webview layer (wry 0.54.4) turns on. So the WebKit leg checks the stops GlassWork's plain Tab should give; nobody has checked them in GlassWork itself. DOM order, not visual reading order. `navigateToPage` scrolls with `scrollIntoView`, which can move Chromium's sequential-focus starting point, so the test starts Tab from a focused host control |
| Automated WCAG 2.1 A/AA scan, GlassWork reader | `apps/desktop/e2e/glass-docx-a11y.spec.ts` runs the same axe tags over the Workbench DOCX reader (pages, ribbon, page controls, status bar) on each of the six ribbon tabs, in emulated dark and light schemes, against the default docx mock | Read-only: the default mock does not turn on typing, so only the viewer scan covers the editing host. The app has one dark theme; the light run guards a future one. Ribbon popovers, the style gallery and the review panel are not opened |

## Known automated findings

Each scan lists these in a `KNOWN` array with its reason. The lists were computed on macOS Chromium. The CI jobs that enforce them have not run them yet: the viewer spec runs in `glassdocx-sdk.yml`'s `browser` job, in Chromium on `ubuntu-22.04` and in WebKit on `macos-latest` (no WebKit run has been made at all), and the reader spec in `ci.yml`'s Playwright E2E job (`ubuntu-latest`) and Windows packaged smoke (`windows-latest`). The lists are unverified on those systems until the first run.

| Scan | Rule | Element | Cause |
| --- | --- | --- | --- |
| Viewer, `report.docx` | `color-contrast` | Heading 2 text | Source: the style colours it `4F81BD` (theme accent 1), 4.03:1 on the white page at 13pt bold; AA needs 4.5:1. The viewer draws authored colours as written |
| Viewer, `report.docx` | `image-alt` | The picture | Source: its `wp:docPr` has no `descr` |
| Viewer, `header-and-images.docx` | `image-alt` | Header logo and body chart | **Viewer defect.** Both carry `descr` in the source, but `docx-preview` 0.4.0 does not read it, so every rendered picture lacks `alt` (see [rendering.md](rendering.md)) |
| GlassWork reader | `color-contrast` | Ribbon group labels, File-tab button labels, the page count | The tertiary text tier `#6b7d9f` (`text-muted-foreground`) measures 4.4:1 on the opaque base `#0d1428` |
| GlassWork reader | `color-contrast` | Status-bar layout note, comment and tracked-change counts | The same tier measures 4.48:1 on `#0c1224` |

Both reader findings are one token. Replacing `#6b7d9f` with `#7082a4` (4.72:1 on `#0d1428`, 4.81:1 on `#0c1224`) in `packages/design-system/src/tokens.ts` cleared every reader finding in a trial run (recorded in the evidence file above; reverted). The design rules pin the value, so the change is a design decision, not made here.

## Limits

The automated scans are evidence, not an accessibility certification, and they do not replace the manual checks. axe checks only what a rules engine can decide. It hears nothing a screen reader says, and it does not run under the operating system's high-contrast or Increase Contrast settings or with any browser and assistive-technology pairing. Word headings render as styled paragraphs (`docx-preview` 0.4.0 emits no `h1`–`h6`), so a screen reader's heading navigation finds none in the document; axe's WCAG tags do not flag it. Neither GlassWork nor the viewer styles `prefers-contrast` or `forced-colors`, and the ribbon's focus rings are box shadows, which forced-colors mode drops, so Windows high contrast may hide them (untested). Source documents may themselves have inaccessible reading order, headings, alt text, or tables; the viewer preserves content and does not claim to repair authoring defects.

## Manual release checks

Nobody has run these yet. GlassWork's maintainers run each from a checklist kept with their local test records, outside this repository, filling every row and recording each failure as a finding:

- macOS, VoiceOver and Increase Contrast
- Windows, NVDA, JAWS and high contrast
