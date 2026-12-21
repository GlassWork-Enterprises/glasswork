// This file has been modified by GlassWork Enterprises Inc. relative to
// chromiumoxide_fetcher 0.9.1: use and test ZIP 9's bounded extractor; see PATCHES.md.
// Historical feature names stay compatible with chromiumoxide 0.9.
// zip 9 owns symlink bounds, containment and permissions; do not duplicate
// its security-sensitive extractor in the browser download adapter.
#[cfg(test)]
use zip0 as backend;
pub use zip0::ZipArchive;
#[cfg(test)]
#[path = "security_tests.rs"]
mod tests;
