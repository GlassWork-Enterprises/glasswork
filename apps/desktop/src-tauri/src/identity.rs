// build.rs selects one identity for the Tauri context and all native stores.
// Keep production's historical locations, including their spelling and case.
pub const DEVELOPMENT: bool = cfg!(glasswork_dev);
pub const NAME: &str = if DEVELOPMENT {
    "GlassWork Dev"
} else {
    "GlassWork"
};
pub const HOME_FOLDER: &str = if DEVELOPMENT {
    ".glasswork-dev"
} else {
    ".glasswork"
};
pub const TEMP_FOLDER: &str = if DEVELOPMENT {
    "glasswork-dev"
} else {
    "glasswork"
};
pub const PRODUCTION_SERVICE: &str = "com.glasswork.api_keys";
pub const DEV_SERVICE: &str = "com.glasswork.dev.api_keys";

#[cfg(test)]
mod tests {
    #[test]
    fn managed_storage_and_vault_match_this_build() {
        let (folder, temp, service) = if cfg!(any(debug_assertions, dev)) {
            (
                "GlassWork Dev",
                "glasswork-dev",
                "com.glasswork.dev.api_keys",
            )
        } else {
            ("GlassWork", "glasswork", "com.glasswork.api_keys")
        };
        assert_eq!(crate::storage::keychain::SERVICE_NAME, service);
        assert!(
            crate::commands::simple_loop::session_workspace_path("example")
                .unwrap()
                .ends_with(std::path::Path::new(folder).join("sessions/example"))
        );
        assert_eq!(
            crate::utils::tool_temp_dir(),
            std::env::temp_dir().join(temp)
        );
    }
}
