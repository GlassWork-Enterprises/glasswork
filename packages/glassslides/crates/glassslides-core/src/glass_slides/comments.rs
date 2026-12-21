//! Review comments, read-only: PowerPoint's legacy comments (`p:cmLst`, a
//! slide's `comments` relationship, authors in `commentAuthors.xml`) and its
//! modern threaded comments (the Office 2018 `p188:cmLst`, authors in
//! `authors.xml`).
//!
//! No operation writes comments. PowerPoint is not available to check a
//! written comment against, and LibreOffice does not read the modern format,
//! so a writer here would ship unverified package changes.
//!
//! Reading never refuses the open: a comment part that is missing,
//! unreadable or not a comment list, and a comment without a valid identity
//! (a GUID for modern comments, `authorId` and `idx` numbers for legacy
//! ones) or repeating one, is left out with a warning saying why. Past
//! `MAX_DECK_COMMENTS` comments and replies across the deck the rest are
//! left out, with a warning; text and author names are cut at
//! `MAX_COMMENT_CHARS`, with a warning.
use super::limits::{MAX_COMMENT_CHARS, MAX_DECK_COMMENTS};
use super::xml::{self, Element};
use super::{relationships, Relationship, SlideShape, SlidesAnchor, SlidesError};
use crate::opc_package::Package;
use serde::{Deserialize, Serialize};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

/// A slide's relationship to its modern comments part. A slide's legacy
/// comments relationship is any other type ending in `/comments`
/// (transitional or strict OOXML).
const MODERN_COMMENTS: &str = "http://schemas.microsoft.com/office/2018/10/relationships/comments";
/// The presentation's relationship to the modern author list.
const MODERN_AUTHORS: &str = "http://schemas.microsoft.com/office/2018/10/relationships/authors";
/// Monikers naming the slide object a modern comment is attached to, as the
/// first object moniker of its `deMkLst` or `txMkLst` names it: the
/// outermost one, so a comment on a group's member names the group.
const OBJECT_MONIKERS: [&str; 5] = ["spMk", "grpSpMk", "picMk", "graphicFrameMk", "cxnSpMk"];
/// `ST_Guid`: braces around hex digits in groups of 8-4-4-4-12.
const GUID_PATTERN: &str = "{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}";
/// The date and time an `xsd:dateTime` starts with (`D` a digit). It may go
/// on with a fraction of a second of at most nine digits (LibreOffice writes
/// nine) and a `Z` or `+hh:mm` zone.
const DATE_PATTERN: &str = "DDDD-DD-DDTDD:DD:DD";
const LONGEST_FRACTION: &str = ".DDDDDDDDD";
const ZONE_PATTERN: &str = "+DD:DD";

/// Which PowerPoint comment format a comment is stored in.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlideCommentFormat {
    /// PowerPoint 2007 to 2019 comments (`p:cm`), each pinned to a point on
    /// the slide. PowerPoint 2013 and later thread a reply by naming its
    /// parent comment (`p15:parentCm`).
    Legacy,
    /// PowerPoint's threaded comments since 2021 (`p188:cm`), which may be
    /// attached to a slide object and resolved.
    Modern,
}

/// A modern comment thread's state (`status`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlideCommentStatus {
    /// Open; the state a comment without `status` has.
    Active,
    Resolved,
    Closed,
}

/// One review comment on a slide, with its replies. Read-only.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlideComment {
    /// Modern: the comment's GUID. Legacy: `<authorId>:<idx>`, the pair that
    /// identifies it. Unique on its slide.
    pub id: String,
    pub format: SlideCommentFormat,
    /// The name the deck's author list gives the comment's author; `None`
    /// when the list does not name it.
    pub author: Option<String>,
    /// When it was written, as stored (`dt`, `created`); `None` when the
    /// stored value is not an `xsd:dateTime`.
    pub created: Option<String>,
    /// Paragraphs joined by line feeds.
    pub text: String,
    /// The slide object a modern comment is attached to; `None` for a
    /// comment on the slide, for a legacy comment, and when the object it
    /// names is not on the slide.
    pub anchor: Option<SlidesAnchor>,
    /// A modern comment's state; `None` for a legacy comment, which has
    /// none, and for a state the reader does not know, which warns.
    pub status: Option<SlideCommentStatus>,
    /// In the order stored.
    pub replies: Vec<SlideCommentReply>,
}

