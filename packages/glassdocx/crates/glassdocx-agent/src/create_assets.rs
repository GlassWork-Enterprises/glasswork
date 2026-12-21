//! Models name bounded host assets. Only the core receives owned image bytes.
use glassdocx_core::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{error, validate_reference, DocxToolHost, MIB};

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocxCreateContent {
    /// Sets document metadata and inserts a leading Title paragraph.
    /// Omit a separate Title paragraph when using this field.
    pub title: Option<String>,
    pub creator: Option<String>,
    pub created: Option<String>,
    #[serde(default)]
    pub paragraphs: Vec<DocxNewParagraph>,
    pub first_page_header: Option<DocxCreateHeader>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocxCreateHeader {
    /// Short plain text, without line breaks or tabs.
    pub text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DocxAssetPlacement {
    /// Zero-based index into create.paragraphs; the optional title is excluded.
    Body {
        after_paragraph: usize,
    },
    FirstPageHeader,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocxCreateAsset {
    pub placement: DocxAssetPlacement,
    /// Host-authorized PNG/JPEG reference; never interpreted by the core.
    pub source_ref: String,
    pub format: DocxImageFormat,
    /// Display width in twips (1440 per inch).
    pub width_twips: u32,
    /// Display height in twips; header images have a lower maximum than body images.
    /// Header reserve and paragraph spacing can reduce the available body height.
    pub height_twips: u32,
    /// Nonempty accessible description.
    pub alt_text: String,
}

pub(super) fn validate(
    content: Option<&DocxCreateContent>,
    assets: &[DocxCreateAsset],
) -> Result<(), GlassDocxError> {
    if assets.len() > MAX_CREATE_IMAGES {
        return Err(error(
            GlassDocxErrorCode::ResourceLimit,
            format!("Creation accepts at most {MAX_CREATE_IMAGES} images"),
        ));
    }
    let mut header = false;
    for asset in assets {
        validate_reference(&asset.source_ref)?;
        let content = content.ok_or_else(|| {
            error(
                GlassDocxErrorCode::InvalidRequest,
                "create_assets requires create; it cannot accompany source",
            )
        })?;
        let max_height = match asset.placement {
            DocxAssetPlacement::Body { after_paragraph } => {
                if after_paragraph >= content.paragraphs.len() {
                    return Err(error(
                        GlassDocxErrorCode::InvalidRequest,
                        "Body image after_paragraph must name a zero-based create.paragraphs index",
                    ));
                }
                MAX_CREATE_IMAGE_HEIGHT_TWIPS
            }
            DocxAssetPlacement::FirstPageHeader => {
                if header {
                    return Err(error(
                        GlassDocxErrorCode::InvalidRequest,
                        "Only one first-page header image is supported",
                    ));
                }
                header = true;
                MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS
            }
        };
        validate_display_size(asset.width_twips, asset.height_twips, max_height)
            .and_then(|()| validate_alt_text(&asset.alt_text))
            .map_err(|message| error(GlassDocxErrorCode::InvalidRequest, message))?;
    }
    Ok(())
}

pub(super) fn hydrate<H: DocxToolHost>(
    host: &mut H,
    content: DocxCreateContent,
    assets: &[DocxCreateAsset],
) -> Result<(DocxCreateSpec, Vec<Value>), GlassDocxError> {
    let mut spec = DocxCreateSpec {
        title: content.title,
        creator: content.creator,
        created: content.created,
        paragraphs: content.paragraphs,
        first_page_header: content.first_page_header.map(|header| DocxFirstPageHeader {
            text: header.text,
            image: None,
        }),
        ..Default::default()
    };
    let mut total = 0usize;
    let mut resolved = Vec::new();
    for asset in assets {
        let remaining = MAX_CREATE_IMAGE_TOTAL_BYTES.saturating_sub(total);
        if remaining == 0 {
            return Err(error(
                GlassDocxErrorCode::ResourceLimit,
                format!(
                    "Creation image assets exceed {} MiB in total",
                    MAX_CREATE_IMAGE_TOTAL_BYTES / MIB
                ),
            ));
        }
        let maximum = remaining.min(MAX_CREATE_IMAGE_BYTES);
        let bytes = host
            .resolve_asset(&asset.source_ref, maximum)
            .map_err(|message| error(GlassDocxErrorCode::EditRefused, message))?;
        if bytes.len() > maximum {
            return Err(error(
                GlassDocxErrorCode::ResourceLimit,
                "Resolved creation image exceeds its bounded byte allowance",
            ));
        }
        total += bytes.len();
        resolved.push(json!({"source_ref":asset.source_ref,"placement":asset.placement,"byte_count":bytes.len(),"sha256":format!("{:x}", Sha256::digest(&bytes))}));
        let image = DocxImageSpec {
            bytes,
            format: asset.format,
            width_twips: asset.width_twips,
            height_twips: asset.height_twips,
            alt_text: asset.alt_text.clone(),
        };
        match asset.placement {
            DocxAssetPlacement::Body { after_paragraph } => spec.body_images.push(DocxBodyImage {
                after_paragraph,
                image,
            }),
            DocxAssetPlacement::FirstPageHeader => {
                spec.first_page_header
                    .get_or_insert_with(DocxFirstPageHeader::default)
                    .image = Some(image)
            }
        }
    }
    Ok((spec, resolved))
}
