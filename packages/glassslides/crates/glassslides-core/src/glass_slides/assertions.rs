//! Deck assertions (N5): invariants a deck keeps about itself, such as
//! "every slide has a title" or "all text fits its box", stored in the deck
//! so they travel with the file, and re-evaluated after anyone's edit.
//!
//! They live in the presentation's tags part: `p:presentation/
//! p:custDataLst/p:tags` names `ppt/tags/tagN.xml`, whose
//! `<p:tag name="GLASSSLIDES_ASSERTIONS_V1" val="{json}"/>` holds the list.
//! PowerPoint keeps tags it does not know is the OOXML intent, but that is
//! unverified here (`native-powerpoint.md`, NOT RUN); LibreOffice drops the
//! tag when it saves.
//!
//! Evaluation never reports `pass` for what it did not compute. Each result
//! is `pass`, `fail` or `stale`, where `stale` means not computed: a
//! subject the evaluator cannot judge (text the preview cannot measure, a
//! colour or typeface the reader does not resolve, an anchor no longer in
//! the deck), a scope with nothing in it, or a predicate nothing can
//! compute yet (`linked_figure_resolves`). A result fails when any subject
//! fails, else is stale when any subject is stale or none was checked.
//!
//! The stored JSON is bounded before it is parsed
//! (`MAX_ASSERTION_DATA_BYTES` on the whole tags part) and parsed into the
//! typed list only, so its depth is the types'; a list past the other
//! assertion bounds is not read, with a warning.
use super::inherit::unresolved_typeface;
use super::layout::{self, FIT_TOLERANCE};
use super::limits::{
    MAX_ASSERTIONS, MAX_ASSERTION_DATA_BYTES, MAX_ASSERTION_NAME_CHARS, MAX_ASSERTION_SCOPE_ITEMS,
    MAX_ASSERTION_SUBJECTS, MAX_ASSERTION_VALUES, MAX_SLIDE_EDGE_POINTS,
};
use super::render::{SlideMeasuringFace, SlideTextFitStatus};
use super::xml::{self, Element};
use super::{
    fonts::SlideFaceMetrics, has_text, Package, Relationship, Slide, SlideShape,
    SlideTextColorSource, SlideTextRun, SlidesAnchor, SlidesDocument, SlidesOpaqueKind,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The tag the presentation's assertions are stored under. Versioned: a
/// later schema takes a new name, so a reader never misreads an older one.
pub(super) const ASSERTIONS_TAG: &str = "GLASSSLIDES_ASSERTIONS_V1";

/// One durable invariant of the deck.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SlidesAssertion {
    /// Chosen by whoever adds it: 1 to `max_assertion_name_chars` letters,
    /// digits, `-`, `_` or `.`, unique in the deck.
    #[cfg_attr(
        feature = "schema",
        schemars(
            length(min = 1, max = "crate::glass_slides::limits::MAX_ASSERTION_NAME_CHARS"),
            regex(pattern = r"^[A-Za-z0-9._-]+$")
        )
    )]
    pub id: String,
    pub scope: SlidesAssertionScope,
    pub predicate: SlidesAssertionPredicate,
}

// Every variant is a struct, empty ones too, so a field it does not take
// refuses: `deny_unknown_fields` does not reach unit variants of a tagged
// enum. Plain `//` keeps this note out of the model-facing schema.
/// What an assertion checks. A scope names 1 to
/// `max_assertion_scope_items` distinct slides or objects, each in the deck
/// when the assertion is added.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SlidesAssertionScope {
    /// Every slide, as the deck is when it is evaluated.
    Deck {},
    /// These slide parts; one no longer in the deck is a stale subject.
    Slides {
        #[cfg_attr(
            feature = "schema",
            schemars(length(
                min = 1,
                max = "crate::glass_slides::limits::MAX_ASSERTION_SCOPE_ITEMS"
            ))
        )]
        parts: Vec<String>,
    },
    /// These slide objects; one no longer in the deck is a stale subject.
    Shapes {
        #[cfg_attr(
            feature = "schema",
            schemars(length(
                min = 1,
                max = "crate::glass_slides::limits::MAX_ASSERTION_SCOPE_ITEMS"
            ))
        )]
        anchors: Vec<SlidesAnchor>,
    },
}

