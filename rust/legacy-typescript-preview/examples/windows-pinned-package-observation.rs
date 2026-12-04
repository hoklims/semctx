#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use semctx_legacy_ts_observe::observation::{
        PinnedPackageObservation, observe_pinned_windows_package,
    };
    use std::path::Path;

    let [root, timestamp, mode] = std::env::args_os()
        .skip(1)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| "expected repository root, capture timestamp and rows or compiler mode")?;
    let timestamp = timestamp
        .to_str()
        .ok_or("expected a UTF-8 capture timestamp")?;
    let mode = match mode.to_str() {
        Some("rows") => PinnedPackageObservation::Rows,
        Some("compiler") => PinnedPackageObservation::CompilerSystem,
        _ => return Err("expected rows or compiler mode".into()),
    };
    println!(
        "{}",
        observe_pinned_windows_package(Path::new(&root), timestamp, mode)?.json
    );
    Ok(())
}

#[cfg(not(windows))]
fn main() -> Result<(), &'static str> {
    Err("this observation witness requires Windows")
}
