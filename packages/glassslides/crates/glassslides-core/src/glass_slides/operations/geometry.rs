//! `set_geometry`: rewrites an object's own transform, or gives a placeholder
//! that inherits its box from its layout or master a transform of its own.
//! Flips are kept, never taken: only the offset, extent and rotation are
//! written. A group's offset and extent move and scale its members, whose
//! child coordinate space (`chOff`, `chExt`) stays as it is.
use super::patch::{
    drawingml_prefix, rewrite_attributes, shape_node, with_first_child, ApplyContext, DRAWINGML,
};
use super::{find_slide, OpOutcome};
use crate::glass_slides::inherit::TextStyles;
use crate::glass_slides::limits::MAX_GEOMETRY_VALUE;
use crate::glass_slides::{
    xml, SlideGeometrySource, SlideRect, SlideShape, SlidesAnchor, SlidesDocument, SlidesError,
    SlidesErrorKind,
};
use std::ops::Range;

/// The transform an object on the slide owns: a group's `grpSpPr/xfrm`,
/// never a member's, else the first `xfrm` in the object.
pub(in crate::glass_slides) fn own_transform(node: &xml::Element) -> Option<&xml::Element> {
    if node.name == "grpSp" {
        node.child("grpSpPr")?.child("xfrm")
    } else {
        node.first("xfrm")
    }
}

/// Why `set_geometry` cannot move `node`, a slide-tree object whose box came
/// from `source`; `None` when it can. The reader's `geometry_editable` and
/// the operation both ask this, so they cannot disagree.
pub(in crate::glass_slides) fn geometry_refusal(
    node: &xml::Element,
    source: Option<SlideGeometrySource>,
) -> Option<&'static str> {
    match source {
        None => {
            Some("This object has no transform of its own or from a layout or master placeholder")
        }
        // Each choice and the fallback carry their own box; rewriting the
        // one shown would leave the others where they were.
        Some(_) if node.name == "AlternateContent" => {
            Some("Alternate content keeps a box for each choice, so it cannot be moved here")
        }
        Some(SlideGeometrySource::Explicit) => None,
        Some(_) if node.child("spPr").is_none() => {
            Some("This object has no shape properties to hold a transform")
        }
        Some(_) => None,
    }
}

pub(super) fn set_geometry(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    anchor: &SlidesAnchor,
    rect: &SlideRect,
) -> Result<OpOutcome, SlidesError> {
    let part = &anchor.part;
    find_slide(current, part)?;
    validate_rect(rect)?;
    let shape = current.shape(anchor)?;
    let source = context.package.xml(part)?.to_string();
    let root = xml::parse(&source)?;
    let node = shape_node(&root, &anchor.shape_id)?;
    if let Some(reason) = geometry_refusal(node, shape.geometry_source) {
        return Err(SlidesError::new(SlidesErrorKind::RefusedEdit, reason));
    }
    let Some(transform) = own_transform(node) else {
        return write_own_transform(context, current, &source, &root, node, anchor, rect);
    };
    let offset = transform.child("off").ok_or_else(|| {
        SlidesError::new(
            SlidesErrorKind::RefusedEdit,
            "Transform has no local offset",
        )
    })?;
    let extent = transform.child("ext").ok_or_else(|| {
        SlidesError::new(
            SlidesErrorKind::RefusedEdit,
            "Transform has no local extent",
        )
    })?;
    if shape.rect.as_ref() == Some(rect) {
        // Identical value: a true no-op. Skipping the rewrite
        // keeps the part byte-identical so the
        // effective-change gate in `apply` fails verification
        // closed instead of shipping an empty edit.
        return Ok(OpOutcome::Skipped);
    }
    // Retain the actual element namespaces: graphic frames
    // use p:xfrm with DrawingML children, unlike a:xfrm. Only `off`, `ext`
    // and `rot` change; `flipH`, `flipV` and a group's `chOff` and `chExt`
    // are kept as they are.
    let mut replacement = source[transform.span.clone()].to_string();
    let mut children = [
        (
            offset,
            rewrite_attributes(&source, offset, &[("x", emu(rect.x)), ("y", emu(rect.y))])?,
        ),
        (
            extent,
            rewrite_attributes(
                &source,
                extent,
                &[("cx", emu(rect.width)), ("cy", emu(rect.height))],
            )?,
        ),
    ];
    children.sort_by_key(|(node, _)| std::cmp::Reverse(node.span.start));
    for (node, rewritten) in children {
        replacement.replace_range(
            node.span.start - transform.span.start..node.span.end - transform.span.start,
            &rewritten,
        );
    }
    let transformed = xml::parse(&replacement)?;
    let replacement = rewrite_attributes(
        &replacement,
        &transformed,
        &[("rot", (rect.rotation * 60_000.0).round().to_string())],
    )?;
    context.splice(part, &source, transform.span.clone(), &replacement);
    Ok(OpOutcome::changed(part))
}

