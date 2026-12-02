#![cfg(all(any(unix, windows), feature = "native-only"))]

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
fn semantic_init_matches_bun_scaffold_preview_writes_and_link_refusal() {
    let temporary = tempfile::tempdir().unwrap();
    let bun_root = temporary.path().join("bun");
    let rust_root = temporary.path().join("rust");
    for root in [&bun_root, &rust_root] {
        fs::create_dir(root).unwrap();
        fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    }
    let reference = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/cli/src/index.ts")
        .canonicalize()
        .unwrap();
    let compare = |args: &[&str], code| {
        let run = |command: &mut Command, root: &Path| {
            command
                .current_dir(root)
                .env("NO_COLOR", "1")
                .args(["semantic", "init"])
                .args(args)
                .output()
                .unwrap()
        };
        let expected = run(Command::new("bun").arg(&reference), &bun_root);
        let actual = run(
            Command::new(env!("CARGO_BIN_EXE_semctx")).env("PATH", ""),
            &rust_root,
        );
        assert_eq!(expected.status.code(), Some(code), "{args:?} {expected:?}");
        assert_eq!(actual.status.code(), Some(code), "{args:?} {actual:?}");
        assert_eq!(actual.stdout, expected.stdout, "{args:?}");
        assert_eq!(actual.stderr, expected.stderr, "{args:?}");
    };
    let initial = tree(&rust_root);
    compare(&["--dry-run", "--json"], 0);
    compare(&["--dry-run"], 0);
    assert_eq!(tree(&bun_root), initial);
    assert_eq!(tree(&rust_root), initial);
    let incompatible = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(&rust_root)
        .env("NO_COLOR", "1")
        .env("PATH", "")
        .args(["semantic", "init", "--json"])
        .output()
        .unwrap();
    assert_eq!(incompatible.status.code(), Some(2));
    assert!(incompatible.stdout.is_empty());
    assert_eq!(
        incompatible.stderr,
        b"semctx: command or repository outside native preview scope\n"
    );
    assert_eq!(tree(&rust_root), initial);
    for root in [&bun_root, &rust_root] {
        fs::remove_file(root.join(".gitignore")).unwrap();
    }
    compare(&["--json"], 0);
    assert_eq!(tree(&rust_root), tree(&bun_root));
    assert_ne!(tree(&rust_root), initial);
    assert!(rust_root.join(".semctx/semantic/goals.sem").is_file());
    assert!(!rust_root.join(".semctx/config.json").exists());
    let expected_ignore = fs::read(rust_root.join(".gitignore")).unwrap();
    for root in [&bun_root, &rust_root] {
        fs::remove_dir_all(root.join(".semctx")).unwrap();
    }
    compare(&[], 0);
    assert_eq!(tree(&rust_root), tree(&bun_root));
    assert_eq!(
        fs::read(rust_root.join(".gitignore")).unwrap(),
        expected_ignore
    );

    let outside = temporary.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("sentinel"), "unaffected\n").unwrap();
    let before = tree(&outside);
    for root in [&bun_root, &rust_root] {
        fs::remove_dir_all(root.join(".semctx")).unwrap();
        link_workspace(&root.join(".semctx"), &outside);
    }
    compare(&["--json", "--root", "."], 1);
    for root in [&bun_root, &rust_root] {
        assert_eq!(
            fs::canonicalize(root.join(".semctx")).unwrap(),
            fs::canonicalize(&outside).unwrap()
        );
    }
    assert_eq!(tree(&outside), before);
}
