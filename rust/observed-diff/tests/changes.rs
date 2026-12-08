use semctx_observed_diff::{
    DiffStatus, UnscopedReason, parse_unified_diff_changes, project_unified_diff,
};

#[test]
fn additions_and_deletions_project_the_whole_file() {
    let patch = b"diff --git a/new.ts b/new.ts\nnew file mode 100644\nindex 0000000..1111111\n--- /dev/null\n+++ b/new.ts\n@@ -0,0 +1 @@\n+export const added = 1;\ndiff --git a/gone.ts b/gone.ts\ndeleted file mode 100644\nindex 2222222..0000000\n--- a/gone.ts\n+++ /dev/null\n@@ -1 +0,0 @@\n-export const removed = 1;\n";
    let files = project_unified_diff(patch).unwrap();
    assert_eq!(files.len(), 2);
    assert!(files.iter().all(|file| file.whole_file));
    assert_eq!(files[0].path, "new.ts");
    assert_eq!(files[1].path, "gone.ts");
}

#[test]
fn rename_retains_both_paths_and_original_hunk_coordinates() {
    let patch = b"diff --git a/old.ts b/new.ts\nsimilarity index 90%\nrename from old.ts\nrename to new.ts\nindex 1111111..2222222 100644\n--- a/old.ts\n+++ b/new.ts\n@@ -3 +8 @@\n-before\n+after\n";
    let parsed = parse_unified_diff_changes(patch).unwrap();
    assert_eq!(parsed.scope_paths, ["new.ts", "old.ts"]);
    assert!(parsed.unscoped.is_empty());
    assert_eq!(parsed.files[0].old_path.as_deref(), Some("old.ts"));
    assert_eq!(parsed.files[0].status, DiffStatus::Renamed);
    assert_eq!(parsed.files[0].hunks[0].old.start, 3);
    assert_eq!(parsed.files[0].hunks[0].new.start, 8);
}

#[test]
fn every_headerless_git_block_is_accounted_for() {
    let patch = b"diff --git a/gone.ts b/moved.ts\nsimilarity index 100%\nrename from gone.ts\nrename to moved.ts\ndiff --git a/asset.bin b/asset.bin\nindex 1111111..2222222 100644\nBinary files a/asset.bin and b/asset.bin differ\ndiff --git a/script.sh b/script.sh\nold mode 100644\nnew mode 100755\ndiff --git a/empty b/empty\nnew file mode 100644\nindex 0000000..e69de29\ndiff --git a/removed b/removed\ndeleted file mode 100644\nindex e69de29..0000000\ndiff --git a/source.ts b/copied.ts\nsimilarity index 100%\ncopy from source.ts\ncopy to copied.ts\ndiff --git malformed\nunrecognized metadata\n";
    let parsed = parse_unified_diff_changes(patch).unwrap();
    assert!(parsed.files.is_empty());
    assert_eq!(
        parsed.scope_paths,
        [
            "asset.bin",
            "copied.ts",
            "empty",
            "gone.ts",
            "moved.ts",
            "removed",
            "script.sh",
            "source.ts"
        ]
    );
    assert_eq!(
        parsed
            .unscoped
            .iter()
            .map(|block| block.reason)
            .collect::<Vec<_>>(),
        [
            UnscopedReason::RenameOnly,
            UnscopedReason::Binary,
            UnscopedReason::ModeOnly,
            UnscopedReason::EmptyAdded,
            UnscopedReason::EmptyDeleted,
            UnscopedReason::Unrecognized,
            UnscopedReason::Unrecognized,
        ]
    );
    assert!(parsed.unscoped.last().unwrap().paths.is_empty());
    assert!(project_unified_diff(patch).is_err());
}

#[test]
fn headers_inside_hunks_cannot_invent_scope_and_content_is_not_decoded() {
    let patch = b"--- a/real.ts\n+++ b/real.ts\n@@ -1 +1 @@\n--- a/phantom.ts\n+++ b/phantom.ts\n@@ -5 +5 @@\n-old\xff\n+new\xfe\n\\ No newline at end of file\n";
    let parsed = parse_unified_diff_changes(patch).unwrap();
    assert_eq!(parsed.scope_paths, ["real.ts"]);
    assert_eq!(parsed.files[0].hunks.len(), 2);
}

#[test]
fn git_quoting_unicode_and_timestamps_preserve_canonical_paths() {
    let patch = b"--- \"a/src/caf\xc3\xa9\\tname.ts\"\t2026-07-28 12:00:00.000000000 +0200\n+++ \"b/src/caf\xc3\xa9\\tname.ts\"\t2026-07-28T12:00:00Z\n@@ -1 +1 @@\n-old\n+new\n";
    let parsed = parse_unified_diff_changes(patch).unwrap();
    assert_eq!(parsed.scope_paths, ["src/caf\u{e9}\tname.ts"]);
    let octal = b"--- \"a/src/caf\\303\\251.ts\"\n+++ \"b/src/caf\\303\\251.ts\"\n@@ -1 +1 @@\n-old\n+new\n";
    assert_eq!(
        parse_unified_diff_changes(octal).unwrap().scope_paths,
        ["src/caf\u{e9}.ts"]
    );
}

