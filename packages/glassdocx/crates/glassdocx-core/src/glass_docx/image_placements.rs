//! Read-only DrawingML occurrences, separate from the retained media catalog.
use std::collections::{BTreeMap, BTreeSet, HashMap};

use quick_xml::{
    events::{BytesStart, Event},
    name::ResolveResult,
    NsReader, Reader,
};
use serde::{Deserialize, Serialize};

use super::{
    is_change_record, package::Package, relationships_for_part, wml, DocxAnchor, DocxDescriptor,
    DocxDocument, DocxImage, DocxParagraph, DocxPartKind, EMU_PER_TWIP,
    MAX_CREATE_IMAGE_HEIGHT_TWIPS, MAX_CREATE_IMAGE_WIDTH_TWIPS,
};

const MAX_PLACEMENTS: usize = 100_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxImagePlacementKind {
    Inline,
    Floating,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DocxImageGeometryStatus {
    Valid,
    Missing,
    Invalid,
    Unsupported,
}

/// A picture's display size in twips (1440 per inch). `set_image_properties`
/// takes one to resize a picture.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocxImageSizeTwips {
    pub width_twips: u32,
    pub height_twips: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxImageGeometry {
    /// Exact source attribute strings, including invalid values; never pixels.
    pub width_emu: Option<String>,
    pub height_emu: Option<String>,
    pub status: DocxImageGeometryStatus,
    /// Nearest whole twips (`EMU_PER_TWIP` each); absent when conversion is unsafe.
    pub edit_size_twips: Option<DocxImageSizeTwips>,
    pub rounded_to_whole_twips: bool,
    /// Size bounds only, not permission to delete or replace the paragraph.
    pub fits_insert_image_size_limits: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxImagePlacement {
    pub placement_index: usize,
    /// Names the containing paragraph, not an independently deletable image.
    pub anchor: DocxAnchor,
    /// The paragraph shows this picture and nothing else (see
    /// [`sole_image`]); `replace_image` without a `placement_index` accepts
    /// only such a paragraph.
    pub paragraph_image_only: bool,
    pub paragraph_ordinal: usize,
    pub part_kind: DocxPartKind,
    pub in_table: bool,
    pub parent_paragraph_id: Option<String>,
    pub kind: DocxImagePlacementKind,
    pub relationship_id: Option<String>,
    pub media: Option<DocxImage>,
    pub external_target: Option<String>,
    /// Observed wp:docPr/@descr; no generated interpretation.
    pub alt_text: Option<String>,
    pub geometry: DocxImageGeometry,
    /// Where a floating picture sits; absent for an inline one, and for a
    /// floating one placed by `simplePos` or with no `wp:positionH`/`V`.
    pub position: Option<DocxImagePosition>,
    pub warnings: Vec<String>,
}

/// A floating picture's `wp:positionH` and `wp:positionV`, as saved.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxImagePosition {
    pub horizontal: DocxImageAxisPosition,
    pub vertical: DocxImageAxisPosition,
}

/// One axis of a floating picture's position: an offset or an alignment
/// from the frame `relative_from` names.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxImageAxisPosition {
    /// `relativeFrom` as saved: `column`, `page`, `margin`, `paragraph`, ...
    pub relative_from: Option<String>,
    /// `wp:posOffset` in the nearest whole twips; absent when the axis is
    /// aligned, or its offset is missing, invalid or past `i32`.
    pub offset_twips: Option<i32>,
    /// `wp:align` as saved: `left`, `center`, `right`, `top`, ...
    pub align: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxImagePlacementInspection {
    pub placements: Vec<DocxImagePlacement>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Namespace {
    Word,
    Drawing,
    Picture,
    Placement,
    Compatibility,
    Other,
}

fn namespace(value: &ResolveResult<'_>) -> Namespace {
    let ResolveResult::Bound(value) = value else {
        return Namespace::Other;
    };
    match value.as_ref() {
        b"http://schemas.openxmlformats.org/wordprocessingml/2006/main"
        | b"http://purl.oclc.org/ooxml/wordprocessingml/main" => Namespace::Word,
        b"http://schemas.openxmlformats.org/drawingml/2006/main"
        | b"http://purl.oclc.org/ooxml/drawingml/main" => Namespace::Drawing,
        b"http://schemas.openxmlformats.org/drawingml/2006/picture"
        | b"http://purl.oclc.org/ooxml/drawingml/picture" => Namespace::Picture,
        b"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
        | b"http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing" => Namespace::Placement,
        b"http://schemas.openxmlformats.org/markup-compatibility/2006" => Namespace::Compatibility,
        _ => Namespace::Other,
    }
}

// Element namespaces do not apply to unprefixed attributes. Only accept the
// actual OOXML attributes, not a foreign namespace with the same local name.
fn plain_attribute(element: &BytesStart<'_>, name: &[u8]) -> Result<Option<String>, String> {
    for attribute in element.attributes() {
        let attribute = attribute.map_err(|e| format!("Invalid image attribute: {e}"))?;
        if attribute.key.as_ref() == name {
            // Package XML was already validated as UTF-8. This stays available
            // when the embedding host enables quick-xml's encoding feature.
            let raw = std::str::from_utf8(attribute.value.as_ref()).map_err(|e| e.to_string())?;
            return quick_xml::escape::unescape(raw)
                .map(|value| Some(value.into_owned()))
                .map_err(|e| e.to_string());
        }
    }
    Ok(None)
}

fn relationship_attribute(
    reader: &NsReader<&[u8]>,
    element: &BytesStart<'_>,
    name: &[u8],
) -> Result<Option<String>, String> {
    for attribute in element.attributes() {
        let attribute = attribute.map_err(|e| format!("Invalid image attribute: {e}"))?;
        let (ns, local) = reader.resolver().resolve_attribute(attribute.key);
        if local.as_ref() == name
            && matches!(ns, ResolveResult::Bound(value) if matches!(value.as_ref(), b"http://schemas.openxmlformats.org/officeDocument/2006/relationships" | b"http://purl.oclc.org/ooxml/officeDocument/relationships"))
        {
            // Package XML was already validated as UTF-8. This stays available
            // when the embedding host enables quick-xml's encoding feature.
            let raw = std::str::from_utf8(attribute.value.as_ref()).map_err(|e| e.to_string())?;
            return quick_xml::escape::unescape(raw)
                .map(|value| Some(value.into_owned()))
                .map_err(|e| e.to_string());
        }
    }
    Ok(None)
}

struct Frame {
    namespace: Namespace,
    name: Vec<u8>,
    excluded: bool,
}
struct Pending<'a> {
    depth: usize,
    /// Where the `wp:inline`/`wp:anchor` start tag begins in the part.
    start: usize,
    paragraph: &'a DocxParagraph,
    paragraph_span: wml::Span,
    kind: DocxImagePlacementKind,
    width: Option<String>,
    height: Option<String>,
    extent_count: usize,
    pictures: usize,
    relationships: Vec<Option<String>>,
    alt_text: Option<String>,
}

fn geometry(width: Option<String>, height: Option<String>, supported: bool) -> DocxImageGeometry {
    let mut result = DocxImageGeometry {
        status: DocxImageGeometryStatus::Missing,
        width_emu: width,
        height_emu: height,
        edit_size_twips: None,
        rounded_to_whole_twips: false,
        fits_insert_image_size_limits: false,
    };
    if !supported {
        result.status = DocxImageGeometryStatus::Unsupported;
        return result;
    }
    let (Some(width), Some(height)) = (&result.width_emu, &result.height_emu) else {
        return result;
    };
    result.status = DocxImageGeometryStatus::Invalid;
    let (Ok(width), Ok(height)) = (width.parse::<u64>(), height.parse::<u64>()) else {
        return result;
    };
    let convert = |value: u64| {
        value
            .checked_add(EMU_PER_TWIP / 2)
            .map(|v| v / EMU_PER_TWIP)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| *v > 0)
    };
    let (Some(w), Some(h)) = (convert(width), convert(height)) else {
        return result;
    };
    result.status = DocxImageGeometryStatus::Valid;
    result.rounded_to_whole_twips = width % EMU_PER_TWIP != 0 || height % EMU_PER_TWIP != 0;
    result.fits_insert_image_size_limits =
        w <= MAX_CREATE_IMAGE_WIDTH_TWIPS && h <= MAX_CREATE_IMAGE_HEIGHT_TWIPS;
    result.edit_size_twips = Some(DocxImageSizeTwips {
        width_twips: w,
        height_twips: h,
    });
    result
}

