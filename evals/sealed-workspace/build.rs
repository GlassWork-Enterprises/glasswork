// Refuses a Windows build that could report use to Microsoft.
//
// MXC routes telemetry only when its build finds a telemetry component; an
// empty MXC_TELEMETRY_COMPONENT_PATH tells it to build without one.
// `.cargo/config.toml` sets that, but only when cargo is started inside this
// folder, so check here instead of trusting it.
fn main() {
    println!("cargo::rerun-if-env-changed=MXC_TELEMETRY_COMPONENT_PATH");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let empty = std::env::var_os("MXC_TELEMETRY_COMPONENT_PATH").is_some_and(|v| v.is_empty());
    if windows && !empty {
        panic!(
            "MXC_TELEMETRY_COMPONENT_PATH must be set and empty for Windows builds. \
             Run cargo from inside evals/sealed-workspace so .cargo/config.toml applies."
        );
    }
}