/// A reply in a comment thread.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlideCommentReply {
    /// Modern: the reply's GUID. Legacy: `<authorId>:<idx>`.
    pub id: String,
    pub author: Option<String>,
    pub created: Option<String>,
    pub text: String,
}

/// The deck's author lists and what is left of its comment budget, carried
/// from slide to slide while a deck opens.
pub(super) struct CommentReader {
    /// Names by legacy author id.
    legacy_authors: BTreeMap<u32, String>,
    /// Names by modern author GUID, upper-cased.
    modern_authors: BTreeMap<String, String>,
    budget: usize,
    /// Deck-level warnings: author lists that could not be read.
    warnings: Vec<String>,
}

impl CommentReader {
    /// Reads the author lists the presentation's relationships name.
    pub fn new(package: &Package, presentation: &BTreeMap<String, Relationship>) -> Self {
        let mut reader = Self {
            legacy_authors: BTreeMap::new(),
            modern_authors: BTreeMap::new(),
            budget: MAX_DECK_COMMENTS,
            warnings: Vec::new(),
        };
        let mut cut_names = 0;
        for relationship in presentation.values().filter(|rel| !rel.external) {
            let modern = relationship.kind == MODERN_AUTHORS;
            if !modern && !relationship.kind.ends_with("/commentAuthors") {
                continue;
            }
            let (part, root) =
                match comment_part(package, "ppt/presentation.xml", &relationship.target) {
                    Ok(found) => found,
                    Err(reason) => {
                        reader
                            .warnings
                            .push(format!("Comment authors are not read: {reason}"));
                        continue;
                    }
                };
            let (list, tag) = if modern {
                ("authorLst", "author")
            } else {
                ("cmAuthorLst", "cmAuthor")
            };
            if root.name != list {
                reader.warnings.push(format!(
                    "Comment authors in {part} are not read: it is not an author list"
                ));
                continue;
            }
            let mut repeated = 0;
            for author in root.children.iter().filter(|node| node.name == tag) {
                let (Some(id), Some(name)) = (author.attr("id"), author.attr("name")) else {
                    continue;
                };
                let (name, was_cut) = cut(name);
                let added = if modern {
                    is_guid(id).then(|| {
                        first_wins(&mut reader.modern_authors, id.to_ascii_uppercase(), name)
                    })
                } else {
                    number(id).map(|id| first_wins(&mut reader.legacy_authors, id, name))
                };
                repeated += usize::from(added == Some(false));
                cut_names += usize::from(added == Some(true) && was_cut);
            }
            if repeated > 0 {
                reader.warnings.push(format!(
                    "Comment authors in {part} repeat {repeated} {}; each keeps its first name",
                    plural(repeated, "id", "ids")
                ));
            }
        }
        if cut_names > 0 {
            reader.warnings.push(format!(
                "{cut_names} comment author {} cut at {MAX_COMMENT_CHARS} characters",
                plural(cut_names, "name is", "names are")
            ));
        }
        reader
    }

    /// The comments of one slide, in the order stored, and the warnings
    /// reading them raised. `shapes` are the slide's objects, which a
    /// modern comment's anchor must name. Errs only when the slide's own
    /// relationships cannot be read, which already refused the slide.
    pub fn slide(
        &mut self,
        package: &Package,
        part: &str,
        shapes: &[SlideShape],
    ) -> Result<(Vec<SlideComment>, Vec<String>), SlidesError> {
        let rels = relationships(package, part)?;
        let mut slide = SlideComments {
            part,
            shapes,
            comments: Vec::new(),
            ids: BTreeSet::new(),
            warnings: Vec::new(),
            over_budget: 0,
            cut: 0,
        };
        let mut seen = BTreeSet::new();
        for relationship in rels.values().filter(|rel| !rel.external) {
            let modern = relationship.kind == MODERN_COMMENTS;
            if !modern && !relationship.kind.ends_with("/comments") {
                continue;
            }
            let (comments, root) = match comment_part(package, part, &relationship.target) {
                Ok(found) => found,
                Err(reason) => {
                    slide
                        .warnings
                        .push(format!("Comments are not read: {reason}"));
                    continue;
                }
            };
            // Two relationships to one part list its comments once.
            if !seen.insert(comments.clone()) {
                continue;
            }
            if root.name != "cmLst" {
                slide.warnings.push(format!(
                    "Comments in {comments} are not read: it is not a comment list"
                ));
                continue;
            }
            if modern {
                self.read_modern(&root, &mut slide);
            } else {
                self.read_legacy(&root, &mut slide);
            }
        }
        if slide.over_budget > 0 {
            slide.warnings.push(format!(
                "{} {} on this slide {} not read: the deck is past {MAX_DECK_COMMENTS} comments and replies",
                slide.over_budget,
                plural(slide.over_budget, "comment or reply", "comments and replies"),
                if slide.over_budget == 1 { "is" } else { "are" },
            ));
        }
        if slide.cut > 0 {
            slide.warnings.push(format!(
                "{} comment {} cut at {MAX_COMMENT_CHARS} characters",
                slide.cut,
                plural(slide.cut, "text is", "texts are"),
            ));
        }
        Ok((slide.comments, slide.warnings))
    }

