//! Document text for file search: the module's extractors, kept line by
//! line with the place each line came from. It never runs OCR and never
//! starts another program: a PDF is read through its text layer only.

use super::parse::visit_pdf_text_layers;
use super::{docx_xml_parts, office_xml_to_text, read_pptx_slides, read_workbook_sheets};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

/// The most document text kept between searches.
const CACHE_LIMIT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SearchableFormat {
    Word,
    Excel,
    PowerPoint,
    Pdf,
}

impl SearchableFormat {
    pub(crate) fn of(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?;
        [
            ("docx", Self::Word),
            ("xlsx", Self::Excel),
            ("xlsm", Self::Excel),
            ("pptx", Self::PowerPoint),
            ("pdf", Self::Pdf),
        ]
        .into_iter()
        .find_map(|(known, format)| extension.eq_ignore_ascii_case(known).then_some(format))
    }
}

/// Where a line of a document is. Numbers start at 1, as people count.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum TextLocation {
    Page(usize),
    Slide(usize),
    SheetRow {
        sheet: Arc<str>,
        row: usize,
    },
    /// `part` is `None` for the body and names a header, footer, note or
    /// comment part otherwise. Paragraphs count within their part.
    Paragraph {
        part: Option<Arc<str>>,
        number: usize,
    },
}

impl std::fmt::Display for TextLocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Page(page) => write!(f, "page {page}"),
            Self::Slide(slide) => write!(f, "slide {slide}"),
            Self::SheetRow { sheet, row } => write!(f, "sheet {sheet}, row {row}"),
            Self::Paragraph { part: None, number } => write!(f, "paragraph {number}"),
            Self::Paragraph {
                part: Some(part),
                number,
            } => write!(f, "{part}, paragraph {number}"),
        }
    }
}

pub(crate) struct LocatedLine {
    pub(crate) location: TextLocation,
    pub(crate) text: String,
}

/// Deliberately not `Debug`: document text stays out of logs.
pub(crate) struct SearchableText {
    pub(crate) lines: Vec<LocatedLine>,
    /// The parts of the file this text leaves out, in words.
    pub(crate) gaps: Vec<String>,
    /// Whether a line break is only where the page wrapped, so a phrase can
    /// run on into the next line.
    pub(crate) lines_wrap: bool,
}

impl SearchableText {
    fn size(&self) -> usize {
        self.lines
            .iter()
            .map(|line| line.text.capacity() + std::mem::size_of::<LocatedLine>())
            .sum::<usize>()
            + std::mem::size_of::<Self>()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SearchTextError {
    /// A PDF of page images: only OCR could read it.
    NoTextLayer,
    /// Damaged, password-protected, or refused by its extractor.
    Unreadable,
    Stopped,
}

fn cache() -> &'static Mutex<TextCache> {
    static CACHE: OnceLock<Mutex<TextCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(TextCache::new(CACHE_LIMIT_BYTES)))
}

#[cfg(test)]
pub(crate) fn is_cached_for_search(path: &Path) -> bool {
    cache().lock().entries.contains_key(path)
}

/// A document's text, from the cache when the file has not changed. The
/// caller must have checked that it may read `path`.
pub(crate) fn searchable_text(
    path: &Path,
    format: SearchableFormat,
    metadata: &std::fs::Metadata,
    run_stop: Option<&Arc<AtomicBool>>,
) -> Result<Arc<SearchableText>, SearchTextError> {
    let cache = cache();
    let version = FileVersion::of(metadata);
    if let Some(cached) = version.and_then(|version| cache.lock().get(path, version)) {
        return cached.ok_or(SearchTextError::NoTextLayer);
    }
    let text = match extract(path, format, run_stop) {
        Ok(text) => Some(Arc::new(text)),
        Err(SearchTextError::NoTextLayer) => None,
        Err(error) => return Err(error),
    };
    // A file saved while it was being read is not cached under either version.
    let unchanged = version.filter(|version| {
        std::fs::metadata(path)
            .ok()
            .and_then(|now| FileVersion::of(&now))
            == Some(*version)
    });
    if let Some(version) = unchanged {
        cache.lock().insert(path, version, text.clone());
    }
    text.ok_or(SearchTextError::NoTextLayer)
}

fn extract(
    path: &Path,
    format: SearchableFormat,
    run_stop: Option<&Arc<AtomicBool>>,
) -> Result<SearchableText, SearchTextError> {
    let stopped = || run_stop.is_some_and(|flag| flag.load(Ordering::Relaxed));
    let result = match format {
        SearchableFormat::Word => word_text(path, &stopped),
        SearchableFormat::Excel => excel_text(path, &stopped),
        SearchableFormat::PowerPoint => powerpoint_text(path, &stopped),
        SearchableFormat::Pdf => pdf_text(path, run_stop),
    };
    if stopped() {
        return Err(SearchTextError::Stopped);
    }
    result
}

fn unreadable(_: String) -> SearchTextError {
    SearchTextError::Unreadable
}

