use std::env;
use std::fs;
use std::io;
use std::path::Path;
use std::process::{self, Command};

fn main() -> io::Result<()> {
    let workspace = Path::new(".semctx");
    let database = workspace.join("semctx.db");
    let marker = env::var_os("SEMC_TS_SHIM_MARKER").expect("fixture marker");
    let mode = env::var("SEMC_TS_SHIM_MODE").expect("fixture mutation");
    if database.is_file() && !Path::new(&marker).try_exists()? {
        let changed = match mode.as_str() {
            "source" => {
                let staged = fs::read_dir(workspace)?.any(|entry| {
                    entry.is_ok_and(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with(".verification-state-")
                    })
                });
                if staged {
                    let source = env::var_os("SEMC_TS_SHIM_SOURCE").expect("fixture source");
                    fs::write(source, "export function total(): number { return 73; }\n")?;
                }
                staged
            }
            "wal" => {
                fs::write(workspace.join("semctx.db-wal"), "racing WAL")?;
                true
            }
            "indexed_at" | "edge_count" => {
                let bun = env::var_os("SEMC_TS_SHIM_BUN").expect("Bun oracle");
                let script = env::var_os("SEMC_TS_SHIM_UPDATER").expect("fixture updater");
                if !Command::new(bun)
                    .arg(script)
                    .arg(database)
                    .arg(&mode)
                    .status()?
                    .success()
                {
                    return Err(io::Error::other("fixture metadata mutation failed"));
                }
                true
            }
            _ => return Err(io::Error::other("invalid fixture mutation")),
        };
        if changed {
            fs::write(marker, "ran")?;
        }
    }
    let git = env::var_os("SEMC_TS_SHIM_GIT").expect("real Git");
    let status = Command::new(git).args(env::args_os().skip(1)).status()?;
    process::exit(status.code().unwrap_or(1));
}
