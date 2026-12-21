//! GlassDocx: owned retained DOCX/DOCM semantics, independent of any host UI or policy.
pub mod glass_docx;
pub use glass_docx::*;
pub(crate) use glass_opc as opc_package;
pub use glass_tabular;
