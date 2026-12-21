//! Agent-only image references hydrate into the existing byte-only core edit.
use std::collections::BTreeMap;

use glassdocx_core::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{error, validate_reference, DocxToolHost, MIB};

/// Native operations retain their exact wire shape and validation. The asset
/// operations have distinct discriminators, avoiding ambiguous
/// bytes-versus-reference unions inside the core image specification.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum DocxToolOperation {
    Native(DocxOperation),
    Asset(DocxAssetOperation),
}

impl<'de> Deserialize<'de> for DocxToolOperation {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        // Select the explicit discriminator instead of untagged trial parsing:
        // existing native errors keep their useful field/variant diagnostics.
        if matches!(
            value.get("op").and_then(Value::as_str),
            Some(
                "insert_image_from_asset"
                    | "replace_image_from_asset"
                    | "set_header_footer_image_from_asset"
            )
        ) {
            serde_json::from_value(value).map(Self::Asset)
        } else {
            serde_json::from_value(value).map(Self::Native)
        }
        .map_err(serde::de::Error::custom)
    }
}

/// Each hydrates into the core operation of the same name without the
/// `_from_asset` suffix, which owns every placement rule and refusal.
/// Both carry the same image fields. No file is published by apply.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DocxAssetOperation {
    /// Insert a host-authorized PNG/JPEG as its own paragraph of the body,
    /// a header or a footer (see insert_image for after and before).
    InsertImageFromAsset {
        /// An inspected paragraph anchor, or null to append to the body.
        #[serde(default)]
        after: Option<DocxAnchor>,
        /// An inspected paragraph anchor to place the picture before, in
        /// place of after.
        #[serde(default)]
        before: Option<DocxAnchor>,
        /// An existing host-authorized PNG/JPEG reference. Do not send bytes.
        source_ref: String,
        format: DocxImageFormat,
        /// Display width in twips (1440 per inch). Give both twip sizes, or
        /// neither to size the image from its pixels to fit the page (in a
        /// header or footer, at most one inch tall).
        #[serde(default)]
        width_twips: Option<u32>,
        /// Display height in twips; given or omitted with width_twips.
        #[serde(default)]
        height_twips: Option<u32>,
        /// Nonempty accessible description.
        alt_text: String,
    },
    /// Swap a picture's image, keeping its paragraph. Without
    /// placement_index: the picture of a paragraph that image_placements
    /// reports as paragraph_image_only. With it: that placement, in a
    /// main-body, header or footer paragraph, inside its own frame; omit
    /// both twip sizes to keep its width at the new image's shape.
    ReplaceImageFromAsset {
        /// The placement's paragraph anchor.
        anchor: DocxAnchor,
        /// The image_placements index of the picture to swap. Its anchor
        /// must be this placement's; inspect again after any edit.
        #[serde(default)]
        placement_index: Option<usize>,
        /// An existing host-authorized PNG/JPEG reference. Do not send bytes.
        source_ref: String,
        format: DocxImageFormat,
        /// Display width in twips (1440 per inch). Give both twip sizes, or
        /// neither to size the image from its pixels to fit the page.
        #[serde(default)]
        width_twips: Option<u32>,
        /// Display height in twips; given or omitted with width_twips.
        #[serde(default)]
        height_twips: Option<u32>,
        /// Nonempty accessible description.
        alt_text: String,
    },
    /// Place a logo as the first paragraph of one section's header or
    /// footer, or replace the one there, keeping its text (see
    /// set_header_footer for kind, variant and section).
    SetHeaderFooterImageFromAsset {
        kind: DocxHeaderFooterKind,
        #[serde(default)]
        variant: DocxHeaderFooterVariant,
        /// Zero-based section ordinal; null is the first section.
        #[serde(default)]
        section: Option<usize>,
        /// An existing host-authorized PNG/JPEG reference. Do not send bytes.
        source_ref: String,
        format: DocxImageFormat,
        /// Display width in twips (1440 per inch). Give both twip sizes, or
        /// neither to size the image from its pixels, at most one inch tall.
        #[serde(default)]
        width_twips: Option<u32>,
        /// Display height in twips, at most 1440; given or omitted with
        /// width_twips.
        #[serde(default)]
        height_twips: Option<u32>,
        /// Nonempty accessible description.
        alt_text: String,
    },
}

impl DocxAssetOperation {
    fn source_ref(&self) -> &str {
        let (Self::InsertImageFromAsset { source_ref, .. }
        | Self::ReplaceImageFromAsset { source_ref, .. }
        | Self::SetHeaderFooterImageFromAsset { source_ref, .. }) = self;
        source_ref
    }

