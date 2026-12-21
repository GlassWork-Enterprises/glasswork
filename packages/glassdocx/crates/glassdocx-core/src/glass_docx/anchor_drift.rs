//! Paragraph ids across the steps of one transaction.
//!
//! An id can pass from one paragraph to another when a step lands:
//!
//! - A paragraph without a Word id is named by its text and its place
//!   among the paragraphs sharing that text
//!   ([`super::generated_paragraph_id`]): fill the first of three empty
//!   paragraphs and the second answers to the id the third had.
//! - When paragraphs repeat one Word id the first keeps it: delete the
//!   first and the next one answers to it.
//!
//! A step's anchor is read against the document as the steps before it
//! left it, so a caller may preview some steps and anchor a later one on
//! the preview. Once a step has re-pointed an id, nothing says whether a
//! later step holding it was written before or after that: it could mean
//! either paragraph, would edit one and verify there. That step is
//! refused. An id no step has re-pointed since it first appeared is read
//! as before.
//!
//! An id can also have passed on before the transaction began, when the
//! caller inspected, edited, and now sends an anchor from the first
//! inspection with the new revision. The anchor carries the text its
//! paragraph had (or an excerpt of it): a step whose anchor text is in
//! neither the paragraph its id named when the transaction began nor the
//! one it names now is refused. That is a partial check: an excerpt both
//! paragraphs hold, the same text in both, or an anchor without text all
//! pass it.
//!
//! An anchor that carries the revision it was read from
//! ([`super::anchor_revision`]) needs no such guess. It is taken only if
//! that revision is the one the transaction began on or one a run of its
//! first steps produced (a preview); what the steps since did to the id is
//! then the first rule's to judge. Only an anchor without a revision, from
//! before anchors carried one, falls back on the text check.

use std::collections::{BTreeMap, HashSet};

use quick_xml::events::Event;
use quick_xml::Reader;

use super::{normalize_text, DocxDescriptor, DocxOperation};

const GENERATED_PREFIX: &str = "gw-";

/// The document a transaction began on, the revisions its steps have
/// passed through, and the ids, as (part, id), that a step took from the
/// paragraph they named.
pub(super) struct AnchorDrift<'a> {
    base: &'a DocxDescriptor,
    passed: HashSet<String>,
    repointed: HashSet<(String, String)>,
}

/// An anchor an edit carries.
struct Carried {
    part: String,
    paragraph_id: Option<String>,
    text: Option<String>,
    revision: Option<String>,
}

impl<'a> AnchorDrift<'a> {
    /// `read_from` is what an anchor read from `base` carries.
    pub(super) fn new(base: &'a DocxDescriptor, read_from: String) -> Self {
        Self {
            base,
            passed: HashSet::from([read_from]),
            repointed: HashSet::new(),
        }
    }

    /// Whether a step after the first carries an anchor read from another
    /// revision than the base: a preview of the steps before it, or stale.
    /// Only then is each step's revision worth working out.
    pub(super) fn awaits_a_preview(&self, edits: &[DocxOperation]) -> Result<bool, String> {
        let mut anchors = Vec::new();
        for edit in edits.iter().skip(1) {
            collect_anchors(&wire(edit)?, &mut anchors);
        }
        Ok(anchors
            .iter()
            .filter_map(|anchor| anchor.revision.as_ref())
            .any(|revision| !self.passed.contains(revision)))
    }

    /// Note the revision the steps so far would save as.
    pub(super) fn pass(&mut self, read_from: String) {
        self.passed.insert(read_from);
    }

