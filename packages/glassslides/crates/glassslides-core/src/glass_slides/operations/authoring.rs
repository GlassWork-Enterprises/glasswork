//! `insert_text_box`, `insert_shape` and `insert_image`: add a new object to
//! a slide.
//!
//! The object goes on top of the slide (last in its shape tree, before any
//! `extLst`), with its own transform, so its box is exactly the one asked
//! for. Its shape id is one past every `cNvPr` id and `spid` reference the
//! slide holds now or held in the source, and every object id a modern
//! comment on the slide names, so no id the source slide used, even one
//! this transaction deleted, is handed to a new object, and no comment
//! whose object was deleted moves onto the new one (an id added and
//! deleted within the same transaction may be handed out again);
//! its name is its kind and that id ("TextBox 7"). A text box or shape adds
//! nothing else to the package: no part, relationship or content type.
//! `insert_table` (in `tables`) adds its graphic frame the same way.
//!
//! A picture adds its bytes as a new media part, `ppt/media/imageN.png` or
//! `.jpeg`, numbered past every `imageN` the package has; the slide's image
//! relationship to it; and its content type, as a `Default` for the
//! extension when none covers it. Only PNG and JPEG that decode whole within
//! the preview's image limits are admitted, so every inserted picture is
//! one the preview can draw. Its description (`descr`, the alt text a
//! screen reader speaks) is required. Without a box it takes its natural
//! size, 96 pixels to the inch, scaled down to fit the slide, and is
//! centred. A recorded transaction leaves the bytes out, so replaying it
//! refuses and says why.
//!
//! A text box has no fill and no outline, wraps at its width and has no
//! autofit, so an editor draws the stored box, never a resized one. A shape
//! is a rectangle, rounded rectangle or ellipse with a solid fill (the
//! requested `#RRGGBB`, else the theme's accent 1, as PowerPoint fills a new
//! shape) and no outline or shape style, and its text, if any, is centred
//! both ways. Either keeps a text body, so `set_text` can write into it.
use super::geometry::{emu, outside_slide, validate_rect};
use super::patch::{binds, drawingml_prefix, with_last_child, ApplyContext, DRAWINGML};
use super::text::{validate_font_size, validate_text};
use super::{find_slide, OpOutcome};
use crate::glass_slides::comments;
use crate::glass_slides::limits::{
    MAX_IMAGE_PREVIEW_BYTES, MAX_IMAGE_PREVIEW_EDGE_PIXELS, MAX_IMAGE_PREVIEW_PIXELS, MIB,
};
use crate::glass_slides::parts::{next_numbered_name, CONTENT_TYPES, RELATIONSHIP_TYPES};
use crate::glass_slides::{
    slide_title, xml, Package, SlideGeometrySource, SlideRect, SlideShape, SlideTextAnchor,
    SlideTextSizeSource, SlidesAnchor, SlidesDocument, SlidesError, SlidesErrorKind,
    SlidesOpaqueKind, LIMITS,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Cursor;

/// A picture's natural size: 96 pixels to the inch, 72 points to the inch.
/// A unit conversion, not a bound.
const POINTS_PER_PIXEL: f64 = 0.75;

/// The preset outline `insert_shape` draws: the three the preview draws.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlidesPresetGeometry {
    Rect,
    RoundRect,
    Ellipse,
}

impl SlidesPresetGeometry {
    /// The `prst` DrawingML names it by, which `SlideShape::geometry` reads.
    fn preset(self) -> &'static str {
        match self {
            Self::Rect => "rect",
            Self::RoundRect => "roundRect",
            Self::Ellipse => "ellipse",
        }
    }

    /// The name a new shape of this outline takes, before its id.
    fn label(self) -> &'static str {
        match self {
            Self::Rect => "Rectangle",
            Self::RoundRect => "Rounded Rectangle",
            Self::Ellipse => "Oval",
        }
    }
}

/// A picture `insert_image` adds: PNG or JPEG bytes, and the description a
/// screen reader speaks. The engine never reads a path; a host reads the
/// file the user picked. A recorded transaction leaves `bytes` empty.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlidesImageSpec {
    pub bytes: Vec<u8>,
    pub alt_text: String,
}

/// The encodings `insert_image` admits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageFormat {
    Png,
    Jpeg,
}

impl ImageFormat {
    fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }
}

/// A picture's bytes, checked: its encoding and pixel size.
struct CheckedImage {
    format: ImageFormat,
    width: u32,
    height: u32,
}

/// What `insert_image` writes.
pub(super) struct Picture<'a> {
    pub rect: Option<&'a SlideRect>,
    pub image: &'a SlidesImageSpec,
}

/// What `insert_text_box` writes.
pub(super) struct TextBox<'a> {
    pub rect: &'a SlideRect,
    pub text: &'a str,
    pub font_size: Option<f64>,
}

