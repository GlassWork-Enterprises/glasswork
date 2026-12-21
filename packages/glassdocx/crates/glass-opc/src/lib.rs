//! The retained OPC package: parts in, patched parts out, untouched entries
//! copied byte for byte.
//!
//! Nothing here knows WordprocessingML. An OPC container is the same zip for
//! DOCX, XLSX and PPTX, so this module is deliberately format-agnostic — the
//! seed of a shared package module once the substrates extract into crates.
//! GlassDocx and GlassSlides use it two ways: [`Package::open`] inflates parts under the
//! resource limits for reading, and [`save_patched`] writes a new package
//! where only the named parts change.
//!
//! "Untouched parts remain byte-identical" is a claim this module can make
//! because it never re-deflates them: every unpatched entry is copied with
//! its original compressed stream, method, CRC and timestamp
//! (`ZipWriter::raw_copy_file`). [`preservation_report`] then re-reads the
//! output and compares, so the guarantee is computed on the saved bytes
//! rather than inferred from the code path that was meant to provide it.

use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::read::ZipArchive;
use zip::write::{SimpleFileOptions, ZipWriter};

pub mod session;

/// Bounds a package must fit inside to be opened. Failing any of them is an
/// error before the offending bytes are inflated, which is what makes a zip
/// bomb a refusal rather than an allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackageLimits {
    pub max_source_bytes: usize,
    pub max_parts: usize,
    pub max_part_bytes: usize,
    pub max_expanded_bytes: usize,
}

/// Content-addressed identity of one set of package bytes. Two documents
/// opened from equal bytes carry equal revisions; every save produces a new
/// one. Wire naming is `snake_case`, the canonical form for GlassDocx.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PackageRevision {
    pub byte_size: u64,
    pub content_hash: String,
}

impl PackageRevision {
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            byte_size: bytes.len() as u64,
            content_hash: format!("{:x}", Sha256::digest(bytes)),
        }
    }
}

