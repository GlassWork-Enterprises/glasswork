//! Editing one existing picture, addressed as `image_placements` numbers
//! it: `set_image_properties` resizes, describes or moves it, and
//! `replace_image` with a `placement_index` swaps its image inside its own
//! frame. Both take the placement's paragraph as `anchor` and refuse when
//! the two disagree: a placement index is document-wide and changes with
//! any edit that adds or removes a picture before it.
//!
//! Only the picture's `wp:inline`/`wp:anchor` element changes; the rest of
//! its paragraph keeps its bytes. `wp:effectExtent` (room that effects take
//! outside the frame) is kept, not recomputed, and so is a wrap polygon.

use serde::{Deserialize, Serialize};

use super::create_images::{validate_alt_text, DocxImageSpec};
use super::image_placements::{
    self, DocxImagePlacement, DocxImagePlacementKind, DocxImageSizeTwips,
};
use super::tracked_objects::Attribution;
use super::wml::{self, Span};
use super::EMU_PER_TWIP;
use super::{package::Package, DocxAnchor, DocxDescriptor, DocxParagraph, DocxPartKind};

/// Word's largest page side, 22 inches: the most a picture's width or
/// height, or either offset, can be, in twips.
pub const MAX_IMAGE_EDIT_TWIPS: u32 = 31_680;

/// A floating picture's offsets from the frames its `relativeFrom` names.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocxImageOffsetTwips {
    /// Twips right of the horizontal frame's edge; negative is left of it.
    pub horizontal_twips: i32,
    /// Twips below the vertical frame's edge; negative is above it.
    pub vertical_twips: i32,
}

/// The placement an edit addresses, checked against its anchor.
pub(super) struct Target {
    pub part: String,
    pub part_ordinal: usize,
    /// The `wp:inline`/`wp:anchor` element's span in the part.
    pub span: Span,
    pub placement: DocxImagePlacement,
    /// Its index among its own paragraph's placements: a later step in the
    /// same transaction can move the document-wide index, not this one.
    pub within: usize,
}

/// The placement at `placement_index` of the working package, which must
/// sit in `paragraph` (the located anchor), in a main-body, header or
/// footer paragraph outside a text box.
pub(super) fn target(
    package: &Package,
    descriptor: &DocxDescriptor,
    paragraph: &DocxParagraph,
    part_ordinal: usize,
    placement_index: usize,
    op: &str,
) -> Result<Target, String> {
    let (inspection, spans) = image_placements::placements_in(package, descriptor)?;
    let count = inspection.placements.len();
    let Some(placement) = inspection.placements.get(placement_index) else {
        return Err(format!(
            "placement_index {placement_index} is past the document's {count} image \
             placements; inspect image_placements again"
        ));
    };
    if placement.anchor.part != paragraph.anchor.part
        || placement.paragraph_ordinal != paragraph.ordinal
    {
        return Err(format!(
            "placement {placement_index} is not in the anchored paragraph; a placement index \
             changes whenever a picture before it is added or removed, so inspect \
             image_placements again and send that placement's anchor with its index"
        ));
    }
    if !matches!(
        placement.part_kind,
        DocxPartKind::MainDocument | DocxPartKind::Header | DocxPartKind::Footer
    ) || placement.parent_paragraph_id.is_some()
    {
        return Err(format!(
            "{op} edits pictures in main-body, header and footer paragraphs, not in text \
             boxes or notes"
        ));
    }
    let within = inspection.placements[..placement_index]
        .iter()
        .filter(|other| {
            other.anchor.part == placement.anchor.part
                && other.paragraph_ordinal == placement.paragraph_ordinal
        })
        .count();
    Ok(Target {
        part: placement.anchor.part.clone(),
        part_ordinal,
        span: spans[placement_index],
        placement: placement.clone(),
        within,
    })
}

