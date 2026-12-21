//! `delete_slide` and `move_slide`: change which slides the presentation
//! lists and in what order.
//!
//! Part policy for a deleted slide: the slide, its rels part and its own
//! notes slide (with the notes' rels part) leave the package, together with
//! their `[Content_Types].xml` overrides, the presentation relationship and
//! the `sldIdLst` and `p14:sectionLst` entries. Everything the slide or its
//! notes pointed at (layouts, the notes master, images, media, charts,
//! comments, tags) stays byte-identical in the package; the receipt lists
//! the ones, and what they use in turn, that nothing live reaches any more.
//! `docProps/app.xml` counts are left as they are. A slide something else
//! still links to refuses deletion rather than leave a dangling
//! relationship.
use super::patch::ApplyContext;
use super::{find_slide, Changed, OpOutcome};
use crate::glass_slides::parts::{
    all_relationships, has_override, section_slide_ids, slide_list, splice_all, without_overrides,
    without_relationships, CONTENT_TYPES, PRESENTATION,
};
use crate::glass_slides::{
    xml, Package, Slide, SlidesDocument, SlidesError, SlidesErrorKind, LIMITS,
};
use std::collections::BTreeSet;

pub(super) fn refused(message: impl Into<String>) -> SlidesError {
    SlidesError::new(SlidesErrorKind::RefusedEdit, message)
}

/// The slide part and its own notes slide: the parts whose relationships
/// may reach the slide without blocking its deletion.
fn owners(slide: &Slide) -> BTreeSet<String> {
    std::iter::once(slide.part.clone())
        .chain(slide.notes_part.clone())
        .collect()
}

/// The parts deleting `slide` removes: its owners and their rels parts.
fn removed_parts(package: &Package, slide: &Slide) -> BTreeSet<String> {
    owners(slide)
        .into_iter()
        .flat_map(|part| {
            let rels = xml::relationship_part(&part);
            let rels = package.has_part(&rels).then_some(rels);
            std::iter::once(part).chain(rels)
        })
        .collect()
}

/// The `sldIdLst` entry for slide `index`, checked against the descriptor
/// the index came from.
pub(super) fn slide_entry<'a>(
    presentation: &'a xml::Element,
    current: &SlidesDocument,
    index: usize,
) -> Result<&'a xml::Element, SlidesError> {
    let entries = slide_list(presentation);
    let slide = &current.descriptor.slides[index];
    entries
        .get(index)
        .copied()
        .filter(|_| entries.len() == current.descriptor.slides.len())
        .filter(|entry| entry.attr("id") == Some(slide.id.as_str()))
        .ok_or_else(|| {
            SlidesError::new(
                SlidesErrorKind::Malformed,
                "The presentation's slide list disagrees with its slides",
            )
        })
}

/// The section entries, flattened in section order, when the presentation
/// has sections. Sections partition the slide list in order; a list that
/// does not cannot say which section a moved or added slide belongs in, so
/// it refuses.
pub(super) fn ordered_sections<'a>(
    presentation: &'a xml::Element,
    current: &SlidesDocument,
) -> Result<Option<Vec<&'a xml::Element>>, SlidesError> {
    let Some(listed) = section_slide_ids(presentation) else {
        return Ok(None);
    };
    let in_order = listed
        .iter()
        .map(|entry| entry.attr("id").unwrap_or(""))
        .eq(current
            .descriptor
            .slides
            .iter()
            .map(|slide| slide.id.as_str()));
    if !in_order {
        return Err(refused(
            "The presentation's sections do not list its slides in slide order; GlassSlides cannot tell which section the slide belongs in",
        ));
    }
    Ok(Some(listed))
}

pub(super) fn slide_index(current: &SlidesDocument, part: &str) -> usize {
    current
        .descriptor
        .slides
        .iter()
        .position(|slide| slide.part == part)
        .unwrap_or_default()
}