/// Typed OPC failures. The `message` stays human-readable; the `kind` lets a
/// host distinguish retryable IO from fatal package problems without
/// substring matching on prose.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OpcErrorKind {
    EmptySource,
    SourceTooLarge,
    UnreadableArchive,
    TooManyParts,
    UnsafePartPath,
    PartTooLarge,
    ExpandedTooLarge,
    DuplicatePart,
    PartUnreadable,
    MissingPart,
    PartNotUtf8,
    WriteFailed,
    /// An encrypted Office document: a compound file holding an
    /// `EncryptedPackage` stream (password or rights protection) instead of
    /// a zip. Nothing here decrypts.
    EncryptedPackage,
    /// Any other compound file: a legacy binary format such as .doc, .xls
    /// or .ppt, or another OLE file. Not an OPC package.
    LegacyCompoundFile,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpcError {
    pub kind: OpcErrorKind,
    pub message: String,
}
impl OpcError {
    pub fn new(kind: OpcErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}
impl std::fmt::Display for OpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for OpcError {}
/// Hosts that only need prose keep working unchanged: every `?` into a
/// `String` error still compiles, with the identical message as before.
impl From<OpcError> for String {
    fn from(error: OpcError) -> String {
        error.message
    }
}

fn refused(kind: OpcErrorKind, message: impl Into<String>) -> OpcError {
    OpcError::new(kind, message)
}

/// The compound file signature ([MS-CFB] 2.2). Office saves encrypted
/// documents ([MS-OFFCRYPTO] 2.3.4) and its legacy binary formats in this
/// container, never in a zip.
const COMPOUND_FILE_SIGNATURE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const COMPOUND_FILE_HEADER_BYTES: usize = 512;
/// A directory entry ([MS-CFB] 2.6): the name in UTF-16LE with its
/// terminator, the name's byte length at 0x40, the object type at 0x42.
const DIRECTORY_ENTRY_BYTES: usize = 128;
const STREAM_OBJECT: u8 = 2;
const ENCRYPTED_PACKAGE_STREAM: &str = "EncryptedPackage";

/// Refuse a compound file by what it holds. Sectors are 512 or 4096 bytes
/// and start at a multiple of their size, so every directory entry sits at
/// a multiple of 128 bytes: checking those offsets for a stream named
/// `EncryptedPackage` needs no FAT walk. A miss changes only which refusal
/// is given, never whether the file is refused. The scan inflates nothing
/// and compares one entry per 128 bytes held, so it runs before the size
/// limit.
fn compound_file_refusal(source: &[u8]) -> Option<OpcError> {
    if !source.starts_with(&COMPOUND_FILE_SIGNATURE) {
        return None;
    }
    let name = ENCRYPTED_PACKAGE_STREAM
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let name_length = (name.len() as u16).to_le_bytes();
    let encrypted = source
        .as_chunks::<DIRECTORY_ENTRY_BYTES>()
        .0
        .iter()
        .skip(COMPOUND_FILE_HEADER_BYTES / DIRECTORY_ENTRY_BYTES)
        .any(|entry| {
            entry.starts_with(&name)
                && entry[0x40..0x42] == name_length
                && entry[0x42] == STREAM_OBJECT
        });
    Some(if encrypted {
        refused(
            OpcErrorKind::EncryptedPackage,
            "This file is encrypted with a password or rights protection, and the package \
             reader does not decrypt. Remove the protection in the app that created it and \
             save it again.",
        )
    } else {
        refused(
            OpcErrorKind::LegacyCompoundFile,
            "This is a compound file, such as a legacy binary .doc, .xls or .ppt, not an OPC \
             package. Save it in the current format in the app that created it.",
        )
    })
}

/// An inflated package: every part by name, in archive order.
#[derive(Debug)]
pub struct Package {
    parts: BTreeMap<String, Vec<u8>>,
    order: Vec<String>,
    expanded_bytes: usize,
}

impl Package {
    pub fn open(source: &[u8], limits: PackageLimits) -> Result<Self, OpcError> {
        if source.is_empty() {
            return Err(refused(
                OpcErrorKind::EmptySource,
                "OPC source bytes are empty.",
            ));
        }
        // Before the size limit: the reason a compound file cannot open
        // holds at any size, and the scan only reads bytes already held.
        if let Some(error) = compound_file_refusal(source) {
            return Err(error);
        }
        if source.len() > limits.max_source_bytes {
            return Err(refused(
                OpcErrorKind::SourceTooLarge,
                format!(
                    "OPC source exceeds the {} MiB reader limit.",
                    limits.max_source_bytes / (1024 * 1024)
                ),
            ));
        }
        let mut archive = ZipArchive::new(Cursor::new(source)).map_err(|error| {
            refused(
                OpcErrorKind::UnreadableArchive,
                format!("Could not read OPC package: {error}"),
            )
        })?;
        if archive.len() > limits.max_parts {
            return Err(refused(
                OpcErrorKind::TooManyParts,
                format!(
                    "OPC has {} parts; the reader limit is {}.",
                    archive.len(),
                    limits.max_parts
                ),
            ));
        }
        let mut parts = BTreeMap::new();
        let mut order = Vec::with_capacity(archive.len());
        let mut expanded_bytes = 0usize;
        for index in 0..archive.len() {
            let mut file = archive.by_index(index).map_err(|error| {
                refused(
                    OpcErrorKind::PartUnreadable,
                    format!("Could not open OPC part {index}: {error}"),
                )
            })?;
            if file.is_dir() {
                continue;
            }
            let name = file
                .enclosed_name()
                .ok_or_else(|| {
                    refused(
                        OpcErrorKind::UnsafePartPath,
                        format!(
                            "OPC contains an unsafe part path: {}",
                            String::from_utf8_lossy(file.name_raw())
                        ),
                    )
                })?
                .to_string_lossy()
                .replace('\\', "/");
            let declared_size = usize::try_from(file.size()).unwrap_or(usize::MAX);
            if declared_size > limits.max_part_bytes {
                return Err(refused(
                    OpcErrorKind::PartTooLarge,
                    format!("OPC part {name} exceeds the reader limit."),
                ));
            }
            let remaining_bytes = limits.max_expanded_bytes.saturating_sub(expanded_bytes);
            if declared_size > remaining_bytes {
                return Err(refused(
                    OpcErrorKind::ExpandedTooLarge,
                    "OPC expanded package exceeds the reader limit.",
                ));
            }
            let bytes = read_capped(file.by_ref(), &name, declared_size, limits, expanded_bytes)?;
            expanded_bytes += bytes.len();
            if parts.insert(name.clone(), bytes).is_some() {
                return Err(refused(
                    OpcErrorKind::DuplicatePart,
                    format!("OPC contains duplicate part {name}."),
                ));
            }
            order.push(name);
        }
        Ok(Self {
            parts,
            order,
            expanded_bytes,
        })
    }

