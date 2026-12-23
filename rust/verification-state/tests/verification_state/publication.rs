#![cfg(any(unix, windows))]

use semctx_verification_state_native::publish_first;
use serde_json::Value;
use std::fs;

fn input_and_output() -> (String, &'static [u8]) {
    (
        include_str!("../fixtures/one.stdin").to_owned(),
        include_bytes!("../fixtures/one.stdout"),
    )
}

#[test]
fn publishes_the_exact_reference_bytes_and_refuses_a_second_write() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join(".semctx");
    fs::create_dir(&workspace).unwrap();
    let path = workspace.join("verification-state.json");
    let (input, expected) = input_and_output();
    publish_first(temp.path(), &input).unwrap();
    assert_eq!(fs::read(&path).unwrap(), expected);

    let replacement = input.replace("PASS", "WARN");
    let error = publish_first(temp.path(), &replacement).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(path).unwrap(), expected);
    assert_eq!(fs::read_dir(workspace).unwrap().count(), 1);
}

#[test]
fn refused_evidence_leaves_no_state_or_staging_files() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join(".semctx");
    fs::create_dir(&workspace).unwrap();
    let (input, _) = input_and_output();
    let mut broken: Value = serde_json::from_str(&input).unwrap();
    broken["after"]["contentStateHash"] = Value::String("different".to_owned());
    assert_eq!(
        publish_first(temp.path(), &broken.to_string())
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::InvalidData,
    );
    assert_eq!(fs::read_dir(workspace).unwrap().count(), 0);
}

#[test]
#[cfg(unix)]
fn links_never_redirect_the_first_write() {
    let temp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let workspace = temp.path().join(".semctx");
    let (input, _) = input_and_output();
    std::os::unix::fs::symlink(outside.path(), &workspace).unwrap();
    assert!(publish_first(temp.path(), &input).is_err());
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);

    fs::remove_file(&workspace).unwrap();
    fs::create_dir(&workspace).unwrap();
    let outside_path = outside.path().join("not-created");
    let destination = workspace.join("verification-state.json");
    std::os::unix::fs::symlink(&outside_path, &destination).unwrap();
    assert!(publish_first(temp.path(), &input).is_err());
    assert!(!outside_path.exists());
    assert_eq!(fs::read_link(destination).unwrap(), outside_path);
}

#[test]
fn competing_writers_publish_one_complete_state() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join(".semctx");
    fs::create_dir(&workspace).unwrap();
    let (input, expected) = input_and_output();
    let barrier = std::sync::Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let publish = || {
            barrier.wait();
            publish_first(temp.path(), &input)
        };
        let first = scope.spawn(publish);
        let second = scope.spawn(publish);
        [first.join().unwrap(), second.join().unwrap()]
    });
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        results.into_iter().find_map(Result::err).unwrap().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(
        fs::read(workspace.join("verification-state.json")).unwrap(),
        expected
    );
    assert_eq!(fs::read_dir(workspace).unwrap().count(), 1);
}

#[test]
#[cfg(windows)]
fn a_refused_first_write_discards_its_readable_write_locked_stage() -> std::io::Result<()> {
    use semctx_verification_state_native::publish_first_if;
    use std::io::{Error, ErrorKind};
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;

    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join(".semctx");
    fs::create_dir(&workspace)?;
    let (input, expected) = input_and_output();
    let error = publish_first_if(temp.path(), &input, |stage| {
        assert_eq!(fs::read(stage)?, expected);
        let write = fs::OpenOptions::new().write(true).open(stage).unwrap_err();
        assert_eq!(write.raw_os_error(), Some(ERROR_SHARING_VIOLATION as i32));
        Err(Error::new(ErrorKind::Interrupted, "callback refused"))
    })
    .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Interrupted);
    assert_eq!(error.to_string(), "callback refused");
    assert_eq!(fs::read_dir(workspace)?.count(), 0);
    Ok(())
}

