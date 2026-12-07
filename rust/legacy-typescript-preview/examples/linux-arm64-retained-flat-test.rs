#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use semctx_legacy_ts_observe::observation::prove_flat_test_workspace_linux_arm64;
    use std::{
        io::{self, Write},
        path::Path,
    };

    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let [root, at, worker, bytes, sha, frozen] = arguments.as_slice() else {
        return Err("expected root, timestamp, worker, length, SHA-256 and assets".into());
    };
    let proved = prove_flat_test_workspace_linux_arm64(
        Path::new(root),
        at,
        Path::new(worker),
        bytes.parse()?,
        sha,
        Path::new(frozen),
    )?;
    proved.revalidate_local()?;
    println!("{}", proved.observation());
    io::stdout().flush()?;
    let mut finish = String::new();
    if io::stdin().read_line(&mut finish)? == 0 || finish != "revalidate\n" {
        return Err("missing retained-input revalidation request".into());
    }
    proved.revalidate_local()
}

#[cfg(not(all(target_os = "linux", target_arch = "aarch64")))]
fn main() {
    panic!("requires native Linux ARM64");
}
