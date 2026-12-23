//! Public, synthetic transport controls. No checkout, developer tool, or authority provider is needed.
use std::io;
use std::path::Path;
use std::process::{Command, Output};

fn verify(directory: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["control", "verify-authorization"])
        .args(args)
        .current_dir(directory)
        .env_remove("SEMCTX_ROOT")
        .env("NO_COLOR", "1")
        .env("PATH", "")
        .output()
}

#[test]
fn verify_authorization_rejects_bad_usage_before_accessing_a_workspace() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    for args in [
        &[][..],
        &["first", "second"],
        &["missing", "--help"],
        &["missing", "--version"],
        &["missing", "--unexpected"],
    ] {
        let out = verify(dir.path(), args)?;
        assert_eq!(out.status.code(), Some(1), "{args:?} {out:?}");
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("control verify-authorization"));
    }
    assert!(dir.path().read_dir()?.next().is_none());
    Ok(())
}

#[cfg(all(any(unix, windows), feature = "mcp-verify-authorization-proof"))]
mod shipped {
    use super::*;
    use serde_json::{Value, json};
    use std::fs;

    const REQUEST: &[u8] = include_bytes!(
        "../../../../packages/change-authorization-verifier/test/fixtures/frozen-request.json"
    );
    const REPORT: &str = include_str!(
        "../../../../packages/change-authorization-verifier/test/fixtures/frozen-report.jcs.txt"
    );
    const INPUT: &str = "public request.json";