/// Every bound `set_image_properties` checks before it reads the document.
pub(super) fn validate(
    size: Option<&DocxImageSizeTwips>,
    alt_text: Option<&str>,
    offset: Option<&DocxImageOffsetTwips>,
) -> Result<(), String> {
    if size.is_none() && alt_text.is_none() && offset.is_none() {
        return Err("set_image_properties needs size_twips, alt_text or offset_twips".into());
    }
    if let Some(size) = size {
        let bounded = |value: u32| (1..=MAX_IMAGE_EDIT_TWIPS).contains(&value);
        if !bounded(size.width_twips) || !bounded(size.height_twips) {
            return Err(format!(
                "size_twips width and height must be 1..={MAX_IMAGE_EDIT_TWIPS} twips"
            ));
        }
    }
    if let Some(alt_text) = alt_text {
        validate_alt_text(alt_text)?;
    }
    if let Some(offset) = offset {
        let bounded = |value: i32| value.unsigned_abs() <= MAX_IMAGE_EDIT_TWIPS;
        if !bounded(offset.horizontal_twips) || !bounded(offset.vertical_twips) {
            return Err(format!(
                "offset_twips must be within ±{MAX_IMAGE_EDIT_TWIPS} twips on each axis"
            ));
        }
    }
    Ok(())
}

/// The drawing element `drawing` (`wp:inline` or `wp:anchor`) with the
/// requested properties written in place, and a warning for each mark it
/// had to clear.
pub(super) fn set_properties(
    drawing: &str,
    kind: &DocxImagePlacementKind,
    size: Option<&DocxImageSizeTwips>,
    alt_text: Option<&str>,
    offset: Option<&DocxImageOffsetTwips>,
) -> Result<(String, Vec<String>), String> {
    let mut edits = Vec::new();
    let mut warnings = Vec::new();
    if let Some(size) = size {
        resize(drawing, size, &mut edits)?;
    }
    if let Some(alt_text) = alt_text {
        describe(drawing, alt_text, &mut edits, &mut warnings)?;
    }
    if let Some(offset) = offset {
        if *kind != DocxImagePlacementKind::Floating {
            return Err(
                "offset_twips moves a floating picture; this one is inline and moves with its \
                 text"
                    .into(),
            );
        }
        move_to(drawing, offset, &mut edits)?;
    }
    Ok((splice(drawing, edits)?, warnings))
}

/// The drawing element showing `image`, staged as `relation` in the owning
/// part's relationships, inside the old frame, and a warning for each part
/// of the old picture it removed. Its position, wrap, identity (`wp:docPr`)
/// and picture effects stay; the picture takes the spec's size and alt
/// text. The old image's crop (`a:srcRect`) goes with it, and so does every
/// other image `a:blip` names ([`alternate_images`]), which Word would draw
/// in place of the new one.
pub(super) fn replace_in_frame(
    drawing: &str,
    image: &DocxImageSpec,
    relation: &str,
) -> Result<(String, Vec<String>), String> {
    let mut edits = Vec::new();
    let mut warnings = Vec::new();
    let size = DocxImageSizeTwips {
        width_twips: image.width_twips,
        height_twips: image.height_twips,
    };
    resize(drawing, &size, &mut edits)?;
    describe(drawing, &image.alt_text, &mut edits, &mut warnings)?;
    let (fill, blip) = blip_of(drawing)?;
    let attributes = attributes(&drawing[blip.start..blip.end])?;
    let reference = |name: &str| {
        attributes
            .iter()
            .find(|attribute| is_prefixed(attribute) && local(attribute) == name)
    };
    let (Some(embed), None) = (reference("embed"), reference("link")) else {
        return Err(
            "the picture is linked to an image file (r:link), and Word reloads that file; \
             replace_image swaps embedded pictures only"
                .into(),
        );
    };
    edits.push((
        Span {
            start: blip.start + embed.value.start,
            end: blip.start + embed.value.end,
        },
        escape_attribute(relation),
    ));
    if let Some(crop) = only_child(drawing, fill, "srcRect")? {
        edits.push((crop, String::new()));
    }
    let (removed, named) = alternate_images(drawing, blip)?;
    edits.extend(removed.into_iter().map(|span| (span, String::new())));
    warnings.extend(named.iter().map(|name| {
        format!(
            "removed the old picture's {name} from a:blip; Word draws it in place of the \
             embedded image, so it would have kept showing the old picture"
        )
    }));
    Ok((splice(drawing, edits)?, warnings))
}

