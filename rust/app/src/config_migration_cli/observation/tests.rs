use super::*;
use std::fs;
use std::os::unix::fs::symlink;
use tempfile::TempDir;

fn fixture(directory: &Path) {
    fs::create_dir_all(directory.join(".semctx")).unwrap();
    fs::create_dir_all(directory.join("inputs")).unwrap();
    fs::write(
        directory.join("service.sql"),
        "create table service (id int);\n",
    )
    .unwrap();
    let current = json!({
        "version": 1, "include": [], "exclude": [], "docsDirs": [], "migrationsDirs": [],
        "testGlobs": [], "semanticProvider": "none", "blockingRules": []
    });
    fs::write(directory.join(".semctx/config.json"), current.to_string()).unwrap();
    let mut next = current;
    next["version"] = json!(2);
    next["selectionMode"] = json!("globs-v1");
    next["include"] = json!(["*.sql"]);
    next["languages"] = json!({"sql":"on"});
    fs::write(directory.join("inputs/proposal.json"), next.to_string()).unwrap();
}
const PROPOSAL: &str = "inputs/proposal.json";

fn root() -> (TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("repo");
    fixture(&root);
    assert_eq!(verify_observation(&root, PROPOSAL, || {}).unwrap().0, 0);
    (temp, root)
}

#[test]
fn rejects_same_byte_root_swap_at_observation_boundary() {
    let (temp, root) = root();
    let before = verify_observation(&root, PROPOSAL, || {}).unwrap();
    assert_eq!(
        verify_observation(&root, PROPOSAL, || {
            fs::rename(&root, temp.path().join("old")).unwrap();
            fixture(&root);
        }),
        Err(UNSUPPORTED)
    );
    assert_eq!(verify_observation(&root, PROPOSAL, || {}).unwrap(), before);
}

#[test]
fn rejects_same_byte_proposal_parent_swap_at_observation_boundary() {
    let (temp, root) = root();
    let before = verify_observation(&root, PROPOSAL, || {}).unwrap();
    assert_eq!(
        verify_observation(&root, PROPOSAL, || {
            let replaced = root.join("inputs");
            let previous = temp.path().join("old");
            fs::rename(&replaced, &previous).unwrap();
            fs::create_dir(&replaced).unwrap();
            fs::copy(
                previous.join("proposal.json"),
                replaced.join("proposal.json"),
            )
            .unwrap();
        }),
        Err(UNSUPPORTED)
    );
    assert_eq!(verify_observation(&root, PROPOSAL, || {}).unwrap(), before);
}

#[test]
fn rejects_proposal_link_swap_at_observation_boundary() {
    let (temp, root) = root();
    assert_eq!(
        verify_observation(&root, PROPOSAL, || {
            let previous = temp.path().join("outside.json");
            fs::rename(root.join(PROPOSAL), &previous).unwrap();
            symlink(previous, root.join(PROPOSAL)).unwrap();
        }),
        Err(UNSUPPORTED)
    );
    let (exit, report) = verify_observation(&root, PROPOSAL, || {}).unwrap();
    assert_eq!(exit, 1);
    assert_eq!(report["reasons"], json!(["INVALID_INPUT"]));
}

#[test]
fn rejects_candidate_inventory_growth_and_config_mutation_at_observation_boundary() {
    let (_temp, root) = root();
    assert_eq!(
        verify_observation(&root, PROPOSAL, || {
            fs::write(root.join(".hidden.sql"), "create table hidden (id int);").unwrap();
        }),
        Err(UNSUPPORTED)
    );
    assert_eq!(
        verify_observation(&root, PROPOSAL, || {
            let config = root.join(".semctx/config.json");
            let text = fs::read_to_string(&config).unwrap();
            fs::write(config, text + "\n").unwrap();
        }),
        Err(UNSUPPORTED)
    );
}
#[test]
fn implicit_root_is_pinned_before_resolving_its_path() {
    const CHILD: &str = "SEMCTX_CONFIG_PLAN_PINNED_CWD_TEST";
    if std::env::var_os(CHILD).is_some() {
        let requested = RequestedRoot::pin(None).unwrap();
        let root = requested.path.clone();
        let prior = verify_requested(&requested, PROPOSAL, || {}, || {}).unwrap();
        let old = root.with_file_name("original");
        fs::rename(&root, &old).unwrap();
        fixture(&root);
        assert_eq!(
            verify_requested(&requested, PROPOSAL, || {}, || {}),
            Err(UNSUPPORTED)
        );
        let replacement = RequestedRoot::pin(Some(&root)).unwrap();
        assert_eq!(
            verify_requested(&replacement, PROPOSAL, || {}, || {}).unwrap(),
            prior
        );
        return;
    }
    let (_temp, root) = root();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "config_migration_cli::observation::tests::implicit_root_is_pinned_before_resolving_its_path",
            ])
            .env(CHILD, "1")
            .current_dir(root)
            .output()
            .unwrap();
    assert!(result.status.success(), "{result:?}");
}

#[test]
fn explicit_alias_replacement_before_first_open_is_refused_even_for_same_target() {
    let (temp, root) = root();
    let alias = temp.path().canonicalize().unwrap().join("requested");
    symlink(&root, &alias).unwrap();
    let requested = RequestedRoot::pin(Some(&alias)).unwrap();
    let prior = verify_requested(&requested, PROPOSAL, || {}, || {}).unwrap();
    assert_eq!(
        verify_requested(
            &requested,
            PROPOSAL,
            || {
                fs::rename(&alias, temp.path().join("previous-alias")).unwrap();
                symlink(&root, &alias).unwrap();
            },
            || {}
        ),
        Err(UNSUPPORTED)
    );
    assert_eq!(
        verify_requested(&requested, PROPOSAL, || {}, || {}).unwrap(),
        prior
    );
}

#[test]
fn explicit_alias_retarget_between_observations_is_refused_even_for_same_bytes() {
    let (temp, root) = root();
    let parent = temp.path().canonicalize().unwrap();
    let alias = parent.join("requested");
    let replacement = parent.join("replacement");
    fixture(&replacement);
    symlink(&root, &alias).unwrap();
    let requested = RequestedRoot::pin(Some(&alias)).unwrap();
    assert_eq!(
        verify_requested(
            &requested,
            PROPOSAL,
            || {},
            || {
                fs::rename(&alias, parent.join("previous-alias")).unwrap();
                symlink(&replacement, &alias).unwrap();
            }
        ),
        Err(UNSUPPORTED)
    );
}
