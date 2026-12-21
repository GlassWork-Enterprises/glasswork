//! The skip contract for tests that need the headless browser.
//!
//! A test whose browser is genuinely missing reports that it skipped; it
//! never passes quietly. `GLASSWORK_REQUIRE_CHROMIUM=1` (set wherever a
//! browser is provisioned) turns every such skip into a failure. The skip
//! line starts with "Skipping", the word CI's required PDF gates grep for.

/// Set to make a missing or unlaunchable Chromium fail the test.
pub(crate) const REQUIRE_CHROMIUM_ENV: &str = "GLASSWORK_REQUIRE_CHROMIUM";

/// Call where `test` found no usable Chromium (a typed `Unavailable` or
/// `Launch` error, never an arbitrary failure), then return from the test.
/// Panics instead when [`REQUIRE_CHROMIUM_ENV`] is set.
pub(crate) fn skip_without_chromium(test: &str, detail: &str) {
    if std::env::var_os(REQUIRE_CHROMIUM_ENV).is_some() {
        panic!("{REQUIRE_CHROMIUM_ENV} is set but {test} has no usable Chromium: {detail}");
    }
    eprintln!(
        "Skipping {test}: no usable headless Chromium on this machine. {detail}\n\
         Set {REQUIRE_CHROMIUM_ENV}=1 to make this a failure."
    );
}