    /// Deck-level warnings, once every slide is read.
    pub fn into_warnings(self) -> Vec<String> {
        self.warnings
    }

    /// Spends one comment or reply of the deck's budget; false once spent.
    fn spend(&mut self, slide: &mut SlideComments) -> bool {
        if self.budget == 0 {
            slide.over_budget += 1;
            return false;
        }
        self.budget -= 1;
        true
    }

    /// Legacy comments, a reply threaded under the comment its
    /// `p15:parentCm` names when that comment starts a thread: it names no
    /// parent, or one not in this part. Any other comment starts its own,
    /// so a cycle of parents cannot hide a comment.
    fn read_legacy(&mut self, root: &Element, slide: &mut SlideComments) {
        let mut read = Vec::new();
        for node in root.children.iter().filter(|node| node.name == "cm") {
            if !self.spend(slide) {
                continue;
            }
            let Some(id) = legacy_id(node) else {
                slide.warnings.push(
                    "A legacy comment is not read: its authorId and idx are not both numbers"
                        .into(),
                );
                continue;
            };
            if !slide.ids.insert(id.clone()) {
                slide.warnings.push(format!(
                    "A second legacy comment {id} is not read: comment ids must be unique"
                ));
                continue;
            }
            let parent = node.descendants("parentCm").next().and_then(legacy_id);
            let author = node
                .attr("authorId")
                .and_then(number)
                .and_then(|author| self.legacy_authors.get(&author))
                .cloned();
            let text = node.child("text").map_or("", |text| text.text.as_str());
            read.push((
                parent,
                SlideCommentReply {
                    id,
                    author,
                    created: node
                        .attr("dt")
                        .filter(|dt| is_date_time(dt))
                        .map(str::to_owned),
                    text: slide.cut(text),
                },
            ));
        }
        // A thread starts at a comment that names no parent, or one that is
        // not on the slide.
        let ids: BTreeSet<&str> = read
            .iter()
            .map(|(_, comment)| comment.id.as_str())
            .collect();
        let threads: BTreeSet<String> = read
            .iter()
            .filter(|(parent, _)| parent.as_deref().is_none_or(|parent| !ids.contains(parent)))
            .map(|(_, comment)| comment.id.clone())
            .collect();
        let first = slide.comments.len();
        let mut replies = Vec::new();
        for (parent, comment) in read {
            match parent.filter(|parent| threads.contains(parent)) {
                Some(parent) => replies.push((parent, comment)),
                None => slide.comments.push(SlideComment {
                    id: comment.id,
                    format: SlideCommentFormat::Legacy,
                    author: comment.author,
                    created: comment.created,
                    text: comment.text,
                    anchor: None,
                    status: None,
                    replies: Vec::new(),
                }),
            }
        }
        for (parent, reply) in replies {
            if let Some(thread) = slide.comments[first..]
                .iter_mut()
                .find(|comment| comment.id == parent)
            {
                thread.replies.push(reply);
            }
        }
    }