    /// The core's byte-independent image rules, checked before any file is read.
    fn validate(&self) -> Result<(), GlassDocxError> {
        let (Self::InsertImageFromAsset {
            source_ref,
            width_twips,
            height_twips,
            alt_text,
            ..
        }
        | Self::ReplaceImageFromAsset {
            source_ref,
            width_twips,
            height_twips,
            alt_text,
            ..
        }
        | Self::SetHeaderFooterImageFromAsset {
            source_ref,
            width_twips,
            height_twips,
            alt_text,
            ..
        }) = self;
        validate_reference(source_ref)?;
        let invalid = |message: String| error(GlassDocxErrorCode::InvalidRequest, message);
        if source_ref.trim().is_empty() {
            return Err(invalid("Image assets require a nonempty source_ref".into()));
        }
        let max_height = match self {
            Self::SetHeaderFooterImageFromAsset { .. } => MAX_CREATE_HEADER_IMAGE_HEIGHT_TWIPS,
            _ => MAX_CREATE_IMAGE_HEIGHT_TWIPS,
        };
        match (width_twips, height_twips) {
            (Some(width), Some(height)) => {
                validate_display_size(*width, *height, max_height).map_err(invalid)?
            }
            (None, None) => {}
            _ => {
                return Err(invalid(
                    "Give both width_twips and height_twips, or neither to size the image from its pixels"
                        .into(),
                ))
            }
        }
        validate_alt_text(alt_text).map_err(invalid)
    }

    /// The core operation over the resolved bytes. `frame` is the width of
    /// the picture a sizeless replacement by index takes the place of.
    fn hydrate(self, bytes: Vec<u8>, frame: Option<u32>) -> Result<DocxOperation, GlassDocxError> {
        Ok(match self {
            Self::InsertImageFromAsset {
                after,
                before,
                format,
                width_twips,
                height_twips,
                alt_text,
                ..
            } => {
                let size = width_twips.zip(height_twips);
                let image = image_spec(bytes, format, size, None, alt_text)?;
                // A pixel-fitted picture placed in a header or footer is
                // scaled to its height, as a logo is.
                let in_header_or_footer = after
                    .as_ref()
                    .or(before.as_ref())
                    .is_some_and(|anchor| anchor.part != MAIN_DOCUMENT_PART);
                DocxOperation::InsertImage {
                    after,
                    before,
                    image: if size.is_none() && in_header_or_footer {
                        image.within_header()
                    } else {
                        image
                    },
                }
            }
            Self::ReplaceImageFromAsset {
                anchor,
                placement_index,
                format,
                width_twips,
                height_twips,
                alt_text,
                ..
            } => DocxOperation::ReplaceImage {
                anchor,
                image: image_spec(
                    bytes,
                    format,
                    width_twips.zip(height_twips),
                    frame,
                    alt_text,
                )?,
                placement_index,
            },
            Self::SetHeaderFooterImageFromAsset {
                kind,
                variant,
                section,
                format,
                width_twips,
                height_twips,
                alt_text,
                ..
            } => {
                let image =
                    image_spec(bytes, format, width_twips.zip(height_twips), None, alt_text)?;
                // A pixel-fitted logo is scaled to the header's height; a
                // size the caller gave was already checked against it.
                DocxOperation::SetHeaderFooterImage {
                    kind,
                    variant,
                    section,
                    image: image.within_header(),
                }
            }
        })
    }
}

/// The requested size. Without one: replacing a picture `frame` twips
/// wide, that width at the new image's own shape, as Change Picture sizes
/// it (`DocxImageSpec::fitted_within`); otherwise the core's pixel-fitted
/// size.
fn image_spec(
    bytes: Vec<u8>,
    format: DocxImageFormat,
    size: Option<(u32, u32)>,
    frame: Option<u32>,
    alt_text: String,
) -> Result<DocxImageSpec, GlassDocxError> {
    let Some((width_twips, height_twips)) = size else {
        return match frame {
            Some(width_twips) => DocxImageSpec::fitted_within(bytes, alt_text, width_twips),
            None => DocxImageSpec::fitted(bytes, alt_text),
        }
        // The declared format stays authoritative: the core refuses bytes
        // that do not match it.
        .map(|fitted| DocxImageSpec { format, ..fitted })
        .map_err(|message| error(GlassDocxErrorCode::InvalidRequest, message));
    };
    Ok(DocxImageSpec {
        bytes,
        format,
        width_twips,
        height_twips,
        alt_text,
    })
}

/// Mirrors the core transaction envelope; the contract lock keeps its fields
/// synchronized. Only operations differ before authorized asset hydration.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocxToolTransaction {
    /// Required for apply: use the exact revision returned by open/inspect.
    #[serde(default)]
    pub base_revision: Option<DocxRevision>,
    #[serde(default)]
    pub track_changes: bool,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    pub edits: Vec<DocxToolOperation>,
}

impl DocxToolTransaction {
    pub(super) fn asset_sources(&self) -> Result<Vec<String>, GlassDocxError> {
        let mut sources = Vec::new();
        for edit in &self.edits {
            if let DocxToolOperation::Asset(asset) = edit {
                asset.validate()?;
                sources.push(asset.source_ref().to_string());
            }
        }
        if sources.len() > MAX_CREATE_IMAGES {
            return Err(error(
                GlassDocxErrorCode::ResourceLimit,
                format!("A transaction accepts at most {MAX_CREATE_IMAGES} file-backed images"),
            ));
        }
        Ok(sources)
    }

