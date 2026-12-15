//! Exercise the real planned producer locally, then use an explicitly
//! synthetic OS matrix to test the downstream command without CI access.
use super::{Repo, git};
use semctx_gates::digest;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const HOSTS: [(&str, &str, &str); 2] = [
    ("ubuntu-latest", "linux", "x86_64"),
    ("windows-latest", "windows", "x86_64"),
];
const ORACLES: [&str; 2] = ["q-extraction", "sem-c"];
const PLAN: &str = "target/test-plan.json";
const REPORTS: &str = "target/oracle-reports";

fn commit(r: &Repo) {
    r.track();
    git(
        &r.root,
        &[
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "user.name=Fixture",
            "commit",
            "-qm",
            "fixture",
        ],
    );
}

fn cli(r: &Repo, operation: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_semctx-gates"));
    cmd.current_dir(&r.root)
        .arg(operation)
        .env_remove("SEMCTX_PROCESS_HELPER")
        .env("CARGO_TARGET_DIR", r.trial_target())
        .env("CARGO_NET_OFFLINE", "true")
        .env("GITHUB_REPOSITORY", "fixture/semctx")
        .env("GITHUB_RUN_ID", "100001")
        .env("GITHUB_RUN_ATTEMPT", "1")
        .env_remove("SEMCTX_ORACLE_RUNNER");
    if operation != "verify-release-group" {
        cmd.arg("--root").arg(&r.root);
    }
    cmd
}
fn green(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
fn refused(output: Output) -> Value {
    assert_eq!(
        output.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(output.stdout.is_empty());
    let last = String::from_utf8_lossy(&output.stderr);
    let error: Value = serde_json::from_str(last.lines().last().unwrap()).unwrap();
    assert_eq!(error["status"], "refused");
    error
}
fn fixture() -> Repo {
    let r = Repo::new();
    commit(&r);
    for name in ORACLES {
        let package = format!("t00-ts7-oracle-{name}");
        r.crate_at(&format!("tools/{package}"), &package, true, true);
    }
    commit(&r);
    write_plan(&r);
    r
}
fn write_plan(r: &Repo) {
    let status = cli(r, "ci-plan")
        .args(["--base", "HEAD^", "--head", "HEAD", "--output", PLAN])
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
}
fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
fn write(path: &Path, v: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec(v).unwrap()).unwrap();
}
fn producer(r: &Repo, name: &str, runner: &str) -> Command {
    let mut cmd = cli(r, "rust-oracle-test");
    cmd.env("SEMCTX_ORACLE_RUNNER", runner).args([
        "--plan",
        PLAN,
        "--manifest-path",
        &format!("tools/t00-ts7-oracle-{name}/Cargo.toml"),
    ]);
    cmd
}
fn check(r: &Repo) -> Command {
    let mut cmd = cli(r, "verify-oracle-receipts");
    cmd.args(["--plan", PLAN, "--reports", REPORTS]);
    cmd
}
fn path(r: &Repo, host: &str, name: &str) -> PathBuf {
    r.root
        .join(REPORTS)
        .join(format!("ts7-oracle-tests-{host}/ts7-oracle-{name}.json"))
}
fn local_runner() -> Option<&'static str> {
    HOSTS
        .iter()
        .find(|(_, os, arch)| (*os, *arch) == (std::env::consts::OS, std::env::consts::ARCH))
        .map(|h| h.0)
}
fn report(r: &Repo, name: &str) -> Value {
    let plan = read(&r.root.join(PLAN));
    let Some(runner) = local_runner() else {
        // Non-matrix developer architectures must not claim a CI host.
        refused(producer(r, name, HOSTS[0].0).output().unwrap());
        let report = green(r.run_oracle(&format!("tools/t00-ts7-oracle-{name}")));
        return json!({"schema":1,"plan_id":plan["plan_id"],"subject":plan["subject"],"repository":"fixture/semctx","run":"100001","attempt":"1","result":report});
    };
    let envelope = green(producer(r, name, runner).output().unwrap());
    assert_eq!(envelope["plan_id"], plan["plan_id"]);
    assert_eq!(envelope["subject"], plan["subject"]);
    assert_eq!(envelope["runner"], runner);
    assert_eq!(envelope["host_os"], std::env::consts::OS);
    assert_eq!(envelope["host_arch"], std::env::consts::ARCH);
    assert_eq!(envelope["result"]["status"], "passed");
    envelope
}
fn matrix_for(hosts: &[(&str, &str, &str)]) -> Repo {
    let r = fixture();
    for name in ORACLES {
        let mut envelope = report(&r, name);
        for &(host, os, arch) in hosts {
            envelope["runner"] = json!(host);
            envelope["host_os"] = json!(os);
            envelope["host_arch"] = json!(arch);
            write(&path(&r, host, name), &envelope);
        }
    }
    r
}
fn matrix() -> Repo {
    let r = matrix_for(&HOSTS);
    valid(&r);
    r
}
fn valid(r: &Repo) {
    let v = green(check(r).output().unwrap());
    assert_eq!(
        v,
        json!({"status":"passed","plan":read(&r.root.join(PLAN))["plan_id"],"runs":4})
    );
}

