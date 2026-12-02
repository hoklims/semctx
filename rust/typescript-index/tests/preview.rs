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
