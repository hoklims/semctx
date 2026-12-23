#![cfg(all(feature = "native-only", any(unix, windows)))]

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const PROPOSAL: &str = "inputs/proposal.json";
const REQUEST: &[&str] = &["--proposal", PROPOSAL, "--format", "json"];
const CONFIG: &str = ".semctx/config.json";

fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn inventory(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut result = BTreeMap::new();
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let kind = path.symlink_metadata().unwrap().file_type();
            if kind.is_dir() {
                dirs.push(path.clone());
            }
            result.insert(
                path.strip_prefix(root).unwrap().to_owned(),
                kind.is_file().then(|| fs::read(path).unwrap()),
            );
        }
    }
    result
}

fn fixture() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for dir in [".semctx/semantic/nested", "inputs", "src"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    fs::write(
        root.join(CONFIG),
        json!({
            "version":1,"include":[],"exclude":[],"docsDirs":[],"migrationsDirs":[],
            "testGlobs":[], "semanticProvider":"none","blockingRules":[],"teamPolicy":true
        })
        .to_string(),
    )
    .unwrap();
    fs::write(root.join("service.sql"), "CREATE TABLE service (id INT);\n").unwrap();
    fs::write(root.join("src/extra.sql"), "SELECT 1;\n").unwrap();
    fs::write(root.join(".semctx/semantic/nested/rule.sem"), "rule\n").unwrap();
    fs::write(root.join(".semctx/verification-state.json"), b"{}\n").unwrap();
    fs::write(root.join(".semctx/semctx.db"), b"not an index").unwrap();
    temp
}

fn proposed(pattern: &str) -> Value {
    // Canonical key order also pins the expected disk bytes independently of the input order.
    json!({
        "blockingRules":[],"docsDirs":[],"exclude":[],"include":[pattern],"languages":{"sql":"on"},
        "migrationsDirs":[],"selectionMode":"globs-v1","semanticProvider":"none","teamPolicy":true,
        "testGlobs":[],"version":2
    })
}

fn call(root: &Path, args: &[&str], code: i32) -> Value {
    let before = inventory(root);
    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(root)
        .env("NO_COLOR", "1")
        .env("PATH", "")
        .args(["migrate", "config"])
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        inventory(root),
        before,
        "migrate config wrote to the repository"
    );
    assert_eq!(output.status.code(), Some(code), "{args:?} {output:?}");
    if code == 2 {
        assert!(
            output.stdout.is_empty() && !output.stderr.is_empty(),
            "{output:?}"
        );
        return Value::Null;
    }
    assert!(output.stderr.is_empty(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["kind"], "config_migration_report",
        "expected a proposal-bound migration report"
    );
    assert_eq!(report["schemaVersion"], 1);
    assert_eq!(report["operation"], "plan");
    assert_eq!(report["runId"], Value::Null);
    assert_eq!(report["requiredActions"], json!([]));
    let canonical = semctx_index_publication::canonical_repository_path(root).unwrap();
    assert_eq!(
        report["repositoryRoot"],
        canonical.to_str().unwrap().replace('\\', "/")
    );
    report
}

#[test]
fn config_plan_binds_the_actual_proposal_and_preserves_every_input() {
    let fixture = fixture();
    let root = fixture.path();
    let mut digests = std::collections::BTreeSet::new();
    for pattern in ["*.sql", "service.sql"] {
        let next = proposed(pattern);
        fs::write(root.join(PROPOSAL), next.to_string()).unwrap();
        let report = call(root, REQUEST, 0);
        assert_eq!(report["status"], "PLANNED");
        assert_eq!(report["reasons"], json!([]));
        assert_eq!(report["abandonedPreparations"], json!([]));
        let plan = &report["plan"];
        assert_eq!(
            plan["currentConfigDigest"],
            digest(fs::read(root.join(CONFIG)).unwrap())
        );
        assert_eq!(
            plan["proposedConfigDigest"],
            digest(serde_json::to_string_pretty(&next).unwrap() + "\n")
        );
        assert_eq!(
            plan["selectionDiff"],
            json!({"added":[],"removed":["src/extra.sql"],"unchanged":["service.sql"]})
        );
        assert_eq!(
            plan["authoredInventory"],
            json!([{"relPath":".semctx/semantic/nested/rule.sem","status":"present","digest":digest("rule\n")}])
        );
        assert_eq!(
            plan["verificationState"],
            json!({"present":true,"digest":digest("{}\n")})
        );
        assert_eq!(
            plan["legacyDiscovery"]["candidates"][2]["selectionDecision"],
            "selected"
        );
        assert_eq!(
            plan["proposedDiscovery"]["candidates"][2]["reason"],
            "INCLUDE_MISS"
        );
        let mut payload = plan.clone();
        payload["repositoryRoot"] = report["repositoryRoot"].clone();
        payload["targetConfigPath"] = json!(CONFIG);
        assert_eq!(
            report["planDigest"],
            semctx_canonical::digest_canonical(&payload).unwrap()
        );
        assert!(digests.insert(report["planDigest"].as_str().unwrap().to_owned()));
        let mut explicit = REQUEST.to_vec();
        explicit.extend(["--dry-run", "--root", root.to_str().unwrap()]);
        assert_eq!(call(root, &explicit, 0), report);
    }
}

