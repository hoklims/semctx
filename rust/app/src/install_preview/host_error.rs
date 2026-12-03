use std::io;
use std::process::Output;

pub(super) fn command_error(output: io::Result<Output>) -> String {
    match output {
        Ok(output) => {
            if !output.stderr.is_empty() {
                String::from_utf8_lossy(&output.stderr).trim().to_owned()
            } else if !output.stdout.is_empty() {
                String::from_utf8_lossy(&output.stdout).trim().to_owned()
            } else {
                format!("command exited {}", output.status.code().unwrap_or(1))
            }
        }
        Err(error) if error.kind() == io::ErrorKind::FileTooLarge => {
            "native host output exceeded the allowed size; installation state remains unverified"
                .to_owned()
        }
        Err(error)
            if error.kind() == io::ErrorKind::TimedOut
                && error.to_string() == "Git capture deadline exceeded" =>
        {
            "native host time budget exhausted; installation state remains unverified".to_owned()
        }
        Err(error) => error.to_string(),
    }
}

pub(super) fn redact_error(value: &str) -> String {
    let cleaned: String = value.chars().filter(|character| !character.is_control()
        && !matches!(*character, '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')).collect();
    let mut output = String::new();
    let mut cursor = 0;
    for (delimiter, _) in cleaned.match_indices("://") {
        let start = delimiter + 3;
        let has_scheme = cleaned.as_bytes()[..delimiter]
            .iter()
            .rev()
            .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-'))
            .any(u8::is_ascii_alphabetic);
        if !has_scheme || start < cursor {
            continue;
        }
        let authority = cleaned[start..]
            .split(|character: char| {
                character.is_whitespace() || matches!(character, '/' | '?' | '#' | '\\')
            })
            .next()
            .unwrap_or_default();
        if let Some((_, host)) = authority.rsplit_once('@') {
            output.push_str(&cleaned[cursor..start]);
            output.push_str(host);
            cursor = start + authority.len();
        }
    }
    output.push_str(&cleaned[cursor..]);
    output
}
