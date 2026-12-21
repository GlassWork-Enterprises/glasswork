//! Writes the GlassSlides breadth corpus (`decks.rs`) into every directory
//! named. From `packages/glassslides`:
//!
//! ```sh
//! cargo run --locked -p glassslides-core --example generate_breadth -- \
//!     crates/glassslides-core/fixtures/slides \
//!     ../../apps/desktop/src-tauri/fixtures/slides
//! ```
//!
//! Never edit a deck by hand: `corpus_tests.rs` rebuilds every deck and
//! fails when a committed one differs, and a GlassWork lock keeps the host
//! copies byte-identical to these.

mod decks;

use std::path::Path;

fn main() {
    let directories: Vec<String> = std::env::args().skip(1).collect();
    assert!(
        !directories.is_empty(),
        "usage: generate_breadth DIRECTORY [DIRECTORY ...]"
    );
    for (name, bytes) in decks::all() {
        for directory in &directories {
            let path = Path::new(directory).join(name);
            std::fs::write(&path, &bytes)
                .unwrap_or_else(|error| panic!("write {}: {error}", path.display()));
        }
        println!("wrote {name} ({} bytes)", bytes.len());
    }
}
