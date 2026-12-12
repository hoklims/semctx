use std::error::Error;
use std::path::Path;
use std::process::Command;

use semctx_observed_diff::{DiffHunk, DiffRange, observe_diff, project_unified_diff};

fn git(repository: &Path, args: &[&str]) -> Result<Vec<u8>, Box<dyn Error>> {
    let output = Command::new("git")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", repository.join("missing-config"))
        .current_dir(repository)
        .args(args)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output.stdout)
}

#[test]
fn observes_real_git_output_and_projects_legacy_ranges() -> Result<(), Box<dyn Error>> {
    let workspace = tempfile::tempdir()?;
    let repo = workspace.path();
    git(repo, &["init", "--quiet", "--object-format=sha1"])?;
    std::fs::write(repo.join("z.txt"), b"before")?;
    std::fs::write(repo.join("a.txt"), b"old\r\n")?;
    git(
        repo,
        &["-c", "core.autocrlf=false", "add", "a.txt", "z.txt"],
    )?;
    std::fs::write(repo.join("z.txt"), b"after")?;
    std::fs::write(repo.join("a.txt"), b"new\xff\r\n")?;
    let bytes = git(
        repo,
        &[
            "-c",
            "core.autocrlf=false",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--full-index",
            "--text",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ],
    )?;

    let observed = observe_diff("repo:git-integration", &bytes)?;
    let projected = project_unified_diff(&bytes)?;

    assert_eq!(
        observed
            .iter()
            .map(|hunk| hunk.path.as_str())
            .collect::<Vec<_>>(),
        ["a.txt", "z.txt"]
    );
    assert_eq!(observed[0].raw_bytes, b"@@ -1 +1 @@\n-old\r\n+new\xff\r\n");
    assert_eq!(observed[1].raw_bytes, b"@@ -1 +1 @@\n-before\n\\ No newline at end of file\n+after\n\\ No newline at end of file\n");
    assert_eq!(
        projected
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        ["a.txt", "z.txt"]
    );
    assert_eq!(
        observed[0].identity,
        "sha256:b784081ee887ac8dd94747ac10f36160803ffeddaec4aed15040df03b0644f7d"
    );
    assert_eq!(
        observed[1].identity,
        "sha256:01ae8e8b64503980cec871e3c279aa0af6985f01fcaf64cb077e21a417062caa"
    );
    let range = DiffRange { start: 1, lines: 1 };
    assert_eq!(
        projected[0].hunks,
        [DiffHunk {
            old: range,
            new: range
        }]
    );
    assert_eq!(projected[1].hunks, projected[0].hunks);
    assert!(projected.iter().all(|file| !file.whole_file));
    Ok(())
}
