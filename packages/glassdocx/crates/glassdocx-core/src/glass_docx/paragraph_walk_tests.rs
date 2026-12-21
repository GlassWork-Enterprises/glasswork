//! The paragraph-walk lock. Operations, the reader, the review index and the
//! review resolver all address a paragraph by its ordinal within a part:
//! each explicit `w:p` takes the next ordinal when it closes. This lock checks
//! on every `.docx`/`.docm` in the corpus that the four walks give each
//! paragraph the same number. Native Word saves count too: they carry text
//! boxes, `mc:AlternateContent`, tables and tracked rows.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use quick_xml::events::Event;
use quick_xml::Reader;

use super::revisions::{self, Selector};
use super::*;

/// The author of the empty insertions that mark paragraphs for the review
/// walks.
const WALK_LOCK: &str = "walk-lock";

/// Every `.docx`/`.docm` under `fixtures/docx`, subdirectories included.
fn corpus() -> Vec<PathBuf> {
    fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, files);
            } else if matches!(
                path.extension().and_then(|extension| extension.to_str()),
                Some("docx" | "docm")
            ) {
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/docx"),
        &mut files,
    );
    files.sort();
    files
}

/// The paragraph's start tag: where it ends, and its Word paragraph id.
fn start_tag(xml: &str, span: wml::Span) -> (usize, Option<String>) {
    let mut reader = Reader::from_str(&xml[span.start..]);
    match reader.read_event().unwrap() {
        Event::Start(element) | Event::Empty(element) => (
            span.start + reader.buffer_position() as usize,
            attribute(&element, b"paraId").unwrap(),
        ),
        other => panic!("a paragraph span starts with {other:?}"),
    }
}

/// Whether the paragraph at `span` is one tag (`<w:p/>`): it can carry no
/// mark without being opened, which the resolver could not restore byte
/// for byte, so the marked copies leave it as it is. Its ordinal is still
/// checked: every paragraph after it would be off by one otherwise.
fn self_closed(xml: &str, span: wml::Span) -> bool {
    xml[span.start..span.end].ends_with("/>")
}

/// `xml` with an empty `w:ins` by [`WALK_LOCK`] at the start of each
/// paragraph `selected` keeps. Its `w:id` is that paragraph's ordinal.
fn mark(xml: &str, spans: &[wml::Span], selected: &BTreeSet<usize>) -> String {
    let mut at: Vec<(usize, usize)> = selected
        .iter()
        .map(|ordinal| (start_tag(xml, spans[*ordinal]).0, *ordinal))
        .collect();
    // Ordinals follow closing order; the splice goes in document order.
    at.sort_unstable();
    let mut marked = String::with_capacity(xml.len() + 64 * at.len());
    let mut copied = 0;
    for (offset, ordinal) in at {
        marked.push_str(&xml[copied..offset]);
        write!(
            marked,
            r#"<w:ins w:id="{ordinal}" w:author="{WALK_LOCK}"/>"#
        )
        .unwrap();
        copied = offset;
    }
    marked.push_str(&xml[copied..]);
    marked
}

/// Ordinals of the paragraphs in `selected` and every paragraph holding
/// one of them (a text box's host paragraph).
fn with_hosts(spans: &[wml::Span], selected: &BTreeSet<usize>) -> Vec<usize> {
    (0..spans.len())
        .filter(|host| {
            selected.iter().any(|inner| {
                spans[*host].start <= spans[*inner].start && spans[*inner].end <= spans[*host].end
            })
        })
        .collect()
}

