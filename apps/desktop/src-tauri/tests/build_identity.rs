// Exercise Tauri's actual config merge without opening a window or accessing a vault.
#[test]
fn generated_context_matches_the_build_identity() {
    let context: tauri::Context<tauri::Wry> = tauri::generate_context!();
    let config = context.config();
    let (id, name, scheme, updates) = if cfg!(any(debug_assertions, dev)) {
        ("com.glasswork.dev", "GlassWork Dev", "glasswork-dev", false)
    } else {
        ("com.glasswork.app", "GlassWork", "glasswork", true)
    };
    assert_eq!(config.identifier, id);
    assert_eq!(context.package_info().name, name);
    assert_eq!(
        config.plugins.0["deep-link"]["desktop"]["schemes"],
        serde_json::json!([scheme])
    );
    assert_eq!(config.plugins.0.contains_key("updater"), updates);
}