#[test]
fn invalid_or_incomplete_blocks_never_become_an_empty_success() {
    let valid = b"--- a/real.ts\n+++ b/real.ts\n@@ -1 +1 @@\n-old\n+new\n";
    for invalid in [
        &b"--- a/unpaired.ts\n"[..],
        &b"+++ b/unpaired.ts\n"[..],
        &b"diff --git a/a b/b\nrename from a\n"[..],
        &b"diff --git a/a b/b\nrename to b\n"[..],
        &b"--- a/a\n+++ b/a\n@@ -1,2 +1 @@\n-old\n+new\n"[..],
        &b"--- a/a\n+++ b/a\n@@ -1 +1 @@\n old\n+extra\n"[..],
        &b"--- a/a\n+++ b/a\n@@ invalid\n"[..],
        &b"--- a/../a\n+++ b/a\n"[..],
        &b"--- \"a/\\377.ts\"\n+++ b/a\n"[..],
        &b"--- \"a/\\q.ts\"\n+++ b/a\n"[..],
        &b"--- a/a\tgarbage\n+++ b/a\n"[..],
        &b"unrecognized top-level content\n"[..],
    ] {
        assert!(
            parse_unified_diff_changes(&[valid, invalid].concat()).is_err(),
            "{:?}",
            String::from_utf8_lossy(invalid)
        );
    }
    assert!(parse_unified_diff_changes(b"@@ -1 +1 @@\n-old\n+new\n").is_err());
}

#[test]
fn content_headers_without_a_hunk_are_not_analyzed_files() {
    assert!(parse_unified_diff_changes(b"--- a/a.ts\n+++ b/a.ts\n").is_err());
}

fn git(root: &std::path::Path, args: &[&str]) -> Vec<u8> {
    let output = std::process::Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("no-global-config"))
        .env("XDG_CONFIG_HOME", root.join("no-xdg-config"))
        .args(["-c", "core.autocrlf=false", "-c", "core.quotePath=true"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn accounts_for_real_git_renames_copies_binary_modes_empty_files_and_unicode() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    git(root, &["init", "--quiet"]);
    for (name, bytes) in [
        (
            "old.ts",
            &b"export const renamed = 'unique rename content';\n"[..],
        ),
        (
            "source.ts",
            &b"export const copied = 'unique copy content';\n"[..],
        ),
        (
            "deleted.ts",
            &b"export const deleted = 'unique deletion content';\n"[..],
        ),
        ("caf\u{e9}.ts", &b"export const value = 1;\n"[..]),
        ("asset.bin", &b"\0before"[..]),
        ("script.sh", &b"echo hello\n"[..]),
        ("empty-deleted", &b""[..]),
    ] {
        std::fs::write(root.join(name), bytes).unwrap();
    }
    git(root, &["add", "-f", "."]);
    let tree = String::from_utf8(git(root, &["write-tree"])).unwrap();
    std::fs::rename(root.join("old.ts"), root.join("moved name.ts")).unwrap();
    std::fs::copy(root.join("source.ts"), root.join("copied.ts")).unwrap();
    std::fs::remove_file(root.join("deleted.ts")).unwrap();
    std::fs::remove_file(root.join("empty-deleted")).unwrap();
    std::fs::write(root.join("empty-added"), b"").unwrap();
    std::fs::write(root.join("new.ts"), b"export const created = 99;\n").unwrap();
    std::fs::write(root.join("caf\u{e9}.ts"), b"export const value = 2;\n").unwrap();
    std::fs::write(root.join("asset.bin"), b"\0after").unwrap();
    git(root, &["add", "-f", "--all"]);
    git(root, &["update-index", "--chmod=+x", "script.sh"]);
    let patch = git(
        root,
        &[
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--full-index",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--find-renames",
            "--find-copies",
            "--find-copies-harder",
            tree.trim(),
            "--",
        ],
    );
    let parsed = parse_unified_diff_changes(&patch).unwrap();
    assert_eq!(
        parsed.scope_paths,
        [
            "asset.bin",
            "caf\u{e9}.ts",
            "copied.ts",
            "deleted.ts",
            "empty-added",
            "empty-deleted",
            "moved name.ts",
            "new.ts",
            "old.ts",
            "script.sh",
            "source.ts"
        ]
    );
    assert_eq!(
        parsed
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        ["caf\u{e9}.ts", "deleted.ts", "new.ts"]
    );
    for reason in [
        UnscopedReason::Binary,
        UnscopedReason::RenameOnly,
        UnscopedReason::ModeOnly,
        UnscopedReason::Unrecognized,
    ] {
        assert!(
            parsed.unscoped.iter().any(|block| block.reason == reason),
            "{reason:?}: {}",
            String::from_utf8_lossy(&patch)
        );
    }
    let no_renames = git(
        root,
        &[
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            tree.trim(),
            "--",
        ],
    );
    let parsed = parse_unified_diff_changes(&no_renames)
        .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&no_renames)));
    for reason in [UnscopedReason::EmptyAdded, UnscopedReason::EmptyDeleted] {
        assert!(parsed.unscoped.iter().any(|block| block.reason == reason));
    }
}
