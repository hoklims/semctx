use semctx_typescript_index::analyze_typescript_preview;
use std::fs;
use std::path::Path;

fn refusal(bundle: &Path) -> String {
    analyze_typescript_preview(bundle, false, bundle).expect_err("preview assets must be refused")
}

#[test]
fn refuses_incomplete_or_altered_preview_assets() {
    let bundle = tempfile::tempdir().expect("preview directory");
    let root = bundle.path();
    assert!(refusal(root).contains("preview compiler unavailable"));
    let compiler = root.join(format!("semctx-r0-probe{}", std::env::consts::EXE_SUFFIX));
    fs::write(&compiler, "inert fixture").expect("compiler fixture");
    assert!(refusal(root).contains("preview SDK unavailable"));
    let sdk_directory = root.join("typescript-sdk");
    fs::create_dir(&sdk_directory).expect("preview SDK directory");
    let descriptor = sdk_directory.join("sdk-input.json");
    fs::write(&descriptor, "foreign SDK descriptor").expect("SDK fixture");
    assert!(refusal(root).contains("preview SDK digest mismatch"));
}

#[cfg(unix)]
#[test]
fn refuses_linked_preview_assets() {
    let bundle = tempfile::tempdir().expect("preview directory");
    let root = bundle.path();
    let external = tempfile::NamedTempFile::new().expect("external fixture");
    let compiler = root.join("semctx-r0-probe");
    std::os::unix::fs::symlink(external.path(), &compiler).expect("compiler link");
    assert!(refusal(root).contains("expected regular preview compiler"));
    fs::remove_file(&compiler).expect("remove compiler link");
    fs::write(&compiler, "inert fixture").expect("compiler fixture");
    std::os::unix::fs::symlink(external.path(), root.join("typescript-sdk")).expect("SDK link");
    assert!(refusal(root).contains("expected real preview SDK directory"));
}

#[cfg(unix)]
#[test]
fn installed_symlink_resolves_assets_next_to_the_executable() {
    let installation = tempfile::tempdir().expect("installation directory");
    let package = installation.path().join("package");
    let bin = installation.path().join(".bin");
    fs::create_dir(&package).expect("package directory");
    fs::create_dir(&bin).expect("bin directory");
    let executable = package.join("semctx-typescript-index");
    fs::copy(env!("CARGO_BIN_EXE_semctx-typescript-index"), &executable).expect("preview binary");
    let alias = bin.join("semctx-typescript-index");
    std::os::unix::fs::symlink(&executable, &alias).expect("installed executable link");
    fs::write(package.join("semctx-r0-probe"), "inert fixture").expect("compiler fixture");
    let sdk_directory = package.join("typescript-sdk");
    fs::create_dir(&sdk_directory).expect("preview SDK directory");
    fs::write(
        sdk_directory.join("sdk-input.json"),
        "foreign SDK descriptor",
    )
    .expect("SDK fixture");

    let output = std::process::Command::new(alias)
        .args(["analyze-preview-snapshot", "case-sensitive"])
        .arg(installation.path())
        .output()
        .expect("installed preview starts");
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    assert!(
        diagnostic.contains("preview SDK digest mismatch"),
        "{diagnostic}"
    );
}
