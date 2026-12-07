#![cfg(all(any(unix, windows), feature = "native-only"))]

use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn tree(root: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    fn visit(root: &Path, dir: &Path, result: &mut Vec<(PathBuf, Option<Vec<u8>>)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(root).unwrap().to_owned();
            if path.is_dir() {
                result.push((relative, None));
                visit(root, &path, result);
            } else {
                result.push((relative, Some(fs::read(path).unwrap())));
            }
        }
    }
    let mut result = Vec::new();
    visit(root, root, &mut result);
    result.sort();
    result
}

#[cfg(unix)]
fn link_workspace(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(windows)]
fn link_workspace(link: &Path, target: &Path) {
    let output = Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn semantic_init_previews_and_creates_the_scaffold_and_refuses_linked_workspaces() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("repository");
    fs::create_dir(&root).unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    let run = |args: &[&str], code, stderr: &str| {
        let actual = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(&root)
            .env("NO_COLOR", "1")
            .env("PATH", "")
            .args(["semantic", "init"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(actual.status.code(), Some(code), "{args:?} {actual:?}");
        assert_eq!(actual.stderr, stderr.as_bytes(), "{args:?}");
        String::from_utf8(actual.stdout).unwrap()
    };
    let plan = json!([
        {"file":".semctx/semantic/goals.sem","action":"create"},
        {"file":".semctx/semantic/invariants.sem","action":"create"},
        {"file":".semctx/semantic/decisions.sem","action":"create"},
        {"file":".semctx/semantic/assumptions.sem","action":"create"},
        {"file":".semctx/semantic/unknowns.sem","action":"create"},
        {"file":".semctx/semantic/evidence.sem","action":"create"}
    ]);
    let initial = tree(&root);
    let preview: serde_json::Value =
        serde_json::from_str(&run(&["--dry-run", "--json"], 0, "")).unwrap();
    assert_eq!(
        preview,
        json!({"dryRun":true,"plan":plan,"gitignore":{"path":".gitignore","action":"update"}})
    );
    assert_eq!(tree(&root), initial);
    assert_eq!(
        run(&["--dry-run"], 0, ""),
        "\nsemantic init — preview (dry run)\n  create  .semctx/semantic/goals.sem\n  create  .semctx/semantic/invariants.sem\n  create  .semctx/semantic/decisions.sem\n  create  .semctx/semantic/assumptions.sem\n  create  .semctx/semantic/unknowns.sem\n  create  .semctx/semantic/evidence.sem\n  update   .gitignore  (tracks .semctx/semantic/)\n\nDry run — nothing written.\n"
    );
    assert_eq!(tree(&root), initial);
    assert!(
        run(
            &["--json"],
            2,
            "semctx: command or repository outside native preview scope\n"
        )
        .is_empty()
    );
    assert_eq!(tree(&root), initial);
    fs::remove_file(root.join(".gitignore")).unwrap();
    let published: serde_json::Value = serde_json::from_str(&run(&["--json"], 0, "")).unwrap();
    assert_eq!(
        published,
        json!({"dryRun":false,"plan":plan,"gitignore":{"path":".gitignore","action":"create"}})
    );
    assert_scaffold(&root);
    let created = tree(&root);
    assert_ne!(created, initial);
    fs::remove_dir_all(root.join(".semctx")).unwrap();
    assert_eq!(
        run(&[], 0, ""),
        "\nsemantic init\n  create  .semctx/semantic/goals.sem\n  create  .semctx/semantic/invariants.sem\n  create  .semctx/semantic/decisions.sem\n  create  .semctx/semantic/assumptions.sem\n  create  .semctx/semantic/unknowns.sem\n  create  .semctx/semantic/evidence.sem\n  present  .gitignore  (tracks .semctx/semantic/)\n\nOK semantic layer initialised\nNext: edit .semctx/semantic/*.sem, then run 'semctx semantic check'\n"
    );
    assert_eq!(tree(&root), created);

    let initialized = Command::new("git")
        .args(["init", "--template=", "-q"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(initialized.status.success(), "{initialized:?}");
    for (path, ignored) in [
        (".semctx/semantic/goals.sem", false),
        (".semctx/config.json", false),
        (".semctx/semctx.db", true),
        (".semctx/working/active-change.sem", true),
    ] {
        let output = Command::new("git")
            .args([
                "-c",
                "core.excludesFile=",
                "check-ignore",
                "--no-index",
                "--quiet",
                "--",
                path,
            ])
            .current_dir(&root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "")
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(i32::from(!ignored)),
            "{path}: {output:?}"
        );
        assert!(output.stdout.is_empty(), "{path}: {output:?}");
        assert!(output.stderr.is_empty(), "{path}: {output:?}");
    }

    let outside = temporary.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("sentinel"), "unaffected\n").unwrap();
    let before = tree(&outside);
    fs::remove_dir_all(root.join(".semctx")).unwrap();
    link_workspace(&root.join(".semctx"), &outside);
    let refusal: serde_json::Value = serde_json::from_str(&run(
        &["--json", "--root", "."],
        1,
        "ERROR [CONFIG_INVALID] semantic model symlinks are unsupported\n",
    ))
    .unwrap();
    assert_eq!(refusal, json!({"path":".semctx"}));
    assert_eq!(
        fs::canonicalize(root.join(".semctx")).unwrap(),
        fs::canonicalize(&outside).unwrap()
    );
    assert_eq!(tree(&outside), before);
}

fn assert_scaffold(root: &Path) {
    let files = tree(root);
    assert_eq!(
        files
            .iter()
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>(),
        [
            ".gitignore",
            ".semctx",
            ".semctx/semantic",
            ".semctx/semantic/assumptions.sem",
            ".semctx/semantic/changes",
            ".semctx/semantic/decisions.sem",
            ".semctx/semantic/evidence.sem",
            ".semctx/semantic/goals.sem",
            ".semctx/semantic/invariants.sem",
            ".semctx/semantic/unknowns.sem",
            ".semctx/working"
        ]
        .map(PathBuf::from)
    );
    for (path, contents) in files {
        if path.extension().is_some_and(|extension| extension == "sem") {
            let contents = String::from_utf8(contents.unwrap()).unwrap();
            assert!(!contents.trim().is_empty(), "{path:?}");
            let scanned = semantic_dsl_native::scan_semantic_blocks(
                &contents.lines().map(str::to_owned).collect::<Vec<_>>(),
                path.to_str().unwrap(),
                &[],
            );
            assert_eq!(scanned["blocks"], json!([]), "{path:?}");
            assert_eq!(scanned["diagnostics"], json!([]), "{path:?}");
        }
    }
}