fn refused(root: &Path, path: &str, reason: &str) {
    let report = call(root, &["--proposal", path, "--format", "json"], 1);
    assert_eq!(report["status"], "REFUSED");
    assert_eq!(report["reasons"], json!([reason]));
    assert_eq!(report["planDigest"], Value::Null);
    assert_eq!(report["plan"], Value::Null);
}

#[test]
fn config_plan_refuses_missing_invalid_and_policy_changing_proposals() {
    let temp = fixture();
    let root = temp.path();
    for path in [
        PROPOSAL,
        "../outside.json",
        CONFIG,
        ".semctx/config-migrations/p.json",
    ] {
        refused(root, path, "INVALID_INPUT");
    }
    fs::write(root.join(PROPOSAL), "{").unwrap();
    refused(root, PROPOSAL, "INVALID_INPUT");
    let mut next = proposed("service.sql");
    next["teamPolicy"] = json!(false);
    fs::write(root.join(PROPOSAL), next.to_string()).unwrap();
    refused(root, PROPOSAL, "POLICY_CHANGE_REJECTED");
}

#[test]
fn config_plan_never_falls_back_to_an_inferred_upgrade() {
    let temp = fixture();
    let root = temp.path();
    fs::write(root.join(PROPOSAL), proposed("*.sql").to_string()).unwrap();
    for extra in [
        &["--apply"][..],
        &["--apply=false"],
        &["--restore", "invalid"],
        &["--plan", "sha256:invalid"],
        &["--apply", "--plan", "sha256:invalid"],
        &["--proposal", PROPOSAL],
        &["--dry-run=true"],
        &["--unknown"],
    ] {
        let mut args = REQUEST.to_vec();
        args.extend_from_slice(extra);
        call(root, &args, 2);
    }
    for args in [
        &["--proposal", PROPOSAL, "--format", "text"][..],
        &["--restore", "invalid"],
        &["--format", "json"],
        &["--proposal", PROPOSAL, "--json"],
    ] {
        call(root, args, 2);
    }
    let mut unsupported = proposed("*.sql");
    unsupported["languages"]["typescript"] = json!("on");
    fs::write(root.join(PROPOSAL), unsupported.to_string()).unwrap();
    call(root, REQUEST, 2);
    fs::write(root.join(PROPOSAL), vec![b' '; 1024 * 1024 + 1]).unwrap();
    call(root, REQUEST, 2);
}

#[test]
fn config_plan_refuses_a_linked_proposal_parent() {
    let temp = fixture();
    let root = temp.path();
    let outside = tempfile::tempdir().unwrap();
    let bytes = proposed("*.sql").to_string();
    fs::write(outside.path().join("proposal.json"), &bytes).unwrap();
    let link = root.join(".semctx").join("incoming");
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), &link).unwrap();
    #[cfg(windows)]
    {
        let output = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&link)
            .arg(outside.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    refused(root, ".semctx/incoming/proposal.json", "INVALID_INPUT");
    assert_eq!(
        fs::read_to_string(outside.path().join("proposal.json")).unwrap(),
        bytes
    );
}

#[cfg(windows)]
#[test]
fn config_plan_rejects_windows_aliases_and_accepts_literal_backslashes() {
    let temp = fixture();
    let root = temp.path();
    fs::write(root.join(PROPOSAL), proposed("*.sql").to_string()).unwrap();
    let reserved = root.join(".semctx/config-migrations");
    fs::create_dir(&reserved).unwrap();
    fs::copy(root.join(PROPOSAL), reserved.join("p.json")).unwrap();
    for path in [
        r".SEMCTX\Config-Migrations\p.json",
        r"\inputs\proposal.json",
        "inputs/proposal.json.",
        "inputs/proposal.json:extra",
    ] {
        refused(root, path, "INVALID_INPUT");
    }
    let expected = call(root, REQUEST, 0);
    assert_eq!(
        call(
            root,
            &["--proposal", r"inputs\proposal.json", "--format", "json"],
            0
        ),
        expected
    );
    fs::hard_link(root.join(PROPOSAL), root.join(".semctx/linked.json")).unwrap();
    refused(root, PROPOSAL, "INVALID_INPUT");
}
