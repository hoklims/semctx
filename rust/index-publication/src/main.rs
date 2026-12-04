use std::{io, path::Path};

use semctx_canonical::canonical_json;
use semctx_index_publication::{SealInput, assemble_seal, prepare_publication};
use serde_json::json;

fn main() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next();
    if command.as_deref() == Some("publication".as_ref()) {
        let root = args.next().ok_or("repository root is required")?;
        if args.next().is_some() {
            return Err("unexpected publication arguments".to_owned());
        }
        let input =
            serde_json::from_reader(io::stdin().lock()).map_err(|error| error.to_string())?;
        let publication =
            prepare_publication(Path::new(&root), input).map_err(|error| format!("{error:?}"))?;
        println!(
            "{}",
            canonical_json(&json!({
                "metadata": publication.metadata,
                "seal": publication.seal
            }))?
        );
        return Ok(());
    }

    let input: Option<SealInput> =
        serde_json::from_reader(io::stdin().lock()).map_err(|error| error.to_string())?;
    if let Some(input) = input {
        let seal = assemble_seal(&input).map_err(|error| format!("{error:?}"))?;
        println!("{}", canonical_json(&seal)?);
    } else {
        println!("unavailable");
    }
    Ok(())
}