fn pdf_text(
    path: &Path,
    run_stop: Option<&Arc<AtomicBool>>,
) -> Result<SearchableText, SearchTextError> {
    let document = crate::glass_pdf::open_file(path).map_err(|_| SearchTextError::Unreadable)?;
    let mut lines = Vec::new();
    let mut pages_without_text = 0usize;
    let hooks = crate::glass_pdf::hooks_for(run_stop);
    visit_pdf_text_layers(&document, hooks.as_ref(), |page, layer| {
        let before = lines.len();
        lines.extend(
            layer
                .text
                .split(['\r', '\n'])
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| LocatedLine {
                    location: TextLocation::Page(page),
                    text: line.to_string(),
                }),
        );
        pages_without_text += usize::from(lines.len() == before);
    })
    .map_err(unreadable)?;
    if lines.is_empty() {
        return Err(SearchTextError::NoTextLayer);
    }
    let gaps = (pages_without_text > 0)
        .then(|| {
            format!(
                "{pages_without_text} of {} pages have no text layer",
                document.page_count()
            )
        })
        .into_iter()
        .collect();
    Ok(SearchableText {
        lines,
        gaps,
        lines_wrap: true,
    })
}

fn powerpoint_text(
    path: &Path,
    stopped: &dyn Fn() -> bool,
) -> Result<SearchableText, SearchTextError> {
    let slides = read_pptx_slides(&path.to_string_lossy(), stopped).map_err(unreadable)?;
    let lines = slides
        .iter()
        .flat_map(|(slide, text)| {
            text.lines().map(|line| LocatedLine {
                location: TextLocation::Slide(*slide),
                text: line.to_string(),
            })
        })
        .collect();
    Ok(SearchableText {
        lines,
        gaps: Vec::new(),
        lines_wrap: false,
    })
}

fn excel_text(path: &Path, stopped: &dyn Fn() -> bool) -> Result<SearchableText, SearchTextError> {
    let sheets = read_workbook_sheets(&path.to_string_lossy(), stopped).map_err(unreadable)?;
    let mut lines = Vec::new();
    let mut gaps = Vec::new();
    for sheet in sheets {
        let name: Arc<str> = sheet.name.into();
        match sheet.rows {
            Ok(rows) => {
                if sheet.rows_read < sheet.rows_total {
                    gaps.push(format!(
                        "sheet {name}: first {} of {} rows",
                        sheet.rows_read, sheet.rows_total
                    ));
                }
                lines.extend(rows.into_iter().map(|(row, text)| LocatedLine {
                    location: TextLocation::SheetRow {
                        sheet: name.clone(),
                        row,
                    },
                    text,
                }));
            }
            Err(_) => gaps.push(format!("sheet {name} could not be read")),
        }
    }
    Ok(SearchableText {
        lines,
        gaps,
        lines_wrap: false,
    })
}

fn word_text(path: &Path, stopped: &dyn Fn() -> bool) -> Result<SearchableText, SearchTextError> {
    let mut lines = Vec::new();
    for (name, xml) in docx_xml_parts(&path.to_string_lossy(), stopped).map_err(unreadable)? {
        let part: Option<Arc<str>> = (name != "word/document.xml").then(|| {
            Path::new(&name)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or(&name)
                .into()
        });
        lines.extend(
            docx_paragraph_lines(&xml)
                .into_iter()
                .map(|(number, text)| LocatedLine {
                    location: TextLocation::Paragraph {
                        part: part.clone(),
                        number,
                    },
                    text,
                }),
        );
    }
    Ok(SearchableText {
        lines,
        gaps: Vec::new(),
        lines_wrap: false,
    })
}

/// Marks where a paragraph's text starts while the XML goes through
/// [`office_xml_to_text`]. XML 1.0 forbids both characters, so no document
/// can hold them.
const MARK_START: char = '\u{1}';
const MARK_END: char = '\u{2}';