// Struct variants throughout, as for `SlidesAssertionScope`.
/// What must hold of each subject in scope. A list of allowed typefaces or
/// colours holds 1 to `max_assertion_values` of them.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SlidesAssertionPredicate {
    /// Each text object's text fits its box as the preview lays it out
    /// (`render`'s `text_fit`), in the faces the result names. Objects
    /// whose fit the preview does not report are stale: tables (a row
    /// grows to fit its text), group and chart members, retained objects
    /// that hold or may hold text, text the faces lack glyphs for, and
    /// vertical or multi-column text. An object named in a shapes scope
    /// that holds no text is stale too, never a pass.
    TextFits {},
    /// Each object's box, turned by its rotation, lies at least `inset_pt`
    /// points inside every slide edge. An object without a box is stale.
    WithinSafeMargin {
        /// At most half of `max_slide_edge_points`.
        #[cfg_attr(feature = "schema", schemars(range(min = 0)))]
        inset_pt: f64,
    },
    /// Each run's Latin typeface (`source_family`) is one of `families`,
    /// compared without regard to case, in objects (a retained object's own
    /// text body too), table cells and group members. Bullet marks are not
    /// checked. A typeface the reader cannot resolve is stale, and so is a
    /// retained object that may hold text the reader does not read into
    /// runs (SmartArt, a chart, an OLE object, an equation, a retained group
    /// or table), unless a run it does read already fails.
    FontsWithin {
        #[cfg_attr(
            feature = "schema",
            schemars(
                length(min = 1, max = "crate::glass_slides::limits::MAX_ASSERTION_VALUES"),
                inner(length(
                    min = 1,
                    max = "crate::glass_slides::limits::MAX_ASSERTION_NAME_CHARS"
                ))
            )
        )]
        families: Vec<String>,
    },
    /// Each run's text colour is one of `colors` (`#RRGGBB` or `#RRGGBBAA`), as resolved
    /// through the inheritance chain and theme (`color_source`); a run whose
    /// colour is `unresolved` is stale, as is text the reader does not read
    /// into runs, as for `fonts_within`. Object fills are not checked.
    ColorsWithin {
        #[cfg_attr(
            feature = "schema",
            schemars(
                length(min = 1, max = "crate::glass_slides::limits::MAX_ASSERTION_VALUES"),
                inner(regex = "crate::glass_slides::colour::RESOLVED_COLOR_PATTERN")
            )
        )]
        colors: Vec<String>,
    },
    /// Each slide has a title or centred-title placeholder holding text.
    /// Takes a deck or slides scope.
    HasTitle {},
    /// A figure linked to its source data still resolves. Live links are
    /// not built, so nothing can compute it: always stale, never pass.
    LinkedFigureResolves {},
}

impl SlidesAssertionPredicate {
    /// How receipts and results name the predicate.
    pub(super) fn label(&self) -> &'static str {
        match self {
            Self::TextFits {} => "text_fits",
            Self::WithinSafeMargin { .. } => "within_safe_margin",
            Self::FontsWithin { .. } => "fonts_within",
            Self::ColorsWithin { .. } => "colors_within",
            Self::HasTitle {} => "has_title",
            Self::LinkedFigureResolves {} => "linked_figure_resolves",
        }
    }
}

/// An evaluation's verdict. `stale` is "not computed", never a pass.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlidesAssertionStatus {
    Pass,
    Fail,
    Stale,
}

/// One assertion evaluated against one revision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlidesAssertionResult {
    pub assertion: SlidesAssertion,
    pub status: SlidesAssertionStatus,
    /// One line saying why.
    pub detail: String,
    /// Subjects (slides or objects) by verdict; exact whatever `subjects`
    /// lists.
    pub passed: u32,
    pub failed: u32,
    pub stale: u32,
    /// The failing, then the stale subjects, at most
    /// `max_assertion_subjects`. Passing subjects are only counted.
    pub subjects: Vec<SlidesAssertionSubject>,
    /// `text_fits`: the bundled faces the measured text was laid out in,
    /// and the deck typeface each stands in for. Empty otherwise.
    pub measured_with: Vec<SlideMeasuringFace>,
    /// `text_fits`: whether a browser engine's layout of the same text
    /// agrees with the preview's measured one. Evaluation runs no browser
    /// (a host's layout check reports separately), so it is always
    /// `stale`; `None` for other predicates.
    pub browser_agreement: Option<SlidesAssertionStatus>,
}

/// One slide or object an assertion judged.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlidesAssertionSubject {
    /// The slide part.
    pub part: String,
    /// The object; `None` for a slide (`has_title`) or a slide part the
    /// deck no longer holds.
    pub anchor: Option<SlidesAnchor>,
    /// The object's name or the slide's title, cut to
    /// `max_assertion_name_chars`; empty for a subject no longer in the
    /// deck.
    pub name: String,
    pub status: SlidesAssertionStatus,
    pub detail: String,
}

