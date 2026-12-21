//! What the engine cannot preview or edit, the text retained objects hold,
//! and whether the deck carries macros.
//!
//! Classification reads only an object's own structure, so the XML limits
//! the parser already enforces bound it: it never descends into a group, and
//! it looks at the first choice of `mc:AlternateContent` without following a
//! nested one. Macro detection follows the package's wiring, never a file
//! name alone, and so does the package format.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::limits::MAX_RETAINED_TEXT_CHARS;
use super::xml::{self, Element};
use super::{Relationship, SlidesError};
use crate::opc_package::Package;

/// Why an object is retained without a faithful preview or editing. A shape
/// carries one exactly when its `kind` is `retained_opaque`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SlidesOpaqueKind {
    /// A graphic frame holding a SmartArt diagram.
    SmartArt,
    /// A graphic frame holding a chart or an extended (`cx`) chart.
    Chart,
    /// A graphic frame holding a table.
    Table,
    /// A graphic frame holding an embedded or linked OLE object.
    OleObject,
    /// Office Math, usually inside `mc:AlternateContent`.
    Equation,
    /// A picture carrying a video. The preview shows at most its poster.
    Video,
    /// A picture carrying audio. The preview shows at most its icon.
    Audio,
    /// A 3D model.
    Model3d,
    /// Ink (`p:contentPart`).
    Ink,
    /// A connector (`p:cxnSp`).
    Connector,
    /// A group (`p:grpSp`) the reader cannot place member by member (a
    /// readable one is kind `group`, with `SlideShape::members`), or one
    /// inside alternate content. Its members are not listed.
    Group,
    /// A shape or picture outlined by `a:custGeom`.
    CustomGeometry,
    /// A preset shape other than `rect`, `roundRect` or `ellipse`.
    UnsupportedPresetGeometry,
    /// `mc:AlternateContent` whose first choice holds none of the above, or
    /// a shape or picture that only its outline would have named.
    AlternateContent,
    /// A picture the preview cannot show: a format other than PNG or JPEG, a
    /// linked file, or one past a preview limit. Other warnings say which.
    Image,
    /// Any other object.
    Unknown,
}

impl SlidesOpaqueKind {
    /// How warnings and the preview name an object of this kind. `element`
    /// names an unknown object by its qualified XML name.
    pub(super) fn label(self, element: &str) -> &str {
        match self {
            Self::SmartArt => "SmartArt",
            Self::Chart => "Chart",
            Self::Table => "Table",
            Self::OleObject => "OLE object",
            Self::Equation => "Equation",
            Self::Video => "Video",
            Self::Audio => "Audio",
            Self::Model3d => "3D model",
            Self::Ink => "Ink",
            Self::Connector => "Connector",
            Self::Group => "Group",
            Self::CustomGeometry => "Custom-geometry shape",
            Self::UnsupportedPresetGeometry => "Unsupported preset shape",
            Self::AlternateContent => "Alternate content",
            Self::Image => "Picture",
            Self::Unknown => element,
        }
    }

    /// The warning an object of this kind carries.
    pub(super) fn warning(self, element: &str) -> String {
        let label = self.label(element);
        match self {
            Self::Video | Self::Audio => format!(
                "{label} is retained; the preview shows at most its poster image, and it cannot be played or edited here"
            ),
            Self::Group => {
                format!("{label} is retained without a preview; its members cannot be edited here")
            }
            _ => format!("{label} is retained without a preview; its content cannot be edited here"),
        }
    }
}

/// The preset a shape declares; a shape without one is a rectangle.
pub(super) fn preset_geometry(node: &Element) -> &str {
    node.first("prstGeom")
        .and_then(|node| node.attr("prst"))
        .unwrap_or("rect")
}

/// The opaque kind a slide-tree object has by its structure alone, or `None`
/// for a shape or picture the engine previews. A picture whose image the
/// preview then cannot decode becomes [`SlidesOpaqueKind::Image`] later.
pub(super) fn classify(node: &Element) -> Option<SlidesOpaqueKind> {
    match node.name.as_str() {
        "sp" | "pic" => shape_kind(node),
        "AlternateContent" => Some(alternate_content_kind(node)),
        _ => Some(object_kind(node)),
    }
}

