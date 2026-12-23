#![cfg(windows)]

use semctx_verification_state_native::{
    capture_baseline, publish_first, replace_baseline, replace_baseline_if,
};
use std::fs;
use std::io;

const INITIAL: &str = include_str!("../fixtures/one.stdin");
const NEXT: &str = include_str!("../fixtures/unicode.stdin");
const INVALID: &str = include_str!("../fixtures/one-changed.stdin");

#[test]
fn replaces_an_unchanged_baseline_and_refuses_a_second_writer() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    publish_first(root, INITIAL)?;
    let prior = capture_baseline(root)?;
    assert_eq!(prior.bytes(), include_bytes!("../fixtures/one.stdout"));
    let barrier = std::sync::Barrier::new(2);
    let replace = || {
        barrier.wait();
        replace_baseline(root, &prior, NEXT).is_ok()
    };
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(replace);
        let b = replace();
        (a.join().unwrap(), b)
    });
    assert_ne!(a, b);
    assert_eq!(
        fs::read_to_string(workspace.join("verification-state.json"))?,
        include_str!("../fixtures/unicode.stdout")
    );
    assert_eq!(workspace.read_dir()?.count(), 1);
    Ok(())
}

#[test]
fn refuses_different_bytes_or_new_identity_and_keeps_current_baseline() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    let baseline = workspace.join("verification-state.json");
    publish_first(root, INITIAL)?;
    let original = fs::read(&baseline)?;
    let prior = capture_baseline(root)?;
    assert!(replace_baseline(root, &prior, INVALID).is_err());
    let mut rewritten = original.clone();
    rewritten.push(b'\n');
    fs::write(&baseline, &rewritten)?;
    assert!(replace_baseline(root, &prior, NEXT).is_err());
    assert_eq!(fs::read(&baseline)?, rewritten);

    fs::write(&baseline, &original)?;
    replace_baseline(root, &prior, INITIAL)?;
    assert!(replace_baseline(root, &prior, NEXT).is_err());
    assert_eq!(fs::read(&baseline)?, original);
    assert_eq!(workspace.read_dir()?.count(), 1);
    Ok(())
}

#[test]
fn rename_refusal_preserves_the_prior_bytes_and_removes_the_staging_file() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    let baseline = workspace.join("verification-state.json");
    publish_first(root, INITIAL)?;
    let prior = capture_baseline(root)?;
    let writable = fs::metadata(&baseline)?.permissions();
    let mut readonly = writable.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&baseline, readonly)?;

    let result = replace_baseline(root, &prior, NEXT);

    fs::set_permissions(&baseline, writable)?;
    assert!(result.is_err());
    assert_eq!(fs::read(&baseline)?, prior.bytes());
    assert_eq!(workspace.read_dir()?.count(), 1);
    replace_baseline(root, &prior, NEXT)?;
    assert_eq!(
        fs::read(&baseline)?,
        include_bytes!("../fixtures/unicode.stdout")
    );
    Ok(())
}

#[test]
fn refused_revalidation_runs_with_staged_bytes_and_the_incumbent_locked() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    let baseline = workspace.join("verification-state.json");
    publish_first(root, INITIAL)?;
    let prior = capture_baseline(root)?;
    let replacement = include_bytes!("../fixtures/unicode.stdout");

    let refused = replace_baseline_if(root, &prior, NEXT, || {
        let entries = workspace.read_dir()?.collect::<io::Result<Vec<_>>>()?;
        assert_eq!(entries.len(), 2);
        let stage = entries
            .iter()
            .find(|entry| entry.file_name() != "verification-state.json")
            .unwrap();
        assert_eq!(fs::read(stage.path())?, replacement);
        assert!(replace_baseline(root, &prior, NEXT).is_err());
        assert_eq!(fs::read(&baseline)?, prior.bytes());
        Err(io::Error::other("verification inputs changed"))
    })
    .unwrap_err();
    assert_eq!(refused.to_string(), "verification inputs changed");
    assert_eq!(fs::read(&baseline)?, prior.bytes());
    assert_eq!(workspace.read_dir()?.count(), 1);
    prior.revalidate(root)?;

    replace_baseline_if(root, &prior, NEXT, || prior.revalidate(root))?;
    assert_eq!(fs::read(&baseline)?, replacement);
    assert_eq!(workspace.read_dir()?.count(), 1);
    Ok(())
}

#[test]
fn refuses_a_reparse_point_named_as_the_baseline() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let workspace = root.join(".semctx");
    let outside = root.join("outside");
    fs::create_dir(&workspace)?;
    fs::create_dir(&outside)?;
    let link = workspace.join("verification-state.json");
    let output = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/j"])
        .arg(&link)
        .arg(&outside)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(capture_baseline(root).is_err());
    assert_eq!(outside.read_dir()?.count(), 0);
    fs::remove_dir(&link)?;
    Ok(())
}