/// Why `assertion` cannot be stored.
pub(super) fn check(assertion: &SlidesAssertion) -> Result<(), String> {
    let id = &assertion.id;
    if id.is_empty()
        || id.chars().nth(MAX_ASSERTION_NAME_CHARS).is_some()
        || !id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err(format!(
            "An assertion id is 1 to {MAX_ASSERTION_NAME_CHARS} letters, digits, '-', '_' or '.'"
        ));
    }
    let items = match &assertion.scope {
        SlidesAssertionScope::Deck {} => None,
        SlidesAssertionScope::Slides { parts } => {
            Some((parts.len(), distinct(parts.iter()), "slides"))
        }
        SlidesAssertionScope::Shapes { anchors } => Some((
            anchors.len(),
            distinct(
                anchors
                    .iter()
                    .map(|anchor| (&anchor.part, &anchor.shape_id)),
            ),
            "objects",
        )),
    };
    if let Some((count, unique, what)) = items {
        if count == 0 || count > MAX_ASSERTION_SCOPE_ITEMS {
            return Err(format!(
                "Assertion '{id}' names {count} {what}; a scope names 1 to {MAX_ASSERTION_SCOPE_ITEMS}"
            ));
        }
        if !unique {
            return Err(format!("Assertion '{id}' names one of its {what} twice"));
        }
    }
    match &assertion.predicate {
        SlidesAssertionPredicate::WithinSafeMargin { inset_pt } => {
            let most = MAX_SLIDE_EDGE_POINTS / 2.0;
            if !inset_pt.is_finite() || *inset_pt < 0.0 || *inset_pt > most {
                return Err(format!(
                    "Assertion '{id}': a safe margin is 0 to {most} points"
                ));
            }
        }
        SlidesAssertionPredicate::FontsWithin { families } => {
            values(id, families, "typefaces", |family| {
                !family.trim().is_empty()
                    && family.chars().nth(MAX_ASSERTION_NAME_CHARS).is_none()
                    && !family.chars().any(char::is_control)
            })?
        }
        SlidesAssertionPredicate::ColorsWithin { colors } => {
            values(id, colors, "colours", |color| {
                matches!(color.len(), 7 | 9)
                    && color.starts_with('#')
                    && color[1..].chars().all(|ch| ch.is_ascii_hexdigit())
            })?
        }
        SlidesAssertionPredicate::HasTitle {} => {
            if matches!(assertion.scope, SlidesAssertionScope::Shapes { .. }) {
                return Err(format!(
                    "Assertion '{id}': has_title checks slides; give it a deck or slides scope"
                ));
            }
        }
        SlidesAssertionPredicate::TextFits {}
        | SlidesAssertionPredicate::LinkedFigureResolves {} => {}
    }
    Ok(())
}

/// Every item of `items` differs from the others.
fn distinct<T: Ord>(items: impl Iterator<Item = T>) -> bool {
    let mut seen = BTreeSet::new();
    items.into_iter().all(|item| seen.insert(item))
}

/// Why a predicate's list of allowed `what` cannot be stored.
fn values(
    id: &str,
    list: &[String],
    what: &str,
    valid: impl Fn(&str) -> bool,
) -> Result<(), String> {
    if list.is_empty() || list.len() > MAX_ASSERTION_VALUES {
        return Err(format!(
            "Assertion '{id}' allows {} {what}; give 1 to {MAX_ASSERTION_VALUES}",
            list.len()
        ));
    }
    if let Some(bad) = list.iter().find(|value| !valid(value)) {
        return Err(format!(
            "Assertion '{id}' allows '{}', which is not one of the {what} it can check (a typeface is one line of at most {MAX_ASSERTION_NAME_CHARS} characters; a colour is #RRGGBB or #RRGGBBAA)",
            bad.chars().take(MAX_ASSERTION_NAME_CHARS).collect::<String>()
        ));
    }
    if !distinct(list.iter().map(|value| value.to_ascii_lowercase())) {
        return Err(format!("Assertion '{id}' allows one of its {what} twice"));
    }
    Ok(())
}

/// Why `list` cannot be stored as a deck's assertions.
pub(super) fn check_list(list: &[SlidesAssertion]) -> Result<(), String> {
    if list.len() > MAX_ASSERTIONS {
        return Err(format!(
            "A deck keeps at most {MAX_ASSERTIONS} assertions; this one would have {}",
            list.len()
        ));
    }
    if !distinct(list.iter().map(|assertion| &assertion.id)) {
        return Err("Two assertions share an id".into());
    }
    list.iter().try_for_each(check)
}

