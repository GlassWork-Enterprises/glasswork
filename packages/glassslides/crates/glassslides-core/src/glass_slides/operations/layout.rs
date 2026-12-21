//! `set_layout`: rebinds a slide to a layout already in the package, keeping
//! the position of each placeholder the new layout has no slot for.
//! `reset_placeholders`: lets a slide's placeholders follow their layout's
//! boxes again.
use super::geometry::{off_slide, with_own_transform};
use super::patch::ApplyContext;
use super::structure::refused;
use super::{find_slide, Changed, OpOutcome, SlidesPlaceholderRemap};
use crate::glass_slides::inherit::{layout_placeholder, SlideStyles, TextStyles};
use crate::glass_slides::parts::{splice_all, PRESENTATION};
use crate::glass_slides::{
    read_rect, xml, Package, SlideGeometrySource, SlideShape, SlidesAnchor, SlidesDocument,
    SlidesError, SlidesErrorKind, LIMITS,
};
use std::collections::BTreeMap;

/// The parsed layout part `layout_part`, which must be a slide layout
/// already in the package; a layout is never fabricated.
pub(super) fn layout_root(
    package: &Package,
    layout_part: &str,
) -> Result<xml::Element, SlidesError> {
    if !layout_part.starts_with("ppt/slideLayouts/") || !package.has_part(layout_part) {
        return Err(SlidesError::new(
            SlidesErrorKind::RefusedEdit,
            "Layout must name an existing slideLayouts part in this presentation",
        ));
    }
    let root = xml::parse(package.xml(layout_part)?)?;
    if root.name != "sldLayout" {
        return Err(SlidesError::new(
            SlidesErrorKind::RefusedEdit,
            "Selected layout is not a slide layout",
        ));
    }
    Ok(root)
}

