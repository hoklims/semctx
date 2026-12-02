#![cfg(all(feature = "native-only", any(unix, windows)))]

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_semctx");
const SQL: &str = "migrations/001.sql";
const OTHER: &str = "staged-only.txt";
const SCHEMA_BASE: &str = "CREATE TABLE account (id integer);\n";
const SCHEMA_CHANGED: &str = "CREATE TABLE account (id integer NOT NULL);\n";
const PROOF: &str = ".semctx/verification-state.json";
const DATABASE: &str = ".semctx/semctx.db";

fn command(root: &Path, binary: &str, args: &[&str]) -> Command {
    let mut command = Command::new(binary);
    command.current_dir(root).args(args).env("NO_COLOR", "1");
    for (name, _) in std::env::vars_os() {
        let uppercase = name.to_string_lossy().to_ascii_uppercase();
        if uppercase == "GIT" || uppercase.starts_with("GIT_") || uppercase.starts_with("GCM_") {
            command.env_remove(name);
        }
    }
    command
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = command(root, "git", args).output().unwrap();
    assert!(output.status.success(), "{args:?} {output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn run_hook(root: &Path) -> Command {
    command(root, BIN, &["verify", "hook", "pre-commit"])
}

struct Repository {
    _temporary: tempfile::TempDir,
    root: PathBuf,
    proof: Vec<u8>,
    database: Vec<u8>,
}

impl Repository {
    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        fs::create_dir_all(root.join(".semctx/hooks")).unwrap();
        fs::create_dir(root.join("migrations")).unwrap();
        fs::write(
            root.join(".semctx/config.json"),
            include_str!(
                "../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
            ),
        )
        .unwrap();
        fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
        fs::write(root.join(SQL), SCHEMA_BASE).unwrap();
        fs::write(root.join(OTHER), "original\n").unwrap();
        git(&root, &["init", "-q"]);
        for (key, value) in [
            ("core.autocrlf", "false"),
            ("core.hooksPath", ".semctx/hooks"),
            ("user.name", "Fixture"),
            ("user.email", "fixture@example.invalid"),
            ("commit.gpgsign", "false"),
        ] {
            git(&root, &["config", key, value]);
        }
        git(&root, &["add", "-f", "--", ".gitignore", SQL, OTHER]);
        git(&root, &["commit", "-qm", "base"]);
        fs::write(root.join(SQL), SCHEMA_CHANGED).unwrap();
        fs::write(root.join(OTHER), "covered staging\n").unwrap();
        git(&root, &["add", "-f", "--", SQL, OTHER]);
        git(&root, &["commit", "-qm", "covered tree"]);
        let recorded = command(&root, BIN, &["index", "--record", "--json"])
            .output()
            .unwrap();
        assert!(recorded.status.success(), "{recorded:?}");
        let proof = fs::read(root.join(PROOF)).unwrap();
        let state: Value = serde_json::from_slice(&proof).unwrap();
        assert_eq!(state["version"], 3);
        assert_eq!(state["verdict"], "PASS");
        let database = fs::read(root.join(DATABASE)).unwrap();
        git(&root, &["reset", "--soft", "HEAD^"]);
        assert_eq!(
            git(&root, &["diff", "--cached", "--name-only"]),
            format!("{SQL}\n{OTHER}")
        );
        Self {
            _temporary: temporary,
            root,
            proof,
            database,
        }
    }

    fn assert_unchanged(&self) {
        assert_eq!(fs::read(self.root.join(PROOF)).unwrap(), self.proof);
        assert_eq!(fs::read(self.root.join(DATABASE)).unwrap(), self.database);
        for sidecar in ["-wal", "-shm", "-journal"] {
            assert!(!self.root.join(format!("{DATABASE}{sidecar}")).exists());
        }
    }

    fn alternate_index(&self) -> PathBuf {
        let alternative = PathBuf::from(".semctx/alternate-index");
        fs::copy(self.root.join(".git/index"), self.root.join(&alternative)).unwrap();
        fs::write(self.root.join(OTHER), "outside the verified tree\n").unwrap();
        let staged = command(&self.root, "git", &["add", "--", OTHER])
            .env("GIT_INDEX_FILE", &alternative)
            .output()
            .unwrap();
        assert!(staged.status.success(), "{staged:?}");
        fs::write(self.root.join(OTHER), "covered staging\n").unwrap();
        alternative
    }
}

fn assert_current(output: Output) {
    assert!(output.status.success(), "{output:?}");
    let rendered = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
    assert!(
        rendered.contains("pre-commit: recorded verification is current (PASS, recorded "),
        "{rendered}"
    );
    assert!(rendered.contains("); no analysis run"), "{rendered}");
}

fn assert_refusal(output: Output, diagnostic: &str) {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains(diagnostic)
    );
}

