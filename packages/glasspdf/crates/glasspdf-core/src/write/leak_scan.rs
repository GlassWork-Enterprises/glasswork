//! The raw-byte half of redaction's leakage check: every PDF string in a
//! file, decoded, so a removed text can be counted wherever the file still
//! stores it as characters.
//!
//! A string is a literal `( … )` (escapes and nesting read) or a hex
//! `< … >` string; the strings of one `[ … ]` array are joined, so text a
//! `TJ` array splits for kerning reads whole. Strings are read outside
//! streams (dictionaries: `/Info`, annotation `/Contents`, outline titles)
//! and inside every stream that decodes: no filter or `/FlateDecode`, which
//! is what PDFium writes. XML metadata streams (XMP) are searched as UTF-8
//! text instead. Image, font-program and cross-reference streams are not
//! searched for text; any other stream that will not decode, or would
//! decode past the bounds below, is counted in `streams_not_decodable`, and
//! a caller must treat the search as incomplete.
//!
//! Every decoded stream is also kept as plain bytes, so text an application
//! stores outside any string token (private `/PieceInfo` data, a `/JS`
//! stream) can be counted too; page dictionaries' keys are read, so a page
//! entry the rebuild copies unchanged can be named; and image streams can be
//! keyed as the checks compare them ([`image_key`], [`image_keys`]).
//!
//! What this cannot see, by construction: text a font stores as glyph codes
//! rather than characters (a CID/Identity-H font, or a subset with a custom
//! encoding — every Word, LibreOffice and Chromium export measured
//! 2026-09-30). The redaction check therefore calibrates on the source: a
//! text counts as searchable only when the source's content streams hold at
//! least as many copies of it as the source's pages show.

use std::collections::{BTreeSet, HashSet};
use std::io::Read;

use flate2::read::ZlibDecoder;

/// Most bytes one stream may inflate to before the scan counts it as not
/// decodable rather than allocating further.
const MAX_INFLATED_STREAM_BYTES: u64 = 64 * 1024 * 1024;
/// Most bytes all streams together may inflate to; past it every further
/// stream counts as not decodable.
const MAX_INFLATED_TOTAL_BYTES: usize = 512 * 1024 * 1024;
/// Most bytes one image stream may inflate to while it is hashed (streamed,
/// never held) before it counts as not decodable.
const MAX_INFLATED_IMAGE_BYTES: u64 = 512 * 1024 * 1024;

/// The page dictionary entries a redaction's rebuild may carry: the page's
/// boxes, rotation and scale, its content, resources, annotations and
/// transparency group, and two scalars no viewer shows (`/StructParents`, an
/// index into a structure tree the rebuild drops; `/Tabs`, a tab order).
/// Measured 2026-09-30: every page of the SDK corpus and of the Word,
/// LibreOffice and Chromium exports carries only these. PDFium's page
/// import copies every other entry unchanged and its API cannot remove one,
/// and entries such as `/PieceInfo` (an application's private copy of the
/// page), `/Thumb` (a picture of the page), `/AA` (actions, JavaScript),
/// `/Metadata`, `/B` (article beads) and `/AF` (associated files) can hold
/// what the page showed before redaction.
pub(super) const PAGE_KEYS_KEPT: &[&str] = &[
    "Type",
    "Parent",
    "MediaBox",
    "CropBox",
    "BleedBox",
    "TrimBox",
    "ArtBox",
    "Rotate",
    "UserUnit",
    "Resources",
    "Contents",
    "Annots",
    "Group",
    "StructParents",
    "Tabs",
];

/// Where a string was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    /// Outside every stream: dictionaries such as `/Info` and annotations.
    File,
    /// A page content stream, a form XObject or an appearance stream.
    Content,
    /// A compressed object stream (`/Type /ObjStm`), which holds
    /// dictionaries.
    Objects,
}

/// A file's strings and metadata text, decoded, and what could not be.
pub(super) struct ByteScan {
    strings: Vec<(Place, Vec<u8>)>,
    /// XML metadata stream bodies, decoded.
    metadata: Vec<Vec<u8>>,
    /// Every decoded stream that is neither metadata nor skipped (content,
    /// form, appearance, private-data, script and object streams), as bytes.
    streams: Vec<Vec<u8>>,
    /// The file outside streams, as bytes.
    outside: Vec<u8>,
    /// Every key of every page dictionary (`/Type /Page`), outside streams
    /// and in object streams, without its `/`.
    page_keys: BTreeSet<String>,
    /// Streams whose strings were read (image, font and xref streams are
    /// not counted).
    pub(super) streams_searched: usize,
    /// Streams that could hold text but did not decode.
    pub(super) streams_not_decodable: usize,
}

