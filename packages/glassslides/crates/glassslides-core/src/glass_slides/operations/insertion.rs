//! `insert_slide` and `duplicate_slide`: add a slide to the presentation.
//!
//! Part policy for an added slide: a new slide part with its rels part, and
//! for notes a new notes slide with its rels part, each numbered one past
//! any name of that pattern the package, its content types or the
//! transaction so far has used, and each with a content-type override. The
//! presentation gains a relationship, a `sldIdLst` entry (one past the
//! highest id) and, in a sectioned deck, an entry in the section of the
//! slide it follows. Layouts, masters, media and link targets are shared,
//! never copied, and every other part stays byte-identical; a new notes
//! slide (and the notes master a deck without one gets) follows `notes.rs`.
//! A duplicate's links to its source slide or the source's notes (the notes'
//! back-link, a jump to itself) lead into the copy instead.
use super::geometry::off_slide;
use super::layout::layout_root;
use super::notes::{add_notes_slide, notes_wired};
use super::patch::{rewrite_attributes, ApplyContext};
use super::structure::{
    order, ordered_sections, placed_order, refused, sections_follow_slide_order, slide_entry,
    slide_index,
};
use super::text::validate_text;
use super::{find_slide, OpOutcome};
use crate::glass_slides::parts::{
    all_relationships, has_override, has_uri_scheme, next_part_name, next_slide_id,
    relationships_xml, relative_target, slide_list, splice_all, PackageRelationship, PRESENTATION,
    XML_DECLARATION,
};
use crate::glass_slides::{
    slide_title, xml, Package, Slide, SlidesDocument, SlidesError, SlidesErrorKind, LIMITS,
};

const SLIDE_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.slide+xml";
pub(super) const NOTES_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml";
pub(super) const NAMESPACES: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;
/// Relationship kinds a duplicated slide shares with its source. Any other
/// internal target (a chart, an embedded object, a diagram, comments, tags)
/// belongs to one slide, so duplicating refuses.
const SHARED_BY_A_SLIDE_COPY: [&str; 7] = [
    "slideLayout",
    "image",
    "hyperlink",
    "slide",
    "audio",
    "video",
    "media",
];
/// The same for the duplicated slide's notes slide.
const SHARED_BY_A_NOTES_COPY: [&str; 4] = ["notesMaster", "image", "hyperlink", "slide"];

/// What `insert_slide` writes into the new slide.
pub(super) struct SlideContent<'a> {
    pub title: Option<&'a str>,
    /// One paragraph per entry, in the body placeholder.
    pub body: &'a [String],
    /// `Some` adds a notes slide, even for empty notes.
    pub notes: Option<&'a str>,
}

impl SlideContent<'_> {
    fn title(&self) -> &str {
        self.title.unwrap_or_default()
    }

    fn body(&self) -> String {
        self.body.join("\n")
    }
}

