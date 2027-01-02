fn main() {
    configure_identity();
    configure_pdfium_resources();

    let attributes = tauri_build::Attributes::new();
    #[cfg(windows)]
    let attributes = {
        embed_windows_manifest();
        attributes.windows_attributes(tauri_build::WindowsAttributes::new_without_app_manifest())
    };

    tauri_build::try_build(attributes).expect("failed to run tauri build script");
}

// Tauri dev can use an optimized profile. Conversely, a plain cargo run
// can use the custom protocol while still being a local debug build.
fn configure_identity() {
    println!("cargo:rustc-check-cfg=cfg(glasswork_dev)");
    if !tauri_build::is_dev() && std::env::var("PROFILE").unwrap() == "release" {
        return;
    }
    println!("cargo:rustc-cfg=glasswork_dev");
    println!("cargo:rerun-if-changed=tauri.dev.conf.json");

    // Preserve unrelated CLI overrides. Keep the null updater entry until
    // Tauri applies this merge patch to the platform-specific configuration.
    let mut patch: serde_json::Value = std::env::var("TAURI_CONFIG")
        .map(|raw| serde_json::from_str(&raw).expect("invalid TAURI_CONFIG"))
        .unwrap_or_else(|_| serde_json::json!({}));
    let dev: serde_json::Value = serde_json::from_str(include_str!("tauri.dev.conf.json"))
        .expect("invalid development configuration");
    patch["identifier"] = dev["identifier"].clone();
    patch["productName"] = dev["productName"].clone();
    for (key, value) in dev["plugins"].as_object().unwrap() {
        patch["plugins"][key] = value.clone();
    }

    // tauri-build reads the process environment, generate_context! reads rustc's.
    std::env::set_var("TAURI_CONFIG", patch.to_string());
    println!("cargo:rustc-env=TAURI_CONFIG={patch}");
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
