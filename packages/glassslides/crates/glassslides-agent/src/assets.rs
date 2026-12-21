//! Agent-only picture references hydrate into the core's byte-carrying
//! `insert_image`. The model names a host asset; only the core sees bytes.
use glassslides_core::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{error, validate_reference, SlidesToolHost};

/// A core operation with its exact wire shape and validation, or an asset
/// operation. The asset operation has its own `op` tag, so a request never
/// has to guess between bytes and a reference.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum SlidesToolOperation {
    Native(SlidesOperation),
    Asset(SlidesAssetOperation),
}

impl<'de> Deserialize<'de> for SlidesToolOperation {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        // Select by the discriminator instead of untagged trial parsing, so a
        // core operation's refusal keeps its own field and variant message.
        if value.get("op").and_then(Value::as_str) == Some(INSERT_IMAGE_FROM_ASSET) {
            serde_json::from_value(value).map(Self::Asset)
        } else {
            serde_json::from_value(value).map(Self::Native)
        }
        .map_err(serde::de::Error::custom)
    }
}

const INSERT_IMAGE_FROM_ASSET: &str = "insert_image_from_asset";

/// The agent's own cap on the picture bytes one transaction reads from the
/// host; the core sets no per-transaction bound. It borrows the size of the
/// core's per-slide render budget (`image_preview_budget_bytes`), a
/// different bound: across transactions a deck can pass that budget, and
/// pictures beyond one slide's budget remain retained. Each later slide
/// loads its own pictures, regardless of earlier slides' cache use.
pub const MAX_TRANSACTION_ASSET_BYTES: usize = RESOURCE_LIMITS.image_preview_budget_bytes;

/// Hydrates into the core `insert_image`, which owns every placement rule
/// and refusal. Apply publishes nothing.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum SlidesAssetOperation {
    /// Add a host-authorized PNG or JPEG on top of a slide, as `insert_image`
    /// does. Prefer this to `insert_image`, whose bytes travel inline.
    InsertImageFromAsset {
        /// An inspected slide part.
        part: String,
        /// The picture's box in points; omit it to take the picture's natural
        /// size, scaled down to fit the slide, centred.
        #[serde(default)]
        rect: Option<SlideRect>,
        /// A host-authorized PNG or JPEG reference. Do not send bytes.
        source_ref: String,
        /// The description a screen reader speaks; not blank.
        alt_text: String,
    },
}

impl SlidesAssetOperation {
    fn source_ref(&self) -> &str {
        let Self::InsertImageFromAsset { source_ref, .. } = self;
        source_ref
    }

    /// Checks that need no bytes, run before the host reads anything.
    fn validate(&self) -> Result<(), EditSessionError> {
        let Self::InsertImageFromAsset {
            source_ref,
            alt_text,
            ..
        } = self;
        validate_reference(source_ref)?;
        let invalid = |message: &str| error(EditSessionErrorCode::InvalidRequest, message);
        if source_ref.trim().is_empty() {
            return Err(invalid("insert_image_from_asset requires a source_ref"));
        }
        if alt_text.trim().is_empty() {
            return Err(invalid(
                "insert_image_from_asset requires alt_text, the description a screen reader speaks",
            ));
        }
        Ok(())
    }

    fn hydrate(self, bytes: Vec<u8>) -> SlidesOperation {
        let Self::InsertImageFromAsset {
            part,
            rect,
            alt_text,
            ..
        } = self;
        SlidesOperation::InsertImage {
            part,
            rect,
            image: SlidesImageSpec { bytes, alt_text },
        }
    }
}

/// The core transaction with asset operations allowed among its edits. A
/// test keeps its envelope and the core operation schema identical to the
/// core's.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SlidesToolTransaction {
    /// The exact revision the latest open, inspect or apply result returned.
    pub base_revision: SlidesRevision,
    /// Who made the edit, as the receipt records it.
    #[serde(default)]
    pub actor: Option<String>,
    #[schemars(length(min = 1, max = "MAX_TRANSACTION_EDITS"))]
    pub edits: Vec<SlidesToolOperation>,
}

/// The core's transaction bound, as a path: schemars takes a path or a
/// literal and silently drops any other expression.
const MAX_TRANSACTION_EDITS: usize = RESOURCE_LIMITS.max_transaction_operations;

