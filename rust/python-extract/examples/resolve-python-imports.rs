use semctx_python_extract::{PythonSource, extract_python, resolve_python_imports};
use std::io::{self, Read};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let sources: Vec<PythonSource<'_>> = serde_json::from_str(&input)?;
    let extraction = extract_python(&sources)?;
    println!(
        "{}",
        serde_json::to_string(&resolve_python_imports(&extraction))?
    );
    Ok(())
}
