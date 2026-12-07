#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use semctx_legacy_ts_observe::observation::{Request, observe};
    use std::path::Path;

    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, timestamp] = arguments.as_slice() else {
        return Err("expected an ordinary Windows repository root and capture timestamp".into());
    };
    let timestamp = timestamp
        .to_str()
        .ok_or("expected a UTF-8 capture timestamp")?;
    println!(
        "{}",
        observe(Path::new(root), Request::SnapshotAt(timestamp))?.json
    );
    Ok(())
}

#[cfg(not(windows))]
fn main() -> Result<(), &'static str> {
    Err("this observation witness requires Windows")
}
