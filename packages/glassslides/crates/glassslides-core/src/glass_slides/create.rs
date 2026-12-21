//! Born-native decks use a real Office template with master/layout/theme
//! parts. Creation and editing share the same retained-package writer.
use super::limits::{MAX_CREATED_SLIDES, MAX_TRANSACTION_OPERATIONS};
use super::{
    xml, Package, SlidesDocument, SlidesError, SlidesErrorKind, SlidesOperation, SlidesTransaction,
    LIMITS,
};
use crate::opc_package::{save_patched, PartPatches};
use serde::{Deserialize, Serialize};

/// `create` fills each slide's title, body and notes in one transaction.
const EDITS_PER_SLIDE: usize = 3;
const _: () = assert!(EDITS_PER_SLIDE * MAX_CREATED_SLIDES <= MAX_TRANSACTION_OPERATIONS);

/// The product creation template: python-pptx's Office template passed through
/// `fixtures/slides/normalize_template.py`, so its master and layouts fit the
/// 16:9 slide. A test fixture must never stand in for it.
pub(super) const TEMPLATE: &[u8] = include_bytes!("../../assets/template.pptx");

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlidesCreateSlide {
    /// The slide's title; required and not blank.
    pub title: String,
    /// The body placeholder's paragraphs, one per entry.
    #[serde(default)]
    pub bullets: Vec<String>,
    /// The speaker notes' paragraphs, one per entry.
    #[serde(default)]
    pub notes: Vec<String>,
}

impl SlidesDocument {
    pub fn create(slides: &[SlidesCreateSlide]) -> Result<Self, SlidesError> {
        if slides.is_empty() || slides.len() > MAX_CREATED_SLIDES {
            return Err(SlidesError::new(
                SlidesErrorKind::RefusedEdit,
                format!("New GlassSlides decks support 1–{MAX_CREATED_SLIDES} slides per creation request"),
            ));
        }
        if slides.iter().any(|slide| slide.title.trim().is_empty()) {
            return Err(SlidesError::new(
                SlidesErrorKind::RefusedEdit,
                "Each slide requires a title",
            ));
        }
        let package = Package::open(TEMPLATE, LIMITS)?;
        let mut patches = PartPatches::new();
        let slide_source = package.xml("ppt/slides/slide1.xml")?;
        let slide_rels = package.xml("ppt/slides/_rels/slide1.xml.rels")?;
        let notes_source = package.xml("ppt/notesSlides/notesSlide1.xml")?;
        let notes_rels = package.xml("ppt/notesSlides/_rels/notesSlide1.xml.rels")?;
        let mut presentation = package.xml("ppt/presentation.xml")?.to_string();
        let presentation_tree = xml::parse(&presentation)?;
        let list = presentation_tree.first("sldIdLst").ok_or_else(|| {
            SlidesError::new(
                SlidesErrorKind::Malformed,
                "Creation template has no slide list",
            )
        })?;
        let ids = (0..slides.len())
            .map(|index| {
                format!(
                    "<p:sldId id=\"{}\" r:id=\"glassSlides{}\"/>",
                    256 + index,
                    index + 1
                )
            })
            .collect::<String>();
        presentation.replace_range(
            list.span.clone(),
            &format!("<p:sldIdLst>{ids}</p:sldIdLst>"),
        );
        patches.insert(
            "ppt/presentation.xml".into(),
            Some(presentation.into_bytes()),
        );
        let mut relationships = package.xml("ppt/_rels/presentation.xml.rels")?.to_string();
        let relationship_tree = xml::parse(&relationships)?;
        for node in relationship_tree.children.iter().rev().filter(|node| {
            node.attr("Type")
                .is_some_and(|kind| kind.ends_with("/slide"))
        }) {
            relationships.replace_range(node.span.clone(), "");
        }
        let relationship_nodes = (1..=slides.len()).map(|index| format!("<Relationship Id=\"glassSlides{index}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{index}.xml\"/>")).collect::<String>();
        relationships = relationships.replace(
            "</Relationships>",
            &format!("{relationship_nodes}</Relationships>"),
        );
        patches.insert(
            "ppt/_rels/presentation.xml.rels".into(),
            Some(relationships.into_bytes()),
        );
        let mut content_types = package.xml("[Content_Types].xml")?.to_string();
        for index in 1..=slides.len() {
            patches.insert(
                format!("ppt/slides/slide{index}.xml"),
                Some(slide_source.as_bytes().to_vec()),
            );
            patches.insert(
                format!("ppt/slides/_rels/slide{index}.xml.rels"),
                Some(
                    slide_rels
                        .replace("notesSlide1.xml", &format!("notesSlide{index}.xml"))
                        .into_bytes(),
                ),
            );
            patches.insert(
                format!("ppt/notesSlides/notesSlide{index}.xml"),
                Some(notes_source.as_bytes().to_vec()),
            );
            patches.insert(
                format!("ppt/notesSlides/_rels/notesSlide{index}.xml.rels"),
                Some(
                    notes_rels
                        .replace("slide1.xml", &format!("slide{index}.xml"))
                        .into_bytes(),
                ),
            );
            if index > 1 {
                let overrides = format!("<Override PartName=\"/ppt/slides/slide{index}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/><Override PartName=\"/ppt/notesSlides/notesSlide{index}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml\"/>");
                content_types = content_types.replace("</Types>", &format!("{overrides}</Types>"));
            }
        }
        patches.insert(
            "[Content_Types].xml".into(),
            Some(content_types.into_bytes()),
        );
        let mut document = Self::open(save_patched(TEMPLATE, &patches)?)?;
        let mut edits = Vec::new();
        for (index, spec) in slides.iter().enumerate() {
            let slide = &document.descriptor.slides[index];
            let title = slide
                .shapes
                .iter()
                .find(|shape| {
                    shape
                        .placeholder
                        .as_deref()
                        .is_some_and(|value| value.starts_with("title:"))
                })
                .ok_or_else(|| {
                    SlidesError::new(
                        SlidesErrorKind::Malformed,
                        "Creation template has no title placeholder",
                    )
                })?;
            let body = slide
                .shapes
                .iter()
                .find(|shape| shape.anchor != title.anchor && shape.editable_text)
                .ok_or_else(|| {
                    SlidesError::new(
                        SlidesErrorKind::Malformed,
                        "Creation template has no body placeholder",
                    )
                })?;
            edits.push(SlidesOperation::SetText {
                anchor: title.anchor.clone(),
                text: spec.title.clone(),
            });
            edits.push(SlidesOperation::SetText {
                anchor: body.anchor.clone(),
                text: spec.bullets.join("\n"),
            });
            edits.push(SlidesOperation::SetNotes {
                part: slide.part.clone(),
                text: spec.notes.join("\n"),
            });
        }
        let transaction = SlidesTransaction {
            base_revision: document.revision().clone(),
            actor: Some("GlassWork".into()),
            edits,
        };
        document = document.apply(&transaction)?.0;
        Ok(document)
    }
}
