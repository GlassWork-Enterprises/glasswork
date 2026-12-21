//! `delete_shape` removes a shape from an unanimated slide; `set_z_order`
//! moves one in its slide's stacking order.
use super::patch::{shape_node, ApplyContext};
use super::{find_slide, OpOutcome};
use crate::glass_slides::parts::splice_all;
use crate::glass_slides::{
    slide_title, xml, SlidesAnchor, SlidesDocument, SlidesError, SlidesErrorKind,
};
use serde::{Deserialize, Serialize};

/// Where `set_z_order` moves an object among the objects on its slide,
/// which draw in shape-tree order, the last on top.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlidesZOrder {
    /// On top of every other object.
    Front,
    /// Beneath every other object.
    Back,
    /// Above the object now just above it.
    Forward,
    /// Beneath the object now just beneath it.
    Backward,
}

impl SlidesZOrder {
    /// The index an object at `from` of `count` objects moves to.
    fn target(self, from: usize, count: usize) -> usize {
        let top = count.saturating_sub(1);
        match self {
            Self::Front => top,
            Self::Back => 0,
            Self::Forward => (from + 1).min(top),
            Self::Backward => from.saturating_sub(1),
        }
    }

    fn describe(self) -> &'static str {
        match self {
            Self::Front => "to the front",
            Self::Back => "to the back",
            Self::Forward => "forward one object",
            Self::Backward => "backward one object",
        }
    }
}

pub(super) fn delete_shape(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    anchor: &SlidesAnchor,
) -> Result<OpOutcome, SlidesError> {
    let part = &anchor.part;
    let slide = find_slide(current, part)?;
    current.shape(anchor)?;
    let source = context.package.xml(part)?.to_string();
    let root = xml::parse(&source)?;
    let node = shape_node(&root, &anchor.shape_id)?;
    if root.first("timing").is_some() {
        return Err(SlidesError::new(SlidesErrorKind::RefusedEdit, "Deleting shapes from animated slides is unsupported; animation references would become stale"));
    }
    context.splice(part, &source, node.span.clone(), "");
    // Comments are not edited: one attached to the object stays in the
    // package, naming an id no object has, and reads as on the slide.
    let orphaned = slide
        .comments
        .iter()
        .filter(|comment| comment.anchor.as_ref() == Some(anchor))
        .count();
    let note = (orphaned > 0).then(|| {
        format!(
            "{orphaned} review {} attached to the deleted object now {} as on the slide",
            if orphaned == 1 { "comment" } else { "comments" },
            if orphaned == 1 { "reads" } else { "read" },
        )
    });
    Ok(OpOutcome::noted(part, note))
}

pub(super) fn verify_delete_shape(
    document: &SlidesDocument,
    anchor: &SlidesAnchor,
) -> Result<bool, SlidesError> {
    Ok(document.shape(anchor).is_err())
}

/// Move the anchored object's element, byte for byte, to its new place
/// among the shape tree's objects. Animations name objects by id, so they
/// still find it.
pub(super) fn set_z_order(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    anchor: &SlidesAnchor,
    position: SlidesZOrder,
) -> Result<OpOutcome, SlidesError> {
    let part = &anchor.part;
    let slide = find_slide(current, part)?;
    current.shape(anchor)?;
    let source = context.package.xml(part)?.to_string();
    let root = xml::parse(&source)?;
    // The objects the reader lists, in the order it lists them.
    let objects: Vec<&xml::Element> = root
        .first("spTree")
        .map(|tree| {
            tree.children
                .iter()
                .filter(|node| !matches!(node.name.as_str(), "nvGrpSpPr" | "grpSpPr" | "extLst"))
                .collect()
        })
        .unwrap_or_default();
    let node = shape_node(&root, &anchor.shape_id)?;
    let from = objects
        .iter()
        .position(|object| std::ptr::eq(*object, node))
        .filter(|_| objects.len() == slide.shapes.len())
        .ok_or_else(|| {
            SlidesError::new(
                SlidesErrorKind::Malformed,
                "The slide's shape tree does not match its objects",
            )
        })?;
    let to = position.target(from, objects.len());
    if to == from {
        return Ok(OpOutcome::Skipped);
    }
    let at = if to < from {
        objects[to].span.start
    } else {
        objects[to].span.end
    };
    let moved = source[node.span.clone()].to_owned();
    let output = splice_all(
        &source,
        vec![(node.span.clone(), String::new()), (at..at, moved)],
    );
    context.replace(part, output);
    let name = &slide.shapes[from].name;
    Ok(OpOutcome::noted(
        part,
        Some(format!(
            "moved {name} {}, from place {} to {} of {} counted from the back",
            position.describe(),
            from + 1,
            to + 1,
            objects.len()
        )),
    ))
}

/// The reopened slide is the slide as it was with the anchored object, and
/// only it, at its new place (its title recomputed, since an untitled
/// slide takes its first text).
pub(super) fn verify_set_z_order(
    document: &SlidesDocument,
    current: &SlidesDocument,
    anchor: &SlidesAnchor,
    position: SlidesZOrder,
) -> Result<bool, SlidesError> {
    let (slide, before) = (
        find_slide(document, &anchor.part)?,
        find_slide(current, &anchor.part)?,
    );
    let Some(from) = before
        .shapes
        .iter()
        .position(|shape| shape.anchor == *anchor)
    else {
        return Ok(false);
    };
    let mut expected = before.clone();
    let shape = expected.shapes.remove(from);
    expected
        .shapes
        .insert(position.target(from, before.shapes.len()), shape);
    expected.title = slide_title(&expected.shapes, &expected.id);
    Ok(*slide == expected)
}

#[cfg(test)]
mod tests {
    use super::{verify_set_z_order, SlidesZOrder};
    use crate::glass_slides::{SlidesAnchor, SlidesDocument, SlidesOperation, SlidesTransaction};

    const REPORT: &[u8] = include_bytes!("../../../fixtures/slides/report.pptx");

    /// Verification reads the reopened order: the source's order, or the
    /// object at another place, fails.
    #[test]
    fn a_stacking_move_to_another_place_fails_verification() {
        let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
        let anchor = SlidesAnchor {
            part: "ppt/slides/slide1.xml".into(),
            shape_id: "3".into(),
        };
        let apply = |position| {
            source
                .apply(&SlidesTransaction {
                    base_revision: source.revision().clone(),
                    actor: None,
                    edits: vec![SlidesOperation::SetZOrder {
                        anchor: anchor.clone(),
                        position,
                    }],
                })
                .unwrap()
                .0
        };
        let forward = apply(SlidesZOrder::Forward);
        assert!(verify_set_z_order(&forward, &source, &anchor, SlidesZOrder::Forward).unwrap());
        for deck in [
            &source,
            &apply(SlidesZOrder::Front),
            &apply(SlidesZOrder::Back),
        ] {
            assert!(!verify_set_z_order(deck, &source, &anchor, SlidesZOrder::Forward).unwrap());
        }
    }
}
