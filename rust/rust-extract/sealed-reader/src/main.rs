use std::error::Error;
use std::path::Path;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let versions: serde_json::Value =
        serde_json::from_str(include_str!("../../../assets/product-versions.json"))?;
    let package = &versions["appServices"];
    let name = package["name"]
        .as_str()
        .ok_or("missing app services name")?;
    let version = package["version"]
        .as_str()
        .ok_or("missing app services version")?;
    let version = format!("{name}@{version}");
    #[cfg(all(any(unix, windows), feature = "sealed-first-index"))]
    if let [command, root] = args.as_slice()
        && command == "--index-first"
    {
        let report = semctx_rust_markdown_observe::index_first(Path::new(root), &version)?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    let [root] = args.as_slice() else {
        return Err("expected <repository>".into());
    };
    let canonical_time = time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
    );
    #[cfg(all(windows, feature = "sealed-recorded-reader"))]
    let observe = semctx_rust_markdown_observe::observe_sealed_status;
    #[cfg(not(all(windows, feature = "sealed-recorded-reader")))]
    let observe = semctx_rust_markdown_observe::observe_sealed_index;
    let seal = observe(Path::new(root), &version, |stamp: &str| {
        stamp.len() == 24 && time::PrimitiveDateTime::parse(stamp, canonical_time).is_ok()
    })?;
    println!("{}", semctx_canonical::canonical_json(&seal)?);
    Ok(())
}