#[test]
fn product_release_still_requires_a_real_product_suite() {
    let r = fixture();
    let release = || {
        let head = read(&r.root.join(PLAN))["subject"]["head"]
            .as_str()
            .unwrap()
            .to_owned();
        cli(&r, "verify-release-group")
            .args([
                "--group",
                "rust-product",
                "--index",
                "5",
                "--total",
                "6",
                "--receipt",
                "target/group.json",
            ])
            .env("GITHUB_SHA", head)
            .output()
            .unwrap()
    };
    assert_eq!(green(r.run())["status"], "no_product");
    let empty = release();
    assert!(!empty.status.success());
    assert!(
        String::from_utf8_lossy(&empty.stderr)
            .contains("release requires executed native product tests")
    );
    assert!(!r.root.join("target/group.json").exists());
    r.crate_at("rust/product", "real_product", true, true);
    commit(&r);
    write_plan(&r);
    let product = green(r.run());
    assert_eq!(product["manifests"], json!(["rust/product/Cargo.toml"]));
    assert_eq!(product["runs"].as_array().unwrap().len(), 1);
    let good = release();
    assert!(
        good.status.success(),
        "{}",
        String::from_utf8_lossy(&good.stderr)
    );
    let receipt = read(&r.root.join("target/group.json"));
    assert_eq!(receipt["status"], "passed");
    assert_eq!(receipt["group"], "rust-product");
    assert_eq!(receipt["sha"], read(&r.root.join(PLAN))["subject"]["head"]);
}

#[test]
fn producer_rejects_bad_context_and_ignored_tests() {
    let r = fixture();
    let runner = local_runner().unwrap_or(HOSTS[0].0);
    let name = ORACLES[0];
    refused(producer(&r, name, "invalid-runner").output().unwrap());
    refused(
        producer(&r, name, runner)
            .env_remove("GITHUB_RUN_ID")
            .output()
            .unwrap(),
    );
    refused(
        producer(&r, name, runner)
            .env_remove("SEMCTX_ORACLE_RUNNER")
            .output()
            .unwrap(),
    );
    let plan = r.root.join(PLAN);
    let mut changed = read(&plan);
    changed["subject"]["tree"] = json!("stale");
    write(&plan, &changed);
    refused(producer(&r, name, runner).output().unwrap());
    let directory = format!("tools/t00-ts7-oracle-{name}");
    r.write(
        &format!("{directory}/src/lib.rs"),
        "#[test] fn first() {} #[test] #[ignore] fn second() {}",
    );
    r.track();
    let out = r.run_oracle(&directory);
    assert_eq!(out.status.code(), Some(1));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["status"], "failed");
    assert!(
        value["runs"][0]["outcome"]["stdout"]
            .as_str()
            .unwrap()
            .contains("1 ignored")
    );
    if let Some(runner) = local_runner() {
        commit(&r);
        write_plan(&r);
        let planned = producer(&r, name, runner).output().unwrap();
        assert_eq!(planned.status.code(), Some(1), "{planned:?}");
        let envelope: Value = serde_json::from_slice(&planned.stdout).unwrap();
        assert_eq!(envelope["plan_id"], read(&r.root.join(PLAN))["plan_id"]);
        assert_eq!(envelope["runner"], runner);
        assert_eq!(envelope["result"]["status"], value["status"]);
        assert_eq!(envelope["result"]["message"], value["message"]);
    }
}

#[test]
fn library_oracle_requires_a_complete_execution_even_when_cargo_succeeds() {
    let r = Repo::new();
    let package = "t00-ts7-oracle-q-extraction";
    let directory = format!("tools/{package}");
    let manifest = format!("{directory}/Cargo.toml");
    let run = || {
        green(
            Command::new(env!("CARGO_BIN_EXE_semctx-gates-fixture"))
                .current_dir(&r.root)
                .env("CARGO_TARGET_DIR", r.trial_target())
                .env("CARGO_NET_OFFLINE", "true")
                .args(["oracle-api", &manifest])
                .output()
                .unwrap(),
        )
    };
    r.crate_at(&directory, package, true, true);
    r.track();
    let complete = run();
    assert_eq!(complete["status"], "passed");
    assert!(
        complete["runs"][0]["outcome"]["stdout"]
            .as_str()
            .unwrap()
            .contains("1 passed; 0 failed; 0 ignored")
    );
    let source = format!("{directory}/src/lib.rs");
    for (body, summary) in [
        ("pub fn compiled_only() {}", "0 passed; 0 failed; 0 ignored"),
        (
            "#[test] fn first() {} #[test] #[ignore] fn second() {}",
            "1 passed; 0 failed; 1 ignored",
        ),
    ] {
        r.write(&source, body);
        r.track();
        let report = run();
        let outcome = &report["runs"][0]["outcome"];
        assert_eq!(outcome["exit_code"], 0);
        assert!(outcome["stdout"].as_str().unwrap().contains(summary));
        assert_eq!(report["status"], "failed", "{summary}");
    }
}

