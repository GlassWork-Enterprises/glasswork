#!/usr/bin/env bash
# Vendor one pdfium-binaries archive: the native PDFium library and the
# license texts the archive ships beside it. This is the repository's only
# PDFium download; CI and release call it, local development never does
# (see resources/pdfium/README.md).
#
# Usage: scripts/vendor-pdfium.sh ASSET DEST
#   ASSET    archive name between "pdfium-" and ".tgz", e.g. mac-arm64
#   DEST     directory that receives the library and its license texts
#
# Fails closed: an archive without a license file, or whose license texts
# lack PDFium's or a statically linked component's license, vendors nothing
# usable.

set -euo pipefail

# The only PDFium pin. NOTICE and resources/pdfium/README.md name this
# release, and tests/vendor_locks.rs fails when they, or a workflow, name
# another.
PDFIUM_RELEASE="chromium/7934"

if [ "$#" -ne 2 ]; then
  echo "usage: $0 ASSET DEST" >&2
  exit 2
fi
asset="$1"
dest="$2"
url="https://github.com/bblanchon/pdfium-binaries/releases/download/${PDFIUM_RELEASE/\//%2F}/pdfium-${asset}.tgz"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
curl -fsSL "$url" | tar -xz -C "$tmp"
mkdir -p "$dest"

library=""
for candidate in lib/libpdfium.dylib lib/libpdfium.so bin/pdfium.dll; do
  if [ -f "$tmp/$candidate" ]; then
    cp "$tmp/$candidate" "$dest/"
    library="$candidate"
  fi
done
if [ -z "$library" ]; then
  echo "error: $url contains no PDFium library (lib/libpdfium.dylib, lib/libpdfium.so or bin/pdfium.dll)." >&2
  exit 1
fi

# The archive's license texts, whichever exist: its root LICENSE and its
# licenses/ directory. PDFium is BSD-3-Clause and statically links
# third-party code (FreeType, ICU, OpenJPEG, Little CMS, zlib and others)
# whose licenses require their notices to travel with the binary.
licenses=()
if [ -f "$tmp/LICENSE" ]; then
  cp "$tmp/LICENSE" "$dest/LICENSE"
  licenses+=("$dest/LICENSE")
fi
if [ -d "$tmp/licenses" ]; then
  rm -rf "$dest/licenses"
  cp -R "$tmp/licenses" "$dest/licenses"
  licenses+=("$dest/licenses")
fi
if [ "${#licenses[@]}" -eq 0 ]; then
  echo "error: $url has no license file (neither LICENSE nor licenses/)." >&2
  echo "PDFium must not ship without its license; refusing to vendor $library." >&2
  rm -f "$dest/$(basename "$library")"
  exit 1
fi

# PDFium's own license and one text per component that strings in a shipped
# libpdfium confirm is statically linked. Each
# phrase is read from, and unique to, that component's text in
# pdfium-binaries build 7947's licenses/. Other texts the archive carries
# are copied above but not required.
required_texts=(
  "PDFium|The PDFium Authors"
  "FreeType|The FreeType Project LICENSE"
  "ICU|UNICODE LICENSE V3"
  "OpenJPEG|Herve Drolon"
  "Little CMS|Little Color Management System"
  "zlib|Jean-loup Gailly and Mark Adler"
  "LLVM libc++|LLVM Exceptions"
)
missing=()
for required in "${required_texts[@]}"; do
  if ! LC_ALL=C grep -rqsF -- "${required#*|}" "${licenses[@]}"; then
    missing+=("${required%%|*} ('${required#*|}')")
  fi
done
if [ "${#missing[@]}" -gt 0 ]; then
  echo "error: the license texts from $url lack the license of:" >&2
  printf '  %s\n' "${missing[@]}" >&2
  echo "Refusing to vendor $library without the licenses of the code it links." >&2
  rm -f "$dest/$(basename "$library")"
  exit 1
fi

echo "Vendored $library and its license texts from $url into $dest:"
ls -lR "$dest"
