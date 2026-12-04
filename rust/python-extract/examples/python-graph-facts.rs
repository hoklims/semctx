use semctx_python_extract::{PythonGraphInput, python_graph_facts};
use std::io::{self, Read};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let input: PythonGraphInput<'_> = serde_json::from_str(&input)?;
    let value = python_graph_facts(&input)?;
    println!("{}", semctx_canonical::canonical_json(&value)?);
    Ok(())
}
