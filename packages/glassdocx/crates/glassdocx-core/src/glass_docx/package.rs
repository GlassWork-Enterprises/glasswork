//! Compatibility names for the shared format-neutral OPC container, and the
//! one package-level fact a DOCX edit warns about: a digital signature.
pub(crate) use crate::opc_package::{
    preservation_report, save_patched, Package, PackageLimits, PartPatches,
};
pub use crate::opc_package::{
    PackageRevision as DocxRevision, PreservationReport as DocxPreservationReport,
};

/// The package relationship type that roots OPC digital signatures
/// (ECMA-376 Part 2, 13.2.1).
const SIGNATURE_ORIGIN_TYPE: &[u8] =
    b"http://schemas.openxmlformats.org/package/2006/relationships/digital-signature/origin";

/// The first step's warning when an edit saves a signed package. The
/// signature is never checked, so the warning says only what the edit does.
pub(crate) const SIGNED_EDIT_WARNING: &str = "This document is digitally signed, and editing \
     breaks the signature. The saved version keeps the signature parts unchanged, not renewed, \
     so apps that check signatures should report it as invalid.";

/// Whether the package carries a digital signature, found the way a
/// signature reader finds it: through the package's origin relationship,
/// wherever the writer put the parts (Office uses `_xmlsignatures/`).
/// Presence only, never validity. A relationships part writes the type URI
/// only as a `Type` value, so a byte search finds it without a parse that
/// could fail the edit it warns about.
pub(crate) fn digitally_signed(package: &Package) -> bool {
    package.part("_rels/.rels").is_some_and(|rels| {
        rels.windows(SIGNATURE_ORIGIN_TYPE.len())
            .any(|window| window == SIGNATURE_ORIGIN_TYPE)
    })
}
