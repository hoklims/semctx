#[cfg(any(target_os = "macos", target_os = "linux"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use semctx_legacy_ts_observe::observation::{Request, observe};
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (root, request) = match args.as_slice() {
        #[cfg(feature = "dirty-worktree-witness")]
        [flag, root, timestamp] if flag == "--dirty-head" || flag == "--dirty-worktree" => (
            root,
            Request::DirtySnapshotAt {
                timestamp: timestamp.to_str().ok_or("invalid capture time")?,
                from_head: flag == "--dirty-head",
            },
        ),
        #[cfg(feature = "typescript-python-observation-witness")]
        [flag, root, timestamp] if flag == "--typescript-python-v2-observation" => (
            root,
            Request::TypeScriptPythonV2At(timestamp.to_str().ok_or("invalid capture time")?),
        ),
        [flag, root] if flag == "--captured-evaluation" => (root, Request::CapturedEvaluation),
        [root, timestamp] => (root, Request::SnapshotAt(timestamp.to_str().ok_or("invalid capture time")?)),
        [flag,root,timestamp] if flag == "--publication-rows" => (root, Request::PublicationAt(timestamp.to_str().ok_or("invalid capture time")?)),
        [flag,root,timestamp] if flag == "--system-witness" => (root, Request::CompilerSystemAt(timestamp.to_str().ok_or("invalid capture time")?)),
        _ => return Err(
            "usage: semctx-legacy-ts-observe [--system-witness|--publication-rows] <root> <captured-at> | --captured-evaluation <root>".into(),
        ),
    };
    let observation = observe(std::path::Path::new(root), request)?;
    eprintln!("Fixture host trace: {}", observation.trace);
    println!("{}", observation.json);
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn main() -> Result<(), &'static str> {
    Err("legacy TypeScript preview requires macOS or Linux")
}
