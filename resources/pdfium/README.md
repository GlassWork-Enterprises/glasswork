# PDFium Runtime Resources

GlassWork looks for `libpdfium` in this directory before falling back to a
system library and then to the existing Poppler/Tesseract extraction path.

Release packaging vendors PDFium binaries under one directory per target
triple, each with the license texts its archive ships:

```text
resources/pdfium/aarch64-apple-darwin/libpdfium.dylib
resources/pdfium/x86_64-apple-darwin/libpdfium.dylib
resources/pdfium/x86_64-pc-windows-msvc/pdfium.dll
resources/pdfium/x86_64-unknown-linux-gnu/libpdfium.so
resources/pdfium/<triple>/LICENSE      # the archive's own license
resources/pdfium/<triple>/licenses/    # PDFium and its bundled components
```

The supported upstream source is `bblanchon/pdfium-binaries`, pinned to
release `chromium/7934`. Its archive LICENSE is MIT (Copyright 2014-2025
Benoit Blanchon, read from build 7947's copy). PDFium itself is BSD-3-Clause,
Copyright 2014 The PDFium Authors, and the library statically links
third-party code (FreeType, ICU, OpenJPEG, Little CMS, zlib, LLVM libc++ and
others) whose licenses require their notices to travel with the binary. The
repository `NOTICE` lists each component, the credits it requires, and the
attribution gaps still open. Do not replace these with GPL or AGPL builds.

`scripts/vendor-pdfium.sh ASSET DEST` is the only step that downloads
PDFium, and it holds the only pin of the release. The release workflow
(`.github/workflows/release.yml`, "Vendor PDFium") and CI's PDF gates and
packaged smokes run it; nobody runs it locally. It copies the library and the
archive's `LICENSE` and `licenses/` into `DEST`, and fails closed when the
archive has no license file, or its texts lack PDFium's license or that of
FreeType, ICU, OpenJPEG, Little CMS, zlib or LLVM libc++ (the components that
strings in a local libpdfium confirm).
`apps/desktop/src-tauri/tests/vendor_locks.rs` fails when this README, `NOTICE`
or a workflow names another release. The packaged smokes check that
PDFium's license arrives beside the installed library. The release then
codesigns only the macOS `libpdfium.dylib` files before bundling, so
notarization accepts them. The macOS release is a universal binary: each
slice loads the dylib for its own target triple.

For local development, either place the matching binary in the target directory
above or set `GLASSWORK_PDFIUM_LIB_DIR` to a directory containing the platform
library. The GlassPDF core owns the binding: the app passes it GlassWork's
locations at setup, and the desktop crate's test builds search them too, so
either route works for tests with no other variable. The core's own
`GLASSPDF_PDFIUM_LIB_DIR` is what a test of the extracted core will need; CI
exports both. A library placed by hand comes with no license texts, so a package
built from it is not distributable. If no library is present, PDF parsing logs
the missing PDFium backend and uses the existing
`pdftotext`/`pdftoppm`/`tesseract` fallback.