/// What `insert_shape` writes.
pub(super) struct PresetShape<'a> {
    pub rect: &'a SlideRect,
    pub geometry: SlidesPresetGeometry,
    pub fill: Option<&'a str>,
    pub text: Option<&'a str>,
}

impl PresetShape<'_> {
    fn text(&self) -> &str {
        self.text.unwrap_or_default()
    }
}

pub(super) fn insert_text_box(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    part: &str,
    request: &TextBox,
) -> Result<OpOutcome, SlidesError> {
    find_slide(current, part)?;
    validate_box(current, request.rect)?;
    validate_text(request.text)?;
    if request.text.is_empty() {
        return Err(refused(
            "A text box needs text; an empty one has nothing to show",
        ));
    }
    let size = request.font_size.map(validate_font_size).transpose()?;
    insert(context, part, Element::Shape, |id, [p, a, _]| {
        let name = format!("TextBox {id}");
        let size = size.map(|size| format!(r#" sz="{}""#, (size * 100.0).round() as i64));
        let paragraphs: String = request
            .text
            .split('\n')
            .map(|line| {
                let end = size
                    .as_ref()
                    .map(|size| format!("<{a}endParaRPr{size}/>"))
                    .unwrap_or_default();
                let run = match (line.is_empty(), &size) {
                    (true, _) => String::new(),
                    (false, Some(size)) => format!(
                        "<{a}r><{a}rPr{size}/><{a}t>{}</{a}t></{a}r>",
                        xml::escape(line)
                    ),
                    (false, None) => format!("<{a}r><{a}t>{}</{a}t></{a}r>", xml::escape(line)),
                };
                format!("<{a}p>{run}{end}</{a}p>")
            })
            .collect();
        let properties = shape_properties([p, a], request.rect, "rect", &format!("<{a}noFill/>"));
        (
            name.clone(),
            format!(
                r#"<{p}nvSpPr><{p}cNvPr id="{id}" name="{name}"/><{p}cNvSpPr txBox="1"/><{p}nvPr/></{p}nvSpPr>{properties}<{p}txBody><{a}bodyPr wrap="square"/><{a}lstStyle/>{paragraphs}</{p}txBody>"#
            ),
        )
    })
}

/// The reopened slide is the slide as it was plus one text box on top: its
/// own box as asked, no fill, the text, and `font_size` on every run when
/// one was asked for.
pub(super) fn verify_insert_text_box(
    document: &SlidesDocument,
    current: &SlidesDocument,
    part: &str,
    request: &TextBox,
) -> Result<bool, SlidesError> {
    let Some(shape) = added_shape(document, current, part)? else {
        return Ok(false);
    };
    let size = request.font_size.map(validate_font_size).transpose()?;
    let sized = shape
        .paragraphs
        .iter()
        .flat_map(|paragraph| &paragraph.runs)
        .all(|run| {
            size.is_none_or(|size| run.size == size && run.size_source == SlideTextSizeSource::Run)
        });
    Ok(drawn(shape, request.rect, "rect")
        && shape.fill.is_none()
        && shape.name == format!("TextBox {}", shape.anchor.shape_id)
        && shape.text() == request.text
        && sized)
}

pub(super) fn insert_shape(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    part: &str,
    request: &PresetShape,
) -> Result<OpOutcome, SlidesError> {
    find_slide(current, part)?;
    validate_box(current, request.rect)?;
    validate_text(request.text())?;
    let fill = request.fill.map(fill_hex).transpose()?;
    insert(context, part, Element::Shape, |id, [p, a, _]| {
        let name = format!("{} {id}", request.geometry.label());
        let colour = match &fill {
            Some(hex) => format!(r#"<{a}srgbClr val="{hex}"/>"#),
            None => format!(r#"<{a}schemeClr val="accent1"/>"#),
        };
        let paragraphs: String = request
            .text()
            .split('\n')
            .map(|line| {
                let run = if line.is_empty() {
                    String::new()
                } else {
                    format!("<{a}r><{a}t>{}</{a}t></{a}r>", xml::escape(line))
                };
                format!(r#"<{a}p><{a}pPr algn="ctr"/>{run}</{a}p>"#)
            })
            .collect();
        let properties = shape_properties(
            [p, a],
            request.rect,
            request.geometry.preset(),
            &format!("<{a}solidFill>{colour}</{a}solidFill>"),
        );
        (
            name.clone(),
            format!(
                r#"<{p}nvSpPr><{p}cNvPr id="{id}" name="{name}"/><{p}cNvSpPr/><{p}nvPr/></{p}nvSpPr>{properties}<{p}txBody><{a}bodyPr wrap="square" anchor="ctr"/><{a}lstStyle/>{paragraphs}</{p}txBody>"#
            ),
        )
    })
}

/// The reopened slide is the slide as it was plus one shape on top: its own
/// box and outline as asked, the requested fill (or, with none requested,
/// the theme's accent 1 itself, which the preview resolves), and the text,
/// centred both ways.
pub(super) fn verify_insert_shape(
    document: &SlidesDocument,
    current: &SlidesDocument,
    part: &str,
    request: &PresetShape,
) -> Result<bool, SlidesError> {
    let Some(shape) = added_shape(document, current, part)? else {
        return Ok(false);
    };
    let fill = match request.fill.map(fill_hex).transpose()? {
        Some(hex) => shape
            .fill
            .as_deref()
            .is_some_and(|fill| fill.eq_ignore_ascii_case(&format!("#{hex}"))),
        None => shape.fill.is_some() && fills_with_accent1(document, &shape.anchor)?,
    };
    Ok(drawn(shape, request.rect, request.geometry.preset())
        && fill
        && shape.name == format!("{} {}", request.geometry.label(), shape.anchor.shape_id)
        && shape.text() == request.text()
        && shape
            .text_body
            .as_ref()
            .is_some_and(|body| body.anchor == SlideTextAnchor::Middle)
        && shape
            .paragraphs
            .iter()
            .all(|paragraph| paragraph.alignment == "ctr"))
}

/// Whether the reopened object `anchor` names writes its fill as the
/// theme's accent 1 itself (an untransformed `schemeClr accent1`), not as a
/// colour that merely resolves alike on this theme.
fn fills_with_accent1(
    document: &SlidesDocument,
    anchor: &SlidesAnchor,
) -> Result<bool, SlidesError> {
    let package = Package::open(document.source_bytes(), LIMITS)?;
    let root = xml::parse(package.xml(&anchor.part)?)?;
    let colours = root
        .descendants("sp")
        .find(|shape| {
            shape
                .child("nvSpPr")
                .and_then(|properties| properties.child("cNvPr"))
                .and_then(|properties| properties.attr("id"))
                == Some(anchor.shape_id.as_str())
        })
        .and_then(|shape| shape.child("spPr"))
        .and_then(|properties| properties.child("solidFill"))
        .map(|fill| fill.children.as_slice());
    Ok(matches!(colours, Some([colour])
        if colour.name == "schemeClr"
            && colour.attr("val") == Some("accent1")
            && colour.children.is_empty()))
}

pub(super) fn insert_image(
    context: &mut ApplyContext,
    current: &SlidesDocument,
    part: &str,
    request: &Picture,
) -> Result<OpOutcome, SlidesError> {
    find_slide(current, part)?;
    let image = check_image(&request.image.bytes)?;
    let rect = picture_rect(current, request.rect, &image)?;
    let alt_text = check_alt_text(&request.image.alt_text)?;
    let taken = context.taken_names()?;
    let media = next_numbered_name(
        taken.iter().map(String::as_str),
        "ppt/media",
        "image",
        image.format.extension(),
    );
    context.add_part(&media, request.image.bytes.clone());
    context.cover_content_type(&media, image.format.content_type())?;
    let relationship = context.add_relationship(part, "image", &media)?;
    let outcome = insert(context, part, Element::Picture, |id, [p, a, r]| {
        let name = format!("Picture {id}");
        let properties = shape_properties([p, a], &rect, "rect", "");
        (
            name.clone(),
            format!(
                r#"<{p}nvPicPr><{p}cNvPr id="{id}" name="{name}" descr="{}"/><{p}cNvPicPr><{a}picLocks noChangeAspect="1"/></{p}cNvPicPr><{p}nvPr/></{p}nvPicPr><{p}blipFill><{a}blip {r}embed="{relationship}"/><{a}stretch><{a}fillRect/></{a}stretch></{p}blipFill>{properties}"#,
                xml::escape(alt_text)
            ),
        )
    })?;
    let hash = format!("{:x}", Sha256::digest(&request.image.bytes));
    Ok(outcome.with_note_suffix(format!(
        ", its image {media} (SHA-256 {hash}, {} by {} pixels)",
        image.width, image.height
    )))
}

/// The reopened slide is the slide as it was plus one picture on top: its
/// own box as asked (or its natural size, centred), named for its id, with
/// the description, an image relationship from the slide to a media part
/// the deck did not have, holding exactly the bytes, under the content type
/// of their encoding.
pub(super) fn verify_insert_image(
    document: &SlidesDocument,
    current: &SlidesDocument,
    part: &str,
    request: &Picture,
) -> Result<bool, SlidesError> {
    let Some(shape) = added_shape(document, current, part)? else {
        return Ok(false);
    };
    let image = check_image(&request.image.bytes)?;
    let rect = picture_rect(current, request.rect, &image)?;
    let Some(media) = shape.media_part.as_deref() else {
        return Ok(false);
    };
    let package = Package::open(document.source_bytes(), LIMITS)?;
    let before = Package::open(current.source_bytes(), LIMITS)?;
    // Past the deck's preview budget a picture shows as retained, undrawn.
    let pictured = shape.kind == "image"
        || (shape.kind == "retained_opaque" && shape.opaque_kind == Some(SlidesOpaqueKind::Image));
    Ok(pictured
        && placed(shape, &rect, "rect")
        && shape.name == format!("Picture {}", shape.anchor.shape_id)
        && !before.has_part(media)
        && package.part(media) == Some(request.image.bytes.as_slice())
        && content_type(&package, media)?.as_deref() == Some(image.format.content_type())
        && picture_wiring(&package, &shape.anchor)?
            == Some((request.image.alt_text.clone(), media.to_owned())))
}

/// The admitted encoding and size of `bytes`: PNG or JPEG within the
/// preview's byte, edge and pixel limits, decoded whole so a picture whose
/// header is sound but whose data is not refuses here, not in a viewer.
fn check_image(bytes: &[u8]) -> Result<CheckedImage, SlidesError> {
    if bytes.is_empty() {
        return Err(refused(
            "This insert_image carries no image bytes. A recorded picture insertion leaves its bytes out, so it cannot be replayed; insert the picture again from its file",
        ));
    }
    if bytes.len() > MAX_IMAGE_PREVIEW_BYTES {
        return Err(refused(format!(
            "A picture must be no larger than {} MiB",
            MAX_IMAGE_PREVIEW_BYTES / MIB
        )));
    }
    let format = match image::guess_format(bytes) {
        Ok(image::ImageFormat::Png) => ImageFormat::Png,
        Ok(image::ImageFormat::Jpeg) => ImageFormat::Jpeg,
        _ => return Err(refused("Only PNG and JPEG pictures can be inserted")),
    };
    let decoder_format = match format {
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
    };
    let too_large = |size: &str| {
        refused(format!(
            "A picture must be at most {MAX_IMAGE_PREVIEW_EDGE_PIXELS} pixels on an edge and {MAX_IMAGE_PREVIEW_PIXELS} pixels in all{size}"
        ))
    };
    // The decoder refuses an edge past the limit from the header alone,
    // before it allocates anything for the picture.
    let unreadable = |error: image::ImageError| match error {
        image::ImageError::Limits(_) => too_large(""),
        error => refused(format!(
            "The picture could not be read as {}: {error}",
            format.extension().to_ascii_uppercase()
        )),
    };
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_PREVIEW_EDGE_PIXELS);
    limits.max_image_height = Some(MAX_IMAGE_PREVIEW_EDGE_PIXELS);
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), decoder_format);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(unreadable)?;
    let (width, height) = image::ImageDecoder::dimensions(&decoder);
    let pixels = u64::from(width) * u64::from(height);
    if width == 0 || height == 0 {
        return Err(refused("The picture has no pixels"));
    }
    if pixels > MAX_IMAGE_PREVIEW_PIXELS {
        return Err(too_large(&format!("; this one is {width} by {height}")));
    }
    // The pixel bound above caps the raster this decode allocates.
    image::DynamicImage::from_decoder(decoder).map_err(unreadable)?;
    Ok(CheckedImage {
        format,
        width,
        height,
    })
}

/// A picture's description: required, one line, and valid slide text.
fn check_alt_text(alt_text: &str) -> Result<&str, SlidesError> {
    validate_text(alt_text)?;
    if alt_text.trim().is_empty() {
        return Err(refused(
            "A picture needs a description (alt text) a screen reader can speak",
        ));
    }
    if alt_text.contains(['\n', '\t']) {
        return Err(refused(
            "A picture's description must be one line, without tabs",
        ));
    }
    Ok(alt_text)
}

/// Where a picture goes: `rect`, which must lie on the slide, or its
/// natural size scaled down to fit the slide, centred.
fn picture_rect(
    document: &SlidesDocument,
    rect: Option<&SlideRect>,
    image: &CheckedImage,
) -> Result<SlideRect, SlidesError> {
    if let Some(rect) = rect {
        validate_box(document, rect)?;
        return Ok(*rect);
    }
    let (slide_width, slide_height) = (document.descriptor.width, document.descriptor.height);
    let natural = (
        f64::from(image.width) * POINTS_PER_PIXEL,
        f64::from(image.height) * POINTS_PER_PIXEL,
    );
    let scale = (slide_width / natural.0)
        .min(slide_height / natural.1)
        .min(1.0);
    let (width, height) = (natural.0 * scale, natural.1 * scale);
    let rect = SlideRect {
        x: (slide_width - width) / 2.0,
        y: (slide_height - height) / 2.0,
        width,
        height,
        rotation: 0.0,
    };
    validate_box(document, &rect)?;
    Ok(rect)
}

/// The content type `[Content_Types].xml` gives `part`: its `Override`,
/// else the `Default` for its extension.
fn content_type(package: &Package, part: &str) -> Result<Option<String>, SlidesError> {
    let root = xml::parse(package.xml(CONTENT_TYPES)?)?;
    let declared = |kind: &str, key: &str, wanted: &str| {
        root.children
            .iter()
            .find(|node| {
                node.name == kind
                    && node
                        .attr(key)
                        .is_some_and(|value| value.eq_ignore_ascii_case(wanted))
            })
            .and_then(|node| node.attr("ContentType"))
            .map(str::to_owned)
    };
    Ok(
        declared("Override", "PartName", &format!("/{part}")).or_else(|| {
            part.rsplit_once('.')
                .and_then(|(_, extension)| declared("Default", "Extension", extension))
        }),
    )
}

/// The description and image-relationship target of the picture `anchor`
/// names, read from the package: `None` when it is not a picture whose
/// blip embeds an internal image relationship.
fn picture_wiring(
    package: &Package,
    anchor: &SlidesAnchor,
) -> Result<Option<(String, String)>, SlidesError> {
    let root = xml::parse(package.xml(&anchor.part)?)?;
    let Some(picture) = root.descendants("pic").find(|picture| {
        picture.first("cNvPr").and_then(|node| node.attr("id")) == Some(anchor.shape_id.as_str())
    }) else {
        return Ok(None);
    };
    let description = picture
        .first("cNvPr")
        .and_then(|node| node.attr("descr"))
        .unwrap_or_default()
        .to_owned();
    let Some(embed) = picture.first("blip").and_then(|node| node.attr("r:embed")) else {
        return Ok(None);
    };
    let rels = xml::parse(package.xml(&xml::relationship_part(&anchor.part))?)?;
    let target = rels
        .children
        .iter()
        .find(|node| node.name == "Relationship" && node.attr("Id") == Some(embed))
        .filter(|node| {
            node.attr("Type") == Some(format!("{RELATIONSHIP_TYPES}/image").as_str())
                && node.attr("TargetMode").is_none()
        })
        .and_then(|node| node.attr("Target"));
    Ok(match target {
        Some(target) => Some((description, xml::resolve_part(&anchor.part, target)?)),
        None => None,
    })
}

/// What a new object is written as: a shape (`sp`), a picture (`pic`),
/// which also needs the relationships namespace for its `r:embed`, a
/// graphic frame (`graphicFrame`), which holds a table, or a group
/// (`grpSp`) of this many members, each taking the next id, which also
/// needs the relationships namespace (a chart's `p:tags`).
#[derive(Clone, Copy)]
pub(super) enum Element {
    Shape,
    Picture,
    GraphicFrame,
    Group { members: u64 },
}

/// Add the object `build` writes to the top of `part`'s shape tree. `build`
/// gets the new id (a group's members take the ids after it) and the
/// element prefixes (`p:` and `a:` as the slide spells them, and `r:`) and
/// returns the object's name and the interior of its element.
pub(super) fn insert(
    context: &mut ApplyContext,
    part: &str,
    element: Element,
    build: impl FnOnce(u64, [&str; 3]) -> (String, String),
) -> Result<OpOutcome, SlidesError> {
    let source = context.package.xml(part)?.to_string();
    let root = xml::parse(&source)?;
    let tree = root
        .first("spTree")
        .ok_or_else(|| SlidesError::new(SlidesErrorKind::Malformed, "Slide has no shape tree"))?;
    let members = match element {
        Element::Group { members } => members,
        _ => 0,
    };
    let id = first_free_id(context, part, &root)?;
    // A shape id is an xsd:unsignedInt (ST_ShapeID).
    if id
        .checked_add(members)
        .is_none_or(|last| last > u64::from(u32::MAX))
    {
        return Err(refused("This slide has no shape id left for a new object"));
    }
    let p = tree
        .qualified
        .rsplit_once(':')
        .map(|(prefix, _)| format!("{prefix}:"))
        .unwrap_or_default();
    let (a, mut declaration) = match drawingml_prefix(&root, tree) {
        Some(prefix) if prefix.is_empty() => (String::new(), String::new()),
        Some(prefix) => (format!("{prefix}:"), String::new()),
        None => ("a:".to_owned(), format!(r#" xmlns:a="{DRAWINGML}""#)),
    };
    // The reader matches `r:embed` by name, so a picture always spells it
    // `r:`, declaring it where the slide binds `r` to something else.
    let tag = match element {
        Element::Shape => "sp",
        Element::GraphicFrame => "graphicFrame",
        Element::Picture | Element::Group { .. } => {
            if !binds(&root, tree, "r", RELATIONSHIP_TYPES) {
                declaration.push_str(&format!(r#" xmlns:r="{RELATIONSHIP_TYPES}""#));
            }
            if matches!(element, Element::Picture) {
                "pic"
            } else {
                "grpSp"
            }
        }
    };
    let (name, interior) = build(id, [&p, &a, "r:"]);
    let shape = format!("<{p}{tag}{declaration}>{interior}</{p}{tag}>");
    match tree.child("extLst") {
        Some(extensions) => {
            let at = extensions.span.start;
            context.splice(part, &source, at..at, &shape);
        }
        None => context.replace(part, with_last_child(&source, tree, &shape)),
    }
    let anchor = SlidesAnchor {
        part: part.to_owned(),
        shape_id: id.to_string(),
    };
    Ok(OpOutcome::shape_created(
        anchor,
        format!("added {name} (shape id {id}) on top of {part}"),
    ))
}

/// The id a new object on `part` takes: one past every id `root` (the
/// slide as the transaction has it now) and the source slide use, and
/// every object id a modern comment on the slide names. Unbounded: the
/// caller checks it against `ST_ShapeID`.
pub(super) fn first_free_id(
    context: &ApplyContext,
    part: &str,
    root: &xml::Element,
) -> Result<u64, SlidesError> {
    let original = match context.source_part(part) {
        Some(bytes) => Some(xml::parse(std::str::from_utf8(bytes).map_err(|_| {
            SlidesError::new(SlidesErrorKind::Malformed, "Slide XML is not UTF-8")
        })?)?),
        None => None,
    };
    std::iter::once(root)
        .chain(original.as_ref())
        .map(highest_shape_id)
        .chain([comments::highest_named_object_id(&context.package, part)?])
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| refused("This slide has no shape id left for a new object"))
}

/// The highest shape id `root` uses: any `cNvPr` id, or any `spid` an
/// animation or build step names (it may name a shape no longer there).
fn highest_shape_id(root: &xml::Element) -> u64 {
    fn walk(node: &xml::Element, highest: &mut u64) {
        let id = if node.name == "cNvPr" {
            node.attr("id")
        } else {
            node.attr("spid")
        };
        if let Some(id) = id.and_then(|id| id.trim().parse::<u64>().ok()) {
            *highest = (*highest).max(id);
        }
        for child in &node.children {
            walk(child, highest);
        }
    }
    let mut highest = 0;
    walk(root, &mut highest);
    highest
}

/// `spPr` with its own transform, the preset outline and `fill`.
fn shape_properties([p, a]: [&str; 2], rect: &SlideRect, preset: &str, fill: &str) -> String {
    let rotation = (rect.rotation * 60_000.0).round();
    let rotation = if rotation == 0.0 {
        String::new()
    } else {
        format!(r#" rot="{rotation}""#)
    };
    format!(
        r#"<{p}spPr><{a}xfrm{rotation}><{a}off x="{}" y="{}"/><{a}ext cx="{}" cy="{}"/></{a}xfrm><{a}prstGeom prst="{preset}"><{a}avLst/></{a}prstGeom>{fill}</{p}spPr>"#,
        emu(rect.x),
        emu(rect.y),
        emu(rect.width),
        emu(rect.height)
    )
}

/// The top object of the reopened `part`, when the slide is exactly the
/// slide `current` had plus that one object (its title recomputed, since an
/// untitled slide takes its first text). The reader refuses duplicate ids,
/// so the object is a new one.
pub(super) fn added_shape<'a>(
    document: &'a SlidesDocument,
    current: &SlidesDocument,
    part: &str,
) -> Result<Option<&'a SlideShape>, SlidesError> {
    let (slide, before) = (find_slide(document, part)?, find_slide(current, part)?);
    let Some(added) = slide.shapes.last() else {
        return Ok(None);
    };
    let mut expected = before.clone();
    expected.shapes.push(added.clone());
    expected.title = slide_title(&expected.shapes, &expected.id);
    Ok((*slide == expected).then_some(added))
}

/// A new object sits on its own box as asked, with the requested outline,
/// as a text object that is not a placeholder and whose text `set_text`
/// can rewrite.
fn drawn(shape: &SlideShape, rect: &SlideRect, preset: &str) -> bool {
    shape.kind == "text" && shape.editable_text && placed(shape, rect, preset)
}

/// A new object sits on its own box as asked, with the requested outline,
/// and is not a placeholder.
pub(super) fn placed(shape: &SlideShape, rect: &SlideRect, preset: &str) -> bool {
    shape.placeholder.is_none()
        && shape.geometry == preset
        && shape.geometry_source == Some(SlideGeometrySource::Explicit)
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
        })
}

/// A new object's box must be a valid one on the slide.
pub(super) fn validate_box(document: &SlidesDocument, rect: &SlideRect) -> Result<(), SlidesError> {
    validate_rect(rect)?;
    match outside_slide(document, rect) {
        Some(bounds) => Err(refused(format!(
            "A new object must lie on the slide: its box spans {bounds}"
        ))),
        None => Ok(()),
    }
}

/// `#RRGGBB` as the six upper-case hex digits `srgbClr` stores.
fn fill_hex(fill: &str) -> Result<String, SlidesError> {
    rgb_hex(fill).ok_or_else(|| refused("A shape fill must be a colour written #RRGGBB"))
}

/// `#RRGGBB` as the six upper-case hex digits `srgbClr` stores; `None` for
/// anything else.
pub(super) fn rgb_hex(colour: &str) -> Option<String> {
    colour
        .strip_prefix('#')
        .filter(|hex| hex.len() == 6 && hex.chars().all(|ch| ch.is_ascii_hexdigit()))
        .map(str::to_ascii_uppercase)
}

fn refused(message: impl Into<String>) -> SlidesError {
    SlidesError::new(SlidesErrorKind::RefusedEdit, message)
}

#[cfg(test)]
mod tests {
    use super::{
        verify_insert_image, verify_insert_shape, verify_insert_text_box, Picture, PresetShape,
        TextBox,
    };
    use crate::glass_slides::{
        Package, SlideRect, SlidesDocument, SlidesImageSpec, SlidesOperation, SlidesPresetGeometry,
        SlidesTransaction, LIMITS,
    };
    use crate::opc_package::{self, PartPatches};

    const REPORT: &[u8] = include_bytes!("../../../fixtures/slides/report.pptx");
    const SLIDE: &str = "ppt/slides/slide1.xml";
    const RECT: SlideRect = SlideRect {
        x: 72.0,
        y: 72.0,
        width: 200.0,
        height: 80.0,
        rotation: 0.0,
    };

    fn applied(operation: SlidesOperation) -> (SlidesDocument, SlidesDocument) {
        let source = SlidesDocument::open(REPORT.to_vec()).unwrap();
        let (output, receipt) = source
            .apply(&SlidesTransaction {
                base_revision: source.revision().clone(),
                actor: None,
                edits: vec![operation],
            })
            .unwrap();
        assert!(receipt.verification.passed);
        (source, output)
    }

    /// `document` with `find` replaced once in the slide.
    fn tampered(document: &SlidesDocument, find: &str, replace: &str) -> SlidesDocument {
        tampered_in(document, SLIDE, find, replace)
    }

    /// `document` with `find` replaced once in `part`.
    fn tampered_in(
        document: &SlidesDocument,
        part: &str,
        find: &str,
        replace: &str,
    ) -> SlidesDocument {
        let package = Package::open(document.source_bytes(), LIMITS).unwrap();
        let xml = package.xml(part).unwrap();
        assert_eq!(xml.matches(find).count(), 1, "{find}");
        let patches: PartPatches = [(
            part.to_owned(),
            Some(xml.replacen(find, replace, 1).into_bytes()),
        )]
        .into_iter()
        .collect();
        SlidesDocument::open(opc_package::save_patched(document.source_bytes(), &patches).unwrap())
            .unwrap()
    }

    /// Verification reads the reopened deck: a deck without the object, or
    /// with it or the rest of the slide written otherwise, fails.
    #[test]
    fn a_text_box_written_otherwise_fails_verification() {
        let request = TextBox {
            rect: &RECT,
            text: "Callout",
            font_size: Some(20.0),
        };
        let (source, output) = applied(SlidesOperation::InsertTextBox {
            part: SLIDE.into(),
            rect: RECT,
            text: "Callout".into(),
            font_size: Some(20.0),
        });
        assert!(verify_insert_text_box(&output, &source, SLIDE, &request).unwrap());
        for (index, deck) in [
            source.clone(),
            tampered(&output, r#"<a:rPr sz="2000"/>"#, r#"<a:rPr sz="2100"/>"#),
            tampered(
                &output,
                r#"<a:off x="914400" y="914400"/>"#,
                r#"<a:off x="914400" y="927100"/>"#,
            ),
            tampered(
                &output,
                "<a:noFill/>",
                r#"<a:solidFill><a:srgbClr val="FF0000"/></a:solidFill>"#,
            ),
            tampered(&output, ">Callout<", ">Callout!<"),
            tampered(&output, "Revenue increased 12%", "Revenue increased 13%"),
        ]
        .iter()
        .enumerate()
        {
            assert!(
                !verify_insert_text_box(deck, &source, SLIDE, &request).unwrap(),
                "tampered deck {index} passed"
            );
        }
    }

    #[test]
    fn a_shape_written_otherwise_fails_verification() {
        let request = PresetShape {
            rect: &RECT,
            geometry: SlidesPresetGeometry::Ellipse,
            fill: Some("#1F4E79"),
            text: Some("Key"),
        };
        let (source, output) = applied(SlidesOperation::InsertShape {
            part: SLIDE.into(),
            rect: RECT,
            geometry: SlidesPresetGeometry::Ellipse,
            fill: Some("#1F4E79".into()),
            text: Some("Key".into()),
        });
        assert!(verify_insert_shape(&output, &source, SLIDE, &request).unwrap());
        for (index, deck) in [
            tampered(&output, r#"val="1F4E79""#, r#"val="1F4E7A""#),
            tampered(&output, r#"prst="ellipse""#, r#"prst="roundRect""#),
            tampered(
                &output,
                r#"wrap="square" anchor="ctr"/>"#,
                r#"wrap="square"/>"#,
            ),
            tampered(&output, r#"<a:pPr algn="ctr"/>"#, ""),
            tampered(&output, r#"name="Oval 6""#, r#"name="Oval 7""#),
            tampered(&output, "Retained geometry", "Moved geometry"),
        ]
        .iter()
        .enumerate()
        {
            assert!(
                !verify_insert_shape(deck, &source, SLIDE, &request).unwrap(),
                "tampered deck {index} passed"
            );
        }
    }

    /// With no fill asked for, the shape must name the theme's accent 1,
    /// not a colour that only resolves alike on this theme (report.pptx's
    /// accent 1 is 4F81BD) nor a transform of it.
    #[test]
    fn a_default_shape_fill_must_name_the_theme_accent() {
        let request = PresetShape {
            rect: &RECT,
            geometry: SlidesPresetGeometry::Rect,
            fill: None,
            text: None,
        };
        let (source, output) = applied(SlidesOperation::InsertShape {
            part: SLIDE.into(),
            rect: RECT,
            geometry: SlidesPresetGeometry::Rect,
            fill: None,
            text: None,
        });
        assert!(verify_insert_shape(&output, &source, SLIDE, &request).unwrap());
        let written = r#"<a:solidFill><a:schemeClr val="accent1"/></a:solidFill>"#;
        for (index, deck) in [
            tampered(
                &output,
                written,
                r#"<a:solidFill><a:srgbClr val="4F81BD"/></a:solidFill>"#,
            ),
            tampered(
                &output,
                written,
                r#"<a:solidFill><a:schemeClr val="accent1"><a:lumMod val="75000"/></a:schemeClr></a:solidFill>"#,
            ),
            tampered(
                &output,
                written,
                r#"<a:solidFill><a:schemeClr val="accent2"/></a:solidFill>"#,
            ),
        ]
        .iter()
        .enumerate()
        {
            assert!(
                !verify_insert_shape(deck, &source, SLIDE, &request).unwrap(),
                "tampered deck {index} passed"
            );
        }
    }

    /// A picture written otherwise, or wired to other bytes, a relationship
    /// of another kind or another content type, fails verification.
    #[test]
    fn a_picture_written_otherwise_fails_verification() {
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(12, 6)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let image = SlidesImageSpec {
            bytes: encoded.into_inner(),
            alt_text: "Chart".into(),
        };
        let request = Picture {
            rect: Some(&RECT),
            image: &image,
        };
        let (source, output) = applied(SlidesOperation::InsertImage {
            part: SLIDE.into(),
            rect: Some(RECT),
            image: image.clone(),
        });
        assert!(verify_insert_image(&output, &source, SLIDE, &request).unwrap());
        let other_bytes = {
            let patches: PartPatches = [(
                "ppt/media/image2.png".to_owned(),
                Some(include_bytes!("../../../fixtures/slides/report.pptx")[..64].to_vec()),
            )]
            .into_iter()
            .collect();
            SlidesDocument::open(
                opc_package::save_patched(output.source_bytes(), &patches).unwrap(),
            )
            .unwrap()
        };
        for (index, deck) in [
            source.clone(),
            tampered(&output, r#"descr="Chart""#, r#"descr="Chart!""#),
            tampered(&output, r#"name="Picture 6""#, r#"name="Picture 7""#),
            tampered(
                &output,
                r#"<a:off x="914400" y="914400"/>"#,
                r#"<a:off x="914400" y="927100"/>"#,
            ),
            // Wired to the deck's existing picture instead of a new part.
            tampered_in(
                &output,
                "ppt/slides/_rels/slide1.xml.rels",
                "../media/image2.png",
                "../media/image1.png",
            ),
            tampered_in(
                &output,
                "ppt/slides/_rels/slide1.xml.rels",
                r#"relationships/image" Target="../media/image2.png""#,
                r#"relationships/oleObject" Target="../media/image2.png""#,
            ),
            tampered_in(
                &output,
                "[Content_Types].xml",
                "</Types>",
                r#"<Override PartName="/ppt/media/image2.png" ContentType="image/jpeg"/></Types>"#,
            ),
            other_bytes,
        ]
        .iter()
        .enumerate()
        {
            assert!(
                !verify_insert_image(deck, &source, SLIDE, &request).unwrap(),
                "tampered deck {index} passed"
            );
        }
    }
}
