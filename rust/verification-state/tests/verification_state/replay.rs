use semctx_verification_state_native::verification_state_bytes;
use std::io::ErrorKind;

#[test]
fn replays_bun_verification_state_bytes_and_drift_refusals() {
    for (input, expected) in [
        (
            include_str!("../fixtures/one.stdin"),
            include_bytes!("../fixtures/one.stdout").as_slice(),
        ),
        (
            include_str!("../fixtures/unicode.stdin"),
            include_bytes!("../fixtures/unicode.stdout").as_slice(),
        ),
    ] {
        assert_eq!(verification_state_bytes(input).unwrap(), expected);
    }
    for (input, expected) in [
        (
            include_str!("../fixtures/one-changed.stdin"),
            include_bytes!("../fixtures/one-changed.stdout").as_slice(),
        ),
        (
            include_str!("../fixtures/unicode-changed.stdin"),
            include_bytes!("../fixtures/unicode-changed.stdout").as_slice(),
        ),
    ] {
        assert_eq!(
            verification_state_bytes(input).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(expected, b"REFUSED\n");
    }
}
