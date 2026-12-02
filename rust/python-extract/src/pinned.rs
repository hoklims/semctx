use rquickjs::loader::{BuiltinLoader, BuiltinResolver};
use rquickjs::{Context, Function, Module, Runtime};

use std::time::{Duration, Instant};

const TIME_LIMIT: Duration = Duration::from_secs(2);
const INPUT_LIMIT: u64 = 1024 * 1024;
const ANALYZER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/", "analyzer-esm.js"));
const MODULES: &[(&str, &[u8])] = &[
    (
        "@lezer/python",
        include_bytes!(concat!(env!("OUT_DIR"), "/", "python.js")),
    ),
    (
        "@lezer/common",
        include_bytes!(concat!(env!("OUT_DIR"), "/", "common.js")),
    ),
    (
        "@lezer/highlight",
        include_bytes!(concat!(env!("OUT_DIR"), "/", "highlight.js")),
    ),
    (
        "@lezer/lr",
        include_bytes!(concat!(env!("OUT_DIR"), "/", "lr.js")),
    ),
];

pub(super) fn call(input: String) -> Result<String, Box<dyn std::error::Error>> {
    if input.len() as u64 > INPUT_LIMIT {
        return Err("input exceeds capture limit".into());
    }
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(32 * 1024 * 1024);
    runtime.set_max_stack_size(512 * 1024);
    let deadline = Instant::now() + TIME_LIMIT;
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
    let (resolver, loader) = MODULES.iter().fold(
        (BuiltinResolver::default(), BuiltinLoader::default()),
        |(resolver, loader), (name, bytes)| {
            (
                resolver.with_module(*name),
                loader.with_module(*name, *bytes),
            )
        },
    );
    runtime.set_loader(resolver, loader);
    let context = Context::full(&runtime)?;
    let output = context.with(|ctx| -> rquickjs::Result<String> {
        Module::evaluate(ctx.clone(), "analyzer", ANALYZER)?.finish::<()>()?;
        let extract: Function = ctx.globals().get("extractPinnedPython")?;
        extract.call((input,))
    })?;
    Ok(output)
}

#[test]
fn runtime_exposes_no_ambient_host_namespace() -> rquickjs::Result<()> {
    let runtime = Runtime::new()?;
    let (resolver, loader) = MODULES.iter().fold(
        (BuiltinResolver::default(), BuiltinLoader::default()),
        |(resolver, loader), (name, bytes)| {
            (
                resolver.with_module(*name),
                loader.with_module(*name, *bytes),
            )
        },
    );
    runtime.set_loader(resolver, loader);
    let context = Context::full(&runtime)?;
    context.with(|ctx| -> rquickjs::Result<()> {
        assert!(ctx.eval::<bool, _>("['process','Bun','Deno','require','fetch','std','os'].every(key => typeof globalThis[key] === 'undefined')")?);
        assert!(Module::evaluate(ctx.clone(), "host-attempt", b"import 'node:fs';".as_slice())
            .and_then(|promise| promise.finish::<()>())
            .is_err());
        Ok(())
    })
}

#[test]
fn runtime_limits_are_enforced_at_startup() -> rquickjs::Result<()> {
    for (memory, stack, abort, exercise) in [
        (32 * 1024 * 1024, 512 * 1024, true, "while (true) {}"),
        (
            32 * 1024 * 1024,
            512 * 1024,
            false,
            "new Uint8Array(64 * 1024 * 1024)",
        ),
        (
            32 * 1024 * 1024,
            512 * 1024,
            false,
            "(function recurse() { recurse() })()",
        ),
    ] {
        let runtime = Runtime::new()?;
        runtime.set_memory_limit(memory);
        runtime.set_max_stack_size(stack);
        runtime.set_interrupt_handler(Some(Box::new(move || abort)));
        let context = Context::full(&runtime)?;
        assert!(
            context.with(|ctx| ctx.eval::<(), _>(exercise)).is_err(),
            "{exercise}"
        );
    }
    Ok(())
}

#[test]
fn configured_wall_clock_interrupt() -> rquickjs::Result<()> {
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(32 * 1024 * 1024);
    runtime.set_max_stack_size(512 * 1024);
    let began = Instant::now();
    runtime.set_interrupt_handler(Some(Box::new(move || began.elapsed() >= TIME_LIMIT)));
    let context = Context::full(&runtime)?;
    assert!(
        context
            .with(|ctx| ctx.eval::<(), _>("while (true) {}"))
            .is_err()
    );
    let elapsed = began.elapsed();
    assert!(elapsed >= TIME_LIMIT);
    eprintln!("engine interrupted after {elapsed:?}");
    Ok(())
}
