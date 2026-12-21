//! The headless chart page: one self-contained document, no network.
//!
//! Everything the page needs is inlined — the bundled Inter faces as
//! `@font-face` data URIs and the built chart bundle as a module script.
//! There is no `src`, no `href` and no fetch anywhere in it, so the render
//! cannot depend on a host font, a CDN, or a machine's DNS.

use std::sync::OnceLock;

use base64::Engine;

/// The built bundle: vega, vega-lite, vega-embed, the CSP interpreter, and
/// the frontend's OWN `vegaLiteSpecFromChart`.
///
/// Committed rather than built by `cargo` on purpose: a build script that
/// shelled out to node would make `cargo test` depend on a working pnpm
/// install. The cost of committing it is that it can go stale, which is
/// exactly what [`tests::the_committed_bundle_is_not_stale`] refuses to
/// allow.
const BUNDLE_JS: &str = include_str!("../../assets/chart-render/chart-render.js");
/// The inputs the bundle was built from. Only the staleness gate reads it,
/// so it never reaches the shipped binary.
#[cfg(test)]
const MANIFEST_JSON: &str = include_str!("../../assets/chart-render/chart-render.manifest.json");

/// The faces the page draws with. Bundled bytes only — see the module
/// header of `spreadsheet/render/fonts.rs` for why a system font would make
/// every golden machine-local.
const INTER_REGULAR: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular.ttf");
const INTER_SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold.ttf");

/// The family the page pins vega's text config to.
pub const CHART_FONT_FAMILY: &str = "Inter";

/// The page document, built once per process.
///
/// ~2.5 MB of HTML, dominated by the base64 fonts and the bundle. Building
/// it costs a few milliseconds and setting it costs one CDP round trip, so
/// it happens once and the page is then reused for every render.
pub fn page_html() -> String {
    static HTML: OnceLock<String> = OnceLock::new();
    HTML.get_or_init(|| {
        let engine = base64::engine::general_purpose::STANDARD;
        let regular = engine.encode(INTER_REGULAR);
        let semibold = engine.encode(INTER_SEMIBOLD);
        format!(
            "<!doctype html>\n<meta charset=\"utf-8\">\n<style>\n\
             @font-face{{font-family:'{CHART_FONT_FAMILY}';font-style:normal;font-weight:400;\
             src:url(data:font/ttf;base64,{regular}) format('truetype');}}\n\
             @font-face{{font-family:'{CHART_FONT_FAMILY}';font-style:normal;font-weight:600;\
             src:url(data:font/ttf;base64,{semibold}) format('truetype');}}\n\
             html,body{{margin:0;padding:0;background:#ffffff;}}\n\
             </style>\n<body>\n<script type=\"module\">\n{BUNDLE_JS}\n</script>\n"
        )
    })
    .clone()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use sha2::{Digest, Sha256};

    use super::*;

    #[derive(serde::Deserialize)]
    struct Manifest {
        files: BTreeMap<String, String>,
        packages: BTreeMap<String, String>,
    }

    /// `apps/desktop`, the root the manifest's paths are relative to.
    fn frontend_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("src-tauri has a parent")
            .to_path_buf()
    }

    fn sha256_file(path: &PathBuf) -> Option<String> {
        let bytes = std::fs::read(path).ok()?;
        Some(format!("{:x}", Sha256::digest(bytes)))
    }

    #[test]
    fn the_committed_bundle_is_not_stale() {
        // THE ANTI-DRIFT GATE. `vegaLiteSpecFromChart` is the single source
        // of chart truth; the headless page runs a BUILT COPY of it. If a
        // developer could edit that file and leave this bundle alone, the
        // agent's chart and the user's chart would already be two
        // implementations — the precise failure this whole pipeline exists
        // to prevent.
        let manifest: Manifest = serde_json::from_str(MANIFEST_JSON).expect("manifest parses");
        assert!(
            !manifest.files.is_empty(),
            "the manifest lists no source files; the build plugin is not recording the module graph"
        );
        let root = frontend_root();
        let mut stale = Vec::new();
        for (relative, expected) in &manifest.files {
            let path = root.join(relative);
            match sha256_file(&path) {
                Some(actual) if &actual == expected => {}
                Some(_) => stale.push(format!("  {relative} changed since the bundle was built")),
                None => stale.push(format!("  {relative} is missing")),
            }
        }

        let package_json =
            std::fs::read_to_string(root.join("package.json")).expect("package.json");
        let parsed: serde_json::Value =
            serde_json::from_str(&package_json).expect("package.json parses");
        for (name, expected) in &manifest.packages {
            let actual = parsed["dependencies"][name].as_str().unwrap_or("<absent>");
            if actual != expected {
                stale.push(format!(
                    "  {name} moved {expected} -> {actual}; vega's own version changes what is drawn"
                ));
            }
        }

        assert!(
            stale.is_empty(),
            "The headless chart bundle is STALE:\n{}\n\nRebuild it and READ the diff:\n  \
             corepack pnpm --dir apps/desktop build:chart-bundle\n\nThen regenerate the chart \
             goldens, because the drawn chart may have changed:\n  \
             GLASSWORK_UPDATE_RENDER_GOLDENS=1 cargo test --lib chart_render",
            stale.join("\n")
        );
    }

    #[test]
    fn the_page_inlines_everything_and_fetches_nothing() {
        let html = page_html();
        // A single remote reference would make the render depend on a
        // network the verify loop must never touch.
        for forbidden in ["src=\"http", "href=\"http", "@import", "//fonts."] {
            assert!(
                !html.contains(forbidden),
                "the chart page must be self-contained but contains {forbidden}"
            );
        }
        assert!(html.contains("@font-face"));
        assert!(html.contains("data:font/ttf;base64,"));
        assert!(html.contains("glassworkChartRender"));
    }

    #[test]
    fn the_bundle_carries_the_real_vega_runtime() {
        // A bundle that lost vega would still define the global and then
        // fail inside a browser, which is the worst place to discover it.
        assert!(BUNDLE_JS.len() > 500_000, "bundle is implausibly small");
        assert!(BUNDLE_JS.contains("vega-lite"), "vega-lite is missing");
    }
}