/// The tags part the presentation names (`p:custDataLst/p:tags`), resolved
/// through its relationships `rels`: `None` when it names none. A customer
/// data list names at most one tags part (`CT_CustomerDataList`), so only
/// the first `p:tags` counts.
pub(super) fn tags_part(
    presentation: &Element,
    rels: &BTreeMap<String, Relationship>,
) -> Option<(String, String)> {
    let relationship = presentation
        .child("custDataLst")?
        .child("tags")?
        .attr("r:id")?;
    let target = rels
        .get(relationship)
        .filter(|rel| !rel.external && rel.kind.ends_with("/tags"))?;
    let part = xml::resolve_part(super::parts::PRESENTATION, &target.target).ok()?;
    Some((part, relationship.to_owned()))
}

/// The assertions the presentation stores: empty without any, and a
/// warning when they cannot be read.
pub(super) fn read(
    package: &Package,
    presentation: &Element,
    rels: &BTreeMap<String, Relationship>,
) -> (Vec<SlidesAssertion>, Option<String>) {
    let stored =
        tags_part(presentation, rels).and_then(|(part, _)| read_part(&part, package.part(&part)?));
    match stored {
        None => (Vec::new(), None),
        Some(Ok(list)) => (list, None),
        Some(Err(reason)) => (
            Vec::new(),
            Some(format!(
                "The deck's assertions cannot be read ({reason}); they are kept as they are and not evaluated, and adding or removing an assertion refuses"
            )),
        ),
    }
}

/// The assertions `bytes`, the tags part `part`, holds: `None` without
/// `ASSERTIONS_TAG`, the reason when they cannot be read.
pub(super) fn read_part(part: &str, bytes: &[u8]) -> Option<Result<Vec<SlidesAssertion>, String>> {
    let named = bytes
        .windows(ASSERTIONS_TAG.len())
        .any(|window| window.eq_ignore_ascii_case(ASSERTIONS_TAG.as_bytes()));
    if !named {
        return None;
    }
    if bytes.len() > MAX_ASSERTION_DATA_BYTES {
        return Some(Err(format!(
            "{part} exceeds {} KiB",
            MAX_ASSERTION_DATA_BYTES / 1024
        )));
    }
    let root = match std::str::from_utf8(bytes)
        .map_err(|_| format!("{part} is not UTF-8"))
        .and_then(|text| {
            xml::parse(text).map_err(|error| format!("{part} is not XML ({})", error.message))
        }) {
        Ok(root) => root,
        Err(reason) => return Some(Err(reason)),
    };
    if root.name != "tagLst" {
        return Some(Err(format!("{part} is not a tag list")));
    }
    let value = assertions_tag(&root)?.attr("val").unwrap_or_default();
    Some(
        serde_json::from_str::<Vec<SlidesAssertion>>(value)
            .map_err(|error| format!("its data in {part} is not an assertion list ({error})"))
            .and_then(|list| {
                check_list(&list)
                    .map(|_| list)
                    .map_err(|reason| format!("its data in {part} is not allowed ({reason})"))
            }),
    )
}

/// The `p:tag` of `root`, a tag list, named `ASSERTIONS_TAG`; PowerPoint
/// writes tag names in capitals, so the name is matched regardless of case.
pub(super) fn assertions_tag(root: &Element) -> Option<&Element> {
    root.children.iter().find(|tag| {
        tag.name == "tag"
            && tag
                .attr("name")
                .is_some_and(|name| name.eq_ignore_ascii_case(ASSERTIONS_TAG))
    })
}

/// `list` as the tag's value holds it.
pub(super) fn tag_value(list: &[SlidesAssertion]) -> String {
    serde_json::to_string(list).expect("an assertion list serializes")
}

/// Whether `scope` names any of `parts`: a deck scope names every slide.
pub(super) fn intersects(scope: &SlidesAssertionScope, parts: &BTreeSet<String>) -> bool {
    match scope {
        SlidesAssertionScope::Deck {} => !parts.is_empty(),
        SlidesAssertionScope::Slides { parts: named } => {
            named.iter().any(|part| parts.contains(part))
        }
        SlidesAssertionScope::Shapes { anchors } => {
            anchors.iter().any(|anchor| parts.contains(&anchor.part))
        }
    }
}

impl SlidesDocument {
    /// Every assertion the deck stores (`SlidesDescriptor::assertions`),
    /// evaluated against this revision, in stored order.
    pub fn evaluate_assertions(&self) -> Vec<SlidesAssertionResult> {
        self.descriptor
            .assertions
            .iter()
            .map(|assertion| evaluate(self, assertion))
            .collect()
    }
}

