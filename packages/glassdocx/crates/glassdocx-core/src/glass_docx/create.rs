//! A new document from nothing: a small, spec-valid package with a real
//! styles part, so a document GlassDocx authors opens in Word looking like a
//! document rather than a wall of default-font lines.
//!
//! The style set is deliberately short — the eight Word ships that a memo,
//! report or letter actually uses — and every paragraph names one of them.
//! Native PNG/JPEG drawings and a first-page header use this same writer.
//! Tables and edits arrive through operations on an opened document.

use std::io::{Cursor, Write};

use serde::{Deserialize, Serialize};
use zip::write::{SimpleFileOptions, ZipWriter};

use super::wml::{escape_text, paragraph_xml};
use super::{
    create_images, xml_text, DocxBodyImage, DocxDocument, DocxFirstPageHeader, DocxImageFormat,
};

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const WML_CT: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml";

/// Paragraph styles every created document carries. Requests for any other
/// style fail naming these.
pub const BUILT_IN_STYLES: &[&str] = &[
    "Normal",
    "Title",
    "Subtitle",
    "Heading1",
    "Heading2",
    "Heading3",
    "ListBullet",
    "ListNumber",
    "Quote",
];

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxCreateSpec {
    /// Becomes both the document's core title and a leading `Title`
    /// paragraph.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub creator: Option<String>,
    /// ISO-8601 creation timestamp for the core properties; omitted when
    /// the host supplies none.
    #[serde(default)]
    pub created: Option<String>,
    #[serde(default)]
    pub paragraphs: Vec<DocxNewParagraph>,
    #[serde(default)]
    pub body_images: Vec<DocxBodyImage>,
    #[serde(default)]
    pub first_page_header: Option<DocxFirstPageHeader>,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocxNewParagraph {
    pub text: String,
    /// Built-in style ID (for example Heading1, without a space); Normal when absent.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(schema_with = "built_in_style_schema"))]
    pub style: Option<String>,
}

#[cfg(feature = "schema")]
fn built_in_style_schema(
    generator: &mut schemars::gen::SchemaGenerator,
) -> schemars::schema::Schema {
    let mut schema = <Option<String> as schemars::JsonSchema>::json_schema(generator).into_object();
    schema.enum_values = Some(
        BUILT_IN_STYLES
            .iter()
            .map(|style| serde_json::Value::String((*style).into()))
            .chain(std::iter::once(serde_json::Value::Null))
            .collect(),
    );
    schema.into()
}

impl DocxDocument {
    /// Build a new package and open it, so the returned handle is exactly
    /// what any reader would see.
    pub fn create(spec: &DocxCreateSpec) -> Result<DocxDocument, String> {
        xml_text::check_create(spec)?;
        for paragraph in &spec.paragraphs {
            if let Some(style) = paragraph.style.as_deref() {
                if !BUILT_IN_STYLES.contains(&style) {
                    return Err(format!(
                        "style {style:?} is not available in a new document; use one of {}",
                        BUILT_IN_STYLES.join(", ")
                    ));
                }
            }
        }
        DocxDocument::open(package_bytes(spec)?)
    }
}

fn package_bytes(spec: &DocxCreateSpec) -> Result<Vec<u8>, String> {
    let top_margin = create_images::validate(spec)?;
    let mut body = String::new();
    if let Some(title) = spec
        .title
        .as_deref()
        .filter(|title| !title.trim().is_empty())
    {
        body.push_str(&paragraph_xml(title, Some("Title"), None));
    }
    for (paragraph_index, paragraph) in spec.paragraphs.iter().enumerate() {
        let style = paragraph
            .style
            .as_deref()
            .filter(|style| *style != "Normal");
        body.push_str(&paragraph_xml(&paragraph.text, style, None));
        for (image_index, placement) in spec.body_images.iter().enumerate() {
            if placement.after_paragraph == paragraph_index {
                body.push_str(&create_images::paragraph(
                    &placement.image,
                    image_index + 1,
                    &format!("rIdImage{}", image_index + 1),
                ));
            }
        }
    }
    let header_reference = if spec.first_page_header.is_some() {
        r#"<w:headerReference w:type="first" r:id="rIdFirstHeader"/>"#
    } else {
        ""
    };
    let title_page = if spec.first_page_header.is_some() {
        "<w:titlePg/>"
    } else {
        ""
    };
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="{W_NS}" xmlns:r="{R_NS}"><w:body>{body}<w:sectPr>{header_reference}<w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="{top_margin}" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>{title_page}</w:sectPr></w:body></w:document>"#
    );
    let mut parts = vec![
        ("[Content_Types].xml", content_types(spec)),
        ("_rels/.rels", package_relationships()),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", document_relationships(spec)),
        ("word/styles.xml", styles()),
        ("word/numbering.xml", numbering()),
        (
            "word/settings.xml",
            format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:settings xmlns:w="{W_NS}"><w:defaultTabStop w:val="720"/><w:characterSpacingControl w:val="doNotCompress"/><w:compat><w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15"/></w:compat></w:settings>"#
            ),
        ),
        ("docProps/core.xml", core_properties(spec)),
        (
            "docProps/app.xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Application>GlassDocx</Application></Properties>"#.to_string(),
        ),
    ];
    if let Some(header) = &spec.first_page_header {
        let image = header
            .image
            .as_ref()
            .map(|image| {
                create_images::paragraph(image, spec.body_images.len() + 1, "rIdHeaderImage")
            })
            .unwrap_or_default();
        let text = header
            .text
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .map(create_images::header_text)
            .unwrap_or_default();
        parts.push(("word/header1.xml", format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr xmlns:w="{W_NS}" xmlns:r="{R_NS}">{image}{text}</w:hdr>"#)));
        if let Some(image) = &header.image {
            let target = format!("media/glassdocx-header.{}", image.format.extension());
            parts.push(("word/_rels/header1.xml.rels", format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="{REL_NS}"><Relationship Id="rIdHeaderImage" Type="{R_NS}/image" Target="{target}"/></Relationships>"#)));
        }
    }
    let mut bytes = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut bytes);
        // A fixed timestamp and "made by" system keep creation deterministic
        // on every platform: equal specs give equal bytes, so equal
        // revisions (zip 9 would otherwise stamp the host OS).
        let options = SimpleFileOptions::default()
            .last_modified_time(zip::DateTime::default())
            .system(zip::System::Unix);
        for (name, xml) in &parts {
            writer
                .start_file(*name, options)
                .map_err(|error| format!("Could not write {name}: {error}"))?;
            writer
                .write_all(xml.as_bytes())
                .map_err(|error| format!("Could not write {name}: {error}"))?;
        }
        for (index, placement) in spec.body_images.iter().enumerate() {
            let name = format!(
                "word/media/glassdocx-image{}.{}",
                index + 1,
                placement.image.format.extension()
            );
            writer
                .start_file(&name, options)
                .map_err(|error| format!("Could not write {name}: {error}"))?;
            writer
                .write_all(&placement.image.bytes)
                .map_err(|error| format!("Could not write {name}: {error}"))?;
        }
        if let Some(image) = spec
            .first_page_header
            .as_ref()
            .and_then(|header| header.image.as_ref())
        {
            let name = format!("word/media/glassdocx-header.{}", image.format.extension());
            writer
                .start_file(&name, options)
                .map_err(|error| format!("Could not write {name}: {error}"))?;
            writer
                .write_all(&image.bytes)
                .map_err(|error| format!("Could not write {name}: {error}"))?;
        }
        writer
            .finish()
            .map_err(|error| format!("Could not finish the DOCX package: {error}"))?;
    }
    Ok(bytes.into_inner())
}

fn content_types(spec: &DocxCreateSpec) -> String {
    let mut extra = String::new();
    for format in [DocxImageFormat::Png, DocxImageFormat::Jpeg] {
        if spec
            .body_images
            .iter()
            .any(|body| body.image.format == format)
            || spec
                .first_page_header
                .as_ref()
                .and_then(|header| header.image.as_ref())
                .is_some_and(|image| image.format == format)
        {
            extra.push_str(&format!(
                r#"<Default Extension="{}" ContentType="{}"/>"#,
                format.extension(),
                format.content_type()
            ));
        }
    }
    if spec.first_page_header.is_some() {
        extra.push_str(&format!(
            r#"<Override PartName="/word/header1.xml" ContentType="{WML_CT}.header+xml"/>"#
        ));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{WML_CT}.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="{WML_CT}.styles+xml"/><Override PartName="/word/numbering.xml" ContentType="{WML_CT}.numbering+xml"/><Override PartName="/word/settings.xml" ContentType="{WML_CT}.settings+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/><Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>{extra}</Types>"#
    )
}

fn package_relationships() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="{REL_NS}"><Relationship Id="rId1" Type="{R_NS}/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="rId3" Type="{R_NS}/extended-properties" Target="docProps/app.xml"/></Relationships>"#
    )
}

