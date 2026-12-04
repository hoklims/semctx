use semctx_python_extract::{PythonSource, extract_python};
use std::io::{self, Read};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let sources: Vec<PythonSource<'_>> = serde_json::from_str(&input)?;
    println!("{}", serde_json::to_string(&extract_python(&sources)?)?);
    Ok(())
}