fn shape_kind(node: &Element) -> Option<SlidesOpaqueKind> {
    if node.name == "pic" {
        if let Some(media) = media_kind(node) {
            return Some(media);
        }
    } else if node.first("oMath").is_some() {
        return Some(SlidesOpaqueKind::Equation);
    }
    if node.first("custGeom").is_some() {
        Some(SlidesOpaqueKind::CustomGeometry)
    } else if !matches!(preset_geometry(node), "rect" | "roundRect" | "ellipse") {
        Some(SlidesOpaqueKind::UnsupportedPresetGeometry)
    } else {
        None
    }
}

/// Video or audio from the picture's own `p:nvPr`, where PowerPoint writes
/// `a:videoFile` or `a:audioFile` beside `p14:media`. A bare `p14:media`
/// does not say which, so the picture is unknown.
fn media_kind(node: &Element) -> Option<SlidesOpaqueKind> {
    let properties = node.child("nvPicPr")?.child("nvPr")?;
    for child in &properties.children {
        match child.name.as_str() {
            "videoFile" | "quickTimeFile" => return Some(SlidesOpaqueKind::Video),
            "audioFile" | "wavAudioFile" | "audioCd" => return Some(SlidesOpaqueKind::Audio),
            _ => {}
        }
    }
    properties.first("media").map(|_| SlidesOpaqueKind::Unknown)
}

/// Objects other than shapes, pictures and alternate content.
fn object_kind(node: &Element) -> SlidesOpaqueKind {
    match node.name.as_str() {
        "grpSp" => SlidesOpaqueKind::Group,
        "cxnSp" => SlidesOpaqueKind::Connector,
        "contentPart" => SlidesOpaqueKind::Ink,
        "graphicFrame" => graphic_frame_kind(node),
        _ => SlidesOpaqueKind::Unknown,
    }
}

/// A graphic frame by the last path segment of its `a:graphicData` URI,
/// which the Transitional and Strict namespaces share.
fn graphic_frame_kind(node: &Element) -> SlidesOpaqueKind {
    let uri = node
        .child("graphic")
        .and_then(|graphic| graphic.child("graphicData"))
        .and_then(|data| data.attr("uri"))
        .unwrap_or("");
    match uri.rsplit('/').next().unwrap_or("") {
        "diagram" => SlidesOpaqueKind::SmartArt,
        "chart" | "chartex" => SlidesOpaqueKind::Chart,
        "table" => SlidesOpaqueKind::Table,
        "ole" => SlidesOpaqueKind::OleObject,
        "model3d" => SlidesOpaqueKind::Model3d,
        _ => SlidesOpaqueKind::Unknown,
    }
}

/// The kind of the object in the first `mc:Choice` (an equation, ink, a 3D
/// model or an extended chart, typically), else `AlternateContent`. A nested
/// `mc:AlternateContent` is not followed. A wrapped shape's outline does not
/// name it: its text body is not read through the wrapper, while a custom or
/// unsupported preset outline names a shape whose text body is read.
fn alternate_content_kind(node: &Element) -> SlidesOpaqueKind {
    node.child("Choice")
        .and_then(|choice| choice.children.first())
        .and_then(|inner| match inner.name.as_str() {
            "sp" | "pic" => shape_kind(inner).filter(|kind| {
                !matches!(
                    kind,
                    SlidesOpaqueKind::CustomGeometry | SlidesOpaqueKind::UnsupportedPresetGeometry
                )
            }),
            "AlternateContent" => None,
            _ => Some(object_kind(inner)),
        })
        .filter(|kind| *kind != SlidesOpaqueKind::Unknown)
        .unwrap_or(SlidesOpaqueKind::AlternateContent)
}

