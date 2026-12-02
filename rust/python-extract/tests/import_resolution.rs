use semctx_python_extract::{PythonSource, extract_python, resolve_python_imports};
use std::error::Error;

#[test]
fn replays_selected_scope_imports() -> Result<(), Box<dyn Error>> {
    for (input, expected) in [
        (
            include_str!("fixtures/import-resolution/python-selected-imports.stdin"),
            include_str!("fixtures/import-resolution/python-selected-imports.stdout"),
        ),
        (
            include_str!("fixtures/import-resolution/python-ambiguous-imports.stdin"),
            include_str!("fixtures/import-resolution/python-ambiguous-imports.stdout"),
        ),
        (
            include_str!("fixtures/import-resolution/python-no-imports.stdin"),
            include_str!("fixtures/import-resolution/python-no-imports.stdout"),
        ),
        (
            include_str!("fixtures/python-pluggy-corpus.stdin"),
            include_str!("fixtures/import-resolution/python-pluggy-imports.stdout"),
        ),
    ] {
        let sources: Vec<PythonSource<'_>> = serde_json::from_str(input)?;
        assert_eq!(
            serde_json::to_string(&resolve_python_imports(&extract_python(&sources)?))?,
            expected.trim_end_matches('\n')
        );
    }
    Ok(())
}
