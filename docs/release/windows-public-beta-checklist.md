# Windows public-beta certification

Run this matrix on a clean, non-development Windows 11 machine using
`GlassWork_<version>_x64-setup.exe` from the draft GitHub release (the real
distribution artifact; download it from the release page while signed in —
draft asset URLs do not resolve). Test the tag build's draft while its
`publish-release` job waits for your approval in the `release` environment,
so the installer you certify is the one that ships. That job publishes
nothing until the environment has a required reviewer, which the Free plan
allows only for a public repository (docs/release/signing-setup.md,
Publishing). The CI
`windows-nsis-clean-machine-candidate` artifact is a fallback when no draft
release exists. Record the installer SHA-256, Windows build, WebView2
version, and pass/fail evidence.

## Install and lifecycle

- Install the NSIS package as a standard user. GlassWork opens without a
  terminal window or missing-runtime prompt.
- Launch GlassWork twice. The second launch focuses the first instance and
  does not create a second window or database process.
- End GlassWork from Task Manager, reopen it, and confirm Workroom and recent
  Workbench sessions load. Then quit normally and reopen once more.
- Sleep and resume Windows with GlassWork open. The window remains responsive,
  file dialogs still open, and an ordinary spreadsheet edit still commits.
- Uninstall GlassWork. The installed application is removed and the
  uninstaller does not hang.

## Windows filesystem

Repeat import, edit, export, Open source, and Reveal in File Explorer with:

- a normal drive-letter path;
- a path containing spaces and non-ASCII characters;
- a path longer than 260 characters;
- a UNC share when one is available.

Reveal must select the actual file, not only open its parent folder. Exporting
over an existing workbook must replace it without leaving an `.export.tmp`
file. With the destination open and locked in Excel, export must fail without
changing the original; after closing Excel, retry must succeed.

## Workbench workflow

- Import one ordinary finance workbook and one large workbook.
- Verify formulas, dates, currencies, fills, frozen panes, charts, and sheet
  tabs. Enter a constant and a dependent formula, then undo and redo both.
- Verify Ctrl+C/X/V/Z/Y, Ctrl+Arrow, Ctrl+Shift+Arrow,
  Ctrl+PageUp/PageDown, F2/Escape, Shift+F11, and formula range selection
  across sheets.
- Export XLSX, reopen it in Excel, and confirm the edited cells and untouched
  workbook content remain intact.
- Import a PDF and confirm packaged PDFium works. Run the Python calculation
  path both with Python available and unavailable; absence must be an
  actionable product error, not an application crash.

## Release trust

- The beta installer is not Authenticode-signed (docs/release/signing-setup.md).
  Record the SmartScreen warning ("Windows protected your PC", then More info
  and Run anyway) and confirm Windows Defender reports no malware detection.
  Once Authenticode signing exists, a candidate must also show a valid
  publisher.
- Exercise the updater with an updater-signed prerelease, restart, and confirm
  the installed version changes while recent Workbench sessions remain
  available.
- Pass only when there are no P0/P1 defects and no workbook-corruption finding.
