//! The fixture generator (`examples/native_cases.rs`) must run to its end:
//! the viewer's browser tests and the native Word bundle are built from
//! what it writes. It stopped at a case that reused an anchor across a
//! save, and nothing but a manual run noticed.

#[allow(dead_code)]
#[path = "../examples/native_cases.rs"]
mod generator;

#[test]
fn the_fixture_generator_writes_every_case() {
    let directory = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("native-cases");
    let _ = std::fs::remove_dir_all(&directory);
    generator::generate(&directory).expect("a case was refused");
    assert!(directory.join("authoring-header-logo.docx").is_file());
}
