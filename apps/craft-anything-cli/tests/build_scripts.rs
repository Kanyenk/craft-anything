//! The build scripts that embed Windows resources must fail the build (Cargo's `cargo::error`
//! instruction) when those resources are required. The single-colon `cargo:error=` form is ignored
//! by Cargo as metadata.
//! The Windows-only branches do not run in Linux or macOS builds, so the shared manifest path is
//! also checked against the repository's files.

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_default()
}

#[test]
fn required_windows_resource_failure_uses_cargo_error_directive() {
    for rel in ["build.rs", "../craft-anything/build.rs", "../../crates/ui-egui/build.rs"] {
        let src = read(rel);
        assert!(!src.is_empty(), "{rel} should be readable");
        assert!(!src.contains("cargo:error="), "{rel} emits the ignored single-colon error directive");
        assert!(src.contains("cargo::error="), "{rel} must emit cargo::error= when resources are required");
    }
}

/// The app and ui-egui build scripts embed one manifest, and that file exists from each package
/// root. Their Windows branches never run on Linux or macOS, so a wrong path would only fail on
/// Windows.
#[test]
fn build_scripts_share_the_windows_manifest() {
    let manifest = "assets/windows.manifest";
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let xml = std::fs::read_to_string(root.join(manifest)).expect("the shared manifest is readable");
    assert!(
        xml.contains(r#"name="Microsoft.Windows.Common-Controls""#) && xml.contains(r#"version="6.0.0.0""#),
        "the shared manifest must bind Common-Controls v6: {xml}"
    );
    for package in ["../craft-anything", "../../crates/ui-egui"] {
        let rel = format!("{package}/build.rs");
        let src = read(&rel);
        let reference = format!("../../{manifest}");
        assert!(src.contains(&format!("const WINDOWS_MANIFEST: &str = \"{reference}\";")), "{rel} must name the shared manifest: {src}");
        assert!(src.contains("set_manifest_file(WINDOWS_MANIFEST)"), "{rel} must embed the shared manifest: {src}");
        let resolved = Path::new(env!("CARGO_MANIFEST_DIR")).join(package).join(&reference);
        assert!(resolved.is_file(), "{} does not exist", resolved.display());
    }
}