fn document_relationships(spec: &DocxCreateSpec) -> String {
    let mut extra = String::new();
    for (index, placement) in spec.body_images.iter().enumerate() {
        extra.push_str(&format!(r#"<Relationship Id="rIdImage{}" Type="{R_NS}/image" Target="media/glassdocx-image{}.{}"/>"#, index + 1, index + 1, placement.image.format.extension()));
    }
    if spec.first_page_header.is_some() {
        extra.push_str(&format!(
            r#"<Relationship Id="rIdFirstHeader" Type="{R_NS}/header" Target="header1.xml"/>"#
        ));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="{REL_NS}"><Relationship Id="rId1" Type="{R_NS}/styles" Target="styles.xml"/><Relationship Id="rId2" Type="{R_NS}/numbering" Target="numbering.xml"/><Relationship Id="rId3" Type="{R_NS}/settings" Target="settings.xml"/>{extra}</Relationships>"#
    )
}

fn core_properties(spec: &DocxCreateSpec) -> String {
    let title = spec
        .title
        .as_deref()
        .map(|title| format!("<dc:title>{}</dc:title>", escape_text(title)))
        .unwrap_or_default();
    let creator = spec
        .creator
        .as_deref()
        .map(|creator| {
            format!(
                "<dc:creator>{0}</dc:creator><cp:lastModifiedBy>{0}</cp:lastModifiedBy>",
                escape_text(creator)
            )
        })
        .unwrap_or_default();
    let dates = spec
        .created
        .as_deref()
        .map(|created| {
            format!(
                r#"<dcterms:created xsi:type="dcterms:W3CDTF">{0}</dcterms:created><dcterms:modified xsi:type="dcterms:W3CDTF">{0}</dcterms:modified>"#,
                escape_text(created)
            )
        })
        .unwrap_or_default();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:dcmitype="http://purl.org/dc/dcmitype/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">{title}{creator}{dates}</cp:coreProperties>"#
    )
}

fn heading(id: &str, name: &str, level: u8, before: u16, size: u8, color: &str) -> String {
    format!(
        r#"<w:style w:type="paragraph" w:styleId="{id}"><w:name w:val="{name}"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:uiPriority w:val="9"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="{before}" w:after="80"/><w:outlineLvl w:val="{level}"/></w:pPr><w:rPr><w:rFonts w:ascii="Calibri Light" w:hAnsi="Calibri Light" w:eastAsia="Calibri Light" w:cs="Calibri Light"/><w:color w:val="{color}"/><w:sz w:val="{size}"/><w:szCs w:val="{size}"/></w:rPr></w:style>"#
    )
}

fn styles() -> String {
    let headings = [
        heading("Heading1", "heading 1", 0, 360, 40, "2F5496"),
        heading("Heading2", "heading 2", 1, 160, 32, "2F5496"),
        heading("Heading3", "heading 3", 2, 160, 28, "1F3763"),
    ]
    .concat();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="{W_NS}"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:eastAsia="Calibri" w:cs="Calibri"/><w:sz w:val="22"/><w:szCs w:val="22"/><w:lang w:val="en-US" w:eastAsia="en-US" w:bidi="ar-SA"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="160" w:line="259" w:lineRule="auto"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/></w:style><w:style w:type="character" w:default="1" w:styleId="DefaultParagraphFont"><w:name w:val="Default Paragraph Font"/><w:uiPriority w:val="1"/><w:semiHidden/><w:unhideWhenUsed/></w:style><w:style w:type="table" w:default="1" w:styleId="TableNormal"><w:name w:val="Normal Table"/><w:semiHidden/><w:unhideWhenUsed/><w:tblPr><w:tblInd w:w="0" w:type="dxa"/><w:tblCellMar><w:top w:w="0" w:type="dxa"/><w:left w:w="108" w:type="dxa"/><w:bottom w:w="0" w:type="dxa"/><w:right w:w="108" w:type="dxa"/></w:tblCellMar></w:tblPr></w:style><w:style w:type="paragraph" w:styleId="Title"><w:name w:val="Title"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:uiPriority w:val="10"/><w:qFormat/><w:pPr><w:spacing w:after="80" w:line="240" w:lineRule="auto"/><w:contextualSpacing/></w:pPr><w:rPr><w:rFonts w:ascii="Calibri Light" w:hAnsi="Calibri Light" w:eastAsia="Calibri Light" w:cs="Calibri Light"/><w:spacing w:val="-10"/><w:kern w:val="28"/><w:sz w:val="56"/><w:szCs w:val="56"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Subtitle"><w:name w:val="Subtitle"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:uiPriority w:val="11"/><w:qFormat/><w:pPr><w:numPr><w:ilvl w:val="1"/></w:numPr><w:spacing w:after="160"/></w:pPr><w:rPr><w:color w:val="595959"/><w:spacing w:val="15"/><w:sz w:val="28"/><w:szCs w:val="28"/></w:rPr></w:style>{headings}<w:style w:type="paragraph" w:styleId="ListBullet"><w:name w:val="List Bullet"/><w:basedOn w:val="Normal"/><w:uiPriority w:val="99"/><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr><w:contextualSpacing/></w:pPr></w:style><w:style w:type="paragraph" w:styleId="ListNumber"><w:name w:val="List Number"/><w:basedOn w:val="Normal"/><w:uiPriority w:val="99"/><w:pPr><w:numPr><w:numId w:val="2"/></w:numPr><w:contextualSpacing/></w:pPr></w:style><w:style w:type="paragraph" w:styleId="Quote"><w:name w:val="Quote"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:uiPriority w:val="29"/><w:qFormat/><w:pPr><w:spacing w:before="160" w:after="160"/><w:jc w:val="center"/></w:pPr><w:rPr><w:i/><w:iCs/><w:color w:val="404040"/></w:rPr></w:style></w:styles>"#
    )
}

fn numbering() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"><w:multiLevelType w:val="hybridMultilevel"/><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="{bullet}"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr><w:rPr><w:rFonts w:ascii="Symbol" w:hAnsi="Symbol" w:hint="default"/></w:rPr></w:lvl></w:abstractNum><w:abstractNum w:abstractNumId="1"><w:multiLevelType w:val="hybridMultilevel"/><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num></w:numbering>"#,
        bullet = '\u{F0B7}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_documents_declare_modern_word_compatibility_for_native_threads() {
        // Native Word defaults an absent setting to compatibility mode 12.
        // Its Save As then drops commentsEx resolution state. The independently
        // saved Word probe retains that state with explicit mode 15.
        let doc = DocxDocument::create(&DocxCreateSpec::default()).unwrap();
        let package = doc.package().unwrap();
        let settings = package.xml("word/settings.xml").unwrap();
        assert!(settings.contains(r#"<w:compat><w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15"/></w:compat>"#));
        assert_eq!(settings.matches("compatibilityMode").count(), 1);
        assert!(package.xml("word/_rels/document.xml.rels").unwrap().contains(r#"Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml""#));
    }
}
