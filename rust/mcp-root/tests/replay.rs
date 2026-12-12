use semctx_mcp_root::RepositoryRootResolver;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

struct Fixture {
    _directory: tempfile::TempDir,
    first: PathBuf,
    second: PathBuf,
    alias: PathBuf,
    file: PathBuf,
    missing: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first");
        let second = directory.path().join("second");
        let alias = directory.path().join("alias");
        let file = directory.path().join("file");
        let missing = directory.path().join("missing");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        std::fs::write(&file, "").unwrap();
        link_directory(&first, &alias);
        Self {
            _directory: directory,
            first,
            second,
            alias,
            file,
            missing,
        }
    }

    fn path<'a>(&'a self, token: &'a str) -> &'a str {
        match token {
            "first" => &self.first,
            "second" => &self.second,
            "alias" => &self.alias,
            "file" => &self.file,
            "missing" => &self.missing,
            "relative" => Path::new("."),
            _ => Path::new(token),
        }
        .to_str()
        .unwrap()
    }
}

#[cfg(unix)]
fn link_directory(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(windows)]
fn link_directory(target: &Path, link: &Path) {
    assert!(
        std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn replays_recorded_typescript_root_behavior() {
    let fixture = Fixture::new();
    for line in include_str!("reference.jsonl").lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        let inputs = case["inputs"].as_array().unwrap();
        let initial = inputs[0].as_str().unwrap();
        let resolver =
            RepositoryRootResolver::new((initial != "unset").then(|| fixture.path(initial)));
        let report = match resolver {
            Err(error) => json!({ "start": error.code(), "responses": [] }),
            Ok(mut resolver) => {
                let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_owned();
                let start = resolver.current().map(name);
                let responses: Vec<_> = inputs[1..]
                    .iter()
                    .map(
                        |input| match resolver.resolve(fixture.path(input.as_str().unwrap())) {
                            Ok(path) => name(path),
                            Err(error) => error.code().to_owned(),
                        },
                    )
                    .collect();
                json!({ "start": start, "responses": responses })
            }
        };
        assert_eq!(report, case["expected"], "{}", case["name"]);
    }
}