/// The text inside a retained object without a text body of its own (a
/// table's cells, a group's members): each DrawingML paragraph under it in
/// document order, its runs' and fields' text with line breaks as line
/// feeds, joined by line feeds, and cut to `MAX_RETAINED_TEXT_CHARS`. The
/// flag says it was cut. Like classification, it follows only the first
/// choice of `mc:AlternateContent`, so a fallback copy is not read twice.
/// Text in other parts (charts, SmartArt data) is not read.
pub(super) fn retained_text(node: &Element) -> (String, bool) {
    let mut paragraphs = Vec::new();
    collect_paragraphs(node, &mut paragraphs);
    let text = paragraphs
        .iter()
        .map(|paragraph| {
            paragraph
                .children
                .iter()
                .map(|piece| match piece.name.as_str() {
                    "r" | "fld" => piece.descendants("t").map(|t| t.text.as_str()).collect(),
                    "br" => "\n".to_owned(),
                    _ => String::new(),
                })
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    if text.chars().count() > MAX_RETAINED_TEXT_CHARS {
        (text.chars().take(MAX_RETAINED_TEXT_CHARS).collect(), true)
    } else {
        (text, false)
    }
}

fn collect_paragraphs<'a>(node: &'a Element, out: &mut Vec<&'a Element>) {
    match node.name.as_str() {
        "p" => out.push(node),
        "AlternateContent" => {
            if let Some(choice) = node.child("Choice") {
                collect_paragraphs(choice, out);
            }
        }
        _ => {
            for child in &node.children {
                collect_paragraphs(child, out);
            }
        }
    }
}

/// How the package wires VBA. GlassSlides never runs macros and keeps every
/// VBA part byte-identical.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SlidesMacroInfo {
    /// `ppt/presentation.xml` declares a macro-enabled PowerPoint content
    /// type (.pptm, .potm, .ppsm or .ppam).
    pub macro_enabled_content_type: bool,
    /// The part the presentation's `vbaProject` relationship reaches, named
    /// as the package stores it. Part names match as OPC compares them:
    /// ASCII case-insensitively, after percent-decoding.
    pub vba_relationship: Option<String>,
    /// The target of a `vbaProject` relationship that reaches no part: an
    /// external, escaping, malformed or missing target.
    pub unresolved_vba_target: Option<String>,
    /// The part the relationship reaches and every part named
    /// `vbaProject.bin`, referenced or not.
    pub vba_parts: Vec<String>,
}

impl SlidesMacroInfo {
    /// The deck carries macros when its `vbaProject` relationship reaches a
    /// part, or fails closed when a macro-enabled deck has one that reaches
    /// nothing GlassSlides can resolve.
    pub(super) fn has_macros(&self) -> bool {
        self.vba_relationship.is_some()
            || (self.macro_enabled_content_type && self.unresolved_vba_target.is_some())
    }
}

/// The package format `/ppt/presentation.xml`'s declared content type
/// names. PowerPoint refuses a file whose extension disagrees with it, so a
/// host that publishes a deck names the file with `extension`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SlidesFormat {
    Pptx,
    Pptm,
    Potx,
}

impl SlidesFormat {
    /// The file extension PowerPoint opens this format under, lower case
    /// and without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Pptx => "pptx",
            Self::Pptm => "pptm",
            Self::Potx => "potx",
        }
    }
}

/// The content type `[Content_Types].xml` overrides `/ppt/presentation.xml`
/// with, lower-cased (content types compare case-insensitively).
pub(super) fn presentation_content_type(package: &Package) -> Result<Option<String>, SlidesError> {
    let content_types = xml::parse(package.xml("[Content_Types].xml")?)?;
    Ok(content_types
        .children
        .iter()
        .filter(|node| node.name == "Override")
        .find(|node| {
            node.attr("PartName")
                .is_some_and(|name| name.eq_ignore_ascii_case("/ppt/presentation.xml"))
        })
        .and_then(|node| node.attr("ContentType"))
        .map(str::to_ascii_lowercase))
}