/// Nearest whole twips of an EMU offset, halves away from zero.
fn offset_twips(emu: i64) -> Option<i32> {
    let half = EMU_PER_TWIP as i64 / 2;
    let rounded = if emu < 0 { emu - half } else { emu + half } / EMU_PER_TWIP as i64;
    i32::try_from(rounded).ok()
}

/// The text inside the element `xml` begins with (nothing for an empty one).
fn inner_text(xml: &str) -> &str {
    let open = wml::open_tag_end(xml);
    &xml[open..wml::close_tag_start(xml).max(open)]
}

/// The position of the floating picture whose `wp:anchor` element is `xml`.
fn position(xml: &str) -> Result<Option<DocxImagePosition>, String> {
    let simple = wml::attribute_of(xml, b"simplePos")?;
    if matches!(simple.as_deref(), Some("1" | "true" | "on")) {
        return Ok(None);
    }
    let children = wml::child_spans(xml)?;
    let axis = |name: &str| -> Result<Option<DocxImageAxisPosition>, String> {
        let Some(child) = children.iter().find(|child| child.name == name) else {
            return Ok(None);
        };
        let element = &xml[child.span.start..child.span.end];
        let mut axis = DocxImageAxisPosition {
            relative_from: wml::attribute_of(element, b"relativeFrom")?,
            offset_twips: None,
            align: None,
        };
        for inner in wml::child_spans(element)? {
            let value = inner_text(&element[inner.span.start..inner.span.end]).trim();
            match inner.name.as_str() {
                "posOffset" => axis.offset_twips = value.parse().ok().and_then(offset_twips),
                "align" => axis.align = Some(value.to_string()),
                _ => {}
            }
        }
        Ok(Some(axis))
    };
    Ok(match (axis("positionH")?, axis("positionV")?) {
        (Some(horizontal), Some(vertical)) => Some(DocxImagePosition {
            horizontal,
            vertical,
        }),
        _ => None,
    })
}