pub(super) fn insert_slide(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    layout_part: &str,
    after: Option<&str>,
    content: &SlideContent,
) -> Result<OpOutcome, SlidesError> {
    if let Some(after) = after {
        find_slide(current, after)?;
    }
    for text in [
        content.title(),
        &content.body(),
        content.notes.unwrap_or_default(),
    ] {
        validate_text(text)?;
    }
    let layout = layout_root(&context.package, layout_part)?;
    let placeholders = layout_placeholders(&layout);
    let (title_at, body_at) = text_targets(&placeholders);
    if !content.title().is_empty() && title_at.is_none() {
        return Err(refused(format!(
            "Layout {layout_part} has no title placeholder to hold the title"
        )));
    }
    if !content.body().is_empty() && body_at.is_none() {
        return Err(refused(format!(
            "Layout {layout_part} has no body, content or subtitle placeholder to hold the body"
        )));
    }
    let shapes: String = placeholders
        .iter()
        .enumerate()
        .map(|(index, (shape, placeholder))| {
            let text = if Some(index) == title_at {
                Some(content.title().to_owned())
            } else if Some(index) == body_at {
                Some(content.body())
            } else {
                has_text_frame(placeholder).then(String::new)
            };
            // Shape id 1 is the slide's shape tree itself.
            placeholder_shape(index + 2, shape, placeholder, text.as_deref())
        })
        .collect();
    let taken = context.taken_names()?;
    let slide_part = next_part_name(taken.iter().map(String::as_str), "ppt/slides", "slide");
    let mut relationships = vec![("slideLayout", relative_target(&slide_part, layout_part))];
    let mut overrides = vec![(slide_part.clone(), SLIDE_CONTENT_TYPE)];
    let notes = match content.notes {
        Some(text) => {
            let notes = add_notes_slide(context, &slide_part, text)?;
            relationships.push(("notesSlide", relative_target(&slide_part, &notes.part)));
            overrides.push((notes.part.clone(), NOTES_CONTENT_TYPE));
            Some(notes)
        }
        None => None,
    };
    context.replace(&slide_part, slide_xml(&shapes));
    context.replace(
        &xml::relationship_part(&slide_part),
        relationships_xml(&relationships),
    );
    list_slide(context, current, &slide_part, after, &overrides)?;
    // Every placeholder inherits its box; each must land on the slide.
    let reopened = SlidesDocument::open(context.patched_bytes()?)?;
    if let Some(problem) = misplaced(&reopened, find_slide(&reopened, &slide_part)?) {
        return Err(refused(format!(
            "Layout {layout_part} cannot place a new slide: {problem}"
        )));
    }
    let note = match &notes {
        Some(notes) => format!(
            "inserted {slide_part} from {layout_part} with {}",
            notes.describe()
        ),
        None => format!("inserted {slide_part} from {layout_part}; it has no notes part"),
    };
    Ok(OpOutcome::created(slide_part, note))
}

/// The new slide is listed where asked, the sections (if any) still list
/// every slide in slide order, and the slide is bound to the layout, holds
/// one placeholder per layout placeholder with the requested text, lies on
/// the slide, and has notes exactly when asked. Which of two adjacent
/// sections holds a slide added at their boundary is not checked.
pub(super) fn verify_insert_slide(
    document: &SlidesDocument,
    current: &SlidesDocument,
    layout_part: &str,
    after: Option<&str>,
    content: &SlideContent,
) -> Result<bool, SlidesError> {
    let Some(slide) = created_slide(document, current) else {
        return Ok(false);
    };
    if order(document) != placed_order(current, &slide.part, after)
        || slide.layout_part.as_deref() != Some(layout_part)
        || misplaced(document, slide).is_some()
    {
        return Ok(false);
    }
    let package = Package::open(document.source_bytes(), LIMITS)?;
    let layout = xml::parse(package.xml(layout_part)?)?;
    let placeholders = layout_placeholders(&layout);
    let (title_at, body_at) = text_targets(&placeholders);
    if slide.shapes.len() != placeholders.len() {
        return Ok(false);
    }
    for (index, (shape, (_, placeholder))) in slide.shapes.iter().zip(&placeholders).enumerate() {
        let label = format!(
            "{}:{}",
            placeholder_type(placeholder),
            placeholder.attr("idx").unwrap_or("0")
        );
        let text = if Some(index) == title_at {
            content.title().to_owned()
        } else if Some(index) == body_at {
            content.body()
        } else {
            String::new()
        };
        if shape.placeholder.as_deref() != Some(label.as_str()) || shape.text() != text {
            return Ok(false);
        }
    }
    if !has_override(&package, &slide.part)? || !sections_follow_slide_order(&package, document)? {
        return Ok(false);
    }
    match (content.notes, slide.notes_part.as_deref()) {
        (Some(text), Some(notes)) => {
            Ok(slide.notes == text && notes_wired(&package, current, slide, notes)?)
        }
        (None, None) => Ok(true),
        _ => Ok(false),
    }
}

