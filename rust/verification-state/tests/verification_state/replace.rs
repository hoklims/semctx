#![cfg(unix)]

use semctx_verification_state_native::{
    capture_baseline, capture_replaceable_baseline, publish_first, replace_baseline,
    replace_baseline_if,
};
use std::fs;
use std::io;
use std::os::unix::fs::symlink;

const INITIAL: &str = include_str!("../fixtures/one.stdin");
const NEXT: &str = include_str!("../fixtures/unicode.stdin");
const INVALID: &str = include_str!("../fixtures/one-changed.stdin");

#[test]
fn replaces_an_unchanged_baseline_with_new_verified_bytes() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    publish_first(root, INITIAL)?;
    let prior = capture_baseline(root)?;
    replace_baseline(root, &prior, NEXT)?;
    assert_eq!(
        fs::read_to_string(workspace.join("verification-state.json"))?,
        include_str!("../fixtures/unicode.stdout")
    );
    assert_eq!(workspace.read_dir()?.count(), 1);
    Ok(())
}

#[test]
fn admits_one_native_replacement_for_a_captured_baseline() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    publish_first(root, INITIAL)?;
    let prior = capture_baseline(root)?;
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
fn refuses_changed_bytes_or_a_same_bytes_replacement_inode() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    let path = workspace.join("verification-state.json");
    publish_first(root, INITIAL)?;
    let original = fs::read(&path)?;
    let prior = capture_baseline(root)?;
    prior.revalidate(root)?;
    let mut rewritten = original.clone();
    rewritten.push(b'\n');
    fs::write(&path, &rewritten)?;
    assert!(replace_baseline(root, &prior, NEXT).is_err());
    assert_eq!(fs::read(&path)?, rewritten);
    let replacement = workspace.join("replacement");
    fs::write(&replacement, &original)?;
    fs::rename(&replacement, &path)?;
    assert_eq!(capture_baseline(root)?.bytes(), prior.bytes());
    assert!(prior.revalidate(root).is_err());
    assert!(replace_baseline(root, &prior, NEXT).is_err());
    assert_eq!(fs::read(&path)?, original);
    assert_eq!(workspace.read_dir()?.count(), 1);
    Ok(())
}

#[test]
fn refuses_unknown_or_linked_baselines_without_writing_evidence() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    let path = workspace.join("verification-state.json");
    fs::write(&path, b"{}")?;
    assert!(capture_baseline(root).is_err());
    fs::remove_file(&path)?;
    publish_first(root, INITIAL)?;
    let prior = capture_baseline(root)?;
    let original = fs::read(&path)?;
    assert!(replace_baseline(root, &prior, INVALID).is_err());
    assert_eq!(fs::read(&path)?, original);
    let outside = root.join("outside");
    fs::rename(&path, &outside)?;
    symlink(&outside, &path)?;
    assert!(capture_baseline(root).is_err());
    assert!(replace_baseline(root, &prior, NEXT).is_err());
    assert_eq!(fs::read(&outside)?, original);
    assert!(fs::symlink_metadata(&path)?.is_symlink());
    Ok(())
}

#[test]
fn refuses_a_foreign_staging_inode_without_publishing_or_removing_it() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    let path = workspace.join("verification-state.json");
    publish_first(root, INITIAL)?;
    let prior = capture_baseline(root)?;
    let saved = root.join("saved-stage");
    let mut foreign = None;
    let replacement = replace_baseline_if(root, &prior, NEXT, || {
        let stage = workspace
            .read_dir()?
            .filter_map(Result::ok)
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".verification-state-")
            })
            .expect("verification state staged before validation")
            .path();
        fs::rename(&stage, &saved)?;
        fs::write(&stage, include_bytes!("../fixtures/unicode.stdout"))?;
        foreign = Some(stage);
        Ok(())
    });
    assert!(replacement.is_err(), "published a foreign staging inode");
    assert_eq!(fs::read(path)?, prior.bytes());
    assert_eq!(
        fs::read(saved)?,
        include_bytes!("../fixtures/unicode.stdout")
    );
    assert_eq!(
        fs::read(foreign.unwrap())?,
        include_bytes!("../fixtures/unicode.stdout")
    );
    Ok(())
}

#[test]
fn refuses_changed_staging_bytes_and_cleans_up_its_own_inode() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    let path = workspace.join("verification-state.json");
    publish_first(root, INITIAL)?;
    let prior = capture_baseline(root)?;
    let replacement = replace_baseline_if(root, &prior, NEXT, || {
        let stage = workspace
            .read_dir()?
            .filter_map(Result::ok)
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".verification-state-")
            })
            .expect("verification state staged before validation")
            .path();
        fs::write(stage, include_bytes!("../fixtures/one.stdout"))
    });
    assert!(replacement.is_err(), "published changed staging bytes");
    assert_eq!(fs::read(path)?, prior.bytes());
    assert_eq!(workspace.read_dir()?.count(), 1);
    Ok(())
}

#[test]
fn capture_replaceable_baseline_accepts_v1_while_capture_baseline_refuses_it() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    let path = workspace.join("verification-state.json");
    let zero_digest = format!("sha256:{}", "0".repeat(64));
    fs::write(
        &path,
        format!(
            r#"{{"version":1,"diffHash":"{zero_digest}","verdict":"PASS","recordedAt":"2026-01-01T00:00:00.000Z"}}"#
        ),
    )?;
    assert!(capture_baseline(root).is_err());
    let prior = capture_replaceable_baseline(root)?;
    replace_baseline(root, &prior, NEXT)?;
    assert_eq!(
        fs::read_to_string(&path)?,
        include_str!("../fixtures/unicode.stdout")
    );
    Ok(())
}