/// The one picture an image-only paragraph shows: its `w:drawing` span
/// within the paragraph XML, and whether it floats.
pub(super) struct SoleImage {
    pub drawing: wml::Span,
    pub kind: DocxImagePlacementKind,
}

/// Whether a reader sees nothing in `paragraph` but one DrawingML picture.
/// Paragraph and run properties, bookmarks and proofing marks are allowed;
/// text, fields, notes, comments, links, tracked changes, compatibility
/// branches, a text box or a second drawing make the paragraph more than
/// its image. Unknown content counts as more. `image_placements` reports
/// this rule; `replace_image` without a `placement_index` refuses every
/// paragraph that fails it.
pub(super) fn sole_image(paragraph: &str) -> Result<Option<SoleImage>, String> {
    let mut drawing = None;
    for child in wml::child_spans(paragraph)? {
        match child.name.as_str() {
            "pPr" | "bookmarkStart" | "bookmarkEnd" | "proofErr" => {}
            "r" => {
                let run = &paragraph[child.span.start..child.span.end];
                for inner in wml::child_spans(run)? {
                    match inner.name.as_str() {
                        "rPr" | "lastRenderedPageBreak" => {}
                        "drawing" if drawing.is_none() => {
                            drawing = Some(wml::Span {
                                start: child.span.start + inner.span.start,
                                end: child.span.start + inner.span.end,
                            })
                        }
                        _ => return Ok(None),
                    }
                }
            }
            _ => return Ok(None),
        }
    }
    let Some(span) = drawing else {
        return Ok(None);
    };
    let xml = &paragraph[span.start..span.end];
    let kind = match wml::child_spans(xml)?.as_slice() {
        [only] if only.name == "inline" => DocxImagePlacementKind::Inline,
        [only] if only.name == "anchor" => DocxImagePlacementKind::Floating,
        _ => return Ok(None),
    };
    let (mut pictures, mut images) = (0, 0);
    let mut reader = Reader::from_str(xml);
    loop {
        match reader
            .read_event()
            .map_err(|e| format!("Invalid image XML: {e}"))?
        {
            Event::Start(element) | Event::Empty(element) => {
                match wml::local_name(element.name().as_ref()).as_str() {
                    "pic" => pictures += 1,
                    "blip" => images += 1,
                    "txbxContent" | "p" | "t" => return Ok(None),
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok((pictures == 1 && images == 1).then_some(SoleImage {
        drawing: span,
        kind,
    }))
}

impl DocxDocument {
    /// Current retained DrawingML image occurrences, excluding deleted and
    /// move-source content and property history. This is not rendered visibility.
    /// VML and AlternateContent branches are disclosed rather than guessed.
    /// At most 100,000 occurrences; existing package and paragraph limits apply.
    pub fn image_placements(&self) -> Result<DocxImagePlacementInspection, String> {
        placements_in(&self.package()?, &self.descriptor).map(|(inspection, _)| inspection)
    }
}

/// The placements of `package` as `descriptor` reads it, each with the span
/// of its `wp:inline`/`wp:anchor` element in its part: an edit inside a
/// transaction reads its working package here.
pub(super) fn placements_in(
    package: &Package,
    descriptor: &DocxDescriptor,
) -> Result<(DocxImagePlacementInspection, Vec<wml::Span>), String> {
    let mut drawings = Vec::new();
    let mut result = DocxImagePlacementInspection {
        placements: Vec::new(),
        warnings: Vec::new(),
    };
    let media: HashMap<_, _> = descriptor
        .images
        .iter()
        .map(|image| (image.part.as_str(), image))
        .collect();
    let mut paragraphs_by_part: BTreeMap<&str, Vec<&DocxParagraph>> = BTreeMap::new();
    for paragraph in &descriptor.paragraphs {
        paragraphs_by_part
            .entry(&paragraph.anchor.part)
            .or_default()
            .push(paragraph);
    }
    let mut warnings = BTreeSet::from(["Placements describe retained DrawingML, not rendered visibility. An anchor names the whole paragraph: deleting it also removes any text or objects beside the image. replace_image and set_image_properties with a placement_index edit that one picture of a main-body, header or footer paragraph; replace_image without one swaps only an inline, main-body paragraph_image_only picture.".to_string()]);
    if package.has_part("word/comments.xml") {
        warnings.insert("Image placements inside comments are not inspected.".into());
    }
    for (part, paragraphs) in paragraphs_by_part {
        let xml = package.xml(part)?;
        let spans = wml::paragraph_spans(xml)?;
        if spans.len() != paragraphs.len() {
            return Err(format!(
                "Image inspection paragraph mapping diverged in {part}"
            ));
        }
        let anchors: HashMap<_, _> = spans
            .iter()
            .zip(paragraphs)
            .map(|(span, p)| (span.start, (p, *span)))
            .collect();
        let mut image_only: HashMap<usize, bool> = HashMap::new();
        let relationships = relationships_for_part(package, part)?;
        let mut reader = NsReader::from_str(xml);
        let mut stack: Vec<Frame> = Vec::new();
        let mut paragraph_stack = Vec::new();
        let mut pending: Vec<Pending<'_>> = Vec::new();
        loop {
            let before = reader.buffer_position() as usize;
            let (ns, event) = reader
                .read_resolved_event()
                .map_err(|e| format!("Invalid image XML in {part}: {e}"))?;
            let ns = namespace(&ns);
            match event {
                Event::Start(ref element) | Event::Empty(ref element) => {
                    let empty = matches!(event, Event::Empty(_));
                    let name = element.local_name();
                    let name = name.as_ref();
                    let excluded = stack.last().is_some_and(|f| f.excluded)
                        || (ns == Namespace::Word
                            && (matches!(name, b"del" | b"moveFrom") || is_change_record(name)))
                        || (ns == Namespace::Compatibility && name == b"AlternateContent");
                    if ns == Namespace::Compatibility && name == b"AlternateContent" {
                        warnings.insert("AlternateContent image branches are not selected; their placements are omitted.".into());
                    }
                    if ns == Namespace::Word && name == b"pict" && !excluded {
                        warnings.insert("VML image placements are not inspected.".into());
                    }
                    if ns == Namespace::Word && name == b"p" && !empty {
                        paragraph_stack.push(
                            *anchors
                                .get(&before)
                                .ok_or("Image paragraph has no retained anchor")?,
                        );
                    }
                    let depth = stack.len() + 1;
                    if !excluded
                        && ns == Namespace::Placement
                        && matches!(name, b"inline" | b"anchor")
                        && !empty
                        && stack
                            .last()
                            .is_some_and(|f| f.namespace == Namespace::Word && f.name == b"drawing")
                    {
                        if let Some((paragraph, paragraph_span)) = paragraph_stack.last() {
                            pending.push(Pending {
                                depth,
                                start: before,
                                paragraph,
                                paragraph_span: *paragraph_span,
                                kind: if name == b"inline" {
                                    DocxImagePlacementKind::Inline
                                } else {
                                    DocxImagePlacementKind::Floating
                                },
                                width: None,
                                height: None,
                                extent_count: 0,
                                pictures: 0,
                                relationships: Vec::new(),
                                alt_text: None,
                            });
                        }
                    }
                    if !excluded {
                        if let Some(drawing) = pending.last_mut() {
                            match (ns, name) {
                                (Namespace::Placement, b"extent") if depth == drawing.depth + 1 => {
                                    drawing.extent_count += 1;
                                    drawing.width = plain_attribute(element, b"cx")?;
                                    drawing.height = plain_attribute(element, b"cy")?;
                                }
                                (Namespace::Placement, b"docPr") if depth == drawing.depth + 1 => {
                                    drawing.alt_text = plain_attribute(element, b"descr")?
                                }
                                (Namespace::Picture, b"pic") => drawing.pictures += 1,
                                (Namespace::Drawing, b"blip") => drawing.relationships.push(
                                    relationship_attribute(&reader, element, b"embed")?
                                        .or(relationship_attribute(&reader, element, b"link")?),
                                ),
                                _ => {}
                            }
                        }
                    }
                    if !empty {
                        stack.push(Frame {
                            namespace: ns,
                            name: name.to_vec(),
                            excluded,
                        });
                    }
                }
                Event::End(_) => {
                    if let Some(drawing) = pending.pop_if(|p| p.depth == stack.len()) {
                        let span = wml::Span {
                            start: drawing.start,
                            end: reader.buffer_position() as usize,
                        };
                        let position = match drawing.kind {
                            DocxImagePlacementKind::Inline => None,
                            DocxImagePlacementKind::Floating => {
                                position(&xml[span.start..span.end])?
                            }
                        };
                        let supported = drawing.pictures == 1
                            && drawing.relationships.len() == 1
                            && drawing.extent_count <= 1;
                        for id in drawing.relationships {
                            let relation = id.as_ref().and_then(|id| relationships.get(id));
                            let image = relation
                                .filter(|r| !r.external)
                                .and_then(|r| media.get(r.target.as_str()))
                                .map(|image| (*image).clone());
                            let geometry =
                                geometry(drawing.width.clone(), drawing.height.clone(), supported);
                            let mut issues = Vec::new();
                            if geometry.status != DocxImageGeometryStatus::Valid {
                                issues.push("Display size is missing, invalid or not attributable to one simple picture; edit dimensions are unavailable.".into());
                            } else if !geometry.fits_insert_image_size_limits {
                                issues.push("Observed size exceeds insert_image limits; it was not clamped.".into());
                            }
                            if image.is_none() {
                                issues.push("The image relationship does not resolve to a retained internal media part; no external resource was fetched.".into());
                            }
                            let paragraph = drawing.paragraph_span;
                            let paragraph_image_only = match image_only.get(&paragraph.start) {
                                Some(known) => *known,
                                None => {
                                    let known =
                                        sole_image(&xml[paragraph.start..paragraph.end])?.is_some();
                                    image_only.insert(paragraph.start, known);
                                    known
                                }
                            };
                            result.placements.push(DocxImagePlacement {
                                placement_index: result.placements.len(),
                                anchor: drawing.paragraph.anchor.clone(),
                                paragraph_image_only,
                                paragraph_ordinal: drawing.paragraph.ordinal,
                                part_kind: drawing.paragraph.part_kind.clone(),
                                in_table: drawing.paragraph.in_table,
                                parent_paragraph_id: drawing.paragraph.parent_paragraph_id.clone(),
                                kind: drawing.kind.clone(),
                                relationship_id: id,
                                media: image,
                                external_target: relation
                                    .filter(|r| r.external)
                                    .map(|r| r.target.clone()),
                                alt_text: drawing.alt_text.clone(),
                                geometry,
                                position: position.clone(),
                                warnings: issues,
                            });
                            drawings.push(span);
                            if result.placements.len() > MAX_PLACEMENTS {
                                return Err(format!(
                                    "DOCX exceeds {MAX_PLACEMENTS} image placements"
                                ));
                            }
                        }
                    }
                    let frame = stack.pop().ok_or("Unbalanced image XML")?;
                    if frame.namespace == Namespace::Word && frame.name == b"p" {
                        paragraph_stack.pop();
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        if !stack.is_empty() {
            return Err("Unclosed image XML".into());
        }
    }
    result.warnings = warnings.into_iter().collect();
    Ok((result, drawings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass_docx::{package, DocxCreateSpec};
    use std::collections::BTreeMap;

    const DECLARATIONS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:foreign="urn:not-ooxml""#;
    const RELATIONSHIPS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="image" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/shared.png"/><Relationship Id="external" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="https://example.invalid/unfetched.png" TargetMode="External"/></Relationships>"#;

    fn drawing(extent: &str) -> String {
        format!(
            r#"<w:r><w:drawing><wp:inline>{extent}<wp:docPr id="1" name="Chart" descr="Observed &amp; retained chart"/><a:graphic><a:graphicData><pic:pic><pic:blipFill><a:blip r:embed="image"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
        )
    }

    fn fixture(body: &str, header: Option<&str>) -> DocxDocument {
        let base = DocxDocument::create(&DocxCreateSpec::default()).unwrap();
        let mut patches = BTreeMap::from([
            (
                "word/document.xml".into(),
                Some(
                    format!("<w:document {DECLARATIONS}><w:body>{body}</w:body></w:document>")
                        .into_bytes(),
                ),
            ),
            (
                "word/_rels/document.xml.rels".into(),
                Some(RELATIONSHIPS.as_bytes().to_vec()),
            ),
            (
                "word/media/shared.png".into(),
                Some(b"retained media bytes".to_vec()),
            ),
            (
                "word/media/orphan.png".into(),
                Some(b"unused retained media".to_vec()),
            ),
        ]);
        if let Some(header) = header {
            patches.insert(
                "word/header1.xml".into(),
                Some(format!("<w:hdr {DECLARATIONS}>{header}</w:hdr>").into_bytes()),
            );
            patches.insert(
                "word/_rels/header1.xml.rels".into(),
                Some(
                    RELATIONSHIPS
                        .replace("media/shared.png", "media/orphan.png")
                        .into_bytes(),
                ),
            );
        }
        DocxDocument::open(package::save_patched(base.source_bytes(), &patches).unwrap()).unwrap()
    }

    #[test]
    fn image_placements_are_occurrences_with_edit_units_not_media_catalog_entries() {
        let first = drawing(r#"<wp:extent cx="5943600" cy="2743200"/>"#);
        let second = drawing(r#"<wp:extent cx="914400" cy="457200"/>"#);
        let document = fixture(&format!("<w:p>{first}</w:p><w:p>{second}</w:p>"), None);
        let before = document.source_bytes().to_vec();
        let read = document.image_placements().unwrap();
        assert_eq!(document.source_bytes(), before);
        assert_eq!(document.descriptor().images.len(), 2); // includes the orphan
        assert_eq!(read.placements.len(), 2);
        let a = &read.placements[0];
        let b = &read.placements[1];
        assert_ne!(a.anchor, b.anchor);
        assert_eq!(a.anchor, document.descriptor().paragraphs[0].anchor);
        assert_eq!(b.anchor, document.descriptor().paragraphs[1].anchor);
        assert_eq!(a.media, b.media);
        assert_eq!(a.media.as_ref().unwrap().part, "word/media/shared.png");
        assert_eq!(a.relationship_id.as_deref(), Some("image"));
        assert_eq!(a.alt_text.as_deref(), Some("Observed & retained chart"));
        assert_eq!(a.geometry.width_emu.as_deref(), Some("5943600"));
        assert_eq!(
            a.geometry.edit_size_twips,
            Some(DocxImageSizeTwips {
                width_twips: 9360,
                height_twips: 4320
            })
        );
        assert_eq!(
            b.geometry.edit_size_twips,
            Some(DocxImageSizeTwips {
                width_twips: 1440,
                height_twips: 720
            })
        );
        assert!(a.geometry.fits_insert_image_size_limits);
        assert!(!a.geometry.rounded_to_whole_twips);
    }

    #[test]
    fn image_placements_disclose_missing_invalid_ambiguous_and_rounded_extents() {
        let extents = [
            "",
            r#"<wp:extent cx="635"/>"#,
            r#"<wp:extent cx="-635" cy="635"/>"#,
            r#"<wp:extent cx="0" cy="635"/>"#,
            r#"<wp:extent cx="not-a-number" cy="635"/>"#,
            r#"<wp:extent cx="18446744073709551616" cy="635"/>"#,
            r#"<wp:extent cx="18446744073709551615" cy="635"/>"#,
            r#"<wp:extent cx="2727304232960" cy="635"/>"#,
            r#"<wp:extent cx="635" cy="635"/><wp:extent cx="1270" cy="1270"/>"#,
            r#"<wp:extent cx="6350000" cy="635"/>"#,
            r#"<wp:extent cx="636" cy="952"/>"#,
        ];
        let body = extents
            .iter()
            .map(|extent| format!("<w:p>{}</w:p>", drawing(extent)))
            .collect::<String>();
        let inspection = fixture(&body, None).image_placements().unwrap();
        let values: Vec<_> = inspection.placements.iter().map(|p| &p.geometry).collect();
        assert_eq!(values.len(), extents.len());
        assert_eq!(values[0].status, DocxImageGeometryStatus::Missing);
        assert_eq!(values[1].status, DocxImageGeometryStatus::Missing);
        for value in &values[2..8] {
            assert_eq!(value.status, DocxImageGeometryStatus::Invalid);
        }
        assert_eq!(values[8].status, DocxImageGeometryStatus::Unsupported);
        assert!(values[..9].iter().all(|v| v.edit_size_twips.is_none()));
        assert_eq!(values[9].status, DocxImageGeometryStatus::Valid);
        assert_eq!(
            values[9].edit_size_twips.as_ref().unwrap().width_twips,
            10000
        );
        assert!(!values[9].fits_insert_image_size_limits); // never clamp to 9360
        assert_eq!(
            values[10].edit_size_twips,
            Some(DocxImageSizeTwips {
                width_twips: 1,
                height_twips: 1
            })
        );
        assert!(values[10].rounded_to_whole_twips);
    }

    #[test]
    fn image_placements_exclude_deleted_history_and_disclose_unsupported_branches() {
        let image = drawing(r#"<wp:extent cx="635" cy="635"/>"#);
        let body = format!(
            r#"<w:p><w:del w:id="1">{image}</w:del><w:moveFrom w:id="2">{image}</w:moveFrom><w:rPrChange w:id="3">{image}</w:rPrChange><mc:AlternateContent><mc:Choice Requires="a">{image}</mc:Choice><mc:Fallback>{image}</mc:Fallback></mc:AlternateContent><w:pict/><w:ins w:id="4">{image}</w:ins><w:moveTo w:id="5">{image}</w:moveTo></w:p>"#
        );
        let document = fixture(&body, None);
        let inspection = document.image_placements().unwrap();
        assert_eq!(inspection.placements.len(), 2);
        assert!(inspection
            .placements
            .iter()
            .all(|p| p.anchor == document.descriptor().paragraphs[0].anchor));
        assert!(inspection
            .warnings
            .iter()
            .any(|w| w.contains("AlternateContent")));
        assert!(inspection.warnings.iter().any(|w| w.contains("VML")));
        assert!(inspection
            .warnings
            .iter()
            .any(|w| w.contains("not rendered visibility")));
    }

    #[test]
    fn image_placements_respect_namespaces_and_source_part_relationships() {
        let image = drawing(r#"<wp:extent cx="635" cy="635"/>"#);
        let foreign_placement = image.replace("wp:inline", "foreign:inline");
        let foreign_size = image.replace("cx=", "foreign:cx=");
        let foreign_relationship = image.replace("r:embed", "foreign:embed");
        let external = image.replace("r:embed=\"image\"", "r:link=\"external\"");
        let table = format!("<w:tbl><w:tr><w:tc><w:p>{image}</w:p></w:tc></w:tr></w:tbl>");
        let body = format!("<w:p>{foreign_placement}</w:p><w:p>{foreign_size}</w:p><w:p>{foreign_relationship}</w:p><w:p>{external}</w:p>{table}");
        let header = format!("<w:p>{}</w:p>", image.replace("wp:inline", "wp:anchor"));
        let inspection = fixture(&body, Some(&header)).image_placements().unwrap();
        assert_eq!(inspection.placements.len(), 5);
        assert_eq!(
            inspection.placements[0].geometry.status,
            DocxImageGeometryStatus::Missing
        );
        assert!(inspection.placements[1].relationship_id.is_none());
        assert!(inspection.placements[1].media.is_none());
        assert_eq!(
            inspection.placements[2].external_target.as_deref(),
            Some("https://example.invalid/unfetched.png")
        );
        assert!(inspection.placements[2].media.is_none());
        assert!(inspection.placements[3].in_table);
        let header = &inspection.placements[4];
        assert_eq!(header.part_kind, DocxPartKind::Header);
        assert_eq!(header.kind, DocxImagePlacementKind::Floating);
        assert_eq!(header.media.as_ref().unwrap().part, "word/media/orphan.png");
    }

    #[test]
    fn image_placements_report_whether_the_paragraph_holds_only_the_image() {
        let image = drawing(r#"<wp:extent cx="635" cy="635"/>"#);
        let floating = image.replace("wp:inline", "wp:anchor");
        let body = format!(
            r#"<w:p><w:r><w:t>Revenue grew 12%</w:t></w:r>{image}</w:p><w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:bookmarkStart w:id="0" w:name="_GoBack"/>{image}<w:bookmarkEnd w:id="0"/></w:p><w:p>{image}{image}</w:p><w:p>{floating}</w:p><w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r>{image}</w:p>"#
        );
        let inspection = fixture(&body, None).image_placements().unwrap();
        let image_only: Vec<_> = inspection
            .placements
            .iter()
            .map(|placement| placement.paragraph_image_only)
            .collect();
        // Text beside it, a second drawing, or a field make a paragraph
        // more than its image; properties and bookmarks do not.
        assert_eq!(image_only, [false, true, false, false, true, false]);
    }

    #[test]
    fn image_placements_keep_nested_word_paragraph_anchors_and_occurrences_distinct() {
        let image = drawing(r#"<wp:extent cx="635" cy="635"/>"#);
        let document = fixture(&format!("<w:p>{image}<w:r><w:pict><w:txbxContent><w:p>{image}</w:p></w:txbxContent></w:pict></w:r></w:p>"), None);
        let inspection = document.image_placements().unwrap();
        assert_eq!(inspection.placements.len(), 2);
        assert_ne!(
            inspection.placements[0].anchor,
            inspection.placements[1].anchor
        );
        assert!(inspection.placements[0].parent_paragraph_id.is_none());
        assert!(inspection.placements[1].parent_paragraph_id.is_some());
        assert_eq!(
            inspection.placements[0].anchor,
            document.descriptor().paragraphs[1].anchor
        );
        assert_eq!(
            inspection.placements[1].anchor,
            document.descriptor().paragraphs[0].anchor
        );
    }
}