/// One XML part's text lines with their paragraph numbers. Numbers follow
/// GlassDocx: closing order, counting both copies of a text box Word saved
/// twice. The `mc:Fallback` copy is counted but not returned.
fn docx_paragraph_lines(xml: &str) -> Vec<(usize, String)> {
    static TAGS: OnceLock<regex::Regex> = OnceLock::new();
    let tags = TAGS.get_or_init(|| {
        regex::Regex::new(r"<w:p(?:\s[^>]*)?/?>|</w:p>|<mc:Fallback(?:\s[^>]*)?>|</mc:Fallback>")
            .expect("static pattern")
    });
    let mut marked = String::with_capacity(xml.len() + xml.len() / 8);
    // Per paragraph in opening order: its number once closed, and whether
    // it is a fallback copy.
    let mut paragraphs: Vec<(usize, bool)> = Vec::new();
    let mut open = Vec::new();
    let mut closed = 0usize;
    let mut fallback_depth = 0usize;
    let mut copied = 0usize;
    for tag in tags.find_iter(xml) {
        marked.push_str(&xml[copied..tag.end()]);
        copied = tag.end();
        match tag.as_str() {
            "</w:p>" => {
                closed += 1;
                if let Some(index) = open.pop() {
                    let paragraph: &mut (usize, bool) = &mut paragraphs[index];
                    paragraph.0 = closed;
                }
            }
            "</mc:Fallback>" => fallback_depth = fallback_depth.saturating_sub(1),
            opening if opening.starts_with("<mc:") => {
                fallback_depth += usize::from(!opening.ends_with("/>"));
            }
            opening if opening.ends_with("/>") => closed += 1,
            _ => {
                marked.push(MARK_START);
                marked.push_str(&paragraphs.len().to_string());
                marked.push(MARK_END);
                open.push(paragraphs.len());
                paragraphs.push((0, fallback_depth > 0));
            }
        }
    }
    marked.push_str(&xml[copied..]);

    let mut lines = Vec::new();
    let mut current = None;
    for line in office_xml_to_text(&marked).lines() {
        let mut text = String::with_capacity(line.len());
        for (index, piece) in line.split(MARK_START).enumerate() {
            match piece.split_once(MARK_END) {
                Some((paragraph, rest)) if index > 0 => {
                    current = paragraph
                        .parse::<usize>()
                        .ok()
                        .and_then(|paragraph| paragraphs.get(paragraph).copied());
                    text.push_str(rest);
                }
                _ => text.push_str(piece),
            }
        }
        let text = text.trim();
        if let (Some((number, false)), false) = (current, text.is_empty()) {
            lines.push((number, text.to_string()));
        }
    }
    lines
}

/// A file as last seen. Either value changing means the text is stale.
#[derive(Clone, Copy, PartialEq, Eq)]
struct FileVersion {
    size: u64,
    modified: SystemTime,
}

impl FileVersion {
    /// `None` on a filesystem without modified times: nothing is cached.
    fn of(metadata: &std::fs::Metadata) -> Option<Self> {
        Some(Self {
            size: metadata.len(),
            modified: metadata.modified().ok()?,
        })
    }
}

/// `None` for a PDF known to have no text layer.
type CachedText = Option<Arc<SearchableText>>;

struct CacheEntry {
    version: FileVersion,
    text: CachedText,
    size: usize,
    last_used: u64,
}

/// Extracted text in this process's memory only, least recently used out
/// first. Nothing is written to disk or logged.
struct TextCache {
    entries: HashMap<PathBuf, CacheEntry>,
    size: usize,
    limit: usize,
    clock: u64,
}

impl TextCache {
    fn new(limit: usize) -> Self {
        Self {
            entries: HashMap::new(),
            size: 0,
            limit,
            clock: 0,
        }
    }

    fn get(&mut self, path: &Path, version: FileVersion) -> Option<CachedText> {
        self.clock += 1;
        let entry = self.entries.get_mut(path)?;
        if entry.version != version {
            self.remove(path);
            return None;
        }
        entry.last_used = self.clock;
        Some(entry.text.clone())
    }

    fn insert(&mut self, path: &Path, version: FileVersion, text: CachedText) {
        self.remove(path);
        let size = path.as_os_str().len()
            + std::mem::size_of::<CacheEntry>()
            + text.as_ref().map_or(0, |text| text.size());
        if size > self.limit {
            return;
        }
        while self.size + size > self.limit {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(path, _)| path.clone())
            else {
                break;
            };
            self.remove(&oldest);
        }
        self.clock += 1;
        self.size += size;
        self.entries.insert(
            path.to_path_buf(),
            CacheEntry {
                version,
                text,
                size,
                last_used: self.clock,
            },
        );
    }

    fn remove(&mut self, path: &Path) {
        if let Some(entry) = self.entries.remove(path) {
            self.size -= entry.size;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_drops_the_least_recently_used_text_at_its_limit() {
        let version = FileVersion {
            size: 1,
            modified: SystemTime::UNIX_EPOCH,
        };
        let text = |length: usize| {
            Some(Arc::new(SearchableText {
                lines: vec![LocatedLine {
                    location: TextLocation::Page(1),
                    text: "x".repeat(length),
                }],
                gaps: Vec::new(),
                lines_wrap: false,
            }))
        };
        let mut cache = TextCache::new(3_000);
        cache.insert(Path::new("a"), version, text(1_000));
        cache.insert(Path::new("b"), version, text(1_000));
        assert!(cache.get(Path::new("a"), version).is_some());
        cache.insert(Path::new("c"), version, text(1_000));
        assert!(cache.get(Path::new("b"), version).is_none(), "b was oldest");
        assert!(cache.get(Path::new("a"), version).is_some());
        assert!(cache.get(Path::new("c"), version).is_some());

        cache.insert(Path::new("huge"), version, text(4_000));
        assert!(cache.get(Path::new("huge"), version).is_none());
        assert!(cache.size <= cache.limit);
        cache.remove(Path::new("a"));
        cache.remove(Path::new("c"));
        assert_eq!(cache.size, 0);
    }
}