#[test]
fn previous_three_host_oracle_matrix_is_refused() {
    let r = matrix_for(&[HOSTS[0], HOSTS[1], ("macos-15", "macos", "aarch64")]);
    refused(check(&r).output().unwrap());
}

#[test]
fn exact_inventory_and_plan_are_mandatory() {
    let r = matrix();
    for (host, _, _) in HOSTS {
        let host_dir = r
            .root
            .join(REPORTS)
            .join(format!("ts7-oracle-tests-{host}"));
        let held_dir = r.root.join("target/hold");
        fs::rename(&host_dir, &held_dir).unwrap();
        refused(check(&r).output().unwrap());
        fs::rename(held_dir, host_dir).unwrap();
        for name in ORACLES {
            let file = path(&r, host, name);
            let held = r.root.join("target/held.json");
            fs::rename(&file, &held).unwrap();
            refused(check(&r).output().unwrap());
            let other = if host == HOSTS[0].0 {
                HOSTS[1].0
            } else {
                HOSTS[0].0
            };
            fs::copy(path(&r, other, name), &file).unwrap();
            refused(check(&r).output().unwrap());
            fs::remove_file(&file).unwrap();
            fs::rename(held, &file).unwrap();
        }
    }
    let file = path(&r, HOSTS[0].0, ORACLES[0]);
    let dir = file.parent().unwrap();
    let extra = dir.parent().unwrap().join("foreign");
    fs::create_dir(&extra).unwrap();
    refused(check(&r).output().unwrap());
    fs::remove_dir(extra).unwrap();
    let foreign = dir.join("extra.json");
    fs::write(&foreign, "{}").unwrap();
    refused(check(&r).output().unwrap());
    fs::remove_file(foreign).unwrap();
    let other = path(&r, HOSTS[0].0, ORACLES[1]);
    let (a, b) = (fs::read(&file).unwrap(), fs::read(&other).unwrap());
    fs::write(&file, &b).unwrap();
    fs::write(&other, &a).unwrap();
    refused(check(&r).output().unwrap());
    fs::write(&file, &a).unwrap();
    fs::write(&other, &b).unwrap();
    let plan = r.root.join(PLAN);
    let original = read(&plan);
    let mut changed = original.clone();
    changed["plan_id"] = json!("another-plan");
    write(&plan, &changed);
    refused(check(&r).output().unwrap());
    write(&plan, &original);
    refused(check(&r).env("GITHUB_RUN_ATTEMPT", "2").output().unwrap());
    refused(check(&r).env_remove("GITHUB_REPOSITORY").output().unwrap());
    valid(&r);
}

#[cfg(unix)]
#[test]
fn linked_files_and_host_directories_are_refused() {
    use std::os::unix::fs::symlink;
    let r = matrix();
    let file = path(&r, HOSTS[0].0, ORACLES[0]);
    for target in [
        file.as_path(),
        file.parent().unwrap(),
        r.root.join(REPORTS).as_path(),
    ] {
        let held = r.root.join("target/held");
        fs::rename(target, &held).unwrap();
        symlink(&held, target).unwrap();
        refused(check(&r).output().unwrap());
        fs::remove_file(target).unwrap();
        fs::rename(held, target).unwrap();
    }
    valid(&r);
}

#[cfg(windows)]
#[test]
fn junctions_cannot_substitute_for_host_or_report_directories() {
    let r = matrix();
    let file = path(&r, HOSTS[1].0, ORACLES[0]);
    let bytes = fs::read(&file).unwrap();
    for directory in [file.parent().unwrap(), r.root.join(REPORTS).as_path()] {
        let held = r.root.join("target/held");
        fs::rename(directory, &held).unwrap();
        let made = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(directory.to_str().unwrap().replace('/', "\\"))
            .arg(held.to_str().unwrap().replace('/', "\\"))
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        assert_eq!(fs::read(&file).unwrap(), bytes);
        let observed = check(&r).output().unwrap();
        fs::remove_dir(directory).unwrap();
        fs::rename(&held, directory).unwrap();
        assert_eq!(refused(observed)["error"], "unexpected reparse point");
    }
    valid(&r);
}