    /// The width of each picture a sizeless `replace_image_from_asset` with
    /// a `placement_index` replaces, as `document` (at `base_revision`)
    /// holds it. A placement whose size is unreadable, or an index past the
    /// last (which the core refuses by name), has none. No placements are
    /// read when no edit needs one.
    pub(super) fn replaced_widths(
        &self,
        document: &DocxDocument,
    ) -> Result<BTreeMap<usize, u32>, GlassDocxError> {
        let wanted: Vec<usize> = self
            .edits
            .iter()
            .filter_map(|edit| match edit {
                DocxToolOperation::Asset(DocxAssetOperation::ReplaceImageFromAsset {
                    placement_index: Some(index),
                    width_twips: None,
                    height_twips: None,
                    ..
                }) => Some(*index),
                _ => None,
            })
            .collect();
        if wanted.is_empty() {
            return Ok(BTreeMap::new());
        }
        let placements = document
            .image_placements()
            .map_err(|message| error(GlassDocxErrorCode::InvalidDocument, message))?
            .placements;
        Ok(wanted
            .into_iter()
            .filter_map(|index| {
                let size = placements.get(index)?.geometry.edit_size_twips.as_ref()?;
                Some((index, size.width_twips))
            })
            .collect())
    }

    /// Called only after authorizing every asset source. Resolve all images
    /// before applying any core edit so failed reads cannot commit half a batch.
    /// `widths` comes from [`Self::replaced_widths`].
    pub(super) fn hydrate<H: DocxToolHost>(
        self,
        host: &mut H,
        widths: &BTreeMap<usize, u32>,
    ) -> Result<(DocxTransaction, Vec<Value>), GlassDocxError> {
        let mut total = 0usize;
        let mut resolved = Vec::new();
        let mut edits = Vec::with_capacity(self.edits.len());
        for (edit_index, edit) in self.edits.into_iter().enumerate() {
            let asset = match edit {
                DocxToolOperation::Native(operation) => {
                    edits.push(operation);
                    continue;
                }
                DocxToolOperation::Asset(asset) => asset,
            };
            let maximum = MAX_CREATE_IMAGE_TOTAL_BYTES
                .saturating_sub(total)
                .min(MAX_CREATE_IMAGE_BYTES);
            if maximum == 0 {
                return Err(error(
                    GlassDocxErrorCode::ResourceLimit,
                    format!(
                        "Transaction image assets exceed {} MiB in total",
                        MAX_CREATE_IMAGE_TOTAL_BYTES / MIB
                    ),
                ));
            }
            let bytes = host
                .resolve_asset(asset.source_ref(), maximum)
                .map_err(|message| error(GlassDocxErrorCode::EditRefused, message))?;
            if bytes.len() > maximum {
                return Err(error(
                    GlassDocxErrorCode::ResourceLimit,
                    "Resolved edit image exceeds its bounded byte allowance",
                ));
            }
            total += bytes.len();
            resolved.push(
                json!({"edit_index":edit_index,"source_ref":asset.source_ref(),
                "byte_count":bytes.len(),"sha256":format!("{:x}", Sha256::digest(&bytes))}),
            );
            let frame = match &asset {
                DocxAssetOperation::ReplaceImageFromAsset {
                    placement_index: Some(index),
                    ..
                } => widths.get(index).copied(),
                _ => None,
            };
            edits.push(asset.hydrate(bytes, frame)?);
        }
        Ok((
            DocxTransaction {
                base_revision: self.base_revision,
                track_changes: self.track_changes,
                author: self.author,
                date: self.date,
                edits,
            },
            resolved,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use schemars::schema_for;

    #[test]
    fn tool_transaction_envelope_and_native_operation_schema_stay_locked_to_core() {
        let core = serde_json::to_value(schema_for!(DocxTransaction)).unwrap();
        let wire = serde_json::to_value(schema_for!(DocxToolTransaction)).unwrap();
        assert_eq!(
            core["properties"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            wire["properties"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>()
        );
        assert_eq!(
            core["definitions"]["DocxOperation"],
            wire["definitions"]["DocxOperation"]
        );
        for field in ["track_changes", "author", "date"] {
            let mut a = core["properties"][field].clone();
            let mut b = wire["properties"][field].clone();
            a.as_object_mut().unwrap().remove("description");
            b.as_object_mut().unwrap().remove("description");
            assert_eq!(a, b, "{field} semantics must stay aligned");
        }
        assert!(serde_json::to_string(&wire)
            .unwrap()
            .contains("insert_image_from_asset"));
        let invalid = json!({"op":"insert_paragraph","text":"Text","unknown_field":true});
        assert_eq!(
            serde_json::from_value::<DocxOperation>(invalid.clone())
                .unwrap_err()
                .to_string(),
            serde_json::from_value::<DocxToolOperation>(invalid)
                .unwrap_err()
                .to_string()
        );
    }
}