impl ByteScan {
    pub(super) fn of(bytes: &[u8]) -> Self {
        let mut scan = Self {
            strings: Vec::new(),
            metadata: Vec::new(),
            streams: Vec::new(),
            outside: Vec::new(),
            page_keys: BTreeSet::new(),
            streams_searched: 0,
            streams_not_decodable: 0,
        };
        let mut outside = Vec::with_capacity(bytes.len().min(1 << 20));
        let mut inflated_total = 0usize;
        let mut cursor = 0;
        while let Some((dict, data, next)) = next_stream(bytes, cursor) {
            outside.extend_from_slice(&bytes[cursor..dict.end]);
            cursor = next;
            let dictionary = &bytes[dict];
            let kind = StreamKind::of(dictionary);
            if matches!(kind, StreamKind::Image | StreamKind::Skipped) {
                continue;
            }
            let body = match filter_of(dictionary) {
                Filter::None => Some(data.to_vec()),
                Filter::Flate => inflate(data, &mut inflated_total),
                Filter::Other => None,
            };
            let Some(body) = body else {
                scan.streams_not_decodable += 1;
                continue;
            };
            scan.streams_searched += 1;
            match kind {
                StreamKind::Metadata => scan.metadata.push(body),
                StreamKind::Objects => {
                    scan.strings
                        .extend(strings_of(&body).into_iter().map(|s| (Place::Objects, s)));
                    page_dictionary_keys(&body, &mut scan.page_keys);
                    scan.streams.push(body);
                }
                StreamKind::Content => {
                    scan.strings
                        .extend(strings_of(&body).into_iter().map(|s| (Place::Content, s)));
                    scan.streams.push(body);
                }
                StreamKind::Image | StreamKind::Skipped => {}
            }
        }
        outside.extend_from_slice(&bytes[cursor..]);
        scan.strings
            .extend(strings_of(&outside).into_iter().map(|s| (Place::File, s)));
        page_dictionary_keys(&outside, &mut scan.page_keys);
        scan.outside = outside;
        scan
    }

    /// Copies of `text` stored as plain bytes in the decoded streams (not
    /// metadata, which [`Self::count_everywhere`] reads): as Latin-1 (when
    /// every character fits), UTF-16BE and UTF-8, wherever they fall, in or
    /// out of a string token. What an application keeps as raw text in a
    /// private stream is counted here, and nowhere else.
    pub(super) fn count_plain(&self, text: &str) -> usize {
        let needles = encodings(text);
        self.streams
            .iter()
            .map(|stream| {
                needles
                    .iter()
                    .map(|needle| occurrences(stream, needle))
                    .sum::<usize>()
            })
            .sum()
    }

    /// The page dictionary keys outside [`PAGE_KEYS_KEPT`], as `/Name`,
    /// once each, sorted.
    pub(super) fn page_keys_not_kept(&self) -> Vec<String> {
        self.page_keys
            .iter()
            .filter(|key| !PAGE_KEYS_KEPT.contains(&key.as_str()))
            .map(|key| format!("/{key}"))
            .collect()
    }

    /// Copies of `text` in strings found in `places`: per string, the
    /// larger of its count as written and its count with whitespace
    /// removed (text a `TJ` array spaces by positioning), each as Latin-1
    /// (when every character fits), UTF-16BE and UTF-8.
    pub(super) fn count_in(&self, text: &str, places: &[Place]) -> usize {
        let forms = [encodings(text), encodings(&squeeze(text))];
        self.strings
            .iter()
            .filter(|(place, _)| places.contains(place))
            .map(|(_, string)| {
                forms
                    .iter()
                    .map(|needles| needles.iter().map(|n| occurrences(string, n)).sum())
                    .max()
                    .unwrap_or(0)
            })
            .sum()
    }

    /// Every copy of `text` the file stores as characters: in any string,
    /// and in XML metadata as UTF-8.
    pub(super) fn count_everywhere(&self, text: &str) -> usize {
        let in_strings = self.count_in(text, &[Place::File, Place::Content, Place::Objects]);
        let utf8 = text.as_bytes();
        let in_metadata: usize = self
            .metadata
            .iter()
            .map(|body| occurrences(body, utf8))
            .sum();
        in_strings + in_metadata
    }