pub(super) fn delete_slide(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    part: &str,
) -> Result<OpOutcome, SlidesError> {
    let slide = find_slide(current, part)?;
    if current.descriptor.slides.len() == 1 {
        return Err(refused(
            "A presentation keeps at least one slide; the last slide cannot be deleted",
        ));
    }
    let relationships = all_relationships(&context.package)?;
    let owners = owners(slide);
    let presentation_ids: BTreeSet<String> = relationships
        .iter()
        .filter(|rel| rel.source == PRESENTATION && rel.target.as_deref() == Some(part))
        .map(|rel| rel.id.clone())
        .collect();
    for rel in &relationships {
        let Some(target) = rel.target.as_deref() else {
            continue;
        };
        if owners.contains(target) && rel.source != PRESENTATION && !owners.contains(&rel.source) {
            let source = if rel.source.is_empty() {
                "The package root"
            } else {
                rel.source.as_str()
            };
            return Err(refused(format!(
                "{source} links to {target}; deleting this slide would leave that link dangling"
            )));
        }
    }
    let source = context.package.xml(PRESENTATION)?.to_string();
    let presentation = xml::parse(&source)?;
    let in_custom_show = presentation.child("custShowLst").is_some_and(|shows| {
        shows.descendants("sld").any(|entry| {
            entry
                .attr("r:id")
                .is_some_and(|id| presentation_ids.contains(id))
        })
    });
    if in_custom_show {
        return Err(refused(
            "This slide is part of a custom show; deleting it would leave the show naming a missing slide",
        ));
    }
    let entry = slide_entry(&presentation, current, slide_index(current, part))?;
    let mut edits = vec![(entry.span.clone(), String::new())];
    for listed in section_slide_ids(&presentation).unwrap_or_default() {
        if listed.attr("id") == Some(slide.id.as_str()) {
            edits.push((listed.span.clone(), String::new()));
        }
    }
    context.replace(PRESENTATION, splice_all(&source, edits));
    let rels = xml::relationship_part(PRESENTATION);
    let without = without_relationships(&context.package, &rels, &presentation_ids)?;
    context.replace(&rels, without);
    let removed = removed_parts(&context.package, slide);
    let content_types = without_overrides(&context.package, &removed)?;
    context.replace(CONTENT_TYPES, content_types);
    context.remove_parts(&removed)?;
    Ok(OpOutcome::Changed(Changed {
        touched_slides: Vec::new(),
        removed_slides: vec![part.to_owned()],
        created_slides: Vec::new(),
        created_shapes: Vec::new(),
        layout_remap: Vec::new(),
        note: Some(match &slide.notes_part {
            Some(notes) => format!("deleted {part} and its notes part {notes}"),
            None => format!("deleted {part}; it had no notes part"),
        }),
    }))
}

/// The slide is gone from the list, its parts, relationships and content
/// types are gone from the package, no relationship still reaches them,
/// no section lists it, and every other slide kept its order.
pub(super) fn verify_delete_slide(
    document: &SlidesDocument,
    current: &SlidesDocument,
    part: &str,
) -> Result<bool, SlidesError> {
    let slide = find_slide(current, part)?;
    let before = Package::open(current.source_bytes(), LIMITS)?;
    let package = Package::open(document.source_bytes(), LIMITS)?;
    let removed = removed_parts(&before, slide);
    let expected: Vec<&str> = order(current)
        .into_iter()
        .filter(|listed| *listed != part)
        .collect();
    if order(document) != expected {
        return Ok(false);
    }
    for gone in &removed {
        if package.has_part(gone) || has_override(&package, gone)? {
            return Ok(false);
        }
    }
    let dangling = all_relationships(&package)?.iter().any(|rel| {
        rel.target
            .as_ref()
            .is_some_and(|target| removed.contains(target))
    });
    let presentation = xml::parse(package.xml(PRESENTATION)?)?;
    let sectioned = section_slide_ids(&presentation)
        .unwrap_or_default()
        .iter()
        .any(|listed| listed.attr("id") == Some(slide.id.as_str()));
    Ok(!dangling && !sectioned)
}