    pub fn part(&self, name: &str) -> Option<&[u8]> {
        self.parts.get(name).map(Vec::as_slice)
    }

    pub fn has_part(&self, name: &str) -> bool {
        self.parts.contains_key(name)
    }

    pub fn xml(&self, name: &str) -> Result<&str, OpcError> {
        let bytes = self
            .parts
            .get(name)
            .ok_or_else(|| refused(OpcErrorKind::MissingPart, format!("OPC is missing {name}.")))?;
        std::str::from_utf8(bytes).map_err(|error| {
            refused(
                OpcErrorKind::PartNotUtf8,
                format!("OPC part {name} is not UTF-8 XML: {error}"),
            )
        })
    }

    /// Part names in archive order.
    pub fn part_names(&self) -> impl Iterator<Item = &str> {
        self.order.iter().map(String::as_str)
    }

    pub fn part_count(&self) -> usize {
        self.parts.len()
    }

    pub fn expanded_bytes(&self) -> usize {
        self.expanded_bytes
    }

    /// Replace or add a part in memory. The working state of a transaction;
    /// nothing reaches bytes until [`save_patched`].
    pub fn set_part(&mut self, name: &str, bytes: Vec<u8>) {
        if self.parts.insert(name.to_string(), bytes).is_none() {
            self.order.push(name.to_string());
        }
    }
}

/// A part-level change for [`save_patched`]: new bytes, or removal.
pub type PartPatches = BTreeMap<String, Option<Vec<u8>>>;
/// One part's bytes, refused once more arrive than the part cap or the
/// package's remaining budget allows. The declared size only rejects early:
/// zip 9 also stops at it, but these caps hold whatever the archive reader
/// yields, and the budget counts the bytes actually read.
fn read_capped(
    part: impl Read,
    name: &str,
    declared_size: usize,
    limits: PackageLimits,
    expanded_bytes: usize,
) -> Result<Vec<u8>, OpcError> {
    let remaining_bytes = limits.max_expanded_bytes.saturating_sub(expanded_bytes);
    let read_limit = limits.max_part_bytes.min(remaining_bytes);
    let mut bytes = Vec::with_capacity(declared_size.min(1024 * 1024));
    part.take(read_limit.saturating_add(1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            refused(
                OpcErrorKind::PartUnreadable,
                format!("Could not read OPC part {name}: {error}"),
            )
        })?;
    if bytes.len() > limits.max_part_bytes {
        return Err(refused(
            OpcErrorKind::PartTooLarge,
            format!("OPC part {name} exceeds the reader limit."),
        ));
    }
    if bytes.len() > remaining_bytes {
        return Err(refused(
            OpcErrorKind::ExpandedTooLarge,
            "OPC expanded package exceeds the reader limit.",
        ));
    }
    Ok(bytes)
}

/// Write a new package from `source` with only `patches` changed. Patched
/// parts are deflated afresh; every other entry is copied with its original
/// compressed stream and header fields. New names not present in `source`
/// are appended in patch order.
pub fn save_patched(source: &[u8], patches: &PartPatches) -> Result<Vec<u8>, OpcError> {
    let mut archive = ZipArchive::new(Cursor::new(source)).map_err(|error| {
        refused(
            OpcErrorKind::UnreadableArchive,
            format!("Could not read OPC package for saving: {error}"),
        )
    })?;
    let mut output = Cursor::new(Vec::with_capacity(source.len()));
    let mut writer = ZipWriter::new(&mut output);
    // A fixed entry timestamp: the zip crate's default stamps "now" at
    // 2-second DOS resolution, so two saves of one transaction straddling a
    // boundary differed by bytes — a flaky replay caught by the host command
    // tests. Replay is a byte-identity promise; the DOS epoch keeps it. The
    // "made by" system is fixed too: zip 9 stamps the host OS (DOS on
    // Windows), so the same save would hash differently per platform.
    let options = SimpleFileOptions::default()
        .last_modified_time(zip::DateTime::default())
        .system(zip::System::Unix);
    let mut seen = std::collections::BTreeSet::new();
    for index in 0..archive.len() {
        let file = archive.by_index_raw(index).map_err(|error| {
            refused(
                OpcErrorKind::PartUnreadable,
                format!("Could not read OPC entry {index}: {error}"),
            )
        })?;
        let name = file
            .name()
            .map_err(|error| {
                refused(
                    OpcErrorKind::PartUnreadable,
                    format!("Could not read OPC entry {index} name: {error}"),
                )
            })?
            .replace('\\', "/");
        seen.insert(name.clone());
        match patches.get(&name) {
            Some(Some(bytes)) => {
                writer.start_file(name.as_str(), options).map_err(|error| {
                    refused(
                        OpcErrorKind::WriteFailed,
                        format!("Could not write OPC part {name}: {error}"),
                    )
                })?;
                writer.write_all(bytes).map_err(|error| {
                    refused(
                        OpcErrorKind::WriteFailed,
                        format!("Could not write OPC part {name}: {error}"),
                    )
                })?;
            }
            Some(None) => {}
            None => writer.raw_copy_file(file).map_err(|error| {
                refused(
                    OpcErrorKind::WriteFailed,
                    format!("Could not copy OPC part {name}: {error}"),
                )
            })?,
        }
    }
    for (name, bytes) in patches {
        let Some(bytes) = bytes else {
            continue;
        };
        if seen.contains(name) {
            continue;
        }
        writer.start_file(name.as_str(), options).map_err(|error| {
            refused(
                OpcErrorKind::WriteFailed,
                format!("Could not add OPC part {name}: {error}"),
            )
        })?;
        writer.write_all(bytes).map_err(|error| {
            refused(
                OpcErrorKind::WriteFailed,
                format!("Could not add OPC part {name}: {error}"),
            )
        })?;
    }
    writer.finish().map_err(|error| {
        refused(
            OpcErrorKind::WriteFailed,
            format!("Could not finish OPC package: {error}"),
        )
    })?;
    Ok(output.into_inner())
}

/// What a save did to the package, measured on the saved bytes.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreservationReport {
    pub parts_patched: Vec<String>,
    pub parts_added: Vec<String>,
    pub parts_removed: Vec<String>,
    pub parts_copied: usize,
    /// True only when every unpatched source entry was found in the output
    /// with the same compressed bytes, method and CRC. Computed by reading
    /// both packages back, never assumed from the write path.
    pub untouched_parts_byte_identical: bool,
    pub mismatched_parts: Vec<String>,
}