#[test]
#[cfg(windows)]
fn junctions_never_redirect_the_first_write() {
    let temp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let workspace = temp.path().join(".semctx");
    let (input, _) = input_and_output();
    let output = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/j"])
        .arg(&workspace)
        .arg(outside.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(publish_first(temp.path(), &input).is_err());
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    fs::remove_dir(&workspace).unwrap();
}

#[test]
#[cfg(windows)]
fn parent_components_are_refused_before_windows_normalization() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join(".semctx");
    fs::create_dir(&workspace).unwrap();
    let alias = workspace.join("..");
    let (input, _) = input_and_output();
    assert_eq!(
        publish_first(&alias, &input).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput,
    );
    assert_eq!(fs::read_dir(workspace).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn anchored_first_publication_preserves_a_winner_after_staging() {
    use std::os::fd::AsFd;

    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join(".semctx");
    fs::create_dir(&workspace).unwrap();
    let directory = fs::File::open(&workspace).unwrap();
    let (input, expected) = input_and_output();
    let replacement = input.replace("PASS", "WARN");
    let error = semctx_verification_state_native::publish_first_in_workspace_if(
        directory.as_fd(),
        &replacement,
        || {
            assert_eq!(fs::read_dir(&workspace)?.count(), 1);
            publish_first(temp.path(), &input)
        },
    )
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(
        fs::read(workspace.join("verification-state.json")).unwrap(),
        expected
    );
    assert_eq!(fs::read_dir(workspace).unwrap().count(), 1);
}

#[test]
#[cfg(unix)]
fn first_publication_preserves_a_replaced_stage_on_success_or_refusal() -> std::io::Result<()> {
    use semctx_verification_state_native::publish_first_in_workspace_with_stage_if;
    use std::io::{Error, ErrorKind};
    use std::os::fd::AsFd;
    use std::os::unix::fs::MetadataExt;

    let (input, expected) = input_and_output();
    for callback_refuses in [false, true] {
        let temp = tempfile::tempdir()?;
        let workspace = fs::File::open(temp.path())?;
        let displaced = temp.path().join("displaced");
        let mut substituted = None;
        let error = publish_first_in_workspace_with_stage_if(workspace.as_fd(), &input, |name| {
            let named = temp.path().join(name);
            assert_eq!(fs::read(&named)?, expected);
            fs::rename(&named, &displaced)?;
            fs::write(&named, expected)?;
            assert_ne!(fs::metadata(&displaced)?.ino(), fs::metadata(&named)?.ino());
            substituted = Some(named);
            if callback_refuses {
                return Err(Error::new(ErrorKind::Interrupted, "callback refused"));
            }
            Ok(())
        })
        .unwrap_err();
        if callback_refuses {
            assert_eq!(error.kind(), ErrorKind::Interrupted);
            assert_eq!(error.to_string(), "callback refused");
        } else {
            assert_eq!(error.kind(), ErrorKind::InvalidData);
        }
        assert!(!temp.path().join("verification-state.json").exists());
        assert_eq!(fs::read(substituted.unwrap())?, expected);
        assert_eq!(fs::read(displaced)?, expected);
    }
    Ok(())
}

#[test]
#[cfg(unix)]
fn callback_refusal_cleans_the_owned_stage_and_keeps_the_original_error() -> std::io::Result<()> {
    use semctx_verification_state_native::publish_first_in_workspace_with_stage_if;
    use std::io::{Error, ErrorKind};
    use std::os::fd::AsFd;

    let temp = tempfile::tempdir()?;
    let workspace = fs::File::open(temp.path())?;
    let (input, expected) = input_and_output();
    let error = publish_first_in_workspace_with_stage_if(workspace.as_fd(), &input, |name| {
        assert_eq!(fs::read(temp.path().join(name))?, expected);
        Err(Error::new(ErrorKind::Interrupted, "callback refused"))
    })
    .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Interrupted);
    assert_eq!(error.to_string(), "callback refused");
    assert_eq!(fs::read_dir(temp.path())?.count(), 0);
    Ok(())
}

#[test]
#[cfg(unix)]
fn first_publication_refuses_edited_stage_bytes_and_cleans_its_stage() -> std::io::Result<()> {
    use semctx_verification_state_native::publish_first_in_workspace_with_stage_if;
    use std::io::ErrorKind;
    use std::os::fd::AsFd;

    let temp = tempfile::tempdir()?;
    let workspace = fs::File::open(temp.path())?;
    let (input, expected) = input_and_output();
    let error = publish_first_in_workspace_with_stage_if(workspace.as_fd(), &input, |name| {
        let path = temp.path().join(name);
        let mut bytes = fs::read(&path)?;
        assert_eq!(bytes, expected);
        bytes[0] = b'[';
        fs::write(path, bytes)
    })
    .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert_eq!(fs::read_dir(temp.path())?.count(), 0);
    Ok(())
}
