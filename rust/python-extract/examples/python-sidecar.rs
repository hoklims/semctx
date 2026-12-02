#[cfg(any(unix, windows))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::args_os()
        .nth(1)
        .ok_or("expected repository root")?;
    let root = std::path::Path::new(&root);
    let analysis = if std::env::args_os()
        .nth(2)
        .is_some_and(|flag| flag == "--setup-polyglot")
    {
        semctx_python_extract::python_setup_polyglot_fragment(root)?
    } else {
        semctx_python_extract::python_sidecar(root)?
    };
    println!("{}", semctx_canonical::canonical_json(&analysis)?);
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn main() -> Result<(), &'static str> {
    Err("native Python acquisition unavailable on this platform")
}
