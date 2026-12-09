#![cfg(all(feature = "native-only", any(unix, windows)))]

use rusqlite::{Connection, OpenFlags, types::ValueRef};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

#[derive(Clone, Debug, PartialEq, Eq)]
struct RecordedPack {
    stdout: String,
    markdown: String,
    sqlite: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PackRow {
    id: String,
    task_id: String,
    payload: String,
    generated_at: String,
}

fn native_bin_dir() -> &'static Path {
    static PAYLOAD: std::sync::OnceLock<TempDir> = std::sync::OnceLock::new();
    PAYLOAD
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .canonicalize()
                .unwrap();
            let built = Command::new("bun")
                .current_dir(&repo_root)
                .arg(repo_root.join("scripts/build-typescript-indexer.ts"))
                .arg(dir.path())
                .output()
                .unwrap();
            assert!(
                built.status.success(),
                "build-typescript-indexer.ts failed: {}",
                String::from_utf8_lossy(&built.stderr)
            );
            fs::copy(
                env!("CARGO_BIN_EXE_semctx"),
                dir.path()
                    .join(format!("semctx{}", std::env::consts::EXE_SUFFIX)),
            )
            .unwrap();
            dir
        })
        .path()
}

fn path_without_bun(bin_dir: &Path) -> (OsString, Option<TempDir>) {
    let git_client = if cfg!(windows) { "git.exe" } else { "git" };
    let git_executable = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|path| path.join(git_client))
        .find(|path| path.is_file())
        .unwrap();
    #[cfg(unix)]
    {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(
            git_executable.canonicalize().unwrap(),
            dir.path().join("git"),
        )
        .unwrap();
        let joined = std::env::join_paths([bin_dir, dir.path()]).unwrap();
        (joined, Some(dir))
    }
    #[cfg(windows)]
    {
        let directory = git_executable.parent().unwrap();
        for entry in ["bun.exe", "bun.cmd", "bun.bat"] {
            assert!(!directory.join(entry).exists());
        }
        (std::env::join_paths([bin_dir, directory]).unwrap(), None)
    }
}

fn is_iso_millis(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() == 24
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && b[10] == b'T'
        && b[11..13].iter().all(u8::is_ascii_digit)
        && b[13] == b':'
        && b[14..16].iter().all(u8::is_ascii_digit)
        && b[16] == b':'
        && b[17..19].iter().all(u8::is_ascii_digit)
        && b[19] == b'.'
        && b[20..23].iter().all(u8::is_ascii_digit)
        && b[23] == b'Z'
}