/// Compare `output` against `source` entry by entry, given the patches the
/// save was asked to apply.
pub fn preservation_report(
    source: &[u8],
    output: &[u8],
    patches: &PartPatches,
) -> Result<PreservationReport, OpcError> {
    let source_entries = raw_entries(source)?;
    let output_entries = raw_entries(output)?;
    let mut report = PreservationReport {
        parts_patched: Vec::new(),
        parts_added: Vec::new(),
        parts_removed: Vec::new(),
        parts_copied: 0,
        untouched_parts_byte_identical: true,
        mismatched_parts: Vec::new(),
    };
    for (name, patch) in patches {
        match (patch, source_entries.contains_key(name)) {
            (Some(_), true) => report.parts_patched.push(name.clone()),
            (Some(_), false) => report.parts_added.push(name.clone()),
            (None, true) => report.parts_removed.push(name.clone()),
            (None, false) => {}
        }
    }
    for (name, entry) in &source_entries {
        if patches.contains_key(name) {
            continue;
        }
        match output_entries.get(name) {
            Some(copied) if copied == entry => report.parts_copied += 1,
            _ => {
                report.untouched_parts_byte_identical = false;
                report.mismatched_parts.push(name.clone());
            }
        }
    }
    Ok(report)
}

#[derive(PartialEq, Eq)]
struct RawEntry {
    method: String,
    crc32: u32,
    compressed: Vec<u8>,
}

