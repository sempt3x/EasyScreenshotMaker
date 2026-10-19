//! Build script: embeds the application manifest on Windows.

fn main() {
    embed_windows_manifest();
}

/// Embeds `assets/easyscreenshot.manifest` (Common Controls v6) into every
/// executable, tests included: the dialogs with custom buttons import
/// `TaskDialogIndirect`, and without the manifest Windows loads the old
/// common controls, which lack it, and refuses to start the program.
fn embed_windows_manifest() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    // `/MANIFEST:EMBED` and `/MANIFESTINPUT` are MSVC linker options.
    if target_os != "windows" || target_env != "msvc" {
        return;
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let manifest = std::path::Path::new(&dir)
        .join("assets")
        .join("easyscreenshot.manifest");
    println!("cargo:rerun-if-changed=assets/easyscreenshot.manifest");
    println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
}