/// A placeholder whose box is inherited gets its own `xfrm`, first in its
/// `spPr` as the schema orders it, carrying the inherited transform's flips.
/// Setting the inherited box itself is a real edit, never a no-op: the object
/// stops following its layout, just as a font size equal to an inherited one
/// is still written.
fn write_own_transform(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    source: &str,
    root: &xml::Element,
    node: &xml::Element,
    anchor: &SlidesAnchor,
    rect: &SlideRect,
) -> Result<OpOutcome, SlidesError> {
    let Some(inherited) = current
        .shape(anchor)?
        .geometry_source
        .filter(|source| *source != SlideGeometrySource::Explicit)
    else {
        return Err(SlidesError::new(
            SlidesErrorKind::RefusedEdit,
            "This object has no transform of its own or from a layout or master placeholder",
        ));
    };
    // Resolve the inherited transform through the reader's own inheritance,
    // so a flip it carries is copied rather than dropped.
    let presentation = xml::parse(context.package.xml("ppt/presentation.xml")?)?;
    let mut styles = TextStyles::new(&presentation);
    let layout_part = find_slide(current, &anchor.part)?.layout_part.as_deref();
    let slide_styles = styles.slide(&context.package, layout_part)?;
    let (transform, _) = slide_styles
        .shape(node)
        .inherited_transform()
        .ok_or_else(|| {
            SlidesError::new(
                SlidesErrorKind::RefusedEdit,
                "This object's inherited transform could not be resolved",
            )
        })?;
    let rotation = (rect.rotation * 60_000.0).round();
    let attributes: Vec<_> = (rotation != 0.0)
        .then(|| ("rot", rotation.to_string()))
        .into_iter()
        .chain(
            ["flipH", "flipV"]
                .into_iter()
                .filter_map(|key| transform.attr(key).map(|value| (key, value.to_owned()))),
        )
        .collect();
    let (span, replacement) = with_own_transform(
        source,
        root,
        node,
        &attributes,
        [emu(rect.x), emu(rect.y), emu(rect.width), emu(rect.height)],
    )?;
    context.splice(&anchor.part, source, span, &replacement);
    Ok(OpOutcome::noted(
        &anchor.part,
        Some(format!(
            "the object's box was inherited from its {} placeholder and is now its own transform on the slide",
            inherited.part_kind()
        )),
    ))
}

/// The span of `node`'s `spPr` and its replacement with a transform of its
/// own inserted first, as the schema orders it: `attributes` (`rot`,
/// `flipH`, `flipV`) on the `xfrm`, and `[x, y, cx, cy]` in EMU. The element
/// takes the DrawingML prefix in scope there, else declares `a` itself.
pub(super) fn with_own_transform(
    source: &str,
    root: &xml::Element,
    node: &xml::Element,
    attributes: &[(&str, String)],
    [x, y, cx, cy]: [String; 4],
) -> Result<(Range<usize>, String), SlidesError> {
    let properties = node.child("spPr").ok_or_else(|| {
        SlidesError::new(
            SlidesErrorKind::RefusedEdit,
            "This object has no shape properties to hold a transform",
        )
    })?;
    let (name, declaration) = match drawingml_prefix(root, properties) {
        Some(prefix) if prefix.is_empty() => (String::new(), String::new()),
        Some(prefix) => (format!("{prefix}:"), String::new()),
        None => ("a:".to_owned(), format!(" xmlns:a=\"{DRAWINGML}\"")),
    };
    let attributes: String = attributes
        .iter()
        .map(|(key, value)| format!(" {key}=\"{}\"", xml::escape(value)))
        .collect();
    let own = format!(
        "<{name}xfrm{declaration}{attributes}><{name}off x=\"{x}\" y=\"{y}\"/><{name}ext cx=\"{cx}\" cy=\"{cy}\"/></{name}xfrm>"
    );
    Ok((
        properties.span.clone(),
        with_first_child(source, properties, &own)?,
    ))
}