fn raw_entries(bytes: &[u8]) -> Result<BTreeMap<String, RawEntry>, OpcError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|error| {
        refused(
            OpcErrorKind::UnreadableArchive,
            format!("Could not read package for comparison: {error}"),
        )
    })?;
    let mut entries = BTreeMap::new();
    for index in 0..archive.len() {
        let mut file = archive.by_index_raw(index).map_err(|error| {
            refused(
                OpcErrorKind::PartUnreadable,
                format!("Could not read entry {index}: {error}"),
            )
        })?;
        if file.is_dir() {
            continue;
        }
        let mut compressed = Vec::new();
        file.read_to_end(&mut compressed).map_err(|error| {
            refused(
                OpcErrorKind::PartUnreadable,
                format!("Could not read entry {index}: {error}"),
            )
        })?;
        let name = file.name().map_err(|error| {
            refused(
                OpcErrorKind::PartUnreadable,
                format!("Could not read entry {index} name: {error}"),
            )
        })?;
        entries.insert(
            name.replace('\\', "/"),
            RawEntry {
                method: format!("{:?}", file.compression()),
                crc32: file.crc32(),
                compressed,
            },
        );
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: PackageLimits = PackageLimits {
        max_source_bytes: 1024 * 1024,
        max_parts: 16,
        max_part_bytes: 4096,
        max_expanded_bytes: 8192,
    };

    fn package(entries: &[(&str, &[u8], zip::CompressionMethod)]) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut bytes);
            for (name, body, method) in entries {
                writer
                    .start_file(
                        *name,
                        SimpleFileOptions::default().compression_method(*method),
                    )
                    .unwrap();
                writer.write_all(body).unwrap();
            }
            writer.finish().unwrap();
        }
        bytes.into_inner()
    }

    #[test]
    fn save_copies_untouched_entries_byte_for_byte_across_compression_methods() {
        let source = package(&[
            ("a.xml", b"<a>alpha</a>", zip::CompressionMethod::Deflated),
            ("b.bin", b"stored-bytes", zip::CompressionMethod::Stored),
            ("c.xml", b"<c>gamma</c>", zip::CompressionMethod::Deflated),
        ]);
        let mut patches = PartPatches::new();
        patches.insert("a.xml".to_string(), Some(b"<a>ALPHA</a>".to_vec()));
        patches.insert("d.xml".to_string(), Some(b"<d/>".to_vec()));
        patches.insert("c.xml".to_string(), None);
        let output = save_patched(&source, &patches).unwrap();
        let report = preservation_report(&source, &output, &patches).unwrap();
        assert!(report.untouched_parts_byte_identical, "{report:?}");
        assert_eq!(report.parts_patched, vec!["a.xml"]);
        assert_eq!(report.parts_added, vec!["d.xml"]);
        assert_eq!(report.parts_removed, vec!["c.xml"]);
        assert_eq!(report.parts_copied, 1);
        let reopened = Package::open(&output, LIMITS).unwrap();
        assert_eq!(reopened.part("a.xml"), Some(&b"<a>ALPHA</a>"[..]));
        assert_eq!(reopened.part("b.bin"), Some(&b"stored-bytes"[..]));
        assert_eq!(reopened.part("d.xml"), Some(&b"<d/>"[..]));
        assert!(!reopened.has_part("c.xml"));
        assert_eq!(
            reopened.part_names().collect::<Vec<_>>(),
            vec!["a.xml", "b.bin", "d.xml"]
        );
        // The stored entry stayed stored: the report compares methods too.
        let entries = raw_entries(&output).unwrap();
        assert_eq!(entries["b.bin"].method, "Stored");
    }

    /// zip 9 stamps the host OS as each entry's "made by" system unless told
    /// otherwise, so a Windows save hashed differently from the same save on
    /// macOS or Linux. Written entries name Unix on every platform.
    #[test]
    fn written_entries_name_the_same_system_on_every_platform() {
        let source = package(&[("a.xml", b"<a/>", zip::CompressionMethod::Deflated)]);
        let mut patches = PartPatches::new();
        patches.insert("a.xml".to_string(), Some(b"<a>patched</a>".to_vec()));
        patches.insert("b.xml".to_string(), Some(b"<b/>".to_vec()));
        let output = save_patched(&source, &patches).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(output)).unwrap();
        for index in 0..archive.len() {
            let entry = archive.by_index_raw(index).unwrap();
            assert_eq!(entry.system(), zip::System::Unix, "{:?}", entry.name());
        }
    }

    #[test]
    fn the_preservation_report_catches_a_rewritten_untouched_part() {
        let source = package(&[("a.xml", b"<a>alpha</a>", zip::CompressionMethod::Deflated)]);
        // A rewrite that re-deflates at a different level is not identical.
        let rewritten = package(&[("a.xml", b"<a>alpha</a>", zip::CompressionMethod::Stored)]);
        let report = preservation_report(&source, &rewritten, &PartPatches::new()).unwrap();
        assert!(!report.untouched_parts_byte_identical);
        assert_eq!(report.mismatched_parts, vec!["a.xml"]);
    }

    #[test]
    fn limits_refuse_too_many_parts_oversized_parts_and_lying_headers() {
        let many = (0..LIMITS.max_parts + 1)
            .map(|index| (format!("p{index}.xml"), b"<p/>".to_vec()))
            .collect::<Vec<_>>();
        let entries = many
            .iter()
            .map(|(name, body)| {
                (
                    name.as_str(),
                    body.as_slice(),
                    zip::CompressionMethod::Stored,
                )
            })
            .collect::<Vec<_>>();
        let error = Package::open(&package(&entries), LIMITS).unwrap_err();
        assert_eq!(error.kind, OpcErrorKind::TooManyParts);

        let big = vec![b'x'; LIMITS.max_part_bytes + 1];
        let error = Package::open(
            &package(&[("big.xml", &big, zip::CompressionMethod::Deflated)]),
            LIMITS,
        )
        .unwrap_err();
        assert_eq!(error.kind, OpcErrorKind::PartTooLarge);

        let half = vec![b'y'; LIMITS.max_part_bytes * 3 / 4];
        let error = Package::open(
            &package(&[
                ("one.xml", &half, zip::CompressionMethod::Deflated),
                ("two.xml", &half, zip::CompressionMethod::Deflated),
                ("three.xml", &half, zip::CompressionMethod::Deflated),
            ]),
            LIMITS,
        )
        .unwrap_err();
        assert_eq!(error.kind, OpcErrorKind::ExpandedTooLarge);

        // A zip bomb's local header can under-declare. The zip crate refuses
        // to inflate past the declared size, so the part is unreadable before
        // the capped read sees the excess (that read has its own test).
        let honest = package(&[("bomb.xml", &big, zip::CompressionMethod::Deflated)]);
        let lying = lie_about_sizes(&honest, 16);
        let error = Package::open(&lying, LIMITS).unwrap_err();
        assert_eq!(error.kind, OpcErrorKind::PartUnreadable);
    }

    #[test]
    fn the_capped_read_holds_both_caps_whatever_the_reader_yields() {
        // zip 9 stops at a part's declared size, so no archive reaches these
        // refusals today; a reader that yields more than it declared does.
        // An endless one proves the read stops one byte past the cap.
        let error = read_capped(std::io::repeat(b'x'), "endless.xml", 16, LIMITS, 0).unwrap_err();
        assert_eq!(error.kind, OpcErrorKind::PartTooLarge);
        let late = LIMITS.max_expanded_bytes - 200;
        let error = read_capped(&[b'y'; 300][..], "late.xml", 16, LIMITS, late).unwrap_err();
        assert_eq!(error.kind, OpcErrorKind::ExpandedTooLarge);
        let fits = read_capped(&[b'z'; 200][..], "fits.xml", 16, LIMITS, late).unwrap();
        assert_eq!(fits.len(), 200);
    }

    #[test]
    fn lying_headers_are_unreadable_and_honest_parts_meet_the_aggregate_budget() {
        let body = vec![b'x'; 3072];
        let honest = package(&[
            ("one.xml", &body, zip::CompressionMethod::Deflated),
            ("two.xml", &body, zip::CompressionMethod::Deflated),
            ("three.xml", &body, zip::CompressionMethod::Deflated),
        ]);
        let mut lying = honest.clone();
        // Each part is below 4 KiB; their real 9 KiB sum exceeds the 8 KiB
        // package budget, despite a total declared size of only 48 bytes.
        for (signature, size_offset) in [
            ([0x50, 0x4b, 0x03, 0x04], 22),
            ([0x50, 0x4b, 0x01, 0x02], 24),
        ] {
            let mut next = 0;
            while let Some(header) = find(&lying, &signature, next) {
                lying[header + size_offset..header + size_offset + 4]
                    .copy_from_slice(&16u32.to_le_bytes());
                next = header + 4;
            }
        }
        // Under-declared sizes buy nothing: the zip crate refuses to inflate
        // past them, even where the real bytes would fit the budget.
        let mut adequate = LIMITS;
        adequate.max_expanded_bytes = 10 * 1024;
        for limits in [adequate, LIMITS] {
            let error = Package::open(&lying, limits).unwrap_err();
            assert_eq!(error.kind, OpcErrorKind::PartUnreadable);
        }
        let opened = Package::open(&honest, adequate).unwrap();
        assert_eq!(
            opened.expanded_bytes(),
            9 * 1024,
            "accounting must measure bytes actually retained"
        );
        let error = Package::open(&honest, LIMITS).unwrap_err();
        assert_eq!(error.kind, OpcErrorKind::ExpandedTooLarge);
    }

    /// Measured, not assumed: a save with nothing to patch re-copies every
    /// entry raw, so the parts compare equal, and for a package this crate
    /// wrote the container comes out byte-identical too. For a package
    /// another writer produced (the python-zipfile corpus) the container
    /// differs — zip 9 keeps the source's attribute bytes but writes its own
    /// version bytes over the source's. A transaction that touched nothing
    /// therefore returns the source bytes rather than a resave, or its
    /// output revision would not equal its base on real documents.
    #[test]
    fn a_save_with_no_patches_preserves_parts_but_not_every_container_byte() {
        let own = package(&[
            ("a.xml", b"<a>alpha</a>", zip::CompressionMethod::Deflated),
            ("b.bin", b"stored-bytes", zip::CompressionMethod::Stored),
        ]);
        // Keep this fixture with the test binary: shared-target builds can
        // outlive the worktree whose absolute manifest path they embed.
        let corpus = include_bytes!("../fixtures/docx/report.docx").to_vec();
        for (name, source, container_identical) in [("own", own, true), ("corpus", corpus, false)] {
            let output = save_patched(&source, &PartPatches::new()).unwrap();
            let report = preservation_report(&source, &output, &PartPatches::new()).unwrap();
            assert!(report.untouched_parts_byte_identical, "{name}");
            assert_eq!(
                report.parts_copied,
                raw_entries(&source).unwrap().len(),
                "{name}"
            );
            eprintln!(
                "zero-patch save of the {name} package: container bytes identical = {}",
                output == source
            );
            assert_eq!(output == source, container_identical, "{name}");
        }
    }

    #[test]
    fn traversal_names_are_refused() {
        let error = Package::open(
            &package(&[("../escape.xml", b"<x/>", zip::CompressionMethod::Stored)]),
            LIMITS,
        )
        .unwrap_err();
        assert_eq!(error.kind, OpcErrorKind::UnsafePartPath);
    }

    /// A compound file with one directory sector after its header: the
    /// signature, zero padding to `sector` bytes, then each `(name, object
    /// type)` as a directory entry, padded to a whole sector.
    fn compound_file(sector: usize, entries: &[(&str, u8)]) -> Vec<u8> {
        let mut bytes = COMPOUND_FILE_SIGNATURE.to_vec();
        bytes.resize(sector, 0);
        for (name, object_type) in entries {
            let name = name
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>();
            let mut entry = [0u8; DIRECTORY_ENTRY_BYTES];
            entry[..name.len()].copy_from_slice(&name);
            entry[0x40..0x42].copy_from_slice(&(name.len() as u16).to_le_bytes());
            entry[0x42] = *object_type;
            bytes.extend_from_slice(&entry);
        }
        bytes.resize(bytes.len().next_multiple_of(sector), 0);
        bytes
    }

    #[test]
    fn compound_files_refuse_by_kind_before_any_zip_read() {
        let encrypted = [
            ("Root Entry", 5),
            ("EncryptionInfo", STREAM_OBJECT),
            ("EncryptedPackage", STREAM_OBJECT),
        ];
        // Version 3 files use 512-byte sectors, version 4 files 4096.
        for sector in [512, 4096] {
            let error = Package::open(&compound_file(sector, &encrypted), LIMITS).unwrap_err();
            assert_eq!(error.kind, OpcErrorKind::EncryptedPackage, "{sector}");
            assert!(error.message.contains("encrypted"), "{}", error.message);
        }

        let legacy = compound_file(512, &[("Root Entry", 5), ("WordDocument", STREAM_OBJECT)]);
        let error = Package::open(&legacy, LIMITS).unwrap_err();
        assert_eq!(error.kind, OpcErrorKind::LegacyCompoundFile);
        assert!(error.message.contains("legacy binary"), "{}", error.message);

        // Over the size limit, the compound file's own reason still wins;
        // any other oversized source is refused for its size.
        let small = PackageLimits {
            max_source_bytes: 512,
            ..LIMITS
        };
        let error = Package::open(&compound_file(512, &encrypted), small).unwrap_err();
        assert_eq!(error.kind, OpcErrorKind::EncryptedPackage);
        let error = Package::open(&[0; 1024], small).unwrap_err();
        assert_eq!(error.kind, OpcErrorKind::SourceTooLarge);

        // Only a directory entry counts: a storage of that name, an entry
        // whose name length disagrees with the name, the name inside stream
        // data off the 128-byte grid, and a bare signature are compound
        // files that say nothing about encryption.
        let storage = compound_file(512, &[("Root Entry", 5), ("EncryptedPackage", 1)]);
        let entry = compound_file(512, &[("EncryptedPackage", STREAM_OBJECT)]);
        let mut mislength = entry.clone();
        mislength[512 + 0x40] += 2;
        let mut unaligned = legacy.clone();
        unaligned.extend_from_slice(&[0; 3]);
        unaligned.extend_from_slice(&entry[512..512 + DIRECTORY_ENTRY_BYTES]);
        unaligned.resize(unaligned.len().next_multiple_of(512), 0);
        for (name, source) in [
            ("storage", storage),
            ("name length", mislength),
            ("unaligned", unaligned),
            ("bare signature", COMPOUND_FILE_SIGNATURE.to_vec()),
        ] {
            let error = Package::open(&source, LIMITS).unwrap_err();
            assert_eq!(error.kind, OpcErrorKind::LegacyCompoundFile, "{name}");
        }

        // Anything else that is not a zip is still an unreadable archive.
        let error = Package::open(b"plain text, not a package", LIMITS).unwrap_err();
        assert_eq!(error.kind, OpcErrorKind::UnreadableArchive);

        // Hosts match on these wire names.
        for (kind, wire) in [
            (OpcErrorKind::EncryptedPackage, "encrypted_package"),
            (OpcErrorKind::LegacyCompoundFile, "legacy_compound_file"),
        ] {
            assert_eq!(serde_json::to_value(kind).unwrap(), wire);
        }
    }

    #[test]
    fn typed_errors_keep_their_human_message_and_string_boundary() {
        // The human message survives the typing: hosts that only need prose
        // keep working unchanged, and the retry policy stays with the caller
        // that actually retries — the kind enum is the stable signal.
        let error = Package::open(&[], LIMITS).unwrap_err();
        assert_eq!(error.kind, OpcErrorKind::EmptySource);
        assert_eq!(error.to_string(), "OPC source bytes are empty.");
        let as_string: String = error.into();
        assert_eq!(as_string, "OPC source bytes are empty.");
    }

    /// Rewrite every uncompressed-size field (local header and central
    /// directory) in a single-entry archive to `declared`.
    fn lie_about_sizes(bytes: &[u8], declared: u32) -> Vec<u8> {
        let mut out = bytes.to_vec();
        let local = find(&out, &[0x50, 0x4b, 0x03, 0x04], 0).unwrap();
        out[local + 22..local + 26].copy_from_slice(&declared.to_le_bytes());
        let central = find(&out, &[0x50, 0x4b, 0x01, 0x02], 0).unwrap();
        out[central + 24..central + 28].copy_from_slice(&declared.to_le_bytes());
        out
    }

    fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
        haystack[from..]
            .windows(needle.len())
            .position(|window| window == needle)
            .map(|index| index + from)
    }
}