    /// Whether the name `name` (with its `/`) occurs as a whole name
    /// outside streams, in an object stream or in a decoded content
    /// stream.
    pub(super) fn has_name(&self, name: &[u8]) -> bool {
        std::iter::once(&self.outside)
            .chain(&self.streams)
            .any(|chunk| {
                find_all(chunk, name).any(|at| {
                    chunk
                        .get(at + name.len())
                        .is_none_or(|byte| is_delimiter(*byte))
                })
            })
    }
}

/// How the scan treats a stream, from its dictionary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamKind {
    Content,
    Objects,
    Metadata,
    /// An image XObject: no text to read; [`image_keys`] keys it.
    Image,
    /// Font programs and cross-reference streams: no text to read.
    Skipped,
}

impl StreamKind {
    fn of(dictionary: &[u8]) -> Self {
        let has = |name: &[u8]| {
            find_all(dictionary, name).any(|at| {
                dictionary
                    .get(at + name.len())
                    .is_none_or(|byte| is_delimiter(*byte))
            })
        };
        let named = |key: &[u8], value: &[u8]| {
            find_all(dictionary, key).any(|at| {
                let rest = trim_start(&dictionary[at + key.len()..]);
                rest.starts_with(value)
                    && rest.get(value.len()).is_none_or(|byte| is_delimiter(*byte))
            })
        };
        if named(b"/Subtype", b"/Image") {
            Self::Image
        } else if named(b"/Type", b"/XRef")
            || has(b"/Length1")
            || has(b"/Length2")
            || has(b"/Length3")
            || named(b"/Subtype", b"/Type1C")
            || named(b"/Subtype", b"/CIDFontType0C")
            || named(b"/Subtype", b"/OpenType")
        {
            Self::Skipped
        } else if named(b"/Type", b"/Metadata") {
            Self::Metadata
        } else if named(b"/Type", b"/ObjStm") {
            Self::Objects
        } else {
            Self::Content
        }
    }
}

enum Filter {
    None,
    Flate,
    Other,
}

/// A stream's filter: none, `/FlateDecode` alone (as a name or a
/// one-element array), or anything else.
fn filter_of(dictionary: &[u8]) -> Filter {
    let Some(at) = find_all(dictionary, b"/Filter").next() else {
        return Filter::None;
    };
    let rest = trim_start(&dictionary[at + b"/Filter".len()..]);
    let (rest, array) = match rest.strip_prefix(b"[") {
        Some(inner) => (trim_start(inner), true),
        None => (rest, false),
    };
    let Some(after) = rest.strip_prefix(b"/FlateDecode") else {
        return Filter::Other;
    };
    if array && !trim_start(after).starts_with(b"]") {
        return Filter::Other;
    }
    Filter::Flate
}

fn inflate(data: &[u8], total: &mut usize) -> Option<Vec<u8>> {
    if *total > MAX_INFLATED_TOTAL_BYTES {
        return None;
    }
    let mut body = Vec::new();
    let read = ZlibDecoder::new(data)
        .take(MAX_INFLATED_STREAM_BYTES + 1)
        .read_to_end(&mut body);
    *total += body.len();
    (read.is_ok() && body.len() as u64 <= MAX_INFLATED_STREAM_BYTES).then_some(body)
}

/// SHA-256 of an image stream's data as the redaction checks compare it:
/// inflated when `/FlateDecode` is its only filter (`flate`), else as
/// stored. PDFium's writer Flate-encodes a stream stored unfiltered and keeps
/// every filtered one as it was, so an image keeps its key across a save
/// either way. `None` when a Flate stream does not inflate, or would inflate
/// past [`MAX_INFLATED_IMAGE_BYTES`]; the data is hashed as it inflates,
/// never held.
pub(super) fn image_key(stored: &[u8], flate: bool) -> Option<[u8; 32]> {
    use sha2::Digest as _;
    if !flate {
        return Some(sha2::Sha256::digest(stored).into());
    }
    let mut hasher = sha2::Sha256::new();
    let mut inflated = ZlibDecoder::new(stored).take(MAX_INFLATED_IMAGE_BYTES + 1);
    let copied = std::io::copy(&mut inflated, &mut hasher).ok()?;
    (copied <= MAX_INFLATED_IMAGE_BYTES).then(|| hasher.finalize().into())
}