    fn read_modern(&mut self, root: &Element, slide: &mut SlideComments) {
        for node in root.children.iter().filter(|node| node.name == "cm") {
            if !self.spend(slide) {
                continue;
            }
            let Some(id) = slide.modern_id(node, "comment") else {
                continue;
            };
            let status = match node.attr("status") {
                None | Some("active") => Some(SlideCommentStatus::Active),
                Some("resolved") => Some(SlideCommentStatus::Resolved),
                Some("closed") => Some(SlideCommentStatus::Closed),
                Some(_) => {
                    slide.warnings.push(format!(
                        "Comment {id} has a status GlassSlides does not read"
                    ));
                    None
                }
            };
            let anchor = slide.anchor(node);
            let mut replies = Vec::new();
            for reply in node
                .child("replyLst")
                .into_iter()
                .flat_map(|list| &list.children)
                .filter(|reply| reply.name == "reply")
            {
                if !self.spend(slide) {
                    continue;
                }
                if let Some(reply_id) = slide.modern_id(reply, "reply") {
                    let (author, created, text) = self.modern_fields(reply, slide);
                    replies.push(SlideCommentReply {
                        id: reply_id,
                        author,
                        created,
                        text,
                    });
                }
            }
            let (author, created, text) = self.modern_fields(node, slide);
            slide.comments.push(SlideComment {
                id,
                format: SlideCommentFormat::Modern,
                author,
                created,
                text,
                anchor,
                status,
                replies,
            });
        }
    }

    /// A modern comment's or reply's author, date and text.
    fn modern_fields(
        &self,
        node: &Element,
        slide: &mut SlideComments,
    ) -> (Option<String>, Option<String>, String) {
        let author = node
            .attr("authorId")
            .filter(|id| is_guid(id))
            .and_then(|id| self.modern_authors.get(&id.to_ascii_uppercase()))
            .cloned();
        let text = node.child("txBody").map(body_text).unwrap_or_default();
        (
            author,
            node.attr("created")
                .filter(|created| is_date_time(created))
                .map(str::to_owned),
            slide.cut(&text),
        )
    }
}

/// One slide's comments while they are read.
struct SlideComments<'a> {
    part: &'a str,
    shapes: &'a [SlideShape],
    comments: Vec<SlideComment>,
    /// Comment and reply ids read so far on the slide.
    ids: BTreeSet<String>,
    warnings: Vec<String>,
    over_budget: usize,
    cut: usize,
}

impl SlideComments<'_> {
    /// Comment text cut to `MAX_COMMENT_CHARS`, counting a cut.
    fn cut(&mut self, text: &str) -> String {
        let (text, cut) = cut(text);
        self.cut += usize::from(cut);
        text
    }

    /// A modern comment's or reply's GUID, unless it has none or repeats
    /// one on the slide, which warns.
    fn modern_id(&mut self, node: &Element, what: &str) -> Option<String> {
        let Some(id) = node.attr("id").filter(|id| is_guid(id)) else {
            self.warnings
                .push(format!("A {what} is not read: its id is not a GUID"));
            return None;
        };
        if !self.ids.insert(id.to_owned()) {
            self.warnings.push(format!(
                "A second {what} {id} is not read: comment ids must be unique"
            ));
            return None;
        }
        Some(id.to_owned())
    }

    /// The slide object a modern comment's moniker list names, when it is on
    /// the slide.
    fn anchor(&self, node: &Element) -> Option<SlidesAnchor> {
        let monikers = node
            .children
            .iter()
            .find(|child| matches!(child.name.as_str(), "deMkLst" | "txMkLst"))?;
        let id = monikers
            .children
            .iter()
            .find(|moniker| OBJECT_MONIKERS.contains(&moniker.name.as_str()))?
            .attr("id")?;
        self.shapes
            .iter()
            .find(|shape| shape.anchor.shape_id == id)
            .map(|shape| SlidesAnchor {
                part: self.part.into(),
                shape_id: shape.anchor.shape_id.clone(),
            })
    }
}

/// The highest object id a modern comment on slide `part` names in its
/// monikers, 0 for none, whether or not that object is still on the slide.
/// A new object's id must pass it: the reader attaches a comment to
/// whatever object carries the id it names, so a new object that took a
/// deleted object's id would take over its comments. A comment part that
/// cannot be read names nothing, as the reader reads nothing from it.
pub(super) fn highest_named_object_id(package: &Package, part: &str) -> Result<u64, SlidesError> {
    let mut highest = 0;
    for relationship in relationships(package, part)?.values() {
        if relationship.external || relationship.kind != MODERN_COMMENTS {
            continue;
        }
        let Ok((_, root)) = comment_part(package, part, &relationship.target) else {
            continue;
        };
        for moniker in OBJECT_MONIKERS
            .iter()
            .flat_map(|name| root.descendants(name))
        {
            if let Some(id) = moniker.attr("id").and_then(|id| id.trim().parse().ok()) {
                highest = highest.max(id);
            }
        }
    }
    Ok(highest)
}