    /// Refuse an edit whose anchor was read from a revision the
    /// transaction never passed through, or is anchored on a re-pointed
    /// id, or (carrying no revision) on an id whose paragraph never held
    /// the anchor's text. `now` is the document as the steps before this
    /// one left it.
    pub(super) fn check(&self, edit: &DocxOperation, now: &DocxDescriptor) -> Result<(), String> {
        let mut anchors = Vec::new();
        collect_anchors(&wire(edit)?, &mut anchors);
        for Carried {
            part,
            paragraph_id,
            text,
            revision,
        } in anchors
        {
            if revision
                .as_ref()
                .is_some_and(|it| !self.passed.contains(it))
            {
                return Err(format!(
                    "the anchor in {part} was read from another revision of the document \
                     than the one this edit applies to, so it may name another paragraph \
                     now. Inspect again and copy the complete anchor, or take it from \
                     receipt.steps[].anchor of the edit that changed the document"
                ));
            }
            let Some(id) = paragraph_id else { continue };
            if self.repointed.contains(&(part.clone(), id.clone())) {
                return Err(format!(
                    "paragraph_id {id} in {part}: an earlier edit of this transaction changed \
                     which paragraph that id names (it removed the paragraph, or the id comes \
                     from the paragraph's text and its place among paragraphs with the same \
                     text), so this edit could mean either paragraph. Apply the earlier edits \
                     on their own, then inspect again or take the anchors from the receipt"
                ));
            }
            // Read from a revision this transaction passed through: no
            // step since has re-pointed the id, so it names what it named.
            if revision.is_some() {
                continue;
            }
            let Some(text) = text else { continue };
            // An id the base does not hold was born in this transaction.
            let Some(at_base) = paragraph_text(self.base, &part, &id) else {
                continue;
            };
            let held = |paragraph: &str| holds(paragraph, &text);
            if !held(at_base) && !paragraph_text(now, &part, &id).is_some_and(held) {
                return Err(format!(
                    "paragraph_id {id} in {part} names a paragraph that does not hold the \
                     anchor's text: the anchor was taken before an earlier edit and the id \
                     now names another paragraph. Inspect again and copy the complete anchor"
                ));
            }
        }
        Ok(())
    }

    /// Note which ids one step re-pointed. `removed` holds the (part,
    /// ordinal within the part) of each paragraph the step removed, and
    /// `shifted` says it added or removed any; `patched` is a part the
    /// step replaced whole and the XML it held before.
    pub(super) fn record(
        &mut self,
        before: &DocxDescriptor,
        after: &DocxDescriptor,
        removed: &HashSet<(&str, usize)>,
        shifted: bool,
        patched: Option<(&str, &str)>,
    ) {
        let same_places = !shifted && before.paragraphs.len() == after.paragraphs.len();
        // The patch may have dropped the paragraph that kept a repeated
        // Word id, leaving a later one to answer to it from the same
        // place: the descriptor shows no difference. XML the guard cannot
        // read is treated as a patch that moved everything.
        let repeated = patched.map(|(part, xml)| (part, repeated_word_ids(xml)));
        if let Some((part, Some(repeated))) = &repeated {
            self.repointed
                .extend(repeated.iter().map(|id| (part.to_string(), id.clone())));
        }
        let unreadable = matches!(repeated, Some((_, None)));
        if let (Some((patched, _)), true) = (patched, unreadable || !same_places) {
            // A patch that adds or drops paragraphs says nothing of which
            // paragraph of the new part is which.
            for paragraph in &before.paragraphs {
                if paragraph.anchor.part == patched {
                    self.mark(&paragraph.anchor);
                }
            }
            return;
        }
        if same_places {
            // Same paragraphs in the same places: an id moved if the
            // paragraph that held it holds another now.
            for (was, is) in before.paragraphs.iter().zip(&after.paragraphs) {
                if was.anchor.paragraph_id != is.anchor.paragraph_id {
                    self.mark(&was.anchor);
                }
            }
            return;
        }
        // Paragraphs came or went, so places no longer line up. A removed
        // paragraph's id may now be read from a later paragraph repeating
        // its Word id.
        let mut ordinals = BTreeMap::<&str, usize>::new();
        for paragraph in &before.paragraphs {
            let ordinal = ordinals.entry(paragraph.anchor.part.as_str()).or_default();
            if removed.contains(&(paragraph.anchor.part.as_str(), *ordinal)) {
                self.mark(&paragraph.anchor);
            }
            *ordinal += 1;
        }
        // Generated ids with one text are handed out in order: if as many
        // paragraphs share a text as before, its ids stayed put; otherwise
        // any the document held may have moved.
        let (was, is) = (generated_by_text(before), generated_by_text(after));
        for (key, ids) in was {
            if is.get(&key).map(Vec::len) != Some(ids.len()) {
                self.repointed
                    .extend(ids.into_iter().map(|id| (key.0.clone(), id.to_string())));
            }
        }
    }