pub(super) fn order(document: &SlidesDocument) -> Vec<&str> {
    document
        .descriptor
        .slides
        .iter()
        .map(|slide| slide.part.as_str())
        .collect()
}

/// The slide order after placing `part`, a listed slide or a new one, just
/// after `after`, or first.
pub(super) fn placed_order<'a>(
    current: &'a SlidesDocument,
    part: &'a str,
    after: Option<&str>,
) -> Vec<&'a str> {
    let mut order: Vec<&str> = order(current)
        .into_iter()
        .filter(|listed| *listed != part)
        .collect();
    let at = after
        .and_then(|after| order.iter().position(|listed| *listed == after))
        .map_or(0, |index| index + 1);
    order.insert(at, part);
    order
}

pub(super) fn move_slide(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    part: &str,
    after: Option<&str>,
) -> Result<OpOutcome, SlidesError> {
    find_slide(current, part)?;
    if after == Some(part) {
        return Err(refused("A slide cannot move after itself"));
    }
    if let Some(after) = after {
        find_slide(current, after)?;
    }
    if placed_order(current, part, after) == order(current) {
        // Already there: a true no-op. Skipping keeps the part
        // byte-identical so the effective-change gate in `apply` fails
        // verification closed instead of shipping an empty edit.
        return Ok(OpOutcome::Skipped);
    }
    let source = context.package.xml(PRESENTATION)?.to_string();
    let presentation = xml::parse(&source)?;
    let from = slide_index(current, part);
    let target = after.map(|after| slide_index(current, after));
    let moving = slide_entry(&presentation, current, from)?;
    let insert_at = match target {
        Some(index) => slide_entry(&presentation, current, index)?.span.end,
        None => slide_entry(&presentation, current, 0)?.span.start,
    };
    let mut edits = vec![
        (moving.span.clone(), String::new()),
        (insert_at..insert_at, source[moving.span.clone()].to_owned()),
    ];
    if let Some(listed) = ordered_sections(&presentation, current)? {
        // Moving the section entry beside its neighbour's keeps the
        // sections partitioning the slide list in order.
        let insert_at = match target {
            Some(index) => listed[index].span.end,
            None => listed[0].span.start,
        };
        edits.push((listed[from].span.clone(), String::new()));
        edits.push((
            insert_at..insert_at,
            source[listed[from].span.clone()].to_owned(),
        ));
    }
    context.replace(PRESENTATION, splice_all(&source, edits));
    Ok(OpOutcome::changed(part))
}

/// The reopened deck lists every slide in the moved order, and its sections
/// (if any) still list the slides in slide order.
pub(super) fn verify_move_slide(
    document: &SlidesDocument,
    current: &SlidesDocument,
    part: &str,
    after: Option<&str>,
) -> Result<bool, SlidesError> {
    if order(document) != placed_order(current, part, after) {
        return Ok(false);
    }
    let package = Package::open(document.source_bytes(), LIMITS)?;
    sections_follow_slide_order(&package, document)
}

