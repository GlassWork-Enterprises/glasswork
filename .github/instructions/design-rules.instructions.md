---
applyTo:
  - "apps/desktop/src/**"
  - "apps/desktop/e2e/**"
  - "packages/design-system/**"
  - "**/*.tsx"
  - "**/*.css"
  - "**/tauri*.conf.json"
---

# Desktop UI Design Rules

Read this before changing UI, styling, or layout. These rules used to sit in
AGENTS.md, where they cost every task ~4,000 characters — a quarter of that
file — to serve only the tasks that touch the UI.

The `applyTo` list above is deliberately broad (all desktop frontend source,
e2e specs, the design-token package, any `.tsx`/`.css` anywhere, and the
Tauri window configs that own title-bar chrome) because the loader matches
paths named in the TASK TEXT, not the files a run ends up editing. A request
like "make the tab bar less cramped" names no path and loads nothing at all,
which is why AGENTS.md keeps a pointer to this file.

- Dark-first, compact, professional desktop UI. Favor dense, scannable controls over marketing-style compositions inside the app.
- The default scheme is **Midnight Glass**: translucent layers over macOS window vibrancy. Tokens — window wash `rgba(18,28,52,.40)`, panel `rgba(10,16,32,.34)`, card `rgba(5,9,20,.52)`, hover wash `rgba(122,162,235,.10)`, border `rgba(148,178,235,.16)`; backdrop blur 22px / saturate 150% applied once at the window root (`#root`), never per-card. Accents are semantic and stay saturated: blue `#6ca5f7` primary/links/selection, cyan `#7ad2f5` headings/paths/info, green `#7ee787` success/running, yellow `#e8c266` cost/branch/caution, red `#ff7b72` errors. Text tiers `#d9e3f7` / `#a3b3d4` / `#7183a5`. (Interactive token reference: `plans/midnight-glass-deck.html`, internal/untracked.)
- Translucency is presentation, never meaning. Every surface must stay legible on the opaque fallback base `#0d1428` (non-macOS, vibrancy unavailable). Selection reads as a 1px accent ring plus soft glow, not a fill; terminal panes keep an opaque background.
- Workroom should feel like a serious work surface. Grounded Research should feel like a research workspace inside Workroom. Settings should feel operational and predictable.
- Use Tailwind, shadcn/ui primitives, and lucide icons consistently. Prefer recognizable icons for toolbar actions.
- Avoid cards inside cards, decorative gradient blobs, one-note palettes, oversized hero type inside app panels, and explanatory in-app text that describes the UI instead of doing the work.
- Text must fit inside controls on desktop and mobile. Fixed-format controls need stable dimensions so hover, loading, and dynamic labels do not shift layout.
- Workbench sessions ride the title bar as browser-style tabs (kind icon, running-agent dot, drag-reorder, overflow fades); `mod`+PageDown/PageUp cycles them everywhere EXCEPT inside the spreadsheet workspace, where the same chord stays Excel's sheet-tab navigation (`data-sheet-chords` marks that boundary). The bar's empty band must stay a window-drag region — every interactive element in title-bar chrome carries `data-no-window-drag`. On Windows the shell runs `decorations: false` (`tauri.windows.conf.json`) and `WindowControls` in the title bar supplies minimize/maximize/close (rendered only when `isWindowsShell`); macOS keeps titleBarStyle Overlay and Linux keeps native decorations.
- Tab grouping is AUTOMATIC and derived: the project folder is the group (`lib/workbenchTabGroups`), engaging only at 6+ tabs spanning 2+ projects — below that the strip stays flat. One click on a group chip collapses/expands it (no context menu); a collapsed chip shows count + aggregated running dot; activating a hidden tab re-expands its group; dropping a dragged tab on a chip MOVES the session to that project. Only the collapse choice is stored — never group membership. Tab drags are driven by window-level pointer listeners: live reorder relocates the dragged node, which releases pointer capture, so per-element handlers cannot see the gesture through to the drop.