/// Why `shape` would not show on the slide: no box, or a box (rotated about
/// its centre) that leaves the slide. `None` when it lies on the slide.
pub(super) fn off_slide(document: &SlidesDocument, shape: &SlideShape) -> Option<String> {
    let label = shape.placeholder.as_deref().unwrap_or(&shape.name);
    let Some(rect) = shape.rect else {
        return Some(format!(
            "its {label} placeholder has no box in the layout or its master"
        ));
    };
    outside_slide(document, &rect).map(|bounds| {
        format!(
            "its {label} placeholder inherits a box from the {} that spans {bounds}",
            shape
                .geometry_source
                .map_or("slide", |source| source.part_kind())
        )
    })
}

/// Where `rect` (rotated about its centre) spans, when any of it leaves
/// the slide; `None` when it lies on the slide.
pub(super) fn outside_slide(document: &SlidesDocument, rect: &SlideRect) -> Option<String> {
    let (width, height) = (document.descriptor.width, document.descriptor.height);
    let (left, top, right, bottom) = bounds(rect);
    // Points come from EMU by division; allow a hundredth of a point.
    let outside = left < -0.01 || top < -0.01 || right > width + 0.01 || bottom > height + 0.01;
    outside.then(|| {
        format!(
            "({left:.1}, {top:.1}) to ({right:.1}, {bottom:.1}) pt, outside the {width:.1} × {height:.1} pt slide"
        )
    })
}

/// Left, top, right and bottom of `rect` once rotated about its centre.
fn bounds(rect: &SlideRect) -> (f64, f64, f64, f64) {
    let (sin, cos) = rect.rotation.to_radians().sin_cos();
    let half_width = (rect.width * cos.abs() + rect.height * sin.abs()) / 2.0;
    let half_height = (rect.width * sin.abs() + rect.height * cos.abs()) / 2.0;
    let (x, y) = (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
    (
        x - half_width,
        y - half_height,
        x + half_width,
        y + half_height,
    )
}

pub(super) fn emu(value: f64) -> String {
    (value * 12700.0).round().to_string()
}

/// The reopened object sits at `rect` on a transform of its own, mirrored
/// as it was before.
pub(super) fn verify_set_geometry(
    document: &SlidesDocument,
    before: &SlidesDocument,
    anchor: &SlidesAnchor,
    rect: &SlideRect,
) -> Result<bool, SlidesError> {
    let (shape, was) = (document.shape(anchor)?, before.shape(anchor)?);
    Ok(shape.geometry_source == Some(SlideGeometrySource::Explicit)
        && (shape.flip_h, shape.flip_v) == (was.flip_h, was.flip_v)
        && shape.rect.is_some_and(|actual| {
            [
                actual.x - rect.x,
                actual.y - rect.y,
                actual.width - rect.width,
                actual.height - rect.height,
                actual.rotation - rect.rotation,
            ]
            .iter()
            .all(|delta| delta.abs() < 0.0001)
        }))
}

pub(super) fn validate_rect(rect: &SlideRect) -> Result<(), SlidesError> {
    if [rect.x, rect.y, rect.width, rect.height, rect.rotation]
        .iter()
        .any(|value| !value.is_finite() || value.abs() > MAX_GEOMETRY_VALUE)
        || rect.width <= 0.0
        || rect.height <= 0.0
    {
        return Err(SlidesError::new(
            SlidesErrorKind::RefusedEdit,
            format!(
                "Slide object geometry needs a positive size and finite values within ±{MAX_GEOMETRY_VALUE}"
            ),
        ));
    }
    Ok(())
}
