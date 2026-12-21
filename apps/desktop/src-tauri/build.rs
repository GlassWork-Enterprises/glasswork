fn main() {
    configure_pdfium_resources();

    let attributes = tauri_build::Attributes::new();
    #[cfg(windows)]
    let attributes = {
        embed_windows_manifest();
        attributes.windows_attributes(tauri_build::WindowsAttributes::new_without_app_manifest())
    };

    tauri_build::try_build(attributes).expect("failed to run tauri build script");
}

fn configure_pdfium_resources() {
    println!("cargo:rerun-if-env-changed=GLASSWORK_PDFIUM_LIB_DIR");
    if let Ok(target) = std::env::var("TARGET") {
        println!("cargo:rustc-env=GLASSWORK_TARGET_TRIPLE={target}");
    }
}

// tauri-winres links its manifest to application binaries only. Tests also
// call Common Controls v6 APIs, so MSVC test executables need the same
// activation manifest or Windows exits before the test harness can start.
#[cfg(windows)]
fn embed_windows_manifest() {
    let manifest = std::env::current_dir()
        .expect("missing Tauri crate directory")
        .join("windows-app-manifest.xml");

    println!("cargo:rerun-if-changed={}", manifest.display());
    println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
    println!("cargo:rustc-link-arg=/WX");
}
