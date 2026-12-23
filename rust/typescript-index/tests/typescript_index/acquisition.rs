use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

fn configuration() -> Value {
    json!({
        "version": 1,
        "include": ["src/**/*.ts"],
        "exclude": ["node_modules", "dist", ".semctx", ".git", "coverage"],
        "docsDirs": ["docs"],
        "migrationsDirs": ["migrations"],
        "testGlobs": ["**/*.test.ts", "**/*.spec.ts", "test/**/*.ts"],
        "semanticProvider": "none",
        "blockingRules": [],
    })
}

fn fixture() -> TempDir {
    let root = tempfile::tempdir().expect("temporary repository");
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(root.path())
            .status()
            .expect("git init")
            .success()
    );
    fs::create_dir(root.path().join(".semctx")).expect("create config directory");
    write(
        root.path(),
        ".semctx/config.json",
        configuration().to_string(),
    );
    write(
        root.path(),
        "src/main.ts",
        "export function run() { return 1; }\n",
    );
    root
}

fn write(root: &Path, path: &str, data: impl AsRef<[u8]>) {
    let target = root.join(path);
    fs::create_dir_all(target.parent().expect("parent")).expect("create source directory");
    fs::write(target, data).expect("write source");
}

fn capture(root: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_semctx-typescript-index"))
        .args(["capture", "case-insensitive"])
        .arg(root)
        .output()
        .expect("capture fixture")
}

fn refusal(root: &Path, message: &str) {
    let outcome = capture(root);
    let errors = String::from_utf8_lossy(&outcome.stderr);
    assert!(!outcome.status.success(), "{outcome:?}");
    assert!(outcome.stdout.is_empty(), "{outcome:?}");
    assert!(errors.contains(message), "{errors}");
}

#[test]
fn captures_sources_and_classifies_tests_without_using_bun() {
    let root = fixture();
    write(root.path(), "./top-level.ts", "const answer = 42;\n");
    write(root.path(), "src/fixture.spec.ts", "const answer = 42;\n");
    write(root.path(), "tests/case.ts", "const answer = 42;\n");
    write(
        root.path(),
        "src/assertions.ts",
        "import { test } from 'node:test';\n",
    );
    write(root.path(), "src/hidden.js", "throw 'not selected';\n");
    write(root.path(), "dist/generated.ts", "throw 'not selected';\n");
    let output = capture(root.path());
    assert!(output.status.success(), "{:?}", output.stderr);
    let descriptor: Value = serde_json::from_slice(&output.stdout).expect("descriptor");
    let captured_root = descriptor["cwd"].as_str().expect("repository root");
    let source_files = descriptor["files"].as_object().expect("files");
    assert_eq!(source_files.len(), 5);
    for (path, role) in [
        ("src/main.ts", "source"),
        ("top-level.ts", "source"),
        ("src/fixture.spec.ts", "test"),
        ("tests/case.ts", "test"),
        ("src/assertions.ts", "test"),
    ] {
        let path_on_disk = Path::new(captured_root)
            .join(path)
            .to_string_lossy()
            .into_owned();
        assert!(
            source_files.contains_key(&path_on_disk),
            "missing {path_on_disk}"
        );
        if role == "test" {
            assert_eq!(descriptor["roles"][path], role);
        }
    }
    assert_eq!(descriptor["roots"].as_array().expect("roots").len(), 5);
    assert_eq!(descriptor["retained"], false);
    assert_eq!(descriptor["qualified"], false);
    assert_eq!(descriptor["case_sensitive"], false);
}

#[test]
fn retains_bounded_root_package_and_tsconfig_as_compiler_inputs() {
    let root = fixture();
    let package =
        "{\"name\":\"semctx-qualification-fixture\",\"private\":true,\"type\":\"module\"}\n";
    let tsconfig = "{\"compilerOptions\":{\"target\":\"ES2022\",\"module\":\"ESNext\",\"moduleResolution\":\"bundler\",\"strict\":true,\"noEmit\":true,\"skipLibCheck\":true,\"types\":[]},\"include\":[\"src/**/*.ts\"]}\n";
    write(root.path(), "package.json", package);
    write(root.path(), "tsconfig.json", tsconfig);
    let output = capture(root.path());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let descriptor: Value = serde_json::from_slice(&output.stdout).expect("descriptor");
    let captured_root = Path::new(descriptor["cwd"].as_str().expect("root"));
    for (name, bytes) in [("package.json", package), ("tsconfig.json", tsconfig)] {
        let absolute = captured_root.join(name).to_string_lossy().into_owned();
        assert_eq!(descriptor["files"][&absolute], bytes);
        assert!(
            !descriptor["roots"]
                .as_array()
                .expect("source roots")
                .contains(&json!(absolute))
        );
    }
    assert_eq!(descriptor["options"]["strict"], false);
}