/// The part a relationship from `owner` reaches, parsed; `Err` says why it
/// cannot be read.
fn comment_part(package: &Package, owner: &str, target: &str) -> Result<(String, Element), String> {
    let part = xml::resolve_part(owner, target).map_err(|error| error.message)?;
    let source = package
        .xml(&part)
        .map_err(|_| format!("{part} is missing or is not XML"))?;
    let root = xml::parse(source).map_err(|error| format!("{part}: {}", error.message))?;
    Ok((part, root))
}

/// A legacy comment's or parent reference's `<authorId>:<idx>`.
fn legacy_id(node: &Element) -> Option<String> {
    let author = node.attr("authorId").and_then(number)?;
    let index = node.attr("idx").and_then(number)?;
    Some(format!("{author}:{index}"))
}

/// A modern `txBody`'s text: runs, fields and line breaks in order, each
/// paragraph on its own line.
fn body_text(body: &Element) -> String {
    fn walk(node: &Element, out: &mut String) {
        match node.name.as_str() {
            "t" => out.push_str(&node.text),
            "br" => out.push('\n'),
            _ => node.children.iter().for_each(|child| walk(child, out)),
        }
    }
    body.children
        .iter()
        .filter(|node| node.name == "p")
        .map(|paragraph| {
            let mut text = String::new();
            walk(paragraph, &mut text);
            text
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `value` cut to `MAX_COMMENT_CHARS` characters, and whether it was cut.
fn cut(value: &str) -> (String, bool) {
    if value.chars().count() > MAX_COMMENT_CHARS {
        (value.chars().take(MAX_COMMENT_CHARS).collect(), true)
    } else {
        (value.to_owned(), false)
    }
}

/// Inserts `value` unless `key` is taken; whether it did.
fn first_wins<K: Ord>(map: &mut BTreeMap<K, String>, key: K, value: String) -> bool {
    match map.entry(key) {
        Entry::Vacant(entry) => {
            entry.insert(value);
            true
        }
        Entry::Occupied(_) => false,
    }
}

fn plural<'a>(count: usize, one: &'a str, many: &'a str) -> &'a str {
    if count == 1 {
        one
    } else {
        many
    }
}

/// An `xsd:unsignedInt`: ASCII digits that fit in a `u32`.
fn number(value: &str) -> Option<u32> {
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| value.parse().ok())
        .flatten()
}

fn is_guid(value: &str) -> bool {
    matches_pattern(value, GUID_PATTERN, 'X', |ch| ch.is_ascii_hexdigit())
}

/// `value` has `pattern`'s length, with `slot` standing for any character
/// `fits` accepts and every other character matching itself.
fn matches_pattern(value: &str, pattern: &str, slot: char, fits: impl Fn(char) -> bool) -> bool {
    value.len() == pattern.len()
        && value.chars().zip(pattern.chars()).all(|(ch, expected)| {
            if expected == slot {
                fits(ch)
            } else {
                ch == expected
            }
        })
}

/// An `xsd:dateTime` as Office and LibreOffice write it: `DATE_PATTERN`, an
/// optional fraction of a second, and an optional zone.
fn is_date_time(value: &str) -> bool {
    let digit = |ch: char| ch.is_ascii_digit();
    let Some(date) = value.get(..DATE_PATTERN.len()) else {
        return false;
    };
    let mut rest = &value[DATE_PATTERN.len()..];
    if !matches_pattern(date, DATE_PATTERN, 'D', digit) {
        return false;
    }
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction
            .chars()
            .take_while(|ch| ch.is_ascii_digit())
            .count();
        if digits == 0 || digits >= LONGEST_FRACTION.len() {
            return false;
        }
        rest = &fraction[digits..];
    }
    rest.is_empty()
        || rest == "Z"
        || (matches!(rest.chars().next(), Some('+' | '-'))
            && matches_pattern(&rest[1..], &ZONE_PATTERN[1..], 'D', digit))
}
