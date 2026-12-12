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

#[cfg(feature = "pyproject-root-experiment")]
const REUSE_ENTRY_LIMIT: usize = 1024 * 1024;
#[cfg(feature = "pyproject-root-experiment")]
const REUSE_ENTRIES: usize = 2;

#[cfg(feature = "pyproject-root-experiment")]
struct Extraction {
    input: String,
    output: String,
}

#[cfg(feature = "pyproject-root-experiment")]
thread_local! {
    static WORKSPACE_EXTRACTIONS: std::cell::RefCell<Option<Vec<Extraction>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(feature = "pyproject-root-experiment")]
struct WorkspaceExtractionScope(Option<Vec<Extraction>>);

#[cfg(feature = "pyproject-root-experiment")]
impl Drop for WorkspaceExtractionScope {
    fn drop(&mut self) {
        WORKSPACE_EXTRACTIONS.set(self.0.take());
    }
}

#[cfg(feature = "pyproject-root-experiment")]
pub(super) fn with_workspace_extraction_reuse<T>(operation: impl FnOnce() -> T) -> T {
    let _scope = WorkspaceExtractionScope(WORKSPACE_EXTRACTIONS.replace(Some(Vec::new())));
    operation()
}

#[cfg(feature = "pyproject-root-experiment")]
fn reuse_extraction(
    input: String,
    evaluate: impl FnOnce(&str) -> Result<String, Box<dyn std::error::Error>>,
) -> Result<String, Box<dyn std::error::Error>> {
    if input.len() > REUSE_ENTRY_LIMIT {
        return evaluate(&input);
    }
    let reusable = WORKSPACE_EXTRACTIONS.with_borrow(|scope| {
        scope
            .as_ref()?
            .iter()
            .find(|entry| entry.input == input)
            .map(|entry| entry.output.clone())
    });
    if let Some(output) = reusable {
        return Ok(output);
    }
    let output = evaluate(&input)?;
    if output.len() <= REUSE_ENTRY_LIMIT {
        WORKSPACE_EXTRACTIONS.with_borrow_mut(|scope| {
            if let Some(entries) = scope
                .as_mut()
                .filter(|entries| entries.len() < REUSE_ENTRIES)
            {
                entries.push(Extraction {
                    input,
                    output: output.clone(),
                });
            }
        });
    }
    Ok(output)
}

pub(super) fn call(input: String) -> Result<String, Box<dyn std::error::Error>> {
    if input.len() as u64 > INPUT_LIMIT {
        return Err("input exceeds capture limit".into());
    }
    #[cfg(feature = "pyproject-root-experiment")]
    {
        reuse_extraction(input, evaluate)
    }
    #[cfg(not(feature = "pyproject-root-experiment"))]
    evaluate(&input)
}

fn evaluate(input: &str) -> Result<String, Box<dyn std::error::Error>> {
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

#[cfg(all(test, feature = "pyproject-root-experiment"))]
#[test]
fn reuses_only_complete_successful_inputs_in_the_current_workspace_scope()
-> Result<(), Box<dyn std::error::Error>> {
    let eval = |text: &str| Ok(text.to_owned());
    let unexpected = |_: &str| -> Result<String, Box<dyn std::error::Error>> {
        panic!("same captured input should be reused")
    };
    with_workspace_extraction_reuse(|| -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(reuse_extraction("before".to_owned(), eval)?, "before");
        assert_eq!(reuse_extraction("before".to_owned(), unexpected)?, "before");
        assert!(reuse_extraction("change".to_owned(), |_| Err("parser failed".into())).is_err());
        assert_eq!(reuse_extraction("change".to_owned(), eval)?, "change");
        assert_eq!(reuse_extraction("change".to_owned(), unexpected)?, "change");
        for _ in 0..2 {
            assert_eq!(reuse_extraction("third".to_owned(), eval)?, "third");
        }
        Ok(())
    })?;
    assert_eq!(
        reuse_extraction("before".to_owned(), |_| Ok("new command".to_owned()))?,
        "new command"
    );
    with_workspace_extraction_reuse(|| -> Result<(), Box<dyn std::error::Error>> {
        let large = "x".repeat(REUSE_ENTRY_LIMIT + 1);
        assert_eq!(
            reuse_extraction("large result".to_owned(), |_| Ok(large.clone()))?,
            large
        );
        assert_eq!(
            reuse_extraction("large result".to_owned(), eval)?,
            "large result"
        );
        assert_eq!(
            reuse_extraction(large.clone(), |_| Ok("uncached input".to_owned()))?,
            "uncached input"
        );
        assert_eq!(
            reuse_extraction(large, |_| Ok("fresh capture".to_owned()))?,
            "fresh capture"
        );
        Ok(())
    })
}