struct Fixture {
    _temp: TempDir,
    _git_only_dir: Option<TempDir>,
    _git_config: tempfile::NamedTempFile,
    temp_root: PathBuf,
    root: PathBuf,
    workspace: PathBuf,
    packs: PathBuf,
    database: PathBuf,
    native_exe: PathBuf,
    native_path: OsString,
    git_config_path: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let temp_root = temp.path().canonicalize().unwrap();
        let root = temp_root.join("repository with spaces");
        fs::create_dir(&root).unwrap();
        let workspace = root.join(".semctx");
        let packs = workspace.join("context-packs");
        let database = workspace.join("semctx.db");
        let bin_dir = native_bin_dir();
        let native_exe = bin_dir.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
        let (native_path, _git_only_dir) = path_without_bun(bin_dir);
        let _git_config = tempfile::NamedTempFile::new().unwrap();
        let git_config_path = _git_config.path().to_path_buf();
        Self {
            _temp: temp,
            _git_only_dir,
            _git_config,
            temp_root,
            root,
            workspace,
            packs,
            database,
            native_exe,
            native_path,
            git_config_path,
        }
    }

    fn run_native(&self, args: &[&str]) -> Output {
        Command::new(&self.native_exe)
            .current_dir(&self.root)
            .env("NO_COLOR", "1")
            .env("GIT_CONFIG_GLOBAL", &self.git_config_path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", &self.native_path)
            .args(args)
            .output()
            .unwrap()
    }

    fn native_at(&self, requested_root: &Path, args: &[&str]) -> Output {
        let mut argv = args.to_vec();
        argv.push("--root");
        argv.push(requested_root.to_str().unwrap());
        argv.push("--json");
        self.run_native(&argv)
    }

    fn native(&self, args: &[&str]) -> Output {
        self.native_at(&self.root, args)
    }

    fn git(&self, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(&self.root)
            .env("GIT_CONFIG_GLOBAL", &self.git_config_path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
    }

    fn task_pack(&self, task_id: &str) -> Option<PackRow> {
        let db =
            Connection::open_with_flags(&self.database, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        db.query_row(
            "SELECT id,task_id,payload,generated_at FROM context_packs WHERE id = ?",
            [task_id],
            |row| {
                Ok(PackRow {
                    id: row.get(0)?,
                    task_id: row.get(1)?,
                    payload: row.get(2)?,
                    generated_at: row.get(3)?,
                })
            },
        )
        .ok()
    }

    fn graph_and_tasks(&self) -> Vec<Vec<Vec<String>>> {
        let db =
            Connection::open_with_flags(&self.database, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        [
            "meta",
            "nodes",
            "edges",
            "evidence",
            "claims",
            "task_frames",
        ]
        .iter()
        .map(|table| {
            let mut stmt = db
                .prepare(&format!("SELECT * FROM {table} ORDER BY 1"))
                .unwrap();
            let cols = stmt.column_count();
            stmt.query_map([], |row| {
                let mut values = Vec::with_capacity(cols);
                for i in 0..cols {
                    let rendered = match row.get_ref(i)? {
                        ValueRef::Null => "null".to_owned(),
                        ValueRef::Integer(v) => format!("i:{v}"),
                        ValueRef::Real(v) => format!("r:{v}"),
                        ValueRef::Text(v) => {
                            format!("t:{}", String::from_utf8_lossy(v))
                        }
                        ValueRef::Blob(v) => format!("b:{}", v.len()),
                    };
                    values.push(rendered);
                }
                Ok(values)
            })
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
        })
        .collect()
    }

    fn record_pack(&self, task_id: &str, output: &Output) -> (Value, RecordedPack) {
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        let stdout = String::from_utf8(output.stdout.clone()).unwrap();
        let pack: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(pack["taskFrame"]["id"], task_id);
        let generated_at = pack["generatedAt"].as_str().unwrap().to_owned();
        assert!(is_iso_millis(&generated_at), "{generated_at}");
        let stem = task_id.replace(':', "_");
        let persisted = fs::read_to_string(self.packs.join(format!("{stem}.json"))).unwrap();
        let markdown = fs::read_to_string(self.packs.join(format!("{stem}.md"))).unwrap();
        assert_eq!(persisted, stdout);
        assert!(markdown.contains("# Context Pack"));
        let sqlite = self.task_pack(task_id).unwrap();
        assert_eq!(
            sqlite,
            PackRow {
                id: task_id.to_owned(),
                task_id: task_id.to_owned(),
                payload: serde_json::to_string(&pack).unwrap(),
                generated_at: generated_at.clone(),
            }
        );
        let recorded = RecordedPack {
            stdout: stdout.replace(
                &format!("\"generatedAt\": \"{generated_at}\""),
                "\"generatedAt\": \"<clock>\"",
            ),
            markdown: markdown.replace(&format!(" at {generated_at}\n"), " at <clock>\n"),
            sqlite: sqlite.payload.replace(
                &format!("\"generatedAt\":\"{generated_at}\""),
                "\"generatedAt\":\"<clock>\"",
            ),
        };
        (pack, recorded)
    }

    fn verify_prepare(&self, task_id: &str, flags: &[&str], requested_root: &Path) -> Value {
        let before = self.graph_and_tasks();
        let mut argv = vec!["context", "prepare"];
        argv.extend_from_slice(flags);
        let out = self.native_at(requested_root, &argv);
        let (pack, first) = self.record_pack(task_id, &out);
        let again = self.native_at(requested_root, &argv);
        let (_, second) = self.record_pack(task_id, &again);
        assert_eq!(first, second);
        assert_eq!(self.graph_and_tasks(), before);
        pack
    }

    fn verify_console(&self, task_id: &str, root_flags: &[&str], task_flags: &[&str]) {
        let before = self.graph_and_tasks();
        let mut args = vec!["context", "prepare"];
        args.extend_from_slice(task_flags);
        args.extend_from_slice(root_flags);
        let actual = self.run_native(&args);
        assert!(actual.status.success(), "{actual:?}");
        assert!(actual.stderr.is_empty(), "{actual:?}");
        let stdout = String::from_utf8(actual.stdout.clone()).unwrap();
        assert!(stdout.contains("OK context pack written to .semctx/context-packs/"));
        let stem = task_id.replace(':', "_");
        let persisted = fs::read(self.packs.join(format!("{stem}.json"))).unwrap();
        let synthesized = Output {
            status: actual.status,
            stdout: persisted,
            stderr: Vec::new(),
        };
        self.record_pack(task_id, &synthesized);
        assert_eq!(self.graph_and_tasks(), before);
    }

    #[cfg(unix)]
    fn verify_linked_effects(&self, task_id: &str, extension: &str, json_mode: bool) {
        let stem = task_id.replace(':', "_");
        let json_path = self.packs.join(format!("{stem}.json"));
        let md_path = self.packs.join(format!("{stem}.md"));
        let linked = if extension == "json" {
            &json_path
        } else {
            &md_path
        };
        let independent = self.workspace.join("outside-artifact");
        let _ = fs::remove_file(&json_path);
        let _ = fs::remove_file(&md_path);
        fs::write(&json_path, "old JSON").unwrap();
        fs::write(&md_path, "old Markdown").unwrap();
        fs::write(&independent, "protected target").unwrap();
        fs::remove_file(linked).unwrap();
        std::os::unix::fs::symlink(&independent, linked).unwrap();
        {
            let db = Connection::open(&self.database).unwrap();
            db.execute(
                "UPDATE context_packs SET payload = ? WHERE id = ?",
                ["previous payload", task_id],
            )
            .unwrap();
        }
        let output = if json_mode {
            self.native(&["context", "prepare", task_id])
        } else {
            self.run_native(&["context", "prepare", task_id])
        };
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("CONFIG_INVALID"), "{stderr}");
        assert!(
            stderr.contains("linked .semctx entries are unsupported"),
            "{stderr}"
        );
        assert!(
            fs::symlink_metadata(linked)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(&independent).unwrap(),
            "protected target"
        );
        let row = self.task_pack(task_id).unwrap();
        let pack: Value = serde_json::from_str(&row.payload).unwrap();
        assert_eq!(pack["taskFrame"]["id"], task_id);
        assert_eq!(row.generated_at, pack["generatedAt"]);
        if extension == "json" {
            assert_eq!(fs::read_to_string(&md_path).unwrap(), "old Markdown");
        } else {
            let mut expected = serde_json::to_string_pretty(&pack).unwrap();
            expected.push('\n');
            assert_eq!(fs::read_to_string(&json_path).unwrap(), expected);
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.contains("context pack written"), "{stdout}");
    }

    fn assert_declines_before_writing(&self, task_id: &str) {
        let prior_pack = self.task_pack(task_id).unwrap();
        let stem = task_id.replace(':', "_");
        let json_path = self.packs.join(format!("{stem}.json"));
        let md_path = self.packs.join(format!("{stem}.md"));
        let prior_json = fs::read_to_string(&json_path).unwrap();
        let prior_md = fs::read_to_string(&md_path).unwrap();
        let declined = self.native(&["context", "prepare", task_id]);
        assert_eq!(declined.status.code(), Some(2), "{declined:?}");
        assert!(declined.stdout.is_empty(), "{declined:?}");
        assert_eq!(self.task_pack(task_id).as_ref(), Some(&prior_pack));
        assert_eq!(fs::read_to_string(&json_path).unwrap(), prior_json);
        assert_eq!(fs::read_to_string(&md_path).unwrap(), prior_md);
    }

    fn verify_typescript_context(&self) {
        fs::remove_dir_all(&self.packs).unwrap();
        fs::create_dir(&self.packs).unwrap();
        self.git(&["rm", "001.sql", "002.sql"]);
        let declarations = concat!(
            "export function invoiceTotal(amount: number): number { return amount; }\n",
            "function accountDiscount(amount: number): number { return amount; }\n",
        );
        let source = self.root.join("billing.ts");
        fs::write(&source, declarations).unwrap();
        self.git(&["add", "billing.ts"]);
        self.git(&["commit", "-qm", "TypeScript fixture"]);
        let indexed = self.native(&["index", "--record"]);
        assert!(indexed.status.success(), "{indexed:?}");
        let created = self.native(&[
            "task",
            "create",
            "--text",
            "Fix invoiceTotal",
            "--mode",
            "bugfix",
        ]);
        assert!(created.status.success(), "{created:?}");
        let task: Value = serde_json::from_slice(&created.stdout).unwrap();
        let task_id = task["id"].as_str().unwrap();
        let pack = self.verify_prepare(task_id, &[task_id], &self.root);
        let primary_names: Vec<_> = pack["primaryNodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["name"].as_str().unwrap())
            .collect();
        assert!(primary_names.contains(&"invoiceTotal"), "{pack}");
        self.verify_console(
            task_id,
            &["--root", self.root.to_str().unwrap()],
            &[task_id],
        );

        let config_path = self.workspace.join("config.json");
        let original_config = fs::read_to_string(&config_path).unwrap();
        let mut forced: Value = serde_json::from_str(&original_config).unwrap();
        forced["semanticProvider"] = json!("cocoindex");
        fs::write(&config_path, forced.to_string()).unwrap();
        self.assert_declines_before_writing(task_id);
        fs::write(&config_path, &original_config).unwrap();

        fs::write(
            self.root.join("mixed.sql"),
            "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n",
        )
        .unwrap();
        self.git(&["add", "mixed.sql"]);
        self.git(&["commit", "-qm", "Add mixed graph"]);
        let mixed_idx = self.native(&["index", "--record"]);
        assert!(mixed_idx.status.success(), "{mixed_idx:?}");
        self.assert_declines_before_writing(task_id);

        self.git(&["rm", "mixed.sql"]);
        fs::write(
            &source,
            declarations.replace("return amount;", "return accountDiscount(amount);"),
        )
        .unwrap();
        self.git(&["add", "billing.ts"]);
        self.git(&["commit", "-qm", "Add a call between declarations"]);
        let call_idx = self.native(&["index", "--record"]);
        assert!(call_idx.status.success(), "{call_idx:?}");
        {
            let db = Connection::open_with_flags(&self.database, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
            let call_id: String = db
                .query_row(
                    "SELECT id FROM edges WHERE kind = 'calls' LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(!call_id.is_empty());
        }
        self.assert_declines_before_writing(task_id);
    }

    fn verify_python_context(&self) {
        self.git(&["rm", "billing.ts"]);
        fs::create_dir(self.root.join("src")).unwrap();
        let source = self.root.join("src/billing.py");
        let declarations = concat!(
            "def invoice_total(amount: int) -> int:\n    return amount\n\n",
            "def account_discount(amount: int) -> int:\n    return amount\n",
        );
        fs::write(&source, declarations).unwrap();
        let config_path = self.workspace.join("config.json");
        let config = json!({
            "version": 2,
            "selectionMode": "globs-v1",
            "languages": { "python": "on" },
            "include": ["**/*.py"],
            "exclude": [],
            "docsDirs": [],
            "migrationsDirs": [],
            "testGlobs": [],
            "semanticProvider": "none",
            "blockingRules": []
        });
        fs::write(&config_path, config.to_string()).unwrap();
        self.git(&["add", "src/billing.py"]);
        self.git(&["add", "-f", ".semctx/config.json"]);
        self.git(&["commit", "-qm", "Python v2 fixture"]);
        let indexed = self.native(&["index", "--record"]);
        assert!(indexed.status.success(), "{indexed:?}");

        let created = self.native(&[
            "task",
            "create",
            "--text",
            "Fix invoice_total",
            "--mode",
            "bugfix",
        ]);
        assert!(created.status.success(), "{created:?}");
        let task: Value = serde_json::from_slice(&created.stdout).unwrap();
        let task_id = task["id"].as_str().unwrap();
        let pack = self.verify_prepare(task_id, &[task_id], &self.root);
        self.verify_console(
            task_id,
            &["--root", self.root.to_str().unwrap()],
            &[task_id],
        );
        let primary_ids: Vec<_> = pack["primaryNodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            primary_ids,
            vec!["sym:function:src/billing.py:invoice_total"]
        );
        let secondary_names: Vec<_> = pack["secondaryNodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["name"].as_str().unwrap())
            .collect();
        assert_eq!(secondary_names, vec!["billing.py", "account_discount"]);

        let mut forced = config.clone();
        forced["semanticProvider"] = json!("cocoindex");
        fs::write(&config_path, forced.to_string()).unwrap();
        self.assert_declines_before_writing(task_id);
        fs::write(&config_path, config.to_string()).unwrap();

        fs::write(
            &source,
            format!("{declarations}\nclass Invoice:\n    pass\n"),
        )
        .unwrap();
        self.git(&["add", "src/billing.py"]);
        self.git(&["commit", "-qm", "Add unsupported Python class"]);
        let class_idx = self.native(&["index", "--record"]);
        assert!(class_idx.status.success(), "{class_idx:?}");
        {
            let db = Connection::open_with_flags(&self.database, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
            let class_id: String = db
                .query_row(
                    "SELECT id FROM nodes WHERE kind = 'class' LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(!class_id.is_empty());
        }
        self.assert_declines_before_writing(task_id);
    }
}

#[test]
fn context_prepare_matches_reference_output_storage_and_partial_failures() {
    let fixture = Fixture::new();
    fs::write(
        fixture.root.join(".gitignore"),
        ".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n",
    )
    .unwrap();
    fs::write(fixture.root.join("caller-directory"), "").unwrap();
    fs::write(
        fixture.root.join("001.sql"),
        "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each café account is unique.\n-- @constraint invoice-total: Each invoice has a total.\n",
    )
    .unwrap();
    fs::write(
        fixture.root.join("002.sql"),
        "CREATE TABLE invoice (id integer);\n-- @constraint invoice-total: Each invoice has a total.\n",
    )
    .unwrap();
    fixture.git(&["init", "-q"]);
    fixture.git(&["config", "core.autocrlf", "false"]);
    fixture.git(&["add", "."]);
    fixture.git(&["commit", "-qm", "fixture"]);
    let init = fixture.native(&["init"]);
    assert!(init.status.success(), "{init:?}");
    fixture.git(&["add", "-f", ".gitignore", ".semctx/config.json"]);
    fixture.git(&["commit", "-qm", "configure"]);
    let idx = fixture.native(&["index", "--record"]);
    assert!(idx.status.success(), "{idx:?}");

    let missing_default = fixture.native(&["context", "prepare"]);
    assert_eq!(
        missing_default.status.code(),
        Some(1),
        "{missing_default:?}"
    );
    assert!(
        String::from_utf8_lossy(&missing_default.stderr).contains("TASK_NOT_FOUND")
            || !missing_default.stderr.is_empty()
    );
    let missing_id = fixture.native(&["context", "prepare", "task:00000000"]);
    assert_eq!(missing_id.status.code(), Some(1), "{missing_id:?}");
    let missing_console = fixture.run_native(&["context", "prepare", "task:00000000"]);
    assert_eq!(
        missing_console.status.code(),
        Some(1),
        "{missing_console:?}"
    );

    let created = fixture.native(&[
        "task",
        "create",
        "--text",
        "Update SQL account-unique",
        "--mode",
        "migration",
    ]);
    assert!(created.status.success(), "{created:?}");
    let frame: Value = serde_json::from_slice(&created.stdout).unwrap();
    let frame_id = frame["id"].as_str().unwrap();
    let pack = fixture.verify_prepare(frame_id, &[frame_id], &fixture.root);
    let has_account_inv = pack["primaryNodes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["id"] == "inv:account-unique");
    assert!(has_account_inv, "{pack}");

    let input = fixture.workspace.join("task.json");
    fs::write(
        &input,
        json!({
            "rawTask": "Describe missing capability\r\nSeparate second line",
            "mode": "security",
            "hardInvariants": ["account-unique"],
            "capabilities": ["billing"],
            "riskSurfaces": ["lock contention"]
        })
        .to_string(),
    )
    .unwrap();
    let created_adv = fixture.native(&["task", "create", "--from-file", input.to_str().unwrap()]);
    assert!(created_adv.status.success(), "{created_adv:?}");
    let advanced: Value = serde_json::from_slice(&created_adv.stdout).unwrap();
    let advanced_id = advanced["id"].as_str().unwrap();
    fixture.verify_prepare(advanced_id, &[advanced_id], &fixture.root);
    fixture.verify_prepare(advanced_id, &[], &fixture.root);
    fixture.verify_console(
        frame_id,
        &["--root", fixture.root.to_str().unwrap()],
        &[frame_id],
    );
    fixture.verify_console(advanced_id, &[], &[]);
    fixture.verify_console(advanced_id, &["--root", "."], &[]);

    let config_path = fixture.workspace.join("config.json");
    let original_config = fs::read_to_string(&config_path).unwrap();
    let mut forced: Value = serde_json::from_str(&original_config).unwrap();
    forced["semanticProvider"] = json!("cocoindex");
    fs::write(&config_path, forced.to_string()).unwrap();
    fixture.assert_declines_before_writing(advanced_id);
    fs::write(&config_path, &original_config).unwrap();

    #[cfg(unix)]
    {
        let alias = fixture.temp_root.join("repository alias");
        std::os::unix::fs::symlink(&fixture.root, &alias).unwrap();
        fixture.verify_prepare(advanced_id, &[advanced_id], &alias);
        fixture.verify_console(advanced_id, &["--root", alias.to_str().unwrap()], &[]);
        for extension in ["json", "md"] {
            fixture.verify_linked_effects(advanced_id, extension, true);
            fixture.verify_linked_effects(advanced_id, extension, false);
        }
    }

    fixture.verify_typescript_context();
    fixture.verify_python_context();
}