#[test]
fn refuses_configuration_that_would_change_bundler_resolution() {
    let root = fixture();
    write(
        root.path(),
        "package.json",
        r##"{"name":"fixture","private":true,"type":"module","imports":{"#source":"./src/main.ts"}}"##,
    );
    refusal(
        root.path(),
        "unsupported compiler configuration: package.json",
    );
    fs::remove_file(root.path().join("package.json")).expect("remove manifest");
    let config = json!({
        "compilerOptions": { "target": "ES2022", "module": "ESNext", "moduleResolution": "bundler", "strict": true,
            "noEmit": true, "skipLibCheck": true, "types": [], "paths": { "@source": ["./src/main.ts"] } },
        "include": ["src/**/*.ts"],
    });
    write(root.path(), "tsconfig.json", config.to_string());
    refusal(
        root.path(),
        "unsupported compiler configuration: tsconfig.json",
    );
}

#[test]
fn refuses_unmodeled_legacy_selection_inputs() {
    for (path, reason) in [
        ("src/tsconfig.json", "compiler configuration"),
        ("package.json", "compiler configuration"),
        ("src/tree/.git", "nested Git"),
        ("src/types.d.ts", "declaration input"),
        ("src/migration/001.ts", "migration input"),
        ("README.md", "mixed producer"),
        ("db.sql", "mixed producer"),
    ] {
        let root = fixture();
        write(root.path(), path, "");
        refusal(root.path(), reason);
    }
}

#[test]
fn refuses_unavailable_or_out_of_scope_inputs() {
    let root = fixture();
    write(root.path(), "src/bad.ts", [0xff]);
    refusal(root.path(), "not UTF-8");
    fs::remove_file(root.path().join("src/bad.ts")).expect("remove invalid file");
    fs::remove_file(root.path().join("src/main.ts")).expect("remove source");
    refusal(root.path(), "no TypeScript sources");
    fs::remove_file(root.path().join(".semctx/config.json")).expect("remove config");
    refusal(root.path(), "config.json");
    let root = fixture();
    let mut config = configuration();
    config["version"] = json!(2);
    config["selectionMode"] = json!("qualified-static-v1");
    config["analysisProfile"] = json!("public-monorepo-static-v1");
    write(root.path(), ".semctx/config.json", config.to_string());
    refusal(root.path(), "legacy configuration v1 required");
}

#[test]
fn native_analysis_emits_no_rows_when_compiler_or_sdk_is_unavailable() {
    let root = fixture();
    let projection = env!("CARGO_BIN_EXE_semctx-typescript-index");
    let missing = root.path().join("missing");
    let invalid_sdk = root.path().join(".semctx/garbled-sdk.json");
    fs::write(&invalid_sdk, "inert fixture").expect("invalid SDK fixture");
    for (compiler, sdk, expected) in [
        (
            missing.as_path(),
            missing.as_path(),
            "native compiler unavailable",
        ),
        (
            Path::new(projection),
            missing.as_path(),
            "compiler SDK unavailable",
        ),
        (
            Path::new(projection),
            invalid_sdk.as_path(),
            "native compiler refused",
        ),
    ] {
        let output = Command::new(projection)
            .args(["analyze", "case-insensitive"])
            .arg(root.path())
            .arg(compiler)
            .arg(sdk)
            .output()
            .expect("analyze fixture");
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.contains(expected), "{diagnostic}");
    }
}

#[cfg(unix)]
#[test]
fn refuses_links_before_reading_sources() {
    let root = fixture();
    let outside = tempfile::NamedTempFile::new().expect("external file");
    std::os::unix::fs::symlink(outside.path(), root.path().join("src/foreign.ts")).expect("link");
    refusal(root.path(), "linked source or directory");
}
