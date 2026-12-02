use semctx_python_extract::{PythonSource, ReferenceRequired, extract_python};
use std::error::Error;

#[test]
fn replays_lezer_extractor_outputs() -> Result<(), Box<dyn Error>> {
    for (input, expected) in [
        (
            include_str!("fixtures/python-crlf-unicode.stdin"),
            include_str!("fixtures/python-crlf-unicode.stdout"),
        ),
        (
            include_str!("fixtures/python-import-forms.stdin"),
            include_str!("fixtures/python-import-forms.stdout"),
        ),
        (
            include_str!("fixtures/python-marked-decorated-declarations.stdin"),
            include_str!("fixtures/python-marked-decorated-declarations.stdout"),
        ),
        (
            include_str!("fixtures/python-nested-comment-evidence.stdin"),
            include_str!("fixtures/python-nested-comment-evidence.stdout"),
        ),
        (
            include_str!("fixtures/python-pluggy-corpus.stdin"),
            include_str!("fixtures/python-pluggy-corpus.stdout"),
        ),
        (
            include_str!("fixtures/python-real-repository.stdin"),
            include_str!("fixtures/python-real-repository.stdout"),
        ),
        (
            include_str!("fixtures/python-reversed-discovery.stdin"),
            include_str!("fixtures/python-reversed-discovery.stdout"),
        ),
    ] {
        let sources: Vec<PythonSource<'_>> = serde_json::from_str(input)?;
        assert_eq!(
            serde_json::to_string(&extract_python(&sources)?)?,
            expected.trim_end_matches('\n')
        );
    }
    Ok(())
}

#[test]
fn refuses_the_whole_batch_when_the_reference_is_needed() {
    let source = |text: &'static str| {
        [PythonSource {
            rel_path: "src/fixture.py".into(),
            source: text.into(),
        }]
    };
    assert_eq!(
        extract_python(&source("def broken(")),
        Err(ReferenceRequired::Syntax)
    );
    assert_eq!(
        extract_python(&source("from pkg import *\n")),
        Err(ReferenceRequired::Import)
    );
    assert_eq!(
        extract_python(&source("exec('import target')\n")),
        Err(ReferenceRequired::RuntimeImport)
    );
    assert_eq!(
        extract_python(&source(
            "import importlib.util as loader\nloader.import_module('external')\n"
        )),
        Err(ReferenceRequired::RuntimeImport)
    );
    assert_eq!(
        extract_python(&[PythonSource {
            rel_path: "../fixture.py".into(),
            source: "".into()
        }]),
        Err(ReferenceRequired::Path)
    );
    assert_eq!(
        extract_python(&[
            PythonSource {
                rel_path: "src/fixture.py".into(),
                source: "".into()
            },
            PythonSource {
                rel_path: "./src/fixture.py".into(),
                source: "".into()
            },
        ]),
        Err(ReferenceRequired::DuplicatePath)
    );
}