impl SlidesToolTransaction {
    /// Every asset reference, validated, for the host to authorize before
    /// any is read.
    pub(super) fn asset_sources(&self) -> Result<Vec<String>, EditSessionError> {
        self.edits
            .iter()
            .filter_map(|edit| match edit {
                SlidesToolOperation::Asset(asset) => Some(asset),
                SlidesToolOperation::Native(_) => None,
            })
            .map(|asset| {
                asset.validate()?;
                Ok(asset.source_ref().to_string())
            })
            .collect()
    }

    /// Called only after the host authorized every asset source. Reads every
    /// picture before any edit applies, so a failed read commits nothing.
    /// Each read is bounded by the core's per-picture limit and the
    /// transaction's by [`MAX_TRANSACTION_ASSET_BYTES`].
    pub(super) fn hydrate<H: SlidesToolHost>(
        self,
        host: &mut H,
    ) -> Result<(SlidesTransaction, Vec<Value>), EditSessionError> {
        let mut total = 0usize;
        let mut resolved = Vec::new();
        let mut edits = Vec::with_capacity(self.edits.len());
        for (edit_index, edit) in self.edits.into_iter().enumerate() {
            let asset = match edit {
                SlidesToolOperation::Native(operation) => {
                    edits.push(operation);
                    continue;
                }
                SlidesToolOperation::Asset(asset) => asset,
            };
            let maximum = MAX_TRANSACTION_ASSET_BYTES
                .saturating_sub(total)
                .min(RESOURCE_LIMITS.max_image_preview_bytes);
            if maximum == 0 {
                return Err(error(
                    EditSessionErrorCode::ResourceLimit,
                    format!(
                        "A transaction's pictures may total at most {MAX_TRANSACTION_ASSET_BYTES} bytes"
                    ),
                ));
            }
            let bytes = host
                .resolve_asset(asset.source_ref(), maximum)
                .map_err(|message| error(EditSessionErrorCode::EditRefused, message))?;
            if bytes.len() > maximum {
                return Err(error(
                    EditSessionErrorCode::ResourceLimit,
                    format!("The host returned a picture over its {maximum}-byte allowance"),
                ));
            }
            total += bytes.len();
            resolved.push(json!({
                "edit_index": edit_index,
                "source_ref": asset.source_ref(),
                "byte_count": bytes.len(),
                "sha256": format!("{:x}", Sha256::digest(&bytes)),
            }));
            edits.push(asset.hydrate(bytes));
        }
        Ok((
            SlidesTransaction {
                base_revision: self.base_revision,
                actor: self.actor,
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

    /// The tool transaction differs from the core's only by the asset
    /// operation: the same envelope fields, and the core operation union
    /// embedded unchanged, so every core `op` stays reachable as it is.
    #[test]
    fn tool_transaction_keeps_the_core_envelope_and_operation_schema() {
        let core = serde_json::to_value(schema_for!(SlidesTransaction)).unwrap();
        let wire = serde_json::to_value(schema_for!(SlidesToolTransaction)).unwrap();
        let fields = |schema: &Value| -> Vec<String> {
            schema["properties"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect()
        };
        assert_eq!(fields(&core), fields(&wire));
        assert_eq!(
            core["definitions"]["SlidesOperation"],
            wire["definitions"]["SlidesOperation"]
        );
        for bound in ["minItems", "maxItems"] {
            assert_eq!(
                core["properties"]["edits"][bound], wire["properties"]["edits"][bound],
                "edits.{bound} drifted from the core"
            );
        }
        for field in ["base_revision", "actor"] {
            // A description wraps a reference in a one-member allOf.
            let strip = |schema: &Value| {
                let mut field = schema["properties"][field].clone();
                field.as_object_mut().unwrap().remove("description");
                match field.get("allOf").and_then(Value::as_array) {
                    Some(all) if all.len() == 1 && field.as_object().unwrap().len() == 1 => {
                        all[0].clone()
                    }
                    _ => field,
                }
            };
            assert_eq!(strip(&core), strip(&wire), "{field} drifted from the core");
        }
        // A core refusal reads the same through the tool union.
        let invalid =
            json!({"op": "delete_slide", "part": "ppt/slides/slide1.xml", "unknown": true});
        assert_eq!(
            serde_json::from_value::<SlidesOperation>(invalid.clone())
                .unwrap_err()
                .to_string(),
            serde_json::from_value::<SlidesToolOperation>(invalid)
                .unwrap_err()
                .to_string()
        );
    }
}
