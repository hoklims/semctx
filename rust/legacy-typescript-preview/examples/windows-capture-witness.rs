#[cfg(windows)]
use semctx_legacy_ts_observe::capture_windows_witness;

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let [root] = arguments.as_slice() else {
        return Err("expected one ordinary Windows repository root".into());
    };
    let snapshot = capture_windows_witness(
        std::path::Path::new(root),
        "2026-03-04T05:06:07.000Z",
        br#"{}"#,
    )?;
    println!("{snapshot}");
    Ok(())
}

#[cfg(not(windows))]
fn main() -> Result<(), &'static str> {
    Err("this capture witness requires Windows")
}
