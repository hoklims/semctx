use super::{empty_git_config, native_bin_dir, path_without_bun, workspace_bytes};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const BEFORE: &str = "export interface Payment { amount: number }\n";
const AFTER: &str = "export interface Payment { amount: number; tax: number }\n";
const USE: &str = "import type { Payment } from \"./pay\";\nexport function total(p: Payment) { return p.amount; }\n";

struct Project {
    _temp: tempfile::TempDir,
    root: PathBuf,
    git_config: tempfile::NamedTempFile,
}

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("typed repository");
        fs::create_dir(&root).unwrap();
        let project = Self {
            root: semctx_index_publication::canonical_repository_path(&root).unwrap(),
            _temp: temp,
            git_config: empty_git_config(),
        };
        project.git(&["init", "-q"]);
        project.git(&["config", "core.autocrlf", "false"]);
        for &(name, source) in files {
            project.write(name, source);
        }
        project.commit("base");
        project.ok(&["init", "--json"]);
        project.git(&["add", "-f", ".gitignore", ".semctx/config.json"]);
        project.git(&["commit", "-qm", "configure"]);
        project
    }

    fn payment() -> Self {
        let project = Self::new(&[("src/pay.ts", BEFORE), ("src/use.ts", USE)]);
        project.write("src/pay.ts", AFTER);
        project.commit("add tax");
        project.index();
        project
    }

    fn command(&self, exe: impl AsRef<Path>) -> Command {
        let mut cmd = Command::new(exe.as_ref());
        cmd.current_dir(&self.root)
            .env("NO_COLOR", "1")
            .env("GIT_CONFIG_GLOBAL", self.git_config.path())
            .env("GIT_CONFIG_NOSYSTEM", "1");
        cmd
    }

    fn write(&self, path: &str, body: &str) {
        let file = self.root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, body).unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        let out = self
            .command("git")
            .args([
                "-c",
                "user.name=Impact",
                "-c",
                "user.email=impact@example.test",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?} {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "."]);
        self.git(&["commit", "-qm", message]);
    }

    fn call(&self, args: &[&str]) -> Output {
        let dir = native_bin_dir();
        self.command(dir.join(format!("semctx{}", std::env::consts::EXE_SUFFIX)))
            .env("PATH", path_without_bun(dir))
            .args(args)
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> Value {
        let output = self.call(args);
        assert!(output.status.success(), "{args:?} {output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn index(&self) {
        assert_eq!(self.ok(&["index", "--json"])["indexed"], true);
        assert_eq!(self.ok(&["status", "--json"])["verdict"], "FRESH");
    }

    fn impact(&self, args: &[&str], code: i32) -> String {
        let workspace = self.root.join(".semctx");
        let before = workspace_bytes(&workspace, &[]);
        let index = fs::read(self.root.join(".git/index")).unwrap();
        let mut command = vec!["impact", "diff"];
        command.extend_from_slice(args);
        let output = self.call(&command);
        assert_eq!(workspace_bytes(&workspace, &[]), before);
        assert_eq!(fs::read(self.root.join(".git/index")).unwrap(), index);
        assert_eq!(output.status.code(), Some(code), "{command:?} {output:?}");
        if code == 0 {
            assert!(output.stderr.is_empty(), "{output:?}");
        } else {
            assert!(output.stdout.is_empty(), "{output:?}");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("outside native preview scope")
            );
        }
        String::from_utf8(output.stdout).unwrap()
    }

    fn report(&self, args: &[&str]) -> Value {
        let mut command = vec!["--format", "json"];
        command.extend_from_slice(args);
        let output = self.impact(&command, 0);
        let report: Value = serde_json::from_str(&output).unwrap();
        let source = match args {
            [] => json!({"kind":"working-tree"}),
            ["--base", base, "--head", head] => json!({"kind":"range","base":base,"head":head}),
            _ => panic!("missing reference request"),
        };
        // Check the machine schema and the existing implementation against
        // the very same index, refs and checkout after the native read.
        let mut reference = self.command("bun")
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .args(["-e", r#"
                import { ChangeImpactReportSchema } from "./packages/core/src/index.ts";
                import { runChangeImpact } from "./packages/app-services/src/index.ts";
                ChangeImpactReportSchema.parse(JSON.parse(await Bun.stdin.text()));
                const expected = runChangeImpact(process.env.REPOSITORY, JSON.parse(process.env.REQUEST));
                console.log(JSON.stringify(expected));
            "#])
            .env("REPOSITORY", &self.root)
            .env("REQUEST", source.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        reference
            .stdin
            .take()
            .unwrap()
            .write_all(output.as_bytes())
            .unwrap();
        let oracle = reference.wait_with_output().unwrap();
        assert!(oracle.status.success(), "{oracle:?}");
        let expected: Value = serde_json::from_slice(&oracle.stdout).unwrap();
        assert_eq!(report, expected);
        report
    }
}

#[test]
fn typescript_clean_working_tree_is_bound_to_the_indexed_commit() {
    let repo = Project::payment();
    let report = repo.report(&[]);
    assert_eq!(report["kind"], "change_impact");
    assert_eq!(report["schemaVersion"], 1);
    assert_eq!(report["subject"]["source"], "working-tree");
    assert_eq!(
        report["subject"]["headOid"],
        repo.git(&["rev-parse", "HEAD"])
    );
    assert_eq!(report["analysis"]["binding"]["status"], "bound");
    assert_eq!(report["analysis"]["binding"]["rangeSide"], "old");
    assert_eq!(report["changes"], json!({"files":[],"units":[]}));
    assert_eq!(report["explicitlyUnaffected"], json!([]));
    assert!(report.get("verdict").is_none());
}

#[test]
fn typescript_range_reports_only_the_evidenced_structural_importer() {
    let repo = Project::payment();
    let base = repo.git(&["rev-parse", "HEAD^"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let range = ["--base", &base, "--head", &head];
    let report = repo.report(&range);
    assert_eq!(report["subject"]["headOid"], head);
    assert_eq!(report["subject"]["mergeBaseOid"], base);
    assert_eq!(report["analysis"]["binding"]["status"], "bound");
    assert_eq!(report["analysis"]["binding"]["rangeSide"], "new");
    assert_eq!(report["changes"]["files"][0]["path"], "src/pay.ts");
    let unit = &report["changes"]["units"][0];
    assert_eq!(unit["kind"], "symbol");
    assert_eq!(unit["id"], "sym:interface:src/pay.ts:Payment");
    assert_eq!(unit["names"], json!(["Payment"]));
    assert_eq!(unit["side"], "new");
    assert_eq!(unit["lines"], json!([{"start":1,"end":1}]));
    assert_eq!(unit["exported"], true);
    assert_eq!(unit["behavioral"], true);
    for key in [
        "directlyAffected",
        "transitivelyAffected",
        "explicitlyUnaffected",
    ] {
        assert_eq!(report[key], json!([]));
    }
    assert_eq!(report["possiblyAffected"].as_array().unwrap().len(), 1);
    let importer = &report["possiblyAffected"][0];
    assert_eq!(importer["file"], "src/use.ts");
    assert_eq!(importer["reason"], "IMPORTS_FILE_OF_CHANGED_DECLARATION");
    assert_eq!(importer["distance"], 1);
    assert_eq!(importer["via"][0]["from"], unit["id"]);
    assert_eq!(importer["via"][0]["to"], importer["id"]);
    assert_eq!(importer["via"][0]["relation"], "imported_by");
    assert_eq!(report["analysis"]["confidence"]["level"], "low");
    assert_eq!(report["blastRadius"]["scope"], "unknown");
    assert_eq!(report["blastRadius"]["complete"], false);
    assert!(
        report["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |issue| issue["code"] == "REVERSE_REACH_NOT_MODELED" && issue["affects"] == "reach"
            )
    );
    assert!(report.get("verdict").is_none());
    let text = repo.impact(&range, 0);
    assert!(text.contains("symbol Payment"));
    assert!(text.contains("src/use.ts"));
    assert!(text.contains("[IMPORTS_FILE_OF_CHANGED_DECLARATION, d=1]"));
    assert!(!text.contains("Possibly affected (structural link only) (1)\n  none found"));
}

#[test]
fn typescript_uses_new_evidence_lines_and_collects_multiple_importers() {
    let repo = Project::new(&[
        (
            "src/terms.ts",
            "export interface Terms {\n  id: string;\n  rate: string;\n}\n",
        ),
        (
            "src/a.ts",
            "import type { Terms } from './terms';\nexport function read(t: Terms) { return t.rate; }\n",
        ),
        (
            "src/z.ts",
            "import type { Terms as Input } from './terms';\nexport function show(t: Input) { return t.id; }\n",
        ),
    ]);
    repo.write(
        "src/terms.ts",
        "export interface Terms {\n  id: string;\n  rate: number;\n  enabled: boolean;\n}\n",
    );
    repo.commit("change and extend");
    repo.index();
    let report = repo.report(&["--base", "HEAD^", "--head", "HEAD"]);
    let unit = &report["changes"]["units"][0];
    assert_eq!(unit["id"], "sym:interface:src/terms.ts:Terms");
    assert_eq!(unit["lines"], json!([{"start":3,"end":4}]));
    let files: Vec<_> = report["possiblyAffected"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["file"].as_str().unwrap())
        .collect();
    assert_eq!(files, ["src/a.ts", "src/z.ts"]);
    assert_eq!(report["blastRadius"]["possible"]["files"], 2);
}

#[test]
fn typescript_reports_the_possible_tier_limit_in_json_and_text() {
    let repo = Project::new(&[("src/pay.ts", BEFORE)]);
    for i in 0..=250 {
        repo.write(&format!("src/client{i:03}.ts"), USE);
    }
    repo.commit("add clients");
    repo.write("src/pay.ts", AFTER);
    repo.commit("add tax");
    repo.index();
    let args = ["--base", "HEAD^", "--head", "HEAD"];
    let report = repo.report(&args);
    assert_eq!(report["possiblyAffected"].as_array().unwrap().len(), 250);
    assert_eq!(report["blastRadius"]["possible"]["omitted"], 1);
    assert_eq!(report["unresolved"][0]["code"], "POSSIBLE_TIER_TRUNCATED");
    let text = repo.impact(&args, 0);
    assert!(text.contains("POSSIBLE_TIER_TRUNCATED"));
    assert!(text.contains("src/client249.ts"));
    assert!(!text.contains("src/client250.ts"));
}

#[test]
fn typescript_unrelated_modules_do_not_turn_into_targets() {
    let repo = Project::new(&[
        ("src/pay.ts", BEFORE),
        ("src/other.ts", "export function other() {return 1;}\n"),
    ]);
    repo.write("src/pay.ts", AFTER);
    repo.commit("add tax");
    repo.index();
    let report = repo.report(&["--base", "HEAD^", "--head", "HEAD"]);
    assert_eq!(report["possiblyAffected"], json!([]));
    assert_eq!(report["explicitlyUnaffected"], json!([]));
    assert!(
        report["analysis"]["limits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["code"] == "NO_NEGATIVE_EVIDENCE")
    );
}

#[test]
fn typescript_rejects_an_unrepresented_reference_from_another_file() {
    let repo = Project::new(&[
        ("src/pay.ts", BEFORE),
        (
            "src/legacy.ts",
            "/// <reference path=\"./pay.ts\" />\nexport const legacy = 1;\n",
        ),
    ]);
    repo.write("src/pay.ts", AFTER);
    repo.commit("add tax");
    repo.index();
    repo.impact(&["--base", "HEAD^", "--json"], 2);
}

#[test]
fn typescript_rejects_module_augmentation_without_an_import_edge() {
    let repo = Project::new(&[
        ("src/pay.ts", BEFORE),
        (
            "src/augment.ts",
            "export const sentinel = 1;\ndeclare module './pay' { interface Payment { id?: string } }\n",
        ),
    ]);
    repo.write("src/pay.ts", AFTER);
    repo.commit("add tax");
    repo.index();
    repo.impact(&["--base", "HEAD^", "--json"], 2);
}

#[test]
fn typescript_rejects_separator_only_edits_to_a_type_alias() {
    let repo = Project::new(&[
        ("src/amount.ts", "export type Amount = number;\n"),
        (
            "src/use.ts",
            "import type { Amount } from './amount';\nexport function fee(n: Amount) {return n;}\n",
        ),
    ]);
    repo.write("src/amount.ts", "export type Amount = number\n");
    repo.commit("drop the semicolon");
    repo.index();
    repo.impact(&["--base", "HEAD^", "--json"], 2);
}

#[test]
fn typescript_rejects_separator_only_edits_to_interface_members() {
    let repo = Project::new(&[("src/pay.ts", BEFORE), ("src/use.ts", USE)]);
    for next in [
        "export interface Payment { amount: number; }\n",
        "export interface Payment { amount: number, }\n",
    ] {
        repo.write("src/pay.ts", next);
        repo.commit("change a member separator");
        repo.index();
        repo.impact(&["--base", "HEAD^", "--json"], 2);
    }
}

#[test]
fn typescript_keeps_a_real_type_change_alongside_a_separator_edit() {
    let repo = Project::new(&[
        (
            "src/pay.ts",
            "export interface Payment {\n amount: number\n id: string\n tax: number\n}\n",
        ),
        ("src/use.ts", USE),
    ]);
    repo.write(
        "src/pay.ts",
        "export interface Payment {\n amount: number;\n id: string\n tax: string\n}\n",
    );
    repo.commit("change tax and add a separator elsewhere");
    repo.index();
    let report = repo.report(&["--base", "HEAD^", "--head", "HEAD"]);
    assert_eq!(report["changes"]["files"][0]["hunks"], 2);
    assert_eq!(report["changes"]["units"][0]["behavioral"], true);
    assert_eq!(report["possiblyAffected"][0]["file"], "src/use.ts");
    assert_eq!(report["blastRadius"]["complete"], false);
}

#[test]
fn typescript_rejects_unproven_dependencies_even_with_multiple_known_importers() {
    for extra in [
        "const load = require;\nexport function read() { return load('./pay'); }\n",
        "import type { Missing } from './missing';\nexport type Local = Missing;\n",
    ] {
        let repo = Project::new(&[
            ("src/pay.ts", BEFORE),
            ("src/billing.ts", USE),
            ("src/bookings.ts", USE),
            ("src/extra.ts", extra),
        ]);
        repo.write("src/pay.ts", AFTER);
        repo.commit("add tax");
        repo.index();
        repo.impact(&["--base", "HEAD^", "--json"], 2);
    }
}

#[test]
fn typescript_refuses_a_preimage_over_the_blob_budget() {
    let large = format!(
        "export interface Payment {{ amount: number{} }}\n",
        " ".repeat(1024 * 1024)
    );
    let repo = Project::new(&[("src/pay.ts", &large), ("src/use.ts", USE)]);
    repo.write("src/pay.ts", AFTER);
    repo.commit("shrink a type");
    repo.index();
    repo.impact(&["--base", "HEAD^", "--json"], 2);
}

#[test]
fn typescript_resolves_literal_paths_and_equivalent_git_refs() {
    let name = "src/terms[public].ts";
    let repo = Project::new(&[
        (name, BEFORE),
        (
            "src/display fees.ts",
            &USE.replace("./pay", "./terms[public]"),
        ),
    ]);
    repo.git(&["tag", "old-terms"]);
    repo.write(name, AFTER);
    repo.commit("add tax");
    repo.index();
    let by_name = repo.report(&["--base", "old-terms", "--head", "HEAD"]);
    assert_eq!(by_name["changes"]["files"][0]["path"], name);
    assert_eq!(
        by_name["possiblyAffected"][0]["file"],
        "src/display fees.ts"
    );
    let oid = repo.git(&["rev-parse", "HEAD"]);
    let base = repo.git(&["rev-parse", "HEAD^"]);
    let text = repo.impact(
        &[
            "--root",
            repo.root.to_str().unwrap(),
            "--base",
            &base,
            "--head",
            &oid,
            "--json",
        ],
        0,
    );
    let mut by_id: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(by_id["subject"]["base"], base);
    assert_eq!(by_id["subject"]["head"], oid);
    by_id["subject"]["base"] = json!("old-terms");
    by_id["subject"]["head"] = json!("HEAD");
    assert_eq!(by_name, by_id);
}

#[test]
fn typescript_binds_a_modified_path_with_spaces_to_the_literal_git_diff() {
    use sha2::{Digest, Sha256};

    // Git terminates this filename with a tab, which the TypeScript
    // reference reader rejects. Check the original bytes directly.
    let name = "src/terms [public].ts";
    let repo = Project::new(&[
        (name, BEFORE),
        ("src/use.ts", &USE.replace("./pay", "./terms [public]")),
    ]);
    repo.write(name, AFTER);
    repo.commit("add tax");
    repo.index();
    let diff = repo
        .command("git")
        .args(["diff", "--unified=0", "HEAD^", "HEAD", "--"])
        .output()
        .unwrap();
    assert!(diff.status.success());
    let text = repo.impact(&["--base", "HEAD^", "--head", "HEAD", "--json"], 0);
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        report["subject"]["diffDigest"],
        format!("sha256:{:x}", Sha256::digest(&diff.stdout))
    );
    assert_eq!(report["changes"]["files"][0]["path"], name);
    assert_eq!(report["changes"]["units"][0]["file"], name);
    assert_eq!(report["possiblyAffected"][0]["file"], "src/use.ts");
    assert_eq!(report["blastRadius"]["complete"], false);
}

#[test]
fn typescript_refuses_a_dirty_index_and_a_range_ending_elsewhere() {
    let repo = Project::payment();
    repo.impact(&["--base", "HEAD^", "--head", "HEAD^", "--json"], 2);
    repo.write("src/pay.ts", BEFORE);
    repo.impact(&["--base", "HEAD^", "--json"], 2);
    assert_eq!(repo.ok(&["index", "--json"])["indexed"], true);
    assert_eq!(repo.ok(&["status", "--json"])["verdict"], "DIRTY_KNOWN");
    repo.impact(&["--base", "HEAD^", "--json"], 2);
}

#[test]
fn typescript_rechecks_a_restored_file_without_refreshing_the_git_index() {
    let repo = Project::payment();
    repo.git(&["config", "core.autocrlf", "true"]);
    repo.git(&["config", "core.safecrlf", "warn"]);
    let range = ["--base", "HEAD^", "--head", "HEAD", "--json"];
    let original = repo.impact(&range, 0);
    repo.write("src/pay.ts", BEFORE);
    repo.impact(&range, 2);
    let index = fs::read(repo.root.join(".git/index")).unwrap();
    repo.write("src/pay.ts", AFTER);
    assert_eq!(repo.impact(&range, 0), original);
    assert_eq!(fs::read(repo.root.join(".git/index")).unwrap(), index);
    repo.write("src/pay.ts", BEFORE);
    repo.git(&["add", "src/pay.ts"]);
    repo.write("src/pay.ts", AFTER);
    repo.impact(&range, 2);
}

#[test]
fn typescript_rejects_reexports_and_unresolved_loads_outside_the_import_graph() {
    for extra in [
        "export * from './pay';\n",
        "export function load() { return import('./pay'); }\n",
        "export function load(m: string) { return import(m); }\n",
    ] {
        let repo = Project::new(&[
            ("src/pay.ts", BEFORE),
            ("src/use.ts", USE),
            ("src/extra.ts", extra),
        ]);
        repo.write("src/pay.ts", AFTER);
        repo.commit("add tax");
        repo.index();
        repo.impact(&["--base", "HEAD^", "--json"], 2);
    }
}

#[test]
fn typescript_does_not_bind_an_ignored_importer_to_the_commit() {
    let repo = Project::payment();
    repo.write(".git/info/exclude", "src/ignored.ts\n");
    repo.write("src/ignored.ts", USE);
    assert!(repo.git(&["status", "--porcelain"]).is_empty());
    repo.index();
    repo.impact(&["--base", "HEAD^", "--json"], 2);
}

#[test]
fn typescript_allows_pure_insertions_in_semicolon_free_records() {
    let repo = Project::new(&[
        (
            "src/pay.ts",
            "export interface Payment {\n amount: number\n currency: string\n}\n",
        ),
        ("src/use.ts", USE),
    ]);
    repo.write(
        "src/pay.ts",
        "export interface Payment {\n amount: number\n tax: number\n currency: string\n}\n",
    );
    repo.commit("add a field");
    repo.index();
    let report = repo.report(&["--base", "HEAD^", "--head", "HEAD"]);
    assert_eq!(
        report["changes"]["units"][0]["lines"],
        json!([{"start":3,"end":3}])
    );
}

#[test]
fn typescript_alias_keeps_a_type_only_test_import_in_the_possible_tier() {
    let repo = Project::new(&[
        ("src/from.ts", "export type Amount = string;\n"),
        (
            "src/use.test.ts",
            "import type { Amount } from './from';\nexport function ok(t: Amount) {return t;}\n",
        ),
        (
            "src/use.ts",
            "import { Amount } from './from';\nexport function total(t: Amount) {return t;}\n",
        ),
    ]);
    repo.write("src/from.ts", "export type Amount = number;\n");
    repo.commit("change type");
    repo.index();
    let report = repo.report(&["--base", "HEAD^", "--head", "HEAD"]);
    assert_eq!(report["changes"]["units"][0]["declarationKind"], "type");
    assert_eq!(report["directlyAffected"], json!([]));
    assert_eq!(report["possiblyAffected"][1]["kind"], "test");
    assert_eq!(report["possiblyAffected"][1]["file"], "src/use.test.ts");
}

#[test]
fn typescript_does_not_guess_at_trivia_or_a_replaced_declaration() {
    let repo = Project::new(&[("src/pay.ts", BEFORE), ("src/use.ts", USE)]);
    for replacement in [
        "export interface Payment { amount: number } // comment\n",
        "export interface Payment { amount: string }\nexport const tax = 1;\n",
        "export interface Receipt { amount: string }\n",
    ] {
        repo.write("src/pay.ts", replacement);
        repo.commit("unsupported edit");
        repo.index();
        repo.impact(&["--base", "HEAD^", "--json"], 2);
    }
}
