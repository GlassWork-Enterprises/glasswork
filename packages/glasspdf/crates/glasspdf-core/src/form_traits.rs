//! Document-level form facts a fill cannot change but must disclose.
//!
//! Real government forms (the IRS W-9 in `fixtures/pdf/real/`) are hybrid
//! AcroForm + XFA documents with a usage-rights (`/Perms` UR3) signature
//! and `/SigFlags` AppendOnly. GlassPDF's fill is a full rewrite through
//! the AcroForm, so each of these is a reason the result may not look or
//! verify as the caller expects. None of them is a refusal: the document has
//! no signed signature *field*, and the AcroForm values are real. They are
//! detected here and carried into the fill report as warnings.
//!
//! PDFium reports the XFA form type. It has no API for `/Perms` or
//! `/SigFlags`, so those are read by scanning the file's bytes and its
//! Flate-compressed object streams for the key names. The scan covers every
//! revision in the file, so a key an incremental update later removed still
//! counts. It answers `None` — unknown, never guessed — for an encrypted
//! file (its streams are ciphertext), when an object stream cannot be
//! inflated within the bound, when revisions disagree on `/SigFlags`, or
//! when a reader-backed document's source cannot be read.

use std::io::Read;

use flate2::read::ZlibDecoder;
use pdfium_render::prelude::PdfFormType;
use serde::Serialize;

use super::backend;
use super::PdfDocument;

/// Most bytes one object stream may inflate to before the scan gives up and
/// reports unknown rather than allocating further.
const MAX_INFLATED_STREAM_BYTES: u64 = 8 * 1024 * 1024;
/// Most bytes all object streams together may inflate to.
const MAX_INFLATED_TOTAL_BYTES: usize = 64 * 1024 * 1024;

/// Whether the AcroForm also carries an XFA form (`/XFA`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum PdfXfa {
    /// No `/XFA`: the AcroForm is the only form.
    None,
    /// `/XFA` beside real AcroForm widgets (no `NeedsRendering`). XFA-aware
    /// viewers may show the XFA data instead of the AcroForm values.
    Hybrid,
    /// `NeedsRendering`: the page content is drawn from XFA; the AcroForm is
    /// a shell PDFium without XFA support cannot fill meaningfully.
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PdfFormTraits {
    pub xfa: PdfXfa,
    /// The catalog carries `/Perms` (a usage-rights or DocMDP signature).
    /// `None` when the scan could not decide.
    pub usage_rights_signature: Option<bool>,
    /// `/SigFlags` has bit 2 (AppendOnly) set. `None` when unknown.
    pub sig_flags_append_only: Option<bool>,
}

impl PdfFormTraits {
    /// What a full-rewrite fill does to these traits, one sentence each.
    pub fn fill_warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        match self.xfa {
            PdfXfa::None => {}
            PdfXfa::Hybrid | PdfXfa::Full => warnings.push(
                "This is an XFA form (AcroForm + XFA): XFA-aware viewers (Adobe Acrobat/Reader) \
                 may show the XFA data instead of the filled AcroForm values."
                    .to_string(),
            ),
        }
        if self.usage_rights_signature == Some(true) {
            warnings.push(
                "The full rewrite invalidates the document's usage-rights (/Perms UR3) \
                 signature; Adobe Reader may drop its extended features for the output."
                    .to_string(),
            );
        }
        if self.sig_flags_append_only == Some(true) {
            warnings.push(
                "The form sets /SigFlags AppendOnly, which asks for incremental saves; \
                 GlassPDF saves a full rewrite, so that request is not honored."
                    .to_string(),
            );
        }
        warnings
    }
}