    fn mark(&mut self, anchor: &super::DocxAnchor) {
        if let Some(id) = &anchor.paragraph_id {
            self.repointed.insert((anchor.part.clone(), id.clone()));
        }
    }
}

/// The text of the paragraph an id names in a part: the first to carry it.
fn paragraph_text<'d>(descriptor: &'d DocxDescriptor, part: &str, id: &str) -> Option<&'d str> {
    descriptor
        .paragraphs
        .iter()
        .find(|paragraph| {
            paragraph.anchor.part == part && paragraph.anchor.paragraph_id.as_deref() == Some(id)
        })
        .map(|paragraph| paragraph.text.as_str())
}

/// Whether a paragraph holds an anchor's text, which is the paragraph's own
/// or an excerpt of it; whitespace and case are not compared, as in the
/// text fallback. An anchor with no text came from an empty paragraph.
fn holds(paragraph: &str, anchor_text: &str) -> bool {
    let paragraph = normalize_text(paragraph).to_lowercase();
    let anchor_text = normalize_text(anchor_text).to_lowercase();
    if anchor_text.is_empty() {
        paragraph.is_empty()
    } else {
        paragraph.contains(&anchor_text)
    }
}

/// The generated ids of each (part, normalized text), in document order.
fn generated_by_text(descriptor: &DocxDescriptor) -> BTreeMap<(String, String), Vec<&str>> {
    let mut by_text = BTreeMap::<_, Vec<&str>>::new();
    for paragraph in &descriptor.paragraphs {
        if let Some(id) = paragraph
            .anchor
            .paragraph_id
            .as_deref()
            .filter(|id| id.starts_with(GENERATED_PREFIX))
        {
            by_text
                .entry((
                    paragraph.anchor.part.clone(),
                    normalize_text(&paragraph.text),
                ))
                .or_default()
                .push(id);
        }
    }
    by_text
}

/// The Word paragraph ids a part's XML carries more than once, read as
/// the descriptor reads them ([`super::attribute`]): any prefix, either
/// quote, references resolved. `None` when the XML cannot be read.
fn repeated_word_ids(xml: &str) -> Option<HashSet<String>> {
    let mut seen = HashSet::new();
    let mut repeated = HashSet::new();
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event().ok()? {
            Event::Start(element) | Event::Empty(element)
                if element.local_name().as_ref() == b"p" =>
            {
                if let Some(id) = super::attribute(&element, b"paraId").ok()? {
                    if seen.contains(&id) {
                        repeated.insert(id);
                    } else {
                        seen.insert(id);
                    }
                }
            }
            Event::Eof => return Some(repeated),
            _ => {}
        }
    }
}

/// An edit as it travels: the one place every anchor it carries, whatever
/// the operation calls it, has the same shape.
fn wire(edit: &DocxOperation) -> Result<serde_json::Value, String> {
    serde_json::to_value(edit).map_err(|error| error.to_string())
}

fn collect_anchors(value: &serde_json::Value, anchors: &mut Vec<Carried>) {
    match value {
        serde_json::Value::Object(fields) => {
            let field = |name: &str| {
                fields
                    .get(name)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            };
            if let (Some("docx"), Some(part)) = (field("kind").as_deref(), field("part")) {
                anchors.push(Carried {
                    part,
                    paragraph_id: field("paragraph_id"),
                    text: field("text"),
                    revision: field("revision"),
                });
            }
            fields
                .values()
                .for_each(|field| collect_anchors(field, anchors));
        }
        serde_json::Value::Array(items) => {
            items.iter().for_each(|item| collect_anchors(item, anchors));
        }
        _ => {}
    }
}
