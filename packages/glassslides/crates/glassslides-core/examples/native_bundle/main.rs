//! Writes the native PowerPoint validation bundle (`cases.rs`) and its
//! `source-manifest.json` into DIRECTORY, by default the committed
//! `native-powerpoint/bundle`. From `packages/glassslides`:
//!
//! ```sh
//! cargo run --locked -p glassslides-core --example native_bundle [-- DIRECTORY]
//! ```
//!
//! Never edit a bundle file by hand: `tests/bundle_fresh.rs` rebuilds every
//! file and fails when a committed one, or the manifest, differs.

mod cases;

use std::path::PathBuf;

fn main() {
    let out = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(cases::repository_bundle);
    std::fs::create_dir_all(&out)
        .unwrap_or_else(|error| panic!("create {}: {error}", out.display()));
    let files = cases::all();
    for file in &files {
        let path = out.join(file.name);
        std::fs::write(&path, &file.bytes)
            .unwrap_or_else(|error| panic!("write {}: {error}", path.display()));
        println!("wrote {} ({} bytes)", file.name, file.bytes.len());
    }
    let manifest = out.join("source-manifest.json");
    std::fs::write(&manifest, cases::manifest_json(&files))
        .unwrap_or_else(|error| panic!("write {}: {error}", manifest.display()));
    println!("bundle ready at {}", out.display());
}