/// `assertion` evaluated against `document`.
pub(super) fn evaluate(
    document: &SlidesDocument,
    assertion: &SlidesAssertion,
) -> SlidesAssertionResult {
    let mut tally = Tally::default();
    let predicate = &assertion.predicate;
    let slides = &document.descriptor.slides;
    let find_slide = |part: &str| slides.iter().find(|slide| slide.part == part);
    if !matches!(predicate, SlidesAssertionPredicate::LinkedFigureResolves {}) {
        match &assertion.scope {
            SlidesAssertionScope::Deck {} => {
                for slide in slides {
                    judge_slide(document, slide, predicate, &mut tally);
                }
            }
            SlidesAssertionScope::Slides { parts } => {
                for part in parts {
                    match find_slide(part) {
                        Some(slide) => judge_slide(document, slide, predicate, &mut tally),
                        None => {
                            tally.add(gone(part, None, "no slide in this revision is this part"))
                        }
                    }
                }
            }
            SlidesAssertionScope::Shapes { anchors } => {
                for anchor in anchors {
                    let shape = find_slide(&anchor.part).and_then(|slide| {
                        slide
                            .shapes
                            .iter()
                            .find(|shape| shape.anchor.shape_id == anchor.shape_id)
                    });
                    match shape {
                        // A named object the predicate cannot read is not
                        // a pass: it holds nothing to check.
                        Some(shape) => {
                            let judged = judge_object(document, shape, predicate, &mut tally)
                                .unwrap_or_else(|| {
                                    (
                                        SlidesAssertionStatus::Stale,
                                        "it holds no text to check".to_owned(),
                                    )
                                });
                            tally.add(subject_of(shape, judged));
                        }
                        None => tally.add(gone(
                            &anchor.part,
                            Some(anchor.clone()),
                            "no object in this revision has this anchor",
                        )),
                    }
                }
            }
        }
    }
    tally.finish(assertion)
}

/// A subject the deck no longer holds: stale.
fn gone(part: &str, anchor: Option<SlidesAnchor>, why: &str) -> SlidesAssertionSubject {
    SlidesAssertionSubject {
        part: part.to_owned(),
        anchor,
        name: String::new(),
        status: SlidesAssertionStatus::Stale,
        detail: why.to_owned(),
    }
}

fn cut(name: &str) -> String {
    name.chars().take(MAX_ASSERTION_NAME_CHARS).collect()
}

fn subject_of(
    shape: &SlideShape,
    (status, detail): (SlidesAssertionStatus, String),
) -> SlidesAssertionSubject {
    SlidesAssertionSubject {
        part: shape.anchor.part.clone(),
        anchor: Some(shape.anchor.clone()),
        name: cut(&shape.name),
        status,
        detail,
    }
}

/// Judge `slide` for a deck or slides scope: the slide itself for
/// `has_title`, else each of its objects the predicate applies to.
fn judge_slide(
    document: &SlidesDocument,
    slide: &Slide,
    predicate: &SlidesAssertionPredicate,
    tally: &mut Tally,
) {
    if matches!(predicate, SlidesAssertionPredicate::HasTitle {}) {
        let title = slide.shapes.iter().find(|shape| {
            shape
                .placeholder
                .as_deref()
                .is_some_and(|ph| ph.starts_with("title:") || ph.starts_with("ctrTitle:"))
        });
        let (status, detail) = match title {
            Some(shape) if !shape.text().trim().is_empty() => (
                SlidesAssertionStatus::Pass,
                format!("its title placeholder '{}' holds text", cut(&shape.name)),
            ),
            Some(shape) => (
                SlidesAssertionStatus::Fail,
                format!("its title placeholder '{}' is empty", cut(&shape.name)),
            ),
            None => (
                SlidesAssertionStatus::Fail,
                "it has no title placeholder".to_owned(),
            ),
        };
        tally.add(SlidesAssertionSubject {
            part: slide.part.clone(),
            anchor: title.map(|shape| shape.anchor.clone()),
            name: cut(&slide.title),
            status,
            detail,
        });
        return;
    }
    for shape in &slide.shapes {
        if let Some(judged) = judge_object(document, shape, predicate, tally) {
            tally.add(subject_of(shape, judged));
        }
    }
}