    fn invoke(bytes: &[u8], code: i32) -> io::Result<Output> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("input");
        fs::create_dir(&root)?;
        let file = root.join(INPUT);
        fs::write(&file, bytes)?;
        let out = verify(dir.path(), &[INPUT, "--json", "--root", "input"])?;
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        assert_eq!(fs::read(&file)?, bytes);
        assert_eq!(root.read_dir()?.count(), 1);
        assert_eq!(dir.path().read_dir()?.count(), 1);
        if code == 1 {
            assert!(out.stdout.is_empty());
            assert!(!out.stderr.is_empty());
        } else {
            assert!(out.stderr.is_empty());
            let report: Value = serde_json::from_slice(&out.stdout)?;
            assert_eq!(report["executionAuthority"], "none");
            assert_eq!(report["authorizationEffect"], "advisory_verification");
            assert_eq!(report["blockingEnabled"], false);
            assert_eq!(report["enforcementMode"], "shadow");
            assert_eq!(
                out.stdout,
                format!("{}\n", serde_json_canonicalizer::to_string(&report)?).as_bytes()
            );
        }
        Ok(out)
    }

    #[test]
    fn offline_verification_matches_the_committed_jcs_with_and_without_json() -> io::Result<()> {
        let out = invoke(REQUEST, 0)?;
        let expected = format!("{}\n", REPORT.trim_end_matches(['\r', '\n']));
        assert_eq!(out.stdout, expected.as_bytes());
        let dir = tempfile::tempdir()?;
        let file = dir.path().join(INPUT);
        fs::write(&file, REQUEST)?;
        for name in [INPUT, file.to_str().unwrap()] {
            let from_file = verify(dir.path(), &[name])?;
            assert_eq!(from_file.status.code(), Some(0), "{from_file:?}");
            assert_eq!(from_file.stdout, out.stdout);
            assert!(from_file.stderr.is_empty());
        }
        assert_eq!(fs::read(&file)?, REQUEST);
        assert_eq!(dir.path().read_dir()?.count(), 1);
        Ok(())
    }

    #[test]
    fn missing_pin_cannot_be_replaced_by_the_capsules_own_descriptor() -> io::Result<()> {
        let mut request: Value = serde_json::from_slice(REQUEST)?;
        for (pin, decision, authority) in [
            (Value::Null, "REQUIRE_EVIDENCE", "UNKNOWN"),
            (
                json!(format!("sha256:{}", "0".repeat(64))),
                "FAILED",
                "MISMATCHED",
            ),
        ] {
            request["expectedAuthorityDescriptorDigest"] = pin;
            let out = invoke(&serde_json::to_vec(&request)?, 3)?;
            let report: Value = serde_json::from_slice(&out.stdout)?;
            assert_eq!(report["result"], decision);
            assert_eq!(report["authority"]["result"], authority);
            assert_eq!(report["integrity"]["result"], "VALID");
        }
        Ok(())
    }

    #[test]
    fn an_unsealed_or_invalid_capsule_produces_a_negative_report() -> io::Result<()> {
        let mut request: Value = serde_json::from_slice(REQUEST)?;
        let mut damaged = request["capsule"].clone();
        damaged["capsuleHash"] = json!(format!("sha256:{}", "0".repeat(64)));
        for capsule in [damaged, Value::Null] {
            request["capsule"] = capsule;
            let out = invoke(&serde_json::to_vec(&request)?, 3)?;
            let report: Value = serde_json::from_slice(&out.stdout)?;
            assert_eq!(report["result"], "FAILED");
            assert_eq!(report["integrity"]["result"], "INVALID");
            assert_eq!(
                report["integrity"]["reasons"],
                json!(["CAPSULE_SCHEMA_INVALID"])
            );
        }
        Ok(())
    }

    #[test]
    fn request_errors_and_backward_time_emit_no_report() -> io::Result<()> {
        for raw in [&b"{"[..], b"[]", b"{}", b"\xFF"] {
            invoke(raw, 1)?;
        }
        let original: Value = serde_json::from_slice(REQUEST)?;
        for (key, value) in [
            ("verifiedAt", json!("2026-02-30T00:00:00Z")),
            ("verifiedAt", json!("2026-08-01T10:00:00+00:00")),
            ("schemaVersion", json!(2)),
            ("expectedAuthorityDescriptorDigest", json!("untrusted")),
            ("unexpected", json!(true)),
        ] {
            let mut request = original.clone();
            request[key] = value;
            let output = invoke(&serde_json::to_vec(&request)?, 1)?;
            assert!(String::from_utf8_lossy(&output.stderr).contains("failed its public schema"));
        }
        let mut request = original;
        request["verifiedAt"] = json!("2000-01-01T00:00:00Z");
        let out = invoke(&serde_json::to_vec(&request)?, 1)?;
        assert!(
            String::from_utf8_lossy(&out.stderr)
                .contains("verifiedAt must not precede capsule.evaluatedAt")
        );
        Ok(())
    }

    #[test]
    fn refuses_unsupported_inputs_without_falling_back_to_another_file() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join(INPUT);
        fs::write(&file, REQUEST)?;
        for args in [
            &["missing.json"][..],
            &["."],
            &[INPUT, "--root"],
            &[INPUT, "--root=.", "--root=."],
            &[INPUT, "--json", "other.json"],
        ] {
            let out = verify(dir.path(), args)?;
            assert_eq!(out.status.code(), Some(1), "{args:?} {out:?}");
            assert!(out.stdout.is_empty());
        }
        assert_eq!(fs::read(&file)?, REQUEST);
        assert_eq!(dir.path().read_dir()?.count(), 1);
        Ok(())
    }

    #[test]
    fn refuses_aliased_local_input_without_modifying_it() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let original = dir.path().join("original.json");
        let alias = dir.path().join(INPUT);
        fs::write(&original, REQUEST)?;
        fs::hard_link(&original, &alias)?;
        let out = verify(dir.path(), &[INPUT])?;
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty());
        assert_eq!(fs::read(&original)?, REQUEST);
        assert_eq!(dir.path().read_dir()?.count(), 2);
        Ok(())
    }

    #[test]
    fn size_and_structural_limits_do_not_truncate_a_valid_request() -> io::Result<()> {
        let mut oversized = REQUEST.to_vec();
        oversized.resize(1024 * 1024 + 1, b' ');
        invoke(&oversized, 1)?;
        let mut request: Value = serde_json::from_slice(REQUEST)?;
        request["capsule"] = Value::Array(vec![Value::Null; 50_001]);
        invoke(&serde_json::to_vec(&request)?, 1)?;
        let mut deep = Value::Null;
        for _ in 0..65 {
            deep = Value::Array(vec![deep]);
        }
        request["capsule"] = deep;
        invoke(&serde_json::to_vec(&request)?, 1)?;
        Ok(())
    }
}