impl PdfDocument {
    /// The XFA, usage-rights and AppendOnly facts of this document's form.
    pub fn form_traits(&self) -> PdfFormTraits {
        let xfa = {
            let _pdfium_guard = backend::operation_guard();
            match self.inner().form().map(|form| form.form_type()) {
                Some(PdfFormType::XfaForeground) => PdfXfa::Hybrid,
                Some(PdfFormType::XfaFull) => PdfXfa::Full,
                Some(PdfFormType::None | PdfFormType::Acrobat) | None => PdfXfa::None,
            }
        };
        let encrypted = self.permissions().is_none_or(|p| p.encrypted);
        // A reader-backed source that cannot be read is unknown too.
        let source = (!encrypted).then(|| self.bytes().ok()).flatten();
        let scan = source.as_deref().map(KeyScan::of);
        PdfFormTraits {
            xfa,
            usage_rights_signature: scan.as_ref().and_then(KeyScan::perms),
            sig_flags_append_only: scan.as_ref().and_then(KeyScan::append_only),
        }
    }
}

/// The raw bytes plus every inflated object stream, and whether all of them
/// inflated.
struct KeyScan<'a> {
    source: &'a [u8],
    inflated: Vec<Vec<u8>>,
    complete: bool,
}

impl<'a> KeyScan<'a> {
    /// One forward pass: each `/ObjStm` is looked for only after the previous
    /// stream's `endstream`, so the walk is linear in the file and no stream
    /// inflates twice, however many names precede it. The first `/ObjStm`
    /// with no stream after it, or a spent total budget, ends the walk as
    /// incomplete; a stream that will not inflate is skipped as incomplete.
    fn of(source: &'a [u8]) -> Self {
        let mut inflated = Vec::new();
        let mut complete = true;
        let mut total = 0usize;
        let mut cursor = 0;
        while let Some(found) = find(&source[cursor..], b"/ObjStm") {
            let Some((data, next)) = stream_after(source, cursor + found) else {
                complete = false;
                break;
            };
            cursor = next;
            let mut stream = Vec::new();
            let read = ZlibDecoder::new(data)
                .take(MAX_INFLATED_STREAM_BYTES + 1)
                .read_to_end(&mut stream);
            // A stream that fails or overflows still spends what it inflated,
            // so many bombs cannot each cost a full per-stream bound.
            total += stream.len();
            if total > MAX_INFLATED_TOTAL_BYTES {
                complete = false;
                break;
            }
            if read.is_ok() && stream.len() as u64 <= MAX_INFLATED_STREAM_BYTES {
                inflated.push(stream);
            } else {
                complete = false;
            }
        }
        Self {
            source,
            inflated,
            complete,
        }
    }

    fn chunks(&self) -> impl Iterator<Item = &[u8]> {
        std::iter::once(self.source).chain(self.inflated.iter().map(Vec::as_slice))
    }

    fn perms(&self) -> Option<bool> {
        let found = self
            .chunks()
            .any(|chunk| !name_values(chunk, b"/Perms").is_empty());
        (found || self.complete).then_some(found)
    }

    fn append_only(&self) -> Option<bool> {
        let values: Vec<Option<u32>> = self
            .chunks()
            .flat_map(|chunk| name_values(chunk, b"/SigFlags"))
            .collect();
        match values.first() {
            None => self.complete.then_some(false),
            Some(Some(first)) if values.iter().all(|value| *value == Some(*first)) => {
                Some(first & 2 != 0)
            }
            // Revisions disagree, or a value is an indirect reference.
            _ => None,
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn find_all<'a>(haystack: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    haystack
        .windows(needle.len())
        .enumerate()
        .filter_map(move |(at, window)| (window == needle).then_some(at))
}

fn trim_start(bytes: &[u8]) -> &[u8] {
    let skip = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_whitespace())
        .count();
    &bytes[skip..]
}

fn is_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace() || b"/<>[]()%{}".contains(&byte)
}

/// Every occurrence of the exact name `key` (not a longer name it prefixes),
/// with the direct integer that follows it, if any.
fn name_values(chunk: &[u8], key: &[u8]) -> Vec<Option<u32>> {
    find_all(chunk, key)
        .filter(|at| {
            chunk
                .get(at + key.len())
                .is_none_or(|byte| is_delimiter(*byte))
        })
        .map(|at| {
            let rest = trim_start(&chunk[at + key.len()..]);
            let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
            // `12 0 R` is a reference, not the value.
            let reference = trim_start(&rest[digits..])
                .first()
                .is_some_and(u8::is_ascii_digit);
            std::str::from_utf8(&rest[..digits])
                .ok()
                .filter(|_| !reference)
                .and_then(|text| text.parse().ok())
        })
        .collect()
}