/// Judge one slide object; `None` when the predicate does not apply to it
/// (text predicates on an object without text).
fn judge_object(
    document: &SlidesDocument,
    shape: &SlideShape,
    predicate: &SlidesAssertionPredicate,
    tally: &mut Tally,
) -> Option<(SlidesAssertionStatus, String)> {
    match predicate {
        SlidesAssertionPredicate::TextFits {} => text_fits(shape, tally),
        SlidesAssertionPredicate::WithinSafeMargin { inset_pt } => {
            Some(within_margin(document, shape, *inset_pt))
        }
        SlidesAssertionPredicate::FontsWithin { families } => judge_runs(
            shape,
            |run| {
                if unresolved_typeface(&run.source_family) {
                    None
                } else {
                    Some(
                        families
                            .iter()
                            .any(|family| family.eq_ignore_ascii_case(&run.source_family))
                            .then_some(())
                            .ok_or_else(|| run.source_family.clone()),
                    )
                }
            },
            ("typeface", "typefaces"),
        ),
        SlidesAssertionPredicate::ColorsWithin { colors } => judge_runs(
            shape,
            |run| {
                if run.color_source == SlideTextColorSource::Unresolved {
                    None
                } else {
                    Some(
                        colors
                            .iter()
                            .any(|color| color.eq_ignore_ascii_case(&run.color))
                            .then_some(())
                            .ok_or_else(|| run.color.to_ascii_uppercase()),
                    )
                }
            },
            ("colour", "colours"),
        ),
        // Slide-level and uncomputable predicates never reach an object.
        SlidesAssertionPredicate::HasTitle {}
        | SlidesAssertionPredicate::LinkedFigureResolves {} => None,
    }
}

/// Whether an object's text fits as `render` measures it, with the faces
/// measured recorded in `tally`.
fn text_fits(shape: &SlideShape, tally: &mut Tally) -> Option<(SlidesAssertionStatus, String)> {
    let stale = |why: &str| Some((SlidesAssertionStatus::Stale, why.to_owned()));
    if shape.opaque_kind.is_some() || !shape.members.is_empty() {
        let mut runs = Vec::new();
        let mut unseen = false;
        collect_runs(shape, &mut runs, &mut unseen);
        if runs.is_empty() && !unseen {
            return None;
        }
        return stale(if shape.opaque_kind.is_some() {
            "it is retained, so the preview does not lay out its text"
        } else {
            "the preview does not measure the text of a group's or chart's members"
        });
    }
    if let Some(table) = &shape.table {
        let text = table.rows.iter().flat_map(|row| &row.cells).any(|cell| {
            cell.paragraphs
                .iter()
                .any(|paragraph| has_text(&paragraph.runs))
        });
        return text.then_some(()).and_then(|_| {
            stale("table cells are not measured: PowerPoint grows a row to fit its text")
        });
    }
    if !shape
        .paragraphs
        .iter()
        .any(|paragraph| has_text(&paragraph.runs))
    {
        return None;
    }
    let (Some(rect), Some(body)) = (shape.rect, shape.text_body.as_ref()) else {
        return stale("it has no box to measure its text in");
    };
    let laid = layout::layout_text(shape, &rect)?;
    let faces = laid
        .faces
        .iter()
        .map(face_label)
        .collect::<Vec<_>>()
        .join(", ");
    for face in &laid.faces {
        if !tally.measured_with.contains(face) {
            tally.measured_with.push(face.clone());
        }
    }
    let room_width = rect.width - body.left_inset - body.right_inset;
    let room_height = rect.height - body.top_inset - body.bottom_inset;
    Some(match laid.status {
        SlideTextFitStatus::FitsPreview => (
            SlidesAssertionStatus::Pass,
            format!(
                "fits: {:.1} pt of text in {room_height:.1} pt of room, measured in {faces}",
                laid.height
            ),
        ),
        SlideTextFitStatus::ShrunkByAutofit => (
            SlidesAssertionStatus::Pass,
            format!(
                "fits at the {}% scale its autofit stores, measured in {faces}",
                body.font_scale
            ),
        ),
        SlideTextFitStatus::Overflow => {
            let mut over = Vec::new();
            if laid.width > room_width + FIT_TOLERANCE {
                over.push(format!(
                    "a line is {:.1} pt wide in {room_width:.1} pt",
                    laid.width
                ));
            }
            if laid.height > room_height + FIT_TOLERANCE || over.is_empty() {
                over.push(format!(
                    "its lines are {:.1} pt tall in {room_height:.1} pt",
                    laid.height
                ));
            }
            (
                SlidesAssertionStatus::Fail,
                format!("overflows: {}, measured in {faces}", over.join(" and ")),
            )
        }
        SlideTextFitStatus::UnmeasuredGlyphs => (
            SlidesAssertionStatus::Stale,
            format!("the preview faces ({faces}) lack glyphs for some of its text, so its extent is unknown"),
        ),
        SlideTextFitStatus::UnsupportedLayout => (
            SlidesAssertionStatus::Stale,
            "the preview does not measure it: vertical or multi-column text, or a bullet it cannot place".to_owned(),
        ),
    })
}