/// The presentation in `package` has no sections, or its sections,
/// flattened, list exactly `document`'s slides in slide order.
pub(super) fn sections_follow_slide_order(
    package: &Package,
    document: &SlidesDocument,
) -> Result<bool, SlidesError> {
    let presentation = xml::parse(package.xml(PRESENTATION)?)?;
    Ok(section_slide_ids(&presentation).is_none_or(|listed| {
        listed
            .iter()
            .map(|entry| entry.attr("id").unwrap_or(""))
            .eq(document
                .descriptor
                .slides
                .iter()
                .map(|slide| slide.id.as_str()))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opc_package::{save_patched, PartPatches};

    const REPORT: &[u8] = include_bytes!("../../../fixtures/slides/report.pptx");
    const LISTED: &str = r#"<p:sldId id="256" r:id="rId7"/><p:sldId id="257" r:id="rId9"/>"#;
    const SWAPPED: &str = r#"<p:sldId id="257" r:id="rId9"/><p:sldId id="256" r:id="rId7"/>"#;

    /// REPORT with slide list `list` and sections `first` then `second`.
    fn deck(list: &str, first: &str, second: &str) -> SlidesDocument {
        let package = Package::open(REPORT, LIMITS).unwrap();
        let sections = format!(
            r#"<p:extLst><p:ext uri="{{521415D9-36F7-43E2-AB2F-B90AF26B5E84}}"><p14:sectionLst xmlns:p14="http://schemas.microsoft.com/office/powerpoint/2010/main"><p14:section name="A" id="{{0}}"><p14:sldIdLst>{first}</p14:sldIdLst></p14:section><p14:section name="B" id="{{1}}"><p14:sldIdLst>{second}</p14:sldIdLst></p14:section></p14:sectionLst></p:ext></p:extLst></p:presentation>"#
        );
        let xml = package
            .xml(PRESENTATION)
            .unwrap()
            .replace(LISTED, list)
            .replace("</p:presentation>", &sections);
        let patches = PartPatches::from([(PRESENTATION.to_owned(), Some(xml.into_bytes()))]);
        SlidesDocument::open(save_patched(REPORT, &patches).unwrap()).unwrap()
    }

    #[test]
    fn a_move_whose_sections_stay_behind_fails_verification() {
        let (first, second) = (r#"<p14:sldId id="256"/>"#, r#"<p14:sldId id="257"/>"#);
        let current = deck(LISTED, first, second);
        let part = "ppt/slides/slide2.xml";
        let stale_sections = deck(SWAPPED, first, second);
        assert!(!verify_move_slide(&stale_sections, &current, part, None).unwrap());
        let moved_sections = deck(SWAPPED, second, first);
        assert!(verify_move_slide(&moved_sections, &current, part, None).unwrap());
    }

    /// `document` with `part` set to `bytes` (`None` removes it).
    fn tampered(document: &SlidesDocument, part: &str, bytes: Option<Vec<u8>>) -> SlidesDocument {
        let patches = PartPatches::from([(part.to_owned(), bytes)]);
        SlidesDocument::open(save_patched(document.source_bytes(), &patches).unwrap()).unwrap()
    }

    #[test]
    fn a_delete_that_leaves_wiring_behind_fails_verification() {
        let current = SlidesDocument::open(REPORT.to_vec()).unwrap();
        let part = "ppt/slides/slide2.xml";
        let transaction = crate::glass_slides::SlidesTransaction {
            base_revision: current.revision().clone(),
            actor: None,
            edits: vec![crate::glass_slides::SlidesOperation::DeleteSlide { part: part.into() }],
        };
        let (deleted, _) = current.apply(&transaction).unwrap();
        assert!(verify_delete_slide(&deleted, &current, part).unwrap());
        let source = Package::open(REPORT, LIMITS).unwrap();
        let output = Package::open(deleted.source_bytes(), LIMITS).unwrap();
        let override_kept = output.xml(CONTENT_TYPES).unwrap().replace(
            "</Types>",
            r#"<Override PartName="/ppt/slides/slide2.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/></Types>"#,
        );
        let notes = "ppt/notesSlides/notesSlide2.xml";
        let dangling = output.xml("ppt/slides/_rels/slide1.xml.rels").unwrap().replace(
            "</Relationships>",
            r#"<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slide2.xml"/></Relationships>"#,
        );
        for candidate in [
            tampered(&deleted, CONTENT_TYPES, Some(override_kept.into_bytes())),
            tampered(&deleted, notes, source.part(notes).map(<[u8]>::to_vec)),
            tampered(
                &deleted,
                "ppt/slides/_rels/slide1.xml.rels",
                Some(dangling.into_bytes()),
            ),
        ] {
            assert!(!verify_delete_slide(&candidate, &current, part).unwrap());
        }
    }
}