/// The format a presentation content type names; `None` for one GlassSlides
/// does not save under its own extension (a slideshow, macro-enabled
/// template or add-in) and for a package that declares none.
pub(super) fn format(content_type: Option<&str>) -> Option<SlidesFormat> {
    match content_type? {
        "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml" => {
            Some(SlidesFormat::Pptx)
        }
        "application/vnd.ms-powerpoint.presentation.macroenabled.main+xml" => {
            Some(SlidesFormat::Pptm)
        }
        "application/vnd.openxmlformats-officedocument.presentationml.template.main+xml" => {
            Some(SlidesFormat::Potx)
        }
        _ => None,
    }
}

/// Read the VBA wiring from the presentation's content type and
/// relationships, adding a descriptor warning for each VBA part nothing
/// loads and for wiring that disagrees with itself.
pub(super) fn read_macros(
    package: &Package,
    content_type: Option<&str>,
    relationships: &BTreeMap<String, Relationship>,
    warnings: &mut Vec<String>,
) -> Result<SlidesMacroInfo, SlidesError> {
    let macro_enabled_content_type = content_type.is_some_and(|content_type| {
        content_type.starts_with("application/vnd.ms-powerpoint.")
            && content_type.ends_with(".macroenabled.main+xml")
    });
    let mut vba_relationship = None;
    let mut unresolved_vba_target = None;
    if let Some(relationship) = relationships
        .values()
        .find(|relationship| relationship.kind.ends_with("/vbaProject"))
    {
        let part = (!relationship.external)
            .then(|| vba_target_part(package, &relationship.target))
            .flatten();
        match part {
            Some(part) => vba_relationship = Some(part),
            None => {
                let treated = if macro_enabled_content_type {
                    "the content type is macro-enabled, so the deck is treated as carrying macros"
                } else {
                    "the content type is not macro-enabled, so the deck is treated as carrying no macros"
                };
                warnings.push(format!(
                    "The presentation's VBA project relationship targets {}, which GlassSlides could not resolve to a part of this package; {treated}",
                    relationship.target
                ));
                unresolved_vba_target = Some(relationship.target.clone());
            }
        }
    }
    let mut vba_parts: BTreeSet<String> = package
        .part_names()
        .filter(|name| {
            name.rsplit('/')
                .next()
                .is_some_and(|file| percent_decoded(file).eq_ignore_ascii_case(b"vbaProject.bin"))
        })
        .map(str::to_owned)
        .collect();
    vba_parts.extend(vba_relationship.clone());
    for part in &vba_parts {
        if Some(part) != vba_relationship.as_ref() {
            warnings.push(format!(
                "{part} looks like a VBA project, but the presentation does not reference it, so it does not count as macros; the part is retained unchanged"
            ));
        }
    }
    if let Some(part) = &vba_relationship {
        if !macro_enabled_content_type {
            warnings.push(format!(
                "The presentation references the VBA project {part}, but its content type is not macro-enabled"
            ));
        }
    }
    Ok(SlidesMacroInfo {
        macro_enabled_content_type,
        vba_relationship,
        unresolved_vba_target,
        vba_parts: vba_parts.into_iter().collect(),
    })
}

/// The stored part an internal target of `ppt/presentation.xml` reaches.
/// OPC compares part names as ASCII case-insensitive strings, and a target
/// or ZIP item name may percent-encode characters, so `VBAPROJECT.BIN` and
/// `vba%50roject.bin` both reach `ppt/vbaProject.bin`.
fn vba_target_part(package: &Package, target: &str) -> Option<String> {
    let wanted = percent_decoded(&xml::resolve_part("ppt/presentation.xml", target).ok()?);
    package
        .part_names()
        .find(|name| percent_decoded(name).eq_ignore_ascii_case(&wanted))
        .map(str::to_owned)
}

/// `value` with each `%XX` escape decoded; anything else, including a
/// malformed escape, stays as written.
fn percent_decoded(value: &str) -> Vec<u8> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escape = bytes
            .get(index + 1..index + 3)
            .filter(|hex| bytes[index] == b'%' && hex.iter().all(u8::is_ascii_hexdigit))
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escape {
            Some(byte) => {
                decoded.push(byte);
                index += 3;
            }
            None => {
                decoded.push(bytes[index]);
                index += 1;
            }
        }
    }
    decoded
}