/// "Carlito for Calibri", "Inter substitute metrics for Futura".
fn face_label(measured: &SlideMeasuringFace) -> String {
    match measured.metrics {
        SlideFaceMetrics::Same => measured.face.clone(),
        SlideFaceMetrics::MetricCompatible => {
            format!("{} for {}", measured.face, measured.source_family)
        }
        SlideFaceMetrics::InterSubstitute => {
            format!("Inter substitute metrics for {}", measured.source_family)
        }
    }
}

/// Whether `shape`'s box, turned by its rotation, keeps `inset` points
/// from every edge of the slide.
fn within_margin(
    document: &SlidesDocument,
    shape: &SlideShape,
    inset: f64,
) -> (SlidesAssertionStatus, String) {
    let Some(rect) = shape.rect else {
        return (
            SlidesAssertionStatus::Stale,
            "it has no box the reader can place".to_owned(),
        );
    };
    let (sin, cos) = rect.rotation.to_radians().sin_cos();
    let half_width = (rect.width * cos).abs() / 2.0 + (rect.height * sin).abs() / 2.0;
    let half_height = (rect.width * sin).abs() / 2.0 + (rect.height * cos).abs() / 2.0;
    let (x, y) = (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
    let (width, height) = (document.descriptor.width, document.descriptor.height);
    let crossings: Vec<String> = [
        ("left", inset - (x - half_width)),
        ("top", inset - (y - half_height)),
        ("right", (x + half_width) - (width - inset)),
        ("bottom", (y + half_height) - (height - inset)),
    ]
    .into_iter()
    .filter(|(_, by)| *by > FIT_TOLERANCE)
    .map(|(edge, by)| format!("{edge} by {by:.1} pt"))
    .collect();
    if crossings.is_empty() {
        (
            SlidesAssertionStatus::Pass,
            format!("lies within the {inset} pt margin"),
        )
    } else {
        (
            SlidesAssertionStatus::Fail,
            format!("crosses the {inset} pt margin: {}", crossings.join(", ")),
        )
    }
}

/// Judge every visible run of `shape` (its paragraphs, table cells and
/// group members) with `allowed`: `Some(Ok)` for an allowed value,
/// `Some(Err(value))` for one outside the list, `None` for one the reader
/// does not resolve. `None` when the object has no text.
fn judge_runs(
    shape: &SlideShape,
    allowed: impl Fn(&SlideTextRun) -> Option<Result<(), String>>,
    (one, many): (&str, &str),
) -> Option<(SlidesAssertionStatus, String)> {
    let mut runs = Vec::new();
    let mut unseen = false;
    collect_runs(shape, &mut runs, &mut unseen);
    if runs.is_empty() && !unseen {
        return None;
    }
    let mut outside = BTreeSet::new();
    let mut unresolved = 0;
    for run in &runs {
        match allowed(run) {
            Some(Ok(())) => {}
            Some(Err(value)) => {
                outside.insert(value);
            }
            None => unresolved += 1,
        }
    }
    Some(if !outside.is_empty() {
        let listed: Vec<_> = outside
            .iter()
            .take(MAX_ASSERTION_VALUES)
            .map(|value| cut(value))
            .collect();
        (
            SlidesAssertionStatus::Fail,
            format!(
                "uses the {} {}, outside the list",
                if outside.len() == 1 { one } else { many },
                listed.join(", ")
            ),
        )
    } else if unseen {
        (
            SlidesAssertionStatus::Stale,
            format!("it is or holds a retained object whose text's {many} are not read"),
        )
    } else if unresolved > 0 {
        (
            SlidesAssertionStatus::Stale,
            format!(
                "the reader does not resolve the {one} of {unresolved} of its {} runs",
                runs.len()
            ),
        )
    } else {
        (
            SlidesAssertionStatus::Pass,
            format!("all {} runs use listed {many}", runs.len()),
        )
    })
}

/// The runs with visible text in `shape`: its paragraphs (a retained
/// object's own text body too), its table cells, and its members at every
/// depth. `unseen` becomes true when any of it is a retained object that
/// may hold text the reader does not read into runs (`hides_text`).
fn collect_runs<'a>(shape: &'a SlideShape, runs: &mut Vec<&'a SlideTextRun>, unseen: &mut bool) {
    if let Some(kind) = shape.opaque_kind {
        *unseen |= hides_text(kind) || !shape.retained_text.is_empty();
    }
    let paragraphs = shape.paragraphs.iter().chain(
        shape
            .table
            .iter()
            .flat_map(|table| &table.rows)
            .flat_map(|row| &row.cells)
            .filter(|cell| !cell.merged)
            .flat_map(|cell| &cell.paragraphs),
    );
    runs.extend(
        paragraphs
            .flat_map(|paragraph| &paragraph.runs)
            .filter(|run| !run.text.trim().is_empty()),
    );
    for member in &shape.members {
        collect_runs(member, runs, unseen);
    }
}