/// The raw data of the stream whose dictionary contains the name at `at`,
/// and the offset just past its `endstream`.
fn stream_after(bytes: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let mut data = at + find(&bytes[at..], b"stream")? + b"stream".len();
    if bytes.get(data) == Some(&b'\r') {
        data += 1;
    }
    if bytes.get(data) == Some(&b'\n') {
        data += 1;
    }
    let end = data + find(&bytes[data..], b"endstream")?;
    Some((&bytes[data..end], end + b"endstream".len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_values_read_direct_integers_and_skip_references_and_longer_names() {
        assert_eq!(name_values(b"<</SigFlags 3>>", b"/SigFlags"), [Some(3)]);
        assert_eq!(name_values(b"<</SigFlags 12 0 R>>", b"/SigFlags"), [None]);
        assert!(name_values(b"<</PermsX 1>>", b"/Perms").is_empty());
        assert_eq!(name_values(b"/Perms<</UR3 5 0 R>>", b"/Perms"), [None]);
    }

    #[test]
    fn an_object_stream_that_will_not_inflate_makes_absence_unknown() {
        let scan = KeyScan::of(b"1 0 obj<</Type/ObjStm>>stream\nnot zlib\nendstream");
        assert!(!scan.complete);
        assert_eq!(scan.perms(), None);
        assert_eq!(scan.append_only(), None);
        let plain = KeyScan::of(b"1 0 obj<</Type/Catalog>>endobj");
        assert_eq!(
            (plain.perms(), plain.append_only()),
            (Some(false), Some(false))
        );
    }

    #[test]
    fn disagreeing_sig_flags_are_unknown() {
        let scan = KeyScan::of(b"<</SigFlags 2>> <</SigFlags 0>>");
        assert_eq!(scan.append_only(), None);
        let scan = KeyScan::of(b"<</SigFlags 3>>");
        assert_eq!(scan.append_only(), Some(true));
    }

    /// Bit 1 is SignaturesExist, bit 2 AppendOnly: only bit 2 counts.
    #[test]
    fn append_only_is_bit_two_alone() {
        assert_eq!(KeyScan::of(b"<</SigFlags 1>>").append_only(), Some(false));
        assert_eq!(KeyScan::of(b"<</SigFlags 2>>").append_only(), Some(true));
    }

    fn object_stream(contents: &[u8]) -> Vec<u8> {
        use flate2::{write::ZlibEncoder, Compression};
        use std::io::Write;
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(contents).unwrap();
        let mut stream = b"<</Type/ObjStm>>stream\n".to_vec();
        stream.extend(encoder.finish().unwrap());
        stream.extend(b"\nendstream");
        stream
    }

    /// Names before a stream all belong to it: it inflates once, and a key
    /// inside it is found.
    #[test]
    fn a_stream_after_many_object_stream_names_inflates_once() {
        let mut bytes = b"/ObjStm ".repeat(1000);
        bytes.extend(object_stream(b"<</SigFlags 2>>"));
        let scan = KeyScan::of(&bytes);
        assert_eq!(scan.inflated.len(), 1);
        assert!(scan.complete);
        assert_eq!(scan.append_only(), Some(true));
    }

    /// A name with no stream after it ends the walk as unknown; the streams
    /// before it still count.
    #[test]
    fn an_object_stream_name_with_no_stream_after_it_ends_the_scan_as_unknown() {
        let mut bytes = object_stream(b"/Perms<</UR3 5 0 R>>");
        bytes.extend(b"/ObjStm ".repeat(1000));
        let scan = KeyScan::of(&bytes);
        assert_eq!(scan.inflated.len(), 1);
        assert!(!scan.complete);
        assert_eq!(scan.perms(), Some(true));
        assert_eq!(scan.append_only(), None);
    }
}