#[test]
fn observes_the_exact_staged_tree_and_declines_authority_changes() {
    let repo = Repository::new();
    let root = &repo.root;
    let original_index = fs::read(root.join(".git/index")).unwrap();
    assert_current(run_hook(root).output().unwrap());
    assert_current(
        run_hook(&root.join("migrations"))
            .arg("--root")
            .arg(root)
            .env("GIT_INDEX_FILE", "../.git/index")
            .output()
            .unwrap(),
    );
    assert_refusal(
        run_hook(&root.join("migrations"))
            .arg("--root")
            .arg(root)
            .env("GIT_INDEX_FILE", ".git/index")
            .output()
            .unwrap(),
        "cannot establish the effective Git index",
    );
    assert_refusal(
        run_hook(root)
            .env("GIT_UNRECOGNIZED_FIXTURE_CONTROL", "1")
            .output()
            .unwrap(),
        "cannot establish the effective Git index",
    );
    assert_refusal(
        run_hook(root)
            .env("GIT_INDEX_FILE", repo.alternate_index())
            .output()
            .unwrap(),
        "cannot establish the effective Git index",
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), original_index);
    repo.assert_unchanged();

    fs::write(root.join("intent.sql"), "").unwrap();
    git(root, &["add", "-N", "-f", "--", "intent.sql"]);
    assert_refusal(run_hook(root).output().unwrap(), "intent-to-add");
    git(root, &["reset", "-q", "--", "intent.sql"]);
    fs::remove_file(root.join("intent.sql")).unwrap();

    for (on, off) in [
        ("--assume-unchanged", "--no-assume-unchanged"),
        ("--skip-worktree", "--no-skip-worktree"),
    ] {
        git(root, &["update-index", on, "--", SQL]);
        assert_refusal(
            run_hook(root).output().unwrap(),
            "outside the supported index scope",
        );
        git(root, &["update-index", off, "--", SQL]);
    }

    fs::write(root.join(OTHER), "also unstaged\n").unwrap();
    let partial = run_hook(root).output().unwrap();
    assert_eq!(partial.status.code(), Some(2), "{partial:?}");
    repo.assert_unchanged();

    git(root, &["add", "--", OTHER]);
    let stale = run_hook(root).output().unwrap();
    assert_eq!(stale.status.code(), Some(2), "{stale:?}");
    repo.assert_unchanged();

    fs::remove_file(root.join(PROOF)).unwrap();
    let missing = run_hook(root).output().unwrap();
    assert_eq!(missing.status.code(), Some(2), "{missing:?}");
    assert!(!root.join(PROOF).exists());
    assert_eq!(fs::read(root.join(DATABASE)).unwrap(), repo.database);
}

#[cfg(unix)]
#[test]
fn real_git_commit_checks_the_index_that_git_will_commit() {
    use std::os::unix::fs::PermissionsExt;

    let repo = Repository::new();
    let root = &repo.root;
    let hook = root.join(".semctx/hooks/pre-commit");
    fs::write(
        &hook,
        "#!/bin/sh\nexec \"$SEMCTX_FIXTURE_BIN\" verify hook pre-commit\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let head = git(root, &["rev-parse", "HEAD"]);

    let commit = |args: &[&str], alternate_index: Option<&Path>| {
        let mut command = command(root, "git", &["commit", "-qm", "exercise hook"]);
        command.args(args).env("SEMCTX_FIXTURE_BIN", BIN);
        if let Some(index) = alternate_index {
            command.env("GIT_INDEX_FILE", index);
        }
        command.output().unwrap()
    };
    assert_refusal(
        commit(&["--only", SQL], None),
        "cannot establish the effective Git index",
    );
    assert_refusal(
        commit(&[], Some(&repo.alternate_index())),
        "cannot establish the effective Git index",
    );
    assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
    repo.assert_unchanged();

    assert_current(commit(&[], None));
    assert_ne!(git(root, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git(root, &["show", "HEAD:staged-only.txt"]),
        "covered staging"
    );
    assert_eq!(
        git(root, &["show", "HEAD:migrations/001.sql"]),
        SCHEMA_CHANGED.trim_end()
    );
    repo.assert_unchanged();
}

#[cfg(unix)]
#[test]
fn does_not_publish_when_config_changes_during_the_final_index_check() {
    use std::os::unix::fs::PermissionsExt;

    let repo = Repository::new();
    let root = &repo.root;
    let proof: Value = serde_json::from_slice(&repo.proof).unwrap();
    git(
        root,
        &["reset", "--hard", proof["headCommit"].as_str().unwrap()],
    );
    fs::remove_file(root.join(PROOF)).unwrap();

    let shim = root.join(".semctx/git-shim");
    fs::create_dir(&shim).unwrap();
    let config_file = root.join(".semctx/config.json");
    let mut config: Value = serde_json::from_slice(&fs::read(&config_file).unwrap()).unwrap();
    config["docsDirs"] = serde_json::json!(["changed-during-index-check"]);
    let changed = serde_json::to_vec(&config).unwrap();
    fs::write(shim.join("config.json"), &changed).unwrap();
    let binary = shim.join("git");
    fs::write(
        &binary,
        r#"#!/bin/sh
set -eu
for arg in "$@"; do
    if [ "$arg" = --ita-invisible-in-index ]; then
        marker=.semctx/git-shim/probes
        count=0
        if [ -f "$marker" ]; then read -r count < "$marker"; fi
        count=$((count + 1))
        printf '%s\n' "$count" > "$marker"
        if [ "$count" = 2 ]; then
            cp .semctx/git-shim/config.json .semctx/config.json
        fi
    fi
done
exec "$SEMCTX_FIXTURE_GIT" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(binary, fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let git_binary = std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|candidate| candidate.is_file())
        .unwrap();
    let shim_path =
        std::env::join_paths(std::iter::once(shim.clone()).chain(std::env::split_paths(&path)))
            .unwrap();
    let output = run_hook(root)
        .env("SEMCTX_FIXTURE_GIT", git_binary)
        .env("PATH", shim_path)
        .output()
        .unwrap();

    assert_eq!(fs::read_to_string(shim.join("probes")).unwrap(), "2\n");
    assert_eq!(fs::read(config_file).unwrap(), changed);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!root.join(PROOF).exists());
    assert_eq!(fs::read(root.join(DATABASE)).unwrap(), repo.database);
}
