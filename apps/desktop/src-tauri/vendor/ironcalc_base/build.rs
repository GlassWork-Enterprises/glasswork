// This file has been modified by GlassWork Enterprises Inc. relative to
// upstream IronCalc Base 0.8.3. It reports the crate version as the release,
// without git, and no longer reruns on every build; see PATCHES.md (patch 12).
// Redistributed under the MIT license, elected from upstream's
// "MIT OR Apache-2.0" offer.

// INFO("release") reads GIT_VERSION. Upstream fills it from `git describe`
// and watches `.git/HEAD` and `.git/refs` beside this file. A vendored copy
// has no `.git` there, so git would describe the repository that vendors the
// crate, and Cargo, which treats a missing watched path as changed, would
// rerun this script on every build and recompile the crate and all that
// depends on it. The crate version needs neither.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-env=GIT_VERSION=v{}", env!("CARGO_PKG_VERSION"));
}