/// `frame` (a `wp:inline`/`wp:anchor`) as a second picture beside the one
/// it copies, as a tracked replacement writes it: its `wp:docPr` takes `id`
/// and Word's `wp14:anchorId`/`wp14:editId` are dropped, since Word wants
/// both unique and the deleted frame keeps its own.
pub(super) fn with_fresh_identity(frame: &str, id: usize) -> Result<String, String> {
    let root = Span {
        start: 0,
        end: frame.len(),
    };
    let properties = only_child(frame, root, "docPr")?.ok_or("the picture has no wp:docPr")?;
    let tag = Span {
        start: properties.start,
        end: properties.start + wml::open_tag_end(&frame[properties.start..properties.end]),
    };
    let mut edits = vec![(
        tag,
        with_plain_attribute(&frame[tag.start..tag.end], "id", &id.to_string())?,
    )];
    let open = &frame[..wml::open_tag_end(frame)];
    for attribute in attributes(open)? {
        if is_prefixed(&attribute) && matches!(local(&attribute).as_str(), "anchorId" | "editId") {
            let name = open[..attribute.value.start]
                .rfind(attribute.name.as_str())
                .ok_or("a picture element's start tag is malformed")?;
            let start = open[..name].trim_end().len();
            edits.push((
                Span {
                    start,
                    end: attribute.value.end + 1,
                },
                String::new(),
            ));
        }
    }
    splice(frame, edits)
}

/// The `pic:blipFill` and its `a:blip`, which names the picture's image.
fn blip_of(drawing: &str) -> Result<(Span, Span), String> {
    let picture = picture(drawing)?;
    let fill = only_child(drawing, picture, "blipFill")?
        .ok_or("the picture has no pic:blipFill to take the new image")?;
    let blip = only_child(drawing, fill, "blip")?
        .ok_or("the picture has no a:blip to take the new image")?;
    Ok((fill, blip))
}

/// The other images `a:blip` names beside its embedded one: each `a:ext` of
/// its `a:extLst` that references a related part, such as Word's SVG
/// version (`asvg:svgBlip`, with the embedded PNG as its fallback) or an
/// artistic effect's source layer (`a14:imgProps/a14:imgLayer`). Returns
/// the spans to remove (the whole `a:extLst` when nothing else is left in
/// it) and a name for each image removed.
fn alternate_images(drawing: &str, blip: Span) -> Result<(Vec<Span>, Vec<String>), String> {
    let Some(list) = only_child(drawing, blip, "extLst")? else {
        return Ok((Vec::new(), Vec::new()));
    };
    let exts = children(drawing, list)?;
    let mut stale = Vec::new();
    let mut named = Vec::new();
    for ext in &exts {
        if references_a_part(drawing, ext.span)? {
            let inner = wml::child_spans(&drawing[ext.span.start..ext.span.end])?;
            named.push(match inner.first().map(|child| child.name.as_str()) {
                Some("svgBlip") => "SVG version (svgBlip)".to_string(),
                Some("imgProps") => "artistic-effect layer (imgProps)".to_string(),
                Some(other) => format!("{other} image"),
                None => "extension image".to_string(),
            });
            stale.push(ext.span);
        }
    }
    Ok(if !stale.is_empty() && stale.len() == exts.len() {
        (vec![list], named)
    } else {
        (stale, named)
    })
}

/// The `a:ext` of `wp:docPr` holding `adec:decorative val="1"`: Word's
/// "Mark as decorative", which tells Word and screen readers to skip the
/// picture's alt text. The span to remove is the whole `a:extLst` when the
/// mark is all it holds.
fn decorative_mark(drawing: &str) -> Result<Option<Span>, String> {
    let root = Span {
        start: 0,
        end: drawing.len(),
    };
    let Some(properties) = only_child(drawing, root, "docPr")? else {
        return Ok(None);
    };
    let Some(list) = only_child(drawing, properties, "extLst")? else {
        return Ok(None);
    };
    let exts = children(drawing, list)?;
    for ext in &exts {
        for mark in children(drawing, ext.span)? {
            if mark.name != "decorative" {
                continue;
            }
            let element = &drawing[mark.span.start..mark.span.end];
            let tag = &element[..wml::open_tag_end(element)];
            let value = attributes(tag)?
                .into_iter()
                .find(|attribute| attribute.name == "val")
                .map(|attribute| tag[attribute.value.start..attribute.value.end].to_string());
            if matches!(value.as_deref(), Some("1" | "true")) {
                return Ok(Some(if exts.len() == 1 { list } else { ext.span }));
            }
        }
    }
    Ok(None)
}