pub(super) fn duplicate_slide(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    part: &str,
    after: Option<&str>,
) -> Result<OpOutcome, SlidesError> {
    let slide = find_slide(current, part)?;
    if let Some(after) = after {
        find_slide(current, after)?;
    }
    let taken = context.taken_names()?;
    let names = || taken.iter().map(String::as_str);
    let copy = next_part_name(names(), directory(part), "slide");
    let notes_copy = slide
        .notes_part
        .as_deref()
        .map(|notes| next_part_name(names(), directory(notes), "notesSlide"));
    // Links to the source slide or its notes, from either, lead into the copy.
    let renames: Vec<(&str, &str)> = std::iter::once((part, copy.as_str()))
        .chain(slide.notes_part.as_deref().zip(notes_copy.as_deref()))
        .collect();
    let mut written = vec![(copy.clone(), context.package.xml(part)?.to_owned())];
    let mut overrides = vec![(copy.clone(), SLIDE_CONTENT_TYPE)];
    let slide_rels = xml::relationship_part(part);
    if context.package.has_part(&slide_rels) {
        written.push((
            xml::relationship_part(&copy),
            copied_relationships(
                context.package.xml(&slide_rels)?,
                (part, &copy),
                &SHARED_BY_A_SLIDE_COPY,
                &renames,
            )?,
        ));
    }
    if let Some((notes, notes_copy)) = slide.notes_part.as_deref().zip(notes_copy.as_deref()) {
        written.push((
            notes_copy.to_owned(),
            context.package.xml(notes)?.to_owned(),
        ));
        let notes_rels = xml::relationship_part(notes);
        if context.package.has_part(&notes_rels) {
            written.push((
                xml::relationship_part(notes_copy),
                copied_relationships(
                    context.package.xml(&notes_rels)?,
                    (notes, notes_copy),
                    &SHARED_BY_A_NOTES_COPY,
                    &renames,
                )?,
            ));
        }
        overrides.push((notes_copy.to_owned(), NOTES_CONTENT_TYPE));
    }
    for (name, xml) in written {
        context.replace(&name, xml);
    }
    list_slide(context, current, &copy, after, &overrides)?;
    let note = match &notes_copy {
        Some(notes) => format!("copied {part} to {copy} with notes part {notes}"),
        None => format!("copied {part} to {copy}; it has no notes part"),
    };
    Ok(OpOutcome::created(copy, note))
}

