use crate::{CoChange, co_changes_from_name_status_log};

#[derive(Debug)]
pub struct HistoryError {
    pub head: String,
    pub stderr: String,
}

pub struct GitCapture {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub fn historical_co_changes<E>(
    files: &[String],
    head: &str,
    capture: impl FnOnce() -> Result<GitCapture, E>,
) -> Result<Vec<CoChange>, HistoryFailure<E>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let output = capture().map_err(HistoryFailure::Capture)?;
    if !output.success {
        return Err(HistoryFailure::GitExit(HistoryError {
            head: head.to_owned(),
            stderr: decode_git(&output.stderr)
                .trim_matches(js_whitespace)
                .to_owned(),
        }));
    }
    Ok(co_changes_from_name_status_log(
        &decode_git(&output.stdout),
        files,
    ))
}

#[derive(Debug)]
pub enum HistoryFailure<E> {
    Capture(E),
    GitExit(HistoryError),
}

fn decode_git(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes))
}

fn js_whitespace(character: char) -> bool {
    matches!(character, '\u{9}'..='\u{d}' | '\u{20}' | '\u{a0}' | '\u{1680}' |
        '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' |
        '\u{3000}' | '\u{feff}')
}