/// Whether a retained object of `kind` can hold text the reader does not
/// read into runs. SmartArt and charts keep theirs in other parts, an OLE
/// object in its embedding, an equation in Office Math, and a retained
/// group, table, alternate content or unknown object in structure the
/// reader does not place. A picture, media, a 3D model, ink or a connector
/// holds none, and a custom or unsupported preset outline holds only its own
/// text body, which is read into runs like any shape's. (A retained object
/// whose text was read only as a string says so by its `retained_text`.)
fn hides_text(kind: SlidesOpaqueKind) -> bool {
    match kind {
        SlidesOpaqueKind::SmartArt
        | SlidesOpaqueKind::Chart
        | SlidesOpaqueKind::OleObject
        | SlidesOpaqueKind::Equation
        | SlidesOpaqueKind::Group
        | SlidesOpaqueKind::Table
        | SlidesOpaqueKind::AlternateContent
        | SlidesOpaqueKind::Unknown => true,
        SlidesOpaqueKind::Image
        | SlidesOpaqueKind::Video
        | SlidesOpaqueKind::Audio
        | SlidesOpaqueKind::Model3d
        | SlidesOpaqueKind::Ink
        | SlidesOpaqueKind::Connector
        | SlidesOpaqueKind::CustomGeometry
        | SlidesOpaqueKind::UnsupportedPresetGeometry => false,
    }
}

/// Subjects judged so far, by verdict.
#[derive(Default)]
struct Tally {
    passed: u32,
    failing: Vec<SlidesAssertionSubject>,
    stale: Vec<SlidesAssertionSubject>,
    measured_with: Vec<SlideMeasuringFace>,
}

impl Tally {
    fn add(&mut self, subject: SlidesAssertionSubject) {
        match subject.status {
            SlidesAssertionStatus::Pass => self.passed += 1,
            SlidesAssertionStatus::Fail => self.failing.push(subject),
            SlidesAssertionStatus::Stale => self.stale.push(subject),
        }
    }

    fn finish(self, assertion: &SlidesAssertion) -> SlidesAssertionResult {
        let count =
            |subjects: &[SlidesAssertionSubject]| u32::try_from(subjects.len()).unwrap_or(u32::MAX);
        let (failed, stale) = (count(&self.failing), count(&self.stale));
        let checked = self.passed.saturating_add(failed).saturating_add(stale);
        let predicate = &assertion.predicate;
        let (status, detail) = if matches!(
            predicate,
            SlidesAssertionPredicate::LinkedFigureResolves {}
        ) {
            (
                SlidesAssertionStatus::Stale,
                "live links to source data are not built, so no linked figure can be resolved: this never passes".to_owned(),
            )
        } else if failed > 0 {
            (
                SlidesAssertionStatus::Fail,
                format!("{failed} of {checked} fail; {stale} not checked"),
            )
        } else if stale > 0 {
            (
                SlidesAssertionStatus::Stale,
                format!("{stale} of {checked} could not be checked; none fail"),
            )
        } else if checked == 0 {
            (
                SlidesAssertionStatus::Stale,
                "nothing in its scope to check".to_owned(),
            )
        } else {
            (SlidesAssertionStatus::Pass, format!("all {checked} pass"))
        };
        let text_fits = matches!(predicate, SlidesAssertionPredicate::TextFits {});
        SlidesAssertionResult {
            assertion: assertion.clone(),
            status,
            detail,
            passed: self.passed,
            failed,
            stale,
            subjects: self
                .failing
                .into_iter()
                .chain(self.stale)
                .take(MAX_ASSERTION_SUBJECTS)
                .collect(),
            measured_with: self.measured_with,
            browser_agreement: text_fits.then_some(SlidesAssertionStatus::Stale),
        }
    }
}