/// Every image stream a file stores, keyed by [`image_key`], wherever it
/// sits (drawn or not, reachable or not), and how many image streams did
/// not decode, so a removed image could hide among them. A stream stored
/// as is is keyed with and without the line end before `endstream`.
pub(super) struct ImageKeys {
    pub(super) keys: HashSet<[u8; 32]>,
    pub(super) not_decodable: usize,
}

pub(super) fn image_keys(bytes: &[u8]) -> ImageKeys {
    let mut found = ImageKeys {
        keys: HashSet::new(),
        not_decodable: 0,
    };
    let mut cursor = 0;
    while let Some((dict, data, next)) = next_stream(bytes, cursor) {
        cursor = next;
        let dictionary = &bytes[dict];
        if StreamKind::of(dictionary) != StreamKind::Image {
            continue;
        }
        match filter_of(dictionary) {
            Filter::Flate => match image_key(data, true) {
                Some(key) => {
                    found.keys.insert(key);
                }
                None => found.not_decodable += 1,
            },
            Filter::None | Filter::Other => {
                let trimmed = data
                    .strip_suffix(b"\r\n")
                    .or_else(|| data.strip_suffix(b"\n"))
                    .or_else(|| data.strip_suffix(b"\r"))
                    .unwrap_or(data);
                for stored in [data, trimmed] {
                    found.keys.extend(image_key(stored, false));
                }
            }
        }
    }
    found
}

/// Adds the keys (without `/`) of every page dictionary (`/Type /Page`) in
/// `bytes`, which holds objects outside streams: a file with its stream
/// data cut out, or an object stream's body. Strings and comments are
/// skipped whole; a reference (`12 0 R`) is one value; `#xx` in a name is
/// decoded. Nesting is tracked on an explicit stack, so no input recurses.
fn page_dictionary_keys(bytes: &[u8], keys: &mut BTreeSet<String>) {
    enum Frame {
        Array,
        Dict {
            keys: Vec<String>,
            want_key: bool,
            last_key: Option<String>,
            is_page: bool,
        },
    }
    // A value is complete: the dictionary around it wants a key next.
    fn value_done(stack: &mut [Frame]) {
        if let Some(Frame::Dict { want_key, .. }) = stack.last_mut() {
            *want_key = true;
        }
    }
    let mut stack: Vec<Frame> = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        match byte {
            b'%' => {
                while at < bytes.len() && bytes[at] != b'\n' && bytes[at] != b'\r' {
                    at += 1;
                }
                continue;
            }
            b'(' | b'<' if !(byte == b'<' && bytes.get(at + 1) == Some(&b'<')) => {
                at = if byte == b'(' {
                    literal(bytes, at + 1).1
                } else {
                    hex(bytes, at + 1).1
                };
                // A string in key position is malformed: skipped, as a
                // reference's tail is.
                if let Some(Frame::Dict {
                    want_key: false, ..
                }) = stack.last()
                {
                    value_done(&mut stack);
                }
                continue;
            }
            b'<' => {
                stack.push(Frame::Dict {
                    keys: Vec::new(),
                    want_key: true,
                    last_key: None,
                    is_page: false,
                });
                at += 2;
                continue;
            }
            b'>' if bytes.get(at + 1) == Some(&b'>') => {
                if let Some(Frame::Dict { .. }) = stack.last() {
                    if let Some(Frame::Dict {
                        keys: dict_keys,
                        is_page: true,
                        ..
                    }) = stack.pop()
                    {
                        keys.extend(dict_keys);
                    }
                    value_done(&mut stack);
                }
                at += 2;
                continue;
            }
            b'[' => stack.push(Frame::Array),
            b']' => {
                if let Some(Frame::Array) = stack.last() {
                    stack.pop();
                    value_done(&mut stack);
                }
            }
            b'/' => {
                let start = at + 1;
                at = start;
                while at < bytes.len() && !is_delimiter(bytes[at]) {
                    at += 1;
                }
                let name = decode_name(&bytes[start..at]);
                if let Some(Frame::Dict {
                    keys: dict_keys,
                    want_key,
                    last_key,
                    is_page,
                }) = stack.last_mut()
                {
                    if *want_key {
                        dict_keys.push(name.clone());
                        *last_key = Some(name);
                        *want_key = false;
                    } else {
                        if last_key.as_deref() == Some("Type") && name == "Page" {
                            *is_page = true;
                        }
                        *want_key = true;
                    }
                }
                continue;
            }
            _ if byte.is_ascii_whitespace() || b">){}".contains(&byte) => {}
            _ => {
                // A number or keyword: a value, or (in key position) the
                // tail of a reference, `0 R`, which is skipped.
                while at < bytes.len() && !is_delimiter(bytes[at]) {
                    at += 1;
                }
                if let Some(Frame::Dict {
                    want_key: false, ..
                }) = stack.last()
                {
                    value_done(&mut stack);
                }
                continue;
            }
        }
        at += 1;
    }
}