/// Whether the element at `span` of `xml`, or anything inside it, names a
/// related part (a prefixed `embed` or `link` attribute, as `r:embed`).
fn references_a_part(xml: &str, span: Span) -> Result<bool, String> {
    let element = &xml[span.start..span.end];
    let tag = &element[..wml::open_tag_end(element)];
    if attributes(tag)?.iter().any(|attribute| {
        is_prefixed(attribute) && matches!(local(attribute).as_str(), "embed" | "link")
    }) {
        return Ok(true);
    }
    for child in children(xml, span)? {
        if references_a_part(xml, child.span)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the reopened drawing still shows anything but its embedded
/// image: an `a:blip` child that names a related part.
fn shows_another_image(drawing: &str) -> Result<bool, String> {
    let (_, blip) = blip_of(drawing)?;
    for child in children(drawing, blip)? {
        if references_a_part(drawing, child.span)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A step's promise, read back through the reopened document's placements.
pub(super) struct ImageExpectation {
    pub part_ordinal: usize,
    pub within: usize,
    pub kind: DocxImagePlacementKind,
    pub size: Option<DocxImageSizeTwips>,
    pub alt_text: Option<String>,
    /// The offset, and the `relativeFrom` of each axis, which must stay.
    pub offset: Option<(DocxImageOffsetTwips, [Option<String>; 2])>,
    /// A replacement's media part and content hash.
    pub media: Option<(String, String)>,
    /// The paragraph's run text, which no image edit changes.
    pub full_text: String,
    /// A tracked swap's promise: the old picture deleted, the new one
    /// inserted.
    pub tracked: Option<Attribution>,
}

impl ImageExpectation {
    pub(super) fn new(target: &Target, paragraph: &DocxParagraph) -> Self {
        Self {
            part_ordinal: target.part_ordinal,
            within: target.within,
            kind: target.placement.kind.clone(),
            size: None,
            alt_text: None,
            offset: None,
            media: None,
            full_text: paragraph.runs.iter().map(|run| run.text.as_str()).collect(),
            tracked: None,
        }
    }
}

/// Check an image step's promise against the reopened document.
pub(super) fn check(
    expectation: &ImageExpectation,
    reopened: &DocxDescriptor,
    package: &Result<Package, String>,
    part: &str,
) -> (bool, Option<DocxAnchor>, String) {
    let Some(paragraph) = reopened
        .paragraphs
        .iter()
        .filter(|paragraph| paragraph.anchor.part == part)
        .nth(expectation.part_ordinal)
    else {
        return (false, None, "paragraph is missing after save".into());
    };
    let anchor = Some(paragraph.anchor.clone());
    let read = package.as_ref().map_err(Clone::clone).and_then(|package| {
        let (inspection, spans) = image_placements::placements_in(package, reopened)?;
        Ok((inspection.placements, spans, package.xml(part)?))
    });
    let (placements, spans, xml) = match read {
        Ok(read) => read,
        Err(error) => {
            return (
                false,
                anchor,
                format!("placements could not be read: {error}"),
            )
        }
    };
    let Some((index, found)) = placements
        .iter()
        .enumerate()
        .filter(|(_, placement)| {
            placement.anchor.part == part && placement.paragraph_ordinal == paragraph.ordinal
        })
        .nth(expectation.within)
    else {
        return (false, anchor, "the picture is missing after save".into());
    };
    let drawing = &xml[spans[index].start..spans[index].end];
    let text: String = paragraph.runs.iter().map(|run| run.text.as_str()).collect();
    let mut failures = Vec::new();
    if text != expectation.full_text {
        failures.push(format!("the paragraph reads {text:?}"));
    }
    if found.kind != expectation.kind {
        failures.push(format!("the picture is now {:?}", found.kind));
    }
    if let Some(size) = &expectation.size {
        if found.geometry.edit_size_twips.as_ref() != Some(size)
            || found.geometry.rounded_to_whole_twips
        {
            failures.push(format!(
                "its size reads {:?} EMU",
                (&found.geometry.width_emu, &found.geometry.height_emu)
            ));
        }
    }
    if let Some(alt_text) = &expectation.alt_text {
        if found.alt_text.as_ref() != Some(alt_text) {
            failures.push(format!("its alt text reads {:?}", found.alt_text));
        }
        if !matches!(decorative_mark(drawing), Ok(None)) {
            failures.push("it is still marked decorative, so readers skip its alt text".into());
        }
    }
    if let Some((offset, relative_from)) = &expectation.offset {
        let placed = found.position.as_ref().is_some_and(|position| {
            [
                (
                    &position.horizontal,
                    offset.horizontal_twips,
                    &relative_from[0],
                ),
                (&position.vertical, offset.vertical_twips, &relative_from[1]),
            ]
            .iter()
            .all(|(axis, twips, from)| {
                axis.offset_twips == Some(*twips)
                    && axis.align.is_none()
                    && axis.relative_from == **from
            })
        });
        if !placed {
            failures.push(format!("its position reads {:?}", found.position));
        }
    }
    if let Some((media_part, hash)) = &expectation.media {
        let shown = found
            .media
            .as_ref()
            .is_some_and(|media| media.part == *media_part && media.content_hash == *hash);
        if !shown {
            failures.push(format!(
                "it shows {:?}",
                found.media.as_ref().map(|m| &m.part)
            ));
        }
        if !matches!(shows_another_image(drawing), Ok(false)) {
            failures.push("its a:blip still names another image beside the new one".into());
        }
    }
    if let Some(tracked) = &expectation.tracked {
        match wml::paragraph_spans(xml)
            .ok()
            .and_then(|spans| spans.get(expectation.part_ordinal).copied())
        {
            Some(span) => failures.extend(tracked.failures(&xml[span.start..span.end], paragraph)),
            None => failures.push("its paragraph could not be read for its tracked change".into()),
        }
    }
    let verified = failures.is_empty();
    let detail = if verified {
        // A swap names the image it stored, as an insertion's receipt does:
        // the ledger row keeps no pixels, so this is its record of which.
        let shown = expectation
            .media
            .as_ref()
            .map(|(media_part, hash)| format!(", showing image {hash} stored as {media_part}"))
            .unwrap_or_default();
        let tracked = expectation
            .tracked
            .as_ref()
            .map(|tracked| format!("; {}", tracked.detail()))
            .unwrap_or_default();
        format!(
            "picture {} of paragraph {} reads as written{shown}; the paragraph's text is \
             unchanged{tracked}",
            expectation.within, paragraph.ordinal
        )
    } else {
        failures.join("; ")
    };
    (verified, anchor, detail)
}

/// Set `wp:extent` and the picture's `a:xfrm/a:ext` to `size`.
fn resize(
    drawing: &str,
    size: &DocxImageSizeTwips,
    edits: &mut Vec<(Span, String)>,
) -> Result<(), String> {
    let root = Span {
        start: 0,
        end: drawing.len(),
    };
    let extent = only_child(drawing, root, "extent")?
        .ok_or("the picture has no single wp:extent to resize")?;
    let cx = (u64::from(size.width_twips) * EMU_PER_TWIP).to_string();
    let cy = (u64::from(size.height_twips) * EMU_PER_TWIP).to_string();
    let set_size = |span: Span, edits: &mut Vec<(Span, String)>| -> Result<(), String> {
        let element = &drawing[span.start..span.end];
        let written = with_plain_attribute(element, "cx", &cx)?;
        edits.push((span, with_plain_attribute(&written, "cy", &cy)?));
        Ok(())
    };
    set_size(extent, edits)?;
    let picture = picture(drawing)?;
    if let Some(properties) = only_child(drawing, picture, "spPr")? {
        if let Some(transform) = only_child(drawing, properties, "xfrm")? {
            if let Some(ext) = only_child(drawing, transform, "ext")? {
                set_size(ext, edits)?;
            }
        }
    }
    Ok(())
}

/// Set `wp:docPr/@descr` and the picture's own `pic:cNvPr/@descr`, as
/// Word for Mac 16.113 writes alt text (both, 2026-09-29), so the two never
/// disagree.
/// A picture marked decorative loses the mark, with a warning: Word and
/// screen readers skip a decorative picture's alt text.
fn describe(
    drawing: &str,
    alt_text: &str,
    edits: &mut Vec<(Span, String)>,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    let root = Span {
        start: 0,
        end: drawing.len(),
    };
    let properties =
        only_child(drawing, root, "docPr")?.ok_or("the picture has no wp:docPr to describe")?;
    // Only the start tag: the decorative mark is a child, removed apart.
    let described = |span: Span| -> Result<(Span, String), String> {
        let element = &drawing[span.start..span.end];
        let tag = Span {
            start: span.start,
            end: span.start + wml::open_tag_end(element),
        };
        let written = with_plain_attribute(&drawing[tag.start..tag.end], "descr", alt_text)?;
        Ok((tag, written))
    };
    edits.push(described(properties)?);
    if let Some(mark) = decorative_mark(drawing)? {
        edits.push((mark, String::new()));
        warnings.push(
            "cleared the picture's Mark as decorative, which made Word and screen readers skip \
             its alt text"
                .into(),
        );
    }
    let picture = picture(drawing)?;
    let own = only_child(drawing, picture, "nvPicPr")?
        .map(|names| only_child(drawing, names, "cNvPr"))
        .transpose()?
        .flatten();
    if let Some(own) = own {
        edits.push(described(own)?);
    }
    Ok(())
}

/// Write each axis as a `wp:posOffset` from the frame it names already,
/// replacing an offset, an alignment or a percentage offset.
fn move_to(
    drawing: &str,
    offset: &DocxImageOffsetTwips,
    edits: &mut Vec<(Span, String)>,
) -> Result<(), String> {
    let tag = &drawing[..wml::open_tag_end(drawing)];
    let simple = attributes(tag)?
        .into_iter()
        .find(|attribute| attribute.name == "simplePos")
        .map(|attribute| tag[attribute.value.start..attribute.value.end].to_string());
    if matches!(simple.as_deref(), Some("1" | "true" | "on")) {
        return Err(
            "the picture is placed by wp:simplePos, which Word reads instead of offsets; move \
             it in Word"
                .into(),
        );
    }
    let root = Span {
        start: 0,
        end: drawing.len(),
    };
    for (name, twips) in [
        ("positionH", offset.horizontal_twips),
        ("positionV", offset.vertical_twips),
    ] {
        let axis = only_child(drawing, root, name)?
            .ok_or_else(|| format!("the picture has no single wp:{name} to move"))?;
        let element = &drawing[axis.start..axis.end];
        let open_end = wml::open_tag_end(element);
        let open = &element[..open_end];
        let qualified = open[1..]
            .split(|c: char| c.is_whitespace() || c == '/' || c == '>')
            .next()
            .unwrap_or_default();
        let prefix = qualified
            .rsplit_once(':')
            .map(|(prefix, _)| format!("{prefix}:"))
            .unwrap_or_default();
        let emu = i64::from(twips) * EMU_PER_TWIP as i64;
        let start = open
            .strip_suffix("/>")
            .map_or(open.to_string(), |tag| format!("{tag}>"));
        edits.push((
            axis,
            format!("{start}<{prefix}posOffset>{emu}</{prefix}posOffset></{qualified}>"),
        ));
    }
    Ok(())
}

/// The `pic:pic` the drawing shows, which must be the only picture.
fn picture(drawing: &str) -> Result<Span, String> {
    let root = Span {
        start: 0,
        end: drawing.len(),
    };
    let not_one = "the drawing is not one simple picture (a group, a chart or a shape)";
    let graphic = only_child(drawing, root, "graphic")?.ok_or(not_one)?;
    let data = only_child(drawing, graphic, "graphicData")?.ok_or(not_one)?;
    let children = wml::child_spans(&drawing[data.start..data.end])?;
    match children.as_slice() {
        [only] if only.name == "pic" => Ok(Span {
            start: data.start + only.span.start,
            end: data.start + only.span.end,
        }),
        _ => Err(not_one.into()),
    }
}

/// The direct children of the element at `parent`, as spans of `xml`.
fn children(xml: &str, parent: Span) -> Result<Vec<wml::Child>, String> {
    Ok(wml::child_spans(&xml[parent.start..parent.end])?
        .into_iter()
        .map(|child| wml::Child {
            name: child.name,
            span: Span {
                start: parent.start + child.span.start,
                end: parent.start + child.span.end,
            },
        })
        .collect())
}

/// The one direct child of the element at `parent` named `name` (local
/// name), as a span of `xml`; an error when there are several.
fn only_child(xml: &str, parent: Span, name: &str) -> Result<Option<Span>, String> {
    let children = children(xml, parent)?;
    let mut found = children.iter().filter(|child| child.name == name);
    let first = found.next().map(|child| child.span);
    if found.next().is_some() {
        return Err(format!(
            "the picture has more than one {name} where one belongs"
        ));
    }
    Ok(first)
}

/// One attribute of a start tag: its raw name and its value's byte span.
struct Attribute {
    name: String,
    value: Span,
}

/// An attribute's local name, without its prefix.
fn local(attribute: &Attribute) -> String {
    wml::local_name(attribute.name.as_bytes())
}

/// A prefixed attribute other than a namespace declaration: `r:embed` and
/// `r:link` name a related part, where an unprefixed `embed` would not.
fn is_prefixed(attribute: &Attribute) -> bool {
    attribute.name.contains(':') && !attribute.name.starts_with("xmlns")
}

/// The attributes of the start tag `tag` begins with, in order, with the
/// byte span of each raw value inside `tag`.
fn attributes(tag: &str) -> Result<Vec<Attribute>, String> {
    let malformed = || "a picture element's start tag is malformed".to_string();
    let bytes = tag.as_bytes();
    let mut at = tag
        .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
        .ok_or_else(malformed)?;
    let mut found = Vec::new();
    loop {
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        if at >= bytes.len() || matches!(bytes[at], b'/' | b'>') {
            return Ok(found);
        }
        let name_start = at;
        while at < bytes.len() && !matches!(bytes[at], b'=' | b' ' | b'\t' | b'\n' | b'\r') {
            at += 1;
        }
        let name = tag[name_start..at].to_string();
        while at < bytes.len() && bytes[at] != b'=' {
            at += 1;
        }
        at += 1;
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        let quote = *bytes.get(at).ok_or_else(malformed)?;
        if !matches!(quote, b'"' | b'\'') {
            return Err(malformed());
        }
        let start = at + 1;
        let end = start + tag[start..].find(quote as char).ok_or_else(malformed)?;
        found.push(Attribute {
            name,
            value: Span { start, end },
        });
        at = end + 1;
    }
}

/// `element` with its unprefixed attribute `name` set to `value`, in place
/// when the start tag has one, else appended to it.
fn with_plain_attribute(element: &str, name: &str, value: &str) -> Result<String, String> {
    let open_end = wml::open_tag_end(element);
    let tag = &element[..open_end];
    let escaped = escape_attribute(value);
    if let Some(existing) = attributes(tag)?.into_iter().find(|a| a.name == name) {
        return Ok(format!(
            "{}{escaped}{}",
            &element[..existing.value.start],
            &element[existing.value.end..]
        ));
    }
    let close = if tag.ends_with("/>") {
        open_end - 2
    } else {
        open_end - 1
    };
    Ok(format!(
        r#"{} {name}="{escaped}"{}"#,
        &element[..close],
        &element[close..]
    ))
}

/// An attribute value: markup characters, both quotes (a producer may
/// quote with either) and the whitespace an XML reader would otherwise fold
/// to spaces are written as references.
fn escape_attribute(value: &str) -> String {
    wml::escape_text(value)
        .replace('\'', "&apos;")
        .replace('\t', "&#9;")
        .replace('\n', "&#10;")
        .replace('\r', "&#13;")
}

/// Apply disjoint `(span, replacement)` edits to `xml`.
fn splice(xml: &str, mut edits: Vec<(Span, String)>) -> Result<String, String> {
    edits.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
    if edits.windows(2).any(|pair| pair[1].0.end > pair[0].0.start) {
        return Err("picture edits overlap".into());
    }
    let mut result = xml.to_string();
    for (span, replacement) in edits {
        result.replace_range(span.start..span.end, &replacement);
    }
    Ok(result)
}

#[cfg(test)]
#[path = "image_edit_tests.rs"]
mod tests;