#[test]
fn binding_and_action_mutations_are_refused() {
    let r = matrix();
    let file = path(&r, HOSTS[0].0, ORACLES[0]);
    let value = read(&file);
    for (key, wrong) in [
        ("/subject/head", json!("foreign")),
        ("/subject/tree", json!("foreign")),
        ("/subject/policy_hash", json!("foreign")),
        ("/plan_id", json!("foreign")),
        ("/repository", json!("foreign/repository")),
        ("/run", json!("2")),
        ("/attempt", json!("2")),
        ("/runner", json!("windows-latest")),
        ("/host_os", json!("windows")),
        ("/host_arch", json!("aarch64")),
        ("/schema", json!(2)),
        ("/result/schema", json!(2)),
        ("/result/status", json!("failed")),
        ("/result/manifests/0", json!("tools/other/Cargo.toml")),
        ("/result/discovery", json!([])),
        ("/result/discovery/0/action/argv/1", json!("check")),
        ("/result/discovery/0/outcome/stderr_hash", json!("wrong")),
        ("/result/runs", json!([])),
        (
            "/result/runs",
            json!([value["result"]["runs"][0], value["result"]["runs"][0]]),
        ),
        ("/result/runs/0/action/argv/3", json!("other-package")),
        ("/result/runs/0/action/argv/4", json!("--offline")),
        (
            "/result/runs/0/action/argv/6",
            json!("tools/other/Cargo.toml"),
        ),
        ("/result/runs/0/action/timeout_ms", json!(1)),
        ("/result/runs/0/action/output_cap", json!(10)),
        ("/result/runs/0/outcome/stdout_hash", json!("wrong")),
        ("/result/runs/0/outcome/stderr_hash", json!("wrong")),
        ("/result/runs/0/outcome/stdout_bytes", json!(0)),
        ("/result/runs/0/outcome/stderr_bytes", json!(1)),
        ("/result/runs/0/outcome/duration_ms", json!(2_700_001)),
        ("/result/runs/0/outcome/exit_code", json!(17)),
        ("/result/runs/0/outcome/kind", json!("output_limit")),
    ] {
        let mut changed = value.clone();
        let field = changed.pointer_mut(key).unwrap();
        assert_ne!(*field, wrong);
        *field = wrong;
        write(&file, &changed);
        refused(check(&r).output().unwrap());
    }
    let mut foreign = value.clone();
    foreign["extra"] = json!(true);
    write(&file, &foreign);
    refused(check(&r).output().unwrap());
    fs::write(&file, format!("{{\"schema\":1,{}", &value.to_string()[1..])).unwrap();
    refused(check(&r).output().unwrap());
    write(&file, &value);
    valid(&r);
}

fn replace_stream(o: &mut Value, key: &str, text: &str) {
    o[key] = json!(text);
    o[format!("{key}_hash")] = json!(digest(text));
    o[format!("{key}_bytes")] = json!(text.len());
}

#[test]
fn recomputed_trace_hashes_cannot_rescue_incomplete_oracles() {
    let r = matrix();
    let file = path(&r, HOSTS[1].0, ORACLES[1]);
    let original = read(&file);
    let mut changed = original.clone();
    let discovery = &mut changed["result"]["discovery"][0]["outcome"];
    let mut metadata: Value = serde_json::from_str(discovery["stdout"].as_str().unwrap()).unwrap();
    metadata["packages"][0]["name"] = json!("other");
    replace_stream(discovery, "stdout", &metadata.to_string());
    write(&file, &changed);
    refused(check(&r).output().unwrap());
    let zero = "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
    let ok = "running 1 test\ntest sample ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.09s\n";
    for invalid in [
        zero.to_owned(),
        String::new(),
        ok.replace("0 ignored", "1 ignored"),
        ok.replace("0 measured", "1 measured"),
        ok.replace("0 filtered out", "1 filtered out"),
        ok.replace("0 failed", "1 failed"),
        ok.replace("0.09s", ""),
        ok.replace("0.09s", "0.09s garbage"),
        ok.replace("1 passed", "2 passed"),
        ok.replace("running 1", "running 2"),
        ok.replace("test sample ... ok\n", ""),
        format!(
            "{ok}\n{zero}test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n"
        ),
        format!("{ok}\nrunning 1 test\n"),
    ] {
        let mut value = original.clone();
        let out = &mut value["result"]["runs"][0]["outcome"];
        replace_stream(out, "stdout", &invalid);
        replace_stream(out, "stderr", ok);
        write(&file, &value);
        refused(check(&r).output().unwrap());
    }
    let mut value = original;
    let out = &mut value["result"]["runs"][0]["outcome"];
    replace_stream(out, "stdout", &format!("{zero}{ok}").replace('\n', "\r\n"));
    replace_stream(out, "stderr", "Compiling bibliothèque\r\n");
    write(&file, &value);
    valid(&r);
}
