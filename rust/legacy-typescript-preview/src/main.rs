#[cfg(any(target_os = "macos", target_os = "linux"))]
use rquickjs::{
    Context, Function, Module, Runtime,
    loader::{BuiltinLoader, BuiltinResolver},
};
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod capture;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use sha2::{Digest, Sha256};
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (root, timestamp, system_witness, captured_evaluation) = match args.as_slice() {
        [flag, root] if flag == "--captured-evaluation" => (root, "", false, true),
        [root, timestamp] => (root, timestamp.to_str().ok_or("invalid capture time")?, false, false),
        [flag, root, timestamp] if flag == "--system-witness" => (root, timestamp.to_str().ok_or("invalid capture time")?, true, false),
        _ => return Err(
            "usage: semctx-legacy-ts-observe [--system-witness] <root> <captured-at> | --captured-evaluation <root>".into(),
        ),
    };
    let capture = capture::observe(
        std::path::Path::new(root),
        timestamp,
        include_bytes!(concat!(env!("OUT_DIR"), "/sdk.json")),
    )?;
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(192 * 1024 * 1024);
    runtime.set_max_stack_size(4 * 1024 * 1024);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    runtime.set_interrupt_handler(Some(Box::new(move || {
        std::time::Instant::now() >= deadline
    })));
    let platform = if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let modules: &[(&str, &[u8])] = &[
        ("node:path", include_bytes!("../assets/posix.js")), ("node:fs",include_bytes!("../assets/fs.js")),
        ("node:crypto",include_bytes!("../assets/crypto.js")), ("typescript",include_bytes!("../assets/compiler.js")),
        ("node:fs/promises", b"const denied = () => { return refuseHost('node:fs/promises'); }; export { denied as lstat, denied as readFile, denied as readdir };"),
        ("node:os", b"export function tmpdir() { return refuseHost('node:os.tmpdir'); }"),
        ("node:child_process", b"const denied = () => { return refuseHost('node:child_process'); }; export { denied as execFileSync, denied as spawnSync, denied as spawn };"),
        ("bun:sqlite", b"export class Database { constructor() { refuseHost('bun:sqlite'); } }"),
        ("node:module",b"export const builtinModules = Object.freeze(JSON.parse(hostBuiltinModules)); export const isBuiltin = () => refuseHost('node:module.isBuiltin');"),
    ];
    let (resolver, loader) = modules.iter().fold(
        (BuiltinResolver::default(), BuiltinLoader::default()),
        |(r, l), (name, code)| (r.with_module(*name), l.with_module(*name, *code)),
    );
    runtime.set_loader(resolver, loader);
    let context = Context::full(&runtime)?;
    context.with(|ctx| -> rquickjs::Result<()> {
        ctx.globals().set("fixtureText",capture)?;
        ctx.globals().set("capturedEvaluation",captured_evaluation)?;
        ctx.globals().set("hostPlatform",platform)?;
        ctx.globals().set("hostBuiltinModules",include_str!("../assets/builtin-modules.json"))?;
        ctx.globals().set("hostSha", Function::new(ctx.clone(), |text: String| format!("{:x}", Sha256::digest(text.as_bytes())))?)?;
        ctx.eval::<(), _>("globalThis.module = { exports: {} }; globalThis.fixtureInput = JSON.parse(fixtureText); globalThis.process = new Proxy({ platform: hostPlatform, nextTick: undefined, env: new Proxy({}, { get(_target, key) { if (key === \"LOG\") { traceHost(\"process.env.LOG absent\"); return undefined; } return refuseHost(\"process.env.\" + String(key)); } }) }, { get(target,key) { if (Object.hasOwn(target,key)) return target[key]; return refuseHost('process.'+String(key)); } }); globalThis.Bun = new Proxy({ Glob: class { constructor(pattern) { this.pattern=pattern; if (!['**/*.test.ts','**/*.spec.ts','test/**/*.ts'].includes(pattern)) refuseHost('Bun.Glob for '+pattern); } match(path) { if (this.pattern === 'test/**/*.ts') return path.startsWith('test/') && path.endsWith('.ts'); return path.endsWith(this.pattern.slice(4)); } } }, { get(target,key) { if (Object.hasOwn(target,key)) return target[key]; return refuseHost('Bun.'+String(key)); } });")?;
        if let Err(error) = ctx.eval::<(), _>(include_bytes!("../assets/globals.js").as_slice()) {
            eprintln!("{:?}", ctx.catch()); return Err(error);
        }
        ctx.eval::<(), _>(include_bytes!(concat!(env!("OUT_DIR"), "/typescript.js")).as_slice())?;
        let entry = if system_witness {
            include_bytes!("../assets/system-witness.js").as_slice()
        } else {
            include_bytes!(concat!(env!("OUT_DIR"), "/analyzer.js")).as_slice()
        };
        let p = match Module::evaluate(ctx.clone(), "analyzer", entry) {
            Ok(promise) => promise, Err(error) => { eprintln!("{:?}",ctx.catch()); return Err(error); }
        };
        let outcome = p.finish::<()>();
        if let Some(reason) = ctx.globals().get::<_, Option<String>>("rejectedHostOperation")? {
            eprintln!("Unimplemented fixture host operation: {reason}");
            return Err(rquickjs::Error::Unknown);
        }
        if let Some(reason) = ctx.globals().get::<_, Option<String>>("rejectedCasePath")? {
            eprintln!("{reason}");
            return Err(rquickjs::Error::Unknown);
        }
        if let Err(e) = outcome { eprintln!("{:?}",ctx.catch()); return Err(e); }
        let trace: String = ctx.eval("JSON.stringify(hostTrace)")?;
        eprintln!("Fixture host trace: {trace}");
        let result: String = ctx.globals().get("analysis")?;
        println!("{result}");
        Ok(())
    })?;
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn main() -> Result<(), &'static str> {
    Err("legacy TypeScript preview requires macOS or Linux")
}