/// The copy is listed where asked, the sections (if any) still list every
/// slide in slide order, and the copy reads exactly as its source (same
/// shapes, text, geometry, layout, media and notes) under its own part, id
/// and notes part; the source is unchanged; and the copy's relationships
/// reach what the source's do, with itself and its own notes in place of
/// the source slide and the source's notes. As for an insert, the section
/// chosen at a boundary is not checked.
pub(super) fn verify_duplicate_slide(
    document: &SlidesDocument,
    current: &SlidesDocument,
    part: &str,
    after: Option<&str>,
) -> Result<bool, SlidesError> {
    let Some(copy) = created_slide(document, current) else {
        return Ok(false);
    };
    let source = find_slide(current, part)?;
    if order(document) != placed_order(current, &copy.part, after)
        || find_slide(document, part)? != source
        || copy.notes_part.is_some() != source.notes_part.is_some()
        || (copy.notes_part.is_some() && copy.notes_part == source.notes_part)
    {
        return Ok(false);
    }
    let mut expected = source.clone();
    expected.part.clone_from(&copy.part);
    expected.id.clone_from(&copy.id);
    expected.notes_part.clone_from(&copy.notes_part);
    // A background of the slide's own names the slide; its warnings do not.
    if expected.background_fill.part.as_ref() == Some(&source.part) {
        expected.background_fill.part = Some(copy.part.clone());
    }
    for shape in &mut expected.shapes {
        shape.anchor.part.clone_from(&copy.part);
    }
    expected.title = slide_title(&expected.shapes, &expected.id);
    if *copy != expected {
        return Ok(false);
    }
    let package = Package::open(document.source_bytes(), LIMITS)?;
    if !sections_follow_slide_order(&package, document)? {
        return Ok(false);
    }
    let relationships = all_relationships(&package)?;
    let renamed = |target: String| {
        if target == source.part {
            copy.part.clone()
        } else if Some(&target) == source.notes_part.as_ref() {
            copy.notes_part.clone().unwrap_or(target)
        } else {
            target
        }
    };
    let pairs = std::iter::once((source.part.as_str(), copy.part.as_str()))
        .chain(source.notes_part.as_deref().zip(copy.notes_part.as_deref()));
    for (original, duplicate) in pairs {
        let expected: Vec<String> = sorted(
            link_targets(&relationships, original)
                .into_iter()
                .map(renamed)
                .collect(),
        );
        if link_targets(&relationships, duplicate) != expected
            || !has_override(&package, duplicate)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The internal targets of `owner`'s relationships, sorted.
fn link_targets(relationships: &[PackageRelationship], owner: &str) -> Vec<String> {
    sorted(
        relationships
            .iter()
            .filter(|rel| rel.source == owner)
            .filter_map(|rel| rel.target.clone())
            .collect(),
    )
}

fn sorted(mut values: Vec<String>) -> Vec<String> {
    values.sort();
    values
}

/// A copy of `source`, the rels part of `owner`, for `owner_copy`. A
/// relationship whose target `renames` maps (from, to) points at `to`;
/// external ones and internal ones of a `shared` kind keep their target;
/// any other refuses, naming its kind.
fn copied_relationships(
    source: &str,
    (owner, owner_copy): (&str, &str),
    shared: &[&str],
    renames: &[(&str, &str)],
) -> Result<String, SlidesError> {
    let root = xml::parse(source)?;
    let mut edits = Vec::new();
    for node in root
        .children
        .iter()
        .filter(|node| node.name == "Relationship")
    {
        let target = node.attr("Target").unwrap_or_default();
        if node.attr("TargetMode") == Some("External") || has_uri_scheme(target) {
            continue;
        }
        let id = node.attr("Id").unwrap_or_default();
        let kind = node
            .attr("Type")
            .and_then(|kind| kind.rsplit_once('/'))
            .map_or("", |(_, kind)| kind);
        let target = xml::resolve_part(owner, target).map_err(|error| {
            refused(format!(
                "{owner} relationship {id} has a target GlassSlides cannot resolve ({})",
                error.message
            ))
        })?;
        match renames.iter().find(|(from, _)| target == *from) {
            Some((_, to)) => {
                edits.push((
                    node.span.clone(),
                    rewrite_attributes(source, node, &[("Target", relative_target(owner_copy, to))])?,
                ));
            }
            None if shared.contains(&kind) => {}
            None => {
                return Err(refused(format!(
                    "{owner} has a {kind} relationship ({id}) to {target}; that part belongs to one slide, so the slide cannot be duplicated. Slides with charts, embedded objects, diagrams, comments or tags cannot be duplicated yet"
                )))
            }
        }
    }
    Ok(splice_all(source, edits))
}

fn directory(part: &str) -> &str {
    part.rsplit_once('/').map_or("", |(directory, _)| directory)
}

/// List the new slide `part` in the presentation just after `after`, or
/// first: a presentation relationship, a `sldIdLst` entry, a section entry
/// beside the slide it follows (or first in the first section), and the
/// content-type `overrides` of its new parts.
fn list_slide(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    part: &str,
    after: Option<&str>,
    overrides: &[(String, &str)],
) -> Result<(), SlidesError> {
    let relationship_id = context.add_relationship(PRESENTATION, "slide", part)?;
    let source = context.package.xml(PRESENTATION)?.to_string();
    let presentation = xml::parse(&source)?;
    let slide_id = next_slide_id(&slide_list(&presentation))?;
    let first = slide_entry(&presentation, current, 0)?;
    let reference = first
        .attrs
        .keys()
        .find(|key| key.ends_with(":id"))
        .ok_or_else(|| {
            SlidesError::new(
                SlidesErrorKind::Malformed,
                "The presentation's slide list names no slide relationship",
            )
        })?;
    let target = after.map(|after| slide_index(current, after));
    let at = match target {
        Some(index) => slide_entry(&presentation, current, index)?.span.end,
        None => first.span.start,
    };
    let mut edits = vec![(
        at..at,
        format!(
            r#"<{} id="{slide_id}" {reference}="{relationship_id}"/>"#,
            first.qualified
        ),
    )];
    if let Some(listed) = ordered_sections(&presentation, current)? {
        let at = match target {
            Some(index) => listed[index].span.end,
            None => listed[0].span.start,
        };
        edits.push((
            at..at,
            format!(r#"<{} id="{slide_id}"/>"#, listed[0].qualified),
        ));
    }
    context.replace(PRESENTATION, splice_all(&source, edits));
    context.add_overrides(overrides)
}

/// The one slide `document` lists that `current` does not.
fn created_slide<'a>(document: &'a SlidesDocument, current: &SlidesDocument) -> Option<&'a Slide> {
    let before = order(current);
    let mut added = document
        .descriptor
        .slides
        .iter()
        .filter(|slide| !before.contains(&slide.part.as_str()));
    let slide = added.next()?;
    added.next().is_none().then_some(slide)
}

/// The layout placeholders a new slide gets one of each: every placeholder
/// shape in the layout's shape tree except the date, footer and slide
/// number, in layout order, as `(shape, ph)`.
fn layout_placeholders(layout: &xml::Element) -> Vec<(&xml::Element, &xml::Element)> {
    layout
        .first("spTree")
        .map(|tree| {
            tree.children
                .iter()
                .filter(|node| node.name == "sp")
                .filter_map(|shape| {
                    let placeholder = shape.child("nvSpPr")?.child("nvPr")?.child("ph")?;
                    Some((shape, placeholder))
                })
                .filter(|(_, placeholder)| {
                    !matches!(placeholder_type(placeholder), "dt" | "ftr" | "sldNum")
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The schema default for a placeholder without `type` is `obj`.
pub(super) fn placeholder_type(placeholder: &xml::Element) -> &str {
    placeholder.attr("type").unwrap_or("obj")
}

/// Placeholders that hold text, as PowerPoint and python-pptx give them a
/// text body: titles, subtitles, bodies and content placeholders.
fn has_text_frame(placeholder: &xml::Element) -> bool {
    matches!(
        placeholder_type(placeholder),
        "title" | "ctrTitle" | "subTitle" | "body" | "obj"
    )
}

/// Which placeholders take the title and the body: the first title or
/// centred title, and the first body, content or subtitle placeholder.
fn text_targets(placeholders: &[(&xml::Element, &xml::Element)]) -> (Option<usize>, Option<usize>) {
    let find = |kinds: &[&str]| {
        placeholders
            .iter()
            .position(|(_, placeholder)| kinds.contains(&placeholder_type(placeholder)))
    };
    (
        find(&["title", "ctrTitle"]),
        find(&["body", "obj", "subTitle"]),
    )
}

/// A slide placeholder instance of the layout placeholder `(shape, ph)`: its
/// name and `type`, `orient`, `sz` and `idx`, an empty shape-properties
/// element so the box is inherited, and `text` (one paragraph per line) when
/// it holds text.
pub(super) fn placeholder_shape(
    id: usize,
    shape: &xml::Element,
    placeholder: &xml::Element,
    text: Option<&str>,
) -> String {
    let name = shape
        .first("cNvPr")
        .and_then(|node| node.attr("name"))
        .unwrap_or_default();
    let attributes: String = ["type", "orient", "sz", "idx"]
        .iter()
        .filter_map(|key| {
            placeholder
                .attr(key)
                .map(|value| format!(r#" {key}="{}""#, xml::escape(value)))
        })
        .collect();
    let body = text
        .map(|text| {
            format!(
                "<p:txBody><a:bodyPr/><a:lstStyle/>{}</p:txBody>",
                paragraphs(text)
            )
        })
        .unwrap_or_default();
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="{}"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr><p:ph{attributes}/></p:nvPr></p:nvSpPr><p:spPr/>{body}</p:sp>"#,
        xml::escape(name)
    )
}

/// `text` as DrawingML paragraphs, one per line; an empty line is an empty
/// paragraph.
fn paragraphs(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            if line.is_empty() {
                "<a:p/>".to_owned()
            } else {
                format!("<a:p><a:r><a:t>{}</a:t></a:r></a:p>", xml::escape(line))
            }
        })
        .collect()
}

fn slide_xml(shapes: &str) -> String {
    format!(
        r#"{XML_DECLARATION}<p:sld {NAMESPACES}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{shapes}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"#
    )
}

/// Why a placeholder on the new `slide` would not show on it: no box, or a
/// box (rotated about its centre) that leaves the slide. `None` when every
/// placeholder lies on the slide.
fn misplaced(document: &SlidesDocument, slide: &Slide) -> Option<String> {
    slide
        .shapes
        .iter()
        .find_map(|shape| off_slide(document, shape))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass_slides::{SlidesOperation, SlidesTransaction};
    use crate::opc_package::{save_patched, PartPatches};

    const REPORT: &[u8] = include_bytes!("../../../fixtures/slides/report.pptx");
    const SLIDE_1: &str = "ppt/slides/slide1.xml";
    const SLIDE_3: &str = "ppt/slides/slide3.xml";
    const TITLE_ONLY: &str = "ppt/slideLayouts/slideLayout6.xml";

    fn applied(current: &SlidesDocument, operation: SlidesOperation) -> SlidesDocument {
        let transaction = SlidesTransaction {
            base_revision: current.revision().clone(),
            actor: None,
            edits: vec![operation],
        };
        current.apply(&transaction).unwrap().0
    }

    /// `document` with `part`'s XML rewritten by replacing `find` once.
    fn tampered(
        document: &SlidesDocument,
        part: &str,
        find: &str,
        replace: &str,
    ) -> SlidesDocument {
        let package = Package::open(document.source_bytes(), LIMITS).unwrap();
        let xml = package.xml(part).unwrap();
        assert_eq!(xml.matches(find).count(), 1, "{find} in {part}");
        let patches = PartPatches::from([(
            part.to_owned(),
            Some(xml.replace(find, replace).into_bytes()),
        )]);
        SlidesDocument::open(save_patched(document.source_bytes(), &patches).unwrap()).unwrap()
    }

    #[test]
    fn an_insert_that_misplaces_or_miswrites_the_slide_fails_verification() {
        let current = SlidesDocument::open(REPORT.to_vec()).unwrap();
        let content = SlideContent {
            title: Some("Appendix"),
            body: &[],
            notes: Some("Notes"),
        };
        let inserted = applied(
            &current,
            SlidesOperation::InsertSlide {
                layout_part: TITLE_ONLY.into(),
                after: Some(SLIDE_1.into()),
                title: Some("Appendix".into()),
                body: Vec::new(),
                notes: Some("Notes".into()),
            },
        );
        let verify = |document: &SlidesDocument| {
            verify_insert_slide(document, &current, TITLE_ONLY, Some(SLIDE_1), &content).unwrap()
        };
        assert!(verify(&inserted));
        let listed = r#"<p:sldId id="256" r:id="rId7"/><p:sldId id="258" r:id="rId10"/>"#;
        for candidate in [
            // Listed first instead of after slide 1.
            tampered(
                &inserted,
                "ppt/presentation.xml",
                listed,
                r#"<p:sldId id="258" r:id="rId10"/><p:sldId id="256" r:id="rId7"/>"#,
            ),
            // The title text differs from the request.
            tampered(&inserted, SLIDE_3, "Appendix", "Appendi"),
            // The new slide has no content-type override.
            tampered(
                &inserted,
                "[Content_Types].xml",
                r#"<Override PartName="/ppt/slides/slide3.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>"#,
                "",
            ),
            // The title placeholder carries its own box off the slide.
            tampered(
                &inserted,
                SLIDE_3,
                "<p:spPr/>",
                r#"<p:spPr><a:xfrm><a:off x="0" y="5000000"/><a:ext cx="100" cy="1000000"/></a:xfrm></p:spPr>"#,
            ),
        ] {
            assert!(!verify(&candidate));
        }
        // Asked without notes, a slide with a notes part fails.
        let without_notes = SlideContent {
            notes: None,
            ..content
        };
        assert!(!verify_insert_slide(
            &inserted,
            &current,
            TITLE_ONLY,
            Some(SLIDE_1),
            &without_notes
        )
        .unwrap());
    }

    #[test]
    fn an_added_slide_missing_from_its_section_fails_verification() {
        use crate::glass_slides::structure_tests::sectioned;
        let (intro, detail) = (r#"<p14:sldId id="256"/>"#, r#"<p14:sldId id="257"/>"#);
        let current = SlidesDocument::open(sectioned(intro, detail)).unwrap();
        let content = SlideContent {
            title: None,
            body: &[],
            notes: None,
        };
        let inserted = applied(
            &current,
            SlidesOperation::InsertSlide {
                layout_part: TITLE_ONLY.into(),
                after: Some(SLIDE_1.into()),
                title: None,
                body: Vec::new(),
                notes: None,
            },
        );
        let copied = applied(
            &current,
            SlidesOperation::DuplicateSlide {
                part: SLIDE_1.into(),
                after: Some(SLIDE_1.into()),
            },
        );
        let verify_insert = |document: &SlidesDocument| {
            verify_insert_slide(document, &current, TITLE_ONLY, Some(SLIDE_1), &content).unwrap()
        };
        let verify_copy = |document: &SlidesDocument| {
            verify_duplicate_slide(document, &current, SLIDE_1, Some(SLIDE_1)).unwrap()
        };
        assert!(verify_insert(&inserted));
        assert!(verify_copy(&copied));
        let listed = r#"<p14:sldId id="256"/><p14:sldId id="258"/>"#;
        for (verify, added) in [
            (
                &verify_insert as &dyn Fn(&SlidesDocument) -> bool,
                &inserted,
            ),
            (&verify_copy, &copied),
        ] {
            // The new slide's section entry is dropped, or listed out of
            // slide order.
            let dropped = tampered(added, PRESENTATION, listed, intro);
            let misplaced = tampered(
                &dropped,
                PRESENTATION,
                detail,
                r#"<p14:sldId id="257"/><p14:sldId id="258"/>"#,
            );
            assert!(!verify(&dropped));
            assert!(!verify(&misplaced));
        }
    }

    #[test]
    fn a_duplicate_wired_to_its_source_fails_verification() {
        let current = SlidesDocument::open(REPORT.to_vec()).unwrap();
        let copied = applied(
            &current,
            SlidesOperation::DuplicateSlide {
                part: SLIDE_1.into(),
                after: None,
            },
        );
        let verify = |document: &SlidesDocument| {
            verify_duplicate_slide(document, &current, SLIDE_1, None).unwrap()
        };
        assert!(verify(&copied));
        for candidate in [
            // The copied notes still name the source slide.
            tampered(
                &copied,
                "ppt/notesSlides/_rels/notesSlide3.xml.rels",
                "../slides/slide3.xml",
                "../slides/slide1.xml",
            ),
            // The copy still uses the source's notes slide.
            tampered(
                &copied,
                "ppt/slides/_rels/slide3.xml.rels",
                "../notesSlides/notesSlide3.xml",
                "../notesSlides/notesSlide1.xml",
            ),
            // The copy's text drifted from its source.
            tampered(&copied, SLIDE_3, "Revenue increased 12%", "Revenue fell"),
        ] {
            assert!(!verify(&candidate));
        }
    }
}