#[test]
fn paragraph_walks_number_every_corpus_paragraph_alike() {
    // What the corpus exercised; each must be nonzero, or the lock proves
    // nothing about that walk.
    let mut word_ids = 0;
    let mut self_closed_count = 0;
    let mut nested = 0;
    let mut indexed = 0;
    let mut rows = 0;
    let mut resolved = 0;
    let files = corpus();
    for path in &files {
        let name = path.display();
        let document = DocxDocument::open(std::fs::read(path).unwrap()).unwrap();
        let package = document.package().unwrap();
        let mut parts: BTreeMap<&str, Vec<&DocxParagraph>> = BTreeMap::new();
        for paragraph in &document.descriptor().paragraphs {
            parts
                .entry(paragraph.anchor.part.as_str())
                .or_default()
                .push(paragraph);
        }
        for (part, paragraphs) in parts {
            let xml = package.xml(part).unwrap();
            let spans = wml::paragraph_spans(xml).unwrap();

            // The reader and the operations: one paragraph per span, in
            // span order, each Word id read from its own start tag.
            assert_eq!(spans.len(), paragraphs.len(), "{name} {part}");
            let first = paragraphs[0].ordinal;
            for (ordinal, (paragraph, span)) in paragraphs.iter().zip(&spans).enumerate() {
                assert_eq!(paragraph.ordinal, first + ordinal, "{name} {part}");
                if self_closed(xml, *span) {
                    assert!(paragraph.text.is_empty() && paragraph.runs.is_empty());
                    self_closed_count += 1;
                }
                let id = paragraph.anchor.paragraph_id.as_deref().unwrap();
                match start_tag(xml, *span).1 {
                    // A repeated Word id falls back to a generated one.
                    Some(word_id) if word_id == id => word_ids += 1,
                    _ => assert!(
                        id.starts_with("gw-"),
                        "{name} {part} paragraph {ordinal} reads id {id} from another paragraph"
                    ),
                }
            }
            // A host paragraph closes after, and so starts before, the
            // text-box paragraph it holds.
            nested += usize::from(spans.windows(2).any(|pair| pair[0].start > pair[1].start));

            // The review index on the part as it is: each revision's
            // paragraph, and the paragraphs of each tracked row.
            let index = revisions::revision_index(xml).unwrap();
            for revision in &index.revisions {
                if let Some(ordinal) = revision.paragraph_ordinal {
                    assert_eq!(
                        revision.paragraph_start,
                        Some(spans[ordinal].start),
                        "{name} {part} {}",
                        revision.element
                    );
                    indexed += 1;
                }
                if let Some((from, to)) = revision.row_paragraphs {
                    let inside: Vec<usize> = (0..spans.len())
                        .filter(|ordinal| {
                            spans[*ordinal].start > revision.start
                                && spans[*ordinal].end <= revision.extent
                        })
                        .collect();
                    assert_eq!(inside, (from..to).collect::<Vec<_>>(), "{name} {part}");
                    rows += 1;
                }
            }

            // The index and the resolver on marked copies: one paragraph in
            // three carries an empty insertion naming its ordinal. Accepting
            // them restores the part byte for byte and reports exactly those
            // paragraphs and their hosts as changed. Three residues keep the
            // check sensitive to the order, not just the count.
            for residue in 0..3 {
                let selected: BTreeSet<usize> = (0..spans.len())
                    .filter(|ordinal| ordinal % 3 == residue && !self_closed(xml, spans[*ordinal]))
                    .collect();
                if selected.is_empty() {
                    continue;
                }
                let marked = mark(xml, &spans, &selected);
                let marked_spans = wml::paragraph_spans(&marked).unwrap();
                assert_eq!(marked_spans.len(), spans.len(), "{name} {part}");
                let index = revisions::revision_index(&marked).unwrap();
                let mut seen = BTreeSet::new();
                for revision in &index.revisions {
                    if revision.author.as_deref() != Some(WALK_LOCK) {
                        continue;
                    }
                    let ordinal: usize = revision.id.as_deref().unwrap().parse().unwrap();
                    assert_eq!(revision.paragraph_ordinal, Some(ordinal), "{name} {part}");
                    assert_eq!(
                        revision.paragraph_start,
                        Some(marked_spans[ordinal].start),
                        "{name} {part}"
                    );
                    seen.insert(ordinal);
                }
                assert_eq!(seen, selected, "{name} {part}");
                let plan = revisions::plan(
                    &index,
                    DocxReviewVerb::Accept,
                    &Selector {
                        paragraph: None,
                        by_author: Some(WALK_LOCK),
                    },
                )
                .unwrap();
                let resolution = revisions::resolve(&marked, &plan).unwrap();
                assert!(resolution.xml == xml, "{name} {part}: not restored");
                assert_eq!(
                    resolution.changed_paragraph_ordinals,
                    with_hosts(&spans, &selected),
                    "{name} {part} residue {residue}"
                );
                resolved += selected.len();
            }
        }
    }
    eprintln!(
        "paragraph walks: {} files, {word_ids} Word ids, {self_closed_count} self-closed \
         paragraphs, {nested} parts with nested paragraphs, {indexed} indexed revisions, \
         {rows} tracked rows, {resolved} marked paragraphs resolved",
        files.len()
    );
    for (what, count) in [
        ("Word paragraph ids", word_ids),
        ("self-closed paragraphs", self_closed_count),
        ("parts with nested paragraphs", nested),
        ("revisions in paragraphs", indexed),
        ("tracked rows", rows),
        ("marked paragraphs", resolved),
    ] {
        assert!(count > 0, "the corpus exercised no {what}");
    }
}