/// A name's characters with `#xx` escapes decoded, lossily as UTF-8.
fn decode_name(raw: &[u8]) -> String {
    let mut out = Vec::with_capacity(raw.len());
    let mut at = 0;
    while at < raw.len() {
        let digits = raw.get(at + 1..at + 3).filter(|_| raw[at] == b'#');
        match digits.and_then(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()) {
            Some(value) => {
                out.push(value);
                at += 3;
            }
            None => {
                out.push(raw[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The next stream at or after `from`: its dictionary's byte range (from
/// the object header, `N G obj`, or `from`), its raw data up to
/// `endstream`, and the offset past `endstream`.
fn next_stream(bytes: &[u8], from: usize) -> Option<(std::ops::Range<usize>, &[u8], usize)> {
    let mut search = from;
    loop {
        let at = search + find_all(&bytes[search..], b"stream").next()?;
        search = at + b"stream".len();
        // `endstream` contains `stream`; a keyword must follow `>>`.
        if !trim_end(&bytes[from..at]).ends_with(b">>") {
            continue;
        }
        let mut data = at + b"stream".len();
        if bytes.get(data) == Some(&b'\r') {
            data += 1;
        }
        if bytes.get(data) == Some(&b'\n') {
            data += 1;
        }
        let end = data + find_all(&bytes[data..], b"endstream").next()?;
        let start = rfind(&bytes[from..at], b"obj")
            .map(|found| from + found)
            .unwrap_or(from);
        return Some((start..at, &bytes[data..end], end + b"endstream".len()));
    }
}

/// Every string token in `bytes`, decoded; the strings of one array are
/// joined into one.
pub(super) fn strings_of(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut strings = Vec::new();
    let mut array: Option<Vec<u8>> = None;
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'%' => {
                while at < bytes.len() && bytes[at] != b'\n' && bytes[at] != b'\r' {
                    at += 1;
                }
            }
            b'(' => {
                let (string, next) = literal(bytes, at + 1);
                at = next;
                match array.as_mut() {
                    Some(joined) => joined.extend(string),
                    None => strings.push(string),
                }
                continue;
            }
            b'<' if bytes.get(at + 1) == Some(&b'<') => at += 1,
            b'<' => {
                let (string, next) = hex(bytes, at + 1);
                at = next;
                match array.as_mut() {
                    Some(joined) => joined.extend(string),
                    None => strings.push(string),
                }
                continue;
            }
            b'[' => {
                if let Some(joined) = array.replace(Vec::new()) {
                    strings.push(joined);
                }
            }
            b']' => {
                if let Some(joined) = array.take() {
                    strings.push(joined);
                }
            }
            _ => {}
        }
        at += 1;
    }
    if let Some(joined) = array {
        strings.push(joined);
    }
    strings.retain(|string| !string.is_empty());
    strings
}

/// A literal string's bytes from just after its `(`, and the offset past
/// its closing `)` (or the end).
fn literal(bytes: &[u8], mut at: usize) -> (Vec<u8>, usize) {
    let mut out = Vec::new();
    let mut depth = 1;
    while at < bytes.len() {
        let byte = bytes[at];
        at += 1;
        match byte {
            b'\\' => {
                let Some(&escaped) = bytes.get(at) else {
                    break;
                };
                at += 1;
                match escaped {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0C),
                    b'0'..=b'7' => {
                        let mut value = u32::from(escaped - b'0');
                        for _ in 0..2 {
                            match bytes.get(at) {
                                Some(digit @ b'0'..=b'7') => {
                                    value = value * 8 + u32::from(digit - b'0');
                                    at += 1;
                                }
                                _ => break,
                            }
                        }
                        out.push(value as u8);
                    }
                    // A backslash before a line end continues the line.
                    b'\r' => {
                        if bytes.get(at) == Some(&b'\n') {
                            at += 1;
                        }
                    }
                    b'\n' => {}
                    other => out.push(other),
                }
            }
            b'(' => {
                depth += 1;
                out.push(byte);
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                out.push(byte);
            }
            _ => out.push(byte),
        }
    }
    (out, at)
}

/// A hex string's bytes from just after its `<`, and the offset past its
/// `>`. Whitespace is skipped; an odd final digit is padded with 0.
fn hex(bytes: &[u8], mut at: usize) -> (Vec<u8>, usize) {
    let mut out = Vec::new();
    let mut high: Option<u8> = None;
    while at < bytes.len() {
        let byte = bytes[at];
        at += 1;
        let digit = match byte {
            b'>' => break,
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => continue,
        };
        match high.take() {
            Some(value) => out.push(value << 4 | digit),
            None => high = Some(digit),
        }
    }
    if let Some(value) = high {
        out.push(value << 4);
    }
    (out, at)
}

/// `text` as the byte strings a PDF might store it as: Latin-1 when every
/// character fits, UTF-16BE, and UTF-8 when it differs from Latin-1.
fn encodings(text: &str) -> Vec<Vec<u8>> {
    let mut forms = Vec::new();
    let latin1: Option<Vec<u8>> = text
        .chars()
        .map(|ch| u8::try_from(u32::from(ch)).ok())
        .collect();
    if let Some(latin1) = &latin1 {
        forms.push(latin1.clone());
    }
    forms.push(text.encode_utf16().flat_map(u16::to_be_bytes).collect());
    if latin1.as_deref() != Some(text.as_bytes()) {
        forms.push(text.as_bytes().to_vec());
    }
    forms.retain(|form| !form.is_empty());
    forms
}

fn squeeze(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_whitespace()).collect()
}

pub(super) fn occurrences(haystack: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() || haystack.len() < needle.len() {
        return 0;
    }
    find_all(haystack, needle).count()
}

fn find_all<'a>(haystack: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    haystack
        .windows(needle.len().max(1))
        .enumerate()
        .filter_map(move |(at, window)| (window == needle).then_some(at))
}

fn rfind(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

fn trim_start(bytes: &[u8]) -> &[u8] {
    let skip = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_whitespace())
        .count();
    &bytes[skip..]
}

fn trim_end(bytes: &[u8]) -> &[u8] {
    let keep = bytes.len()
        - bytes
            .iter()
            .rev()
            .take_while(|byte| byte.is_ascii_whitespace())
            .count();
    &bytes[..keep]
}

fn is_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace() || b"/<>[]()%{}".contains(&byte)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flate(bytes: &[u8]) -> Vec<u8> {
        use flate2::{write::ZlibEncoder, Compression};
        use std::io::Write;
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn object(number: u32, dictionary: &str, body: &[u8]) -> Vec<u8> {
        let mut out = format!("{number} 0 obj\n{dictionary}\nstream\n").into_bytes();
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendstream\nendobj\n");
        out
    }

    /// Literal escapes, octal, nesting and hex strings decode; a `TJ`
    /// array's pieces join, so kerning cannot split a word out of reach.
    #[test]
    fn strings_decode_escapes_hex_and_join_arrays() {
        let strings = strings_of(
            b"BT (Top \\(sec\\) \\122ET) Tj [(Hel) -20 (lo) 5 <576F726C64>] TJ <4 1 4> Tj ET % (x)\n",
        );
        assert_eq!(
            strings,
            vec![
                b"Top (sec) RET".to_vec(),
                b"HelloWorld".to_vec(),
                vec![0x41, 0x40]
            ]
        );
        assert_eq!(strings_of(b"<< /A (a(b)c) >>"), vec![b"a(b)c".to_vec()]);
    }

    /// A string is counted wherever the file keeps it: in a dictionary,
    /// in a Flate content stream as hex (how PDFium writes text), as
    /// UTF-16BE, and in XMP as UTF-8; image streams and binary fonts are
    /// never read for text, and a stream with another filter is counted as
    /// not decodable.
    #[test]
    fn counts_follow_every_encoding_and_skip_images_and_fonts() {
        let mut file = b"%PDF-1.7\n1 0 obj\n<< /Title (Secret Plan) /Subject <FEFF00530065006300720065007400200050006C0061006E> >>\nendobj\n".to_vec();
        file.extend(object(
            2,
            "<< /Filter /FlateDecode /Length 0 >>",
            &flate(b"BT [<536563726574> -250 (Plan)] TJ ET"),
        ));
        file.extend(object(
            3,
            "<< /Type /Metadata /Subtype /XML >>",
            b"<dc:title>Secret Plan</dc:title>",
        ));
        file.extend(object(
            4,
            "<< /Type /XObject /Subtype /Image >>",
            b"(Secret Plan)",
        ));
        file.extend(object(5, "<< /Length1 20 >>", b"(Secret Plan)"));
        file.extend(object(6, "<< /Filter /LZWDecode >>", b"garbage"));
        let scan = ByteScan::of(&file);
        assert_eq!(scan.count_in("Secret Plan", &[Place::File]), 2);
        assert_eq!(scan.count_in("Secret Plan", &[Place::Content]), 1);
        assert_eq!(scan.count_everywhere("Secret Plan"), 4);
        assert_eq!(scan.streams_searched, 2);
        assert_eq!(scan.streams_not_decodable, 1);
        assert!(scan.has_name(b"/Title") && scan.has_name(b"/Metadata"));
        assert!(!scan.has_name(b"/Tit"));
        assert_eq!(scan.count_everywhere("Absent"), 0);
    }

    /// Page dictionary keys are read at the top level of each `/Type /Page`
    /// dictionary only: nested dictionaries, references, a string holding
    /// `>>`, compact `/Type/Page`, `#xx` escapes and object streams are
    /// handled, and `/Pages` is no page.
    #[test]
    fn page_keys_are_the_top_level_keys_of_page_dictionaries() {
        let mut file =
            b"%PDF-1.7\n1 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 /Extra 1 >>\nendobj\n\
3 0 obj\n<< /Type /Page /Parent 1 0 R /Resources << /Font << /F1 9 0 R >> >> /Contents 4 0 R \
/Annots [5 0 R] /Piece#49nfo << /App << /Private 6 0 R >> >> /Title (a >> b) >>\nendobj\n"
                .to_vec();
        file.extend(object(
            7,
            "<< /Type /ObjStm /N 1 /First 4 /Filter /FlateDecode >>",
            &flate(b"8 0 <</Type/Page/Thumb 10 0 R/MediaBox[0 0 1 1]>>"),
        ));
        let scan = ByteScan::of(&file);
        assert_eq!(
            scan.page_keys_not_kept(),
            ["/PieceInfo", "/Thumb", "/Title"]
        );
    }

    /// An image stored unfiltered and the same image Flate-encoded (how
    /// PDFium saves it) share one key, with or without the line end before
    /// `endstream`; a Flate image that will not inflate is counted, and a
    /// stream that is no image is not keyed.
    #[test]
    fn an_image_keeps_its_key_across_flate_encoding() {
        let data = b"GlassProbeImage!GlassProbeImage!";
        let key = image_key(data, false).unwrap();
        assert_eq!(image_key(&flate(data), true), Some(key));
        let raw = object(1, "<< /Type /XObject /Subtype /Image /Length 32 >>", data);
        let flated = object(
            2,
            "<< /Subtype /Image /Filter /FlateDecode >>",
            &flate(data),
        );
        assert!(image_keys(&raw).keys.contains(&key));
        assert!(image_keys(&flated).keys.contains(&key));
        let broken = object(3, "<< /Subtype /Image /Filter /FlateDecode >>", b"not zlib");
        assert_eq!(image_keys(&broken).not_decodable, 1);
        assert!(image_keys(&object(4, "<< /Length 32 >>", data))
            .keys
            .is_empty());
    }

    /// A Flate stream that will not inflate is not decodable, never
    /// silently skipped.
    #[test]
    fn a_stream_that_does_not_inflate_is_not_decodable() {
        let file = object(1, "<< /Filter [/FlateDecode] >>", b"not zlib");
        let scan = ByteScan::of(&file);
        assert_eq!((scan.streams_searched, scan.streams_not_decodable), (0, 1));
        let chained = object(1, "<< /Filter [/FlateDecode /DCTDecode] >>", b"x");
        assert_eq!(ByteScan::of(&chained).streams_not_decodable, 1);
    }
}