/// The placeholders of a slide's shape tree: each top-level shape, picture
/// or graphic frame that carries a `ph`, with the `ph` and its shape id.
/// Placeholders inside groups are not slide objects GlassSlides lists.
fn placeholders(root: &xml::Element) -> Vec<(&xml::Element, &xml::Element, &str)> {
    root.first("spTree")
        .map(|tree| {
            tree.children
                .iter()
                .filter(|node| matches!(node.name.as_str(), "sp" | "pic" | "graphicFrame"))
                .filter_map(|node| {
                    let id = node.first("cNvPr")?.attr("id")?;
                    Some((node, node.first("ph")?, id))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The box `node` inherits through `styles`, when it can be read; an
/// unreadable one gives the object no box, as the reader does.
fn inherited_box<'a>(styles: &SlideStyles<'a>, node: &'a xml::Element) -> Option<&'a xml::Element> {
    styles
        .shape(node)
        .inherited_transform()
        .map(|(transform, _)| transform)
        .filter(|transform| read_rect(transform).is_ok())
}

/// The `name` of a slide object, as receipts list it.
fn object_name(node: &xml::Element) -> &str {
    node.first("cNvPr")
        .and_then(|identity| identity.attr("name"))
        .unwrap_or("Object")
}

fn inherits(shape: &SlideShape) -> bool {
    matches!(
        shape.geometry_source,
        Some(SlideGeometrySource::Layout | SlideGeometrySource::Master)
    )
}

/// Rebinding keeps every placeholder where the slide shows it unless the new
/// layout has a slot for it that gives it a box. A placeholder that inherited
/// its box and gets none from the new layout (no slot, or a slot whose chain
/// has no box) takes that box as its own transform, rotation and flips
/// included, so it does not jump to the master's box or lose its box. A
/// placeholder the rebind moves to a box outside the slide refuses it.
pub(super) fn set_layout(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    part: &str,
    layout_part: &str,
) -> Result<OpOutcome, SlidesError> {
    let slide = find_slide(current, part)?;
    let target = layout_root(&context.package, layout_part)?;
    if slide.layout_part.as_deref() == Some(layout_part) {
        // Identical value: a true no-op. Skipping the rewrite
        // keeps the part byte-identical so the
        // effective-change gate in `apply` fails verification
        // closed instead of shipping an empty edit.
        return Ok(OpOutcome::Skipped);
    }
    let source = context.package.xml(part)?.to_string();
    let root = xml::parse(&source)?;
    let presentation = xml::parse(context.package.xml(PRESENTATION)?)?;
    let (mut old_styles, mut new_styles) = (
        TextStyles::new(&presentation),
        TextStyles::new(&presentation),
    );
    let old = old_styles.slide(&context.package, slide.layout_part.as_deref())?;
    let new = new_styles.slide(&context.package, Some(layout_part))?;
    let mut remap = Vec::new();
    let mut edits = Vec::new();
    let (mut unmatched, mut materialized) = (Vec::new(), Vec::new());
    for (node, ph, shape_id) in placeholders(&root) {
        let matched = layout_placeholder(&target, ph).is_some();
        let keeps_box =
            node.first("xfrm").is_none() && !(matched && inherited_box(&new, node).is_some());
        let inherited = inherited_box(&old, node).filter(|_| keeps_box);
        if let Some(transform) = inherited {
            let attributes: Vec<_> = ["rot", "flipH", "flipV"]
                .into_iter()
                .filter_map(|key| transform.attr(key).map(|value| (key, value.to_owned())))
                .collect();
            // read_rect accepted these, so each is present and an integer.
            let value = |child: &str, key: &str| {
                transform
                    .child(child)
                    .and_then(|node| node.attr(key))
                    .unwrap_or_default()
                    .to_owned()
            };
            edits.push(with_own_transform(
                &source,
                &root,
                node,
                &attributes,
                [
                    value("off", "x"),
                    value("off", "y"),
                    value("ext", "cx"),
                    value("ext", "cy"),
                ],
            )?);
            materialized.push(object_name(node));
        }
        if !matched {
            unmatched.push(object_name(node));
        }
        remap.push(SlidesPlaceholderRemap {
            anchor: SlidesAnchor {
                part: part.to_owned(),
                shape_id: shape_id.to_owned(),
            },
            matched,
            materialized_geometry: inherited.is_some(),
        });
    }
    let rel_part = xml::relationship_part(part);
    let rels_source = context.package.xml(&rel_part)?.to_string();
    let rels = xml::parse(&rels_source)?;
    let rel = rels
        .descendants("Relationship")
        .find(|node| {
            node.attr("Type")
                .is_some_and(|kind| kind.ends_with("/slideLayout"))
        })
        .ok_or_else(|| {
            SlidesError::new(
                SlidesErrorKind::RefusedEdit,
                "Slide has no layout relationship",
            )
        })?;
    let mut attrs = rel.attrs.clone();
    attrs.insert("Target".into(), format!("/{layout_part}"));
    let replacement = format!(
        "<{} {}/>",
        rel.qualified,
        attrs
            .iter()
            .map(|(key, value)| format!("{key}=\"{}\"", xml::escape(value)))
            .collect::<Vec<_>>()
            .join(" ")
    );
    context.splice(&rel_part, &rels_source, rel.span.clone(), &replacement);
    if !edits.is_empty() {
        context.replace(part, splice_all(&source, edits));
    }
    // A placeholder the rebind moves must still lie on the slide, as reset
    // and insertion require.
    let reopened = SlidesDocument::open(context.patched_bytes()?)?;
    for moved in &find_slide(&reopened, part)?.shapes {
        let before = slide
            .shapes
            .iter()
            .find(|shape| shape.anchor == moved.anchor);
        if inherits(moved) && before.is_some_and(|before| before.rect != moved.rect) {
            if let Some(problem) = off_slide(&reopened, moved) {
                return Err(refused(format!(
                    "Cannot bind {part} to {layout_part}: {problem}"
                )));
            }
        }
    }
    let mut notes = Vec::new();
    if !unmatched.is_empty() {
        notes.push(format!(
            "{layout_part} has no slot for {}: each keeps its position, and its text style now follows the master's title, body or other style",
            unmatched.join(", ")
        ));
    }
    if !materialized.is_empty() {
        notes.push(format!(
            "the box {} inherited is now its own transform",
            materialized.join(", ")
        ));
    }
    Ok(OpOutcome::Changed(Changed {
        touched_slides: vec![part.to_owned()],
        removed_slides: Vec::new(),
        created_slides: Vec::new(),
        created_shapes: Vec::new(),
        layout_remap: remap,
        note: (!notes.is_empty()).then(|| notes.join("; ")),
    }))
}

/// The slide is bound to the layout, keeps its objects, and each keeps its
/// box: a placeholder with a slot in the new layout that inherited its box
/// may follow the new layout's instead, and one without a slot that
/// inherited its box now holds that box as its own transform.
pub(super) fn verify_set_layout(
    document: &SlidesDocument,
    current: &SlidesDocument,
    part: &str,
    layout_part: &str,
) -> Result<bool, SlidesError> {
    let before = find_slide(current, part)?;
    let Some(after) = document
        .descriptor
        .slides
        .iter()
        .find(|slide| slide.part == part)
    else {
        return Ok(false);
    };
    if after.layout_part.as_deref() != Some(layout_part)
        || !same_objects(&before.shapes, &after.shapes)
    {
        return Ok(false);
    }
    let package = Package::open(document.source_bytes(), LIMITS)?;
    let target = layout_root(&package, layout_part)?;
    let root = xml::parse(package.xml(part)?)?;
    let matched: BTreeMap<&str, bool> = placeholders(&root)
        .into_iter()
        .map(|(_, ph, id)| (id, layout_placeholder(&target, ph).is_some()))
        .collect();
    Ok(before
        .shapes
        .iter()
        .zip(&after.shapes)
        .all(|(before, after)| {
            let kept = || {
                before.rect.is_none()
                    || (after.rect == before.rect
                        && after.geometry_source == before.geometry_source)
            };
            let pinned = || {
                after.geometry_source == Some(SlideGeometrySource::Explicit)
                    && after.rect == before.rect
            };
            match matched.get(before.anchor.shape_id.as_str()) {
                Some(true) if inherits(before) => inherits(after) || pinned(),
                Some(false) if inherits(before) => pinned(),
                _ => kept(),
            }
        }))
}

/// Remove the own transform of each shape placeholder with a slot in the
/// slide's layout whose inherited box can be read. A placeholder without a
/// slot keeps its box. So do pictures, which would stretch to a box of
/// another shape, and graphic frames, which must keep their transform.
/// When every placeholder with a box of its own keeps it, the reset
/// refuses and names why each one kept its box.
pub(super) fn reset_placeholders(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    part: &str,
) -> Result<OpOutcome, SlidesError> {
    let slide = find_slide(current, part)?;
    let layout_part = slide
        .layout_part
        .as_deref()
        .ok_or_else(|| refused("This slide has no layout to reset its placeholders to"))?;
    let layout = layout_root(&context.package, layout_part)?;
    let source = context.package.xml(part)?.to_string();
    let root = xml::parse(&source)?;
    let presentation = xml::parse(context.package.xml(PRESENTATION)?)?;
    let mut styles = TextStyles::new(&presentation);
    let styles = styles.slide(&context.package, Some(layout_part))?;
    let mut edits = Vec::new();
    let mut reset = Vec::new();
    // Why each placeholder with a box of its own keeps it.
    let mut kept = Vec::new();
    for (node, ph, shape_id) in placeholders(&root) {
        let name = object_name(node);
        let reason = match node.name.as_str() {
            _ if node.first("xfrm").is_none() => continue,
            "pic" => "is a picture, which would stretch to another shape's box".to_owned(),
            "graphicFrame" => "is a graphic frame, which must keep its transform".to_owned(),
            _ if layout_placeholder(&layout, ph).is_none() => {
                format!("has no slot in {layout_part}")
            }
            _ if inherited_box(&styles, node).is_none() => {
                format!("gets no box from {layout_part} or its master")
            }
            _ => {
                let Some(own) = node
                    .child("spPr")
                    .and_then(|properties| properties.child("xfrm"))
                else {
                    continue;
                };
                edits.push((own.span.clone(), String::new()));
                reset.push((shape_id, name));
                continue;
            }
        };
        kept.push(format!("{name} {reason} and keeps its box"));
    }
    if edits.is_empty() {
        if kept.is_empty() {
            // Every placeholder already follows its layout: a true no-op,
            // which the effective-change gate turns into a failed
            // verification instead of an empty edit.
            return Ok(OpOutcome::Skipped);
        }
        return Err(refused(format!(
            "Nothing on {part} can follow its layout again: {}",
            kept.join("; ")
        )));
    }
    context.replace(part, splice_all(&source, edits));
    let reopened = SlidesDocument::open(context.patched_bytes()?)?;
    let after = find_slide(&reopened, part)?;
    for shape in &after.shapes {
        if reset.iter().any(|(id, _)| *id == shape.anchor.shape_id) {
            if let Some(problem) = off_slide(&reopened, shape) {
                return Err(refused(format!("Cannot reset {part}: {problem}")));
            }
        }
    }
    let names: Vec<_> = reset.iter().map(|(_, name)| *name).collect();
    let mut note = format!(
        "{} now follow{} {layout_part}; text and its formatting are untouched",
        names.join(", "),
        if names.len() == 1 { "s" } else { "" }
    );
    for reason in kept {
        note.push_str("; ");
        note.push_str(&reason);
    }
    Ok(OpOutcome::noted(part, Some(note)))
}

/// Every object keeps its text and its box, except explicit placeholders
/// that now inherit a box on the slide from their layout or master.
pub(super) fn verify_reset_placeholders(
    document: &SlidesDocument,
    current: &SlidesDocument,
    part: &str,
) -> Result<bool, SlidesError> {
    let before = find_slide(current, part)?;
    let Some(after) = document
        .descriptor
        .slides
        .iter()
        .find(|slide| slide.part == part)
    else {
        return Ok(false);
    };
    Ok(after.layout_part == before.layout_part
        && same_objects(&before.shapes, &after.shapes)
        && before
            .shapes
            .iter()
            .zip(&after.shapes)
            .all(|(before, after)| {
                after.paragraphs == before.paragraphs
                    && ((after.rect == before.rect
                        && after.geometry_source == before.geometry_source)
                        || (before.placeholder.is_some()
                            && before.geometry_source == Some(SlideGeometrySource::Explicit)
                            && inherits(after)
                            && off_slide(document, after).is_none()))
            }))
}

/// The same objects, in the same order.
fn same_objects(before: &[SlideShape], after: &[SlideShape]) -> bool {
    before.len() == after.len()
        && before
            .iter()
            .zip(after)
            .all(|(before, after)| before.anchor == after.anchor)
}
