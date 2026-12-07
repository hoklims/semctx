use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use v8::{
    Context, ContextScope, FixedArray, Function, FunctionCallbackArguments, Global, HandleScope,
    Local, Module, ReturnValue,
};

fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

struct Retained {
    root: PathBuf,
    contents: BTreeMap<String, String>,
    reads: BTreeSet<String>,
    physical_request: Option<String>,
}

fn read_fixture(
    direct_types: bool,
) -> Result<(String, Retained, bool), Box<dyn std::error::Error>> {
    let mut input = Vec::new();
    io::stdin()
        .lock()
        .take(17 * 1024 * 1024 + 1)
        .read_to_end(&mut input)?;
    if input.len() > 17 * 1024 * 1024 {
        return Err("fixture input too large".into());
    }
    let request_digest = digest(&input);
    let mut input: Value = serde_json::from_slice(&input)?;
    let coverage = match input.get("physicalFlatTestCoverage") {
        None => false,
        Some(Value::Bool(true)) if input["physicalFlat"] == true => true,
        _ => return Err("invalid Windows physical dependency coverage mode".into()),
    };
    let physical_fields = if coverage { 4 } else { 3 };
    let physical_request = match input.get("physicalFlat") {
        None => None,
        Some(Value::Bool(true))
            if !direct_types
                && input
                    .as_object()
                    .is_some_and(|fields| fields.len() == physical_fields) =>
        {
            Some(request_digest)
        }
        _ => return Err("invalid Windows physical dependency request".into()),
    };
    let capture = input.get_mut("capture").ok_or("missing capture")?.take();
    let root = PathBuf::from(
        capture["root"]
            .as_str()
            .ok_or("missing exact fixture root")?,
    );
    let expected_root = std::env::args_os()
        .nth(3)
        .map(PathBuf::from)
        .ok_or("missing expected fixture root")?;
    if root != expected_root || !root.is_absolute() {
        return Err("unexpected fixture root".into());
    }
    if direct_types {
        if input.as_object().is_none_or(|fields| fields.len() != 1)
            || capture.get("retainedDependencyInventory").is_some()
            || capture.get("bareObservationWitness").is_some()
        {
            return Err("unexpected overlay in Windows direct-type request".into());
        }
        return Ok((
            serde_json::to_string(&capture)?,
            Retained {
                root,
                contents: BTreeMap::new(),
                reads: BTreeSet::new(),
                physical_request: None,
            },
            false,
        ));
    }
    let overlay = &mut input["overlay"];
    let meta = overlay["metadata"]
        .as_str()
        .ok_or("missing archive metadata")?;
    if digest(meta.as_bytes())
        != std::env::args()
            .nth(2)
            .ok_or("missing expected metadata pin")?
    {
        return Err("wrong archive metadata hash".into());
    }
    let metadata: Value = serde_json::from_str(meta)?;
    let inventory = metadata["files"]
        .as_object()
        .ok_or("wrong archive inventory")?;
    let contents: BTreeMap<String, String> = serde_json::from_value(overlay["contents"].take())?;
    if contents.len() != 582
        || !inventory
            .keys()
            .filter(|name| {
                name.ends_with("/package.json")
                    || name.ends_with("/tsconfig.json")
                    || name.ends_with(".d.ts")
                    || name.ends_with(".d.mts")
                    || name.ends_with(".d.cts")
            })
            .eq(contents.keys())
    {
        return Err("unexpected compiler dependency contents".into());
    }
    for (path, text) in &contents {
        let item = &inventory[path];
        if item[0].as_u64() != Some(text.len() as u64)
            || item[1].as_str() != Some(digest(text.as_bytes()).as_str())
        {
            return Err(format!("wrong dependency content {path}").into());
        }
    }
    Ok((
        serde_json::to_string(&capture)?,
        Retained {
            root,
            contents,
            reads: BTreeSet::new(),
            physical_request,
        },
        coverage,
    ))
}

const PHYSICAL_PROBE_SETUP: &str = r#"
(() => {
  const calls = new Set();
  const normalized = value => value.replaceAll(String.fromCharCode(92), "/");
  const prefix = normalized(globalThis.fixtureInput.root) + "/";
  const relative = input => {
    const path = normalized(input);
    return path.slice(0, prefix.length).toLowerCase() === prefix.toLowerCase()
      ? path.slice(prefix.length) : undefined;
  };
  globalThis.physicalDependencyProbe = (operation, input, result) => {
    if (typeof input !== "string") return;
    const path = relative(input);
    const scope = path?.toLowerCase();
    if (scope !== "node_modules" && !scope?.startsWith("node_modules/")) return;
    if (operation === "realpath" && typeof result === "string") {
      const target = relative(result);
      if (target === undefined) globalThis.refuseHost("physical dependency realpath escaped the repository");
      result = target;
    }
    calls.add(JSON.stringify([operation, path, result]));
    if (calls.size > 16384) globalThis.refuseHost("Windows physical dependency probe limit");
  };
  globalThis.resetPhysicalDependencyTrace = () => calls.clear();
  globalThis.physicalDependencyTrace = () => JSON.stringify([...calls].sort().map(call => JSON.parse(call)));
})();
"#;

fn physical_dependency_trace(
    scope: &mut HandleScope,
    global: Local<v8::Object>,
) -> Result<Value, Box<dyn std::error::Error>> {
    evaluate(
        scope,
        "globalThis.physicalDependencyResult = globalThis.physicalDependencyTrace();",
    )?;
    let probes = global_text(scope, global, "physicalDependencyResult")
        .ok_or("missing physical dependency trace")?;
    Ok(serde_json::from_str(&probes)?)
}

fn observed_compiler(mut source: String) -> Result<String, String> {
    for (operation, function, outcome) in [
        (
            "readFile",
            "readCompiler",
            "typeof result === \"string\" ? globalThis.hostSha(result) : null",
        ),
        ("fileExists", "compilerFileExists", "result"),
        ("directoryExists", "compilerDirectoryExists", "result"),
        ("realpath", "systemRealpath", "result"),
    ] {
        let field = format!("{operation}: {function},");
        if source.matches(&field).count() != 1 {
            return Err(format!(
                "Windows physical compiler host seam changed: {field}"
            ));
        }
        let wrapper = format!(
            "{operation}: (...args) => {{ const result = {function}(...args); \
                globalThis.physicalDependencyProbe(\"{operation}\", args[0], {outcome}); return result; }},"
        );
        source = source.replacen(&field, &wrapper, 1);
    }
    Ok(source)
}

fn read_dependency(scope: &mut HandleScope, args: FunctionCallbackArguments, mut out: ReturnValue) {
    let path = args.get(0).to_rust_string_lossy(scope);
    let Some(retained) = scope.get_slot_mut::<Retained>() else {
        return;
    };
    let Some(key) = Path::new(&path)
        .strip_prefix(&retained.root)
        .ok()
        .and_then(Path::to_str)
    else {
        return;
    };
    let key = key.replace(char::from(92), "/");
    let Some(text) = retained.contents.get(&key) else {
        return;
    };
    let data = text
        .strip_prefix(char::from_u32(0xfeff).unwrap())
        .unwrap_or(text)
        .to_owned();
    retained.reads.insert(key);
    if let Some(value) = v8::String::new(scope, &data) {
        out.set(value.into());
    }
}

fn host_hash(scope: &mut HandleScope, args: FunctionCallbackArguments, mut out: ReturnValue) {
    let text = args.get(0).to_rust_string_lossy(scope);
    if let Some(value) = v8::String::new(scope, &digest(text.as_bytes())) {
        out.set(value.into());
    }
}

fn compile<'s>(
    scope: &mut HandleScope<'s>,
    source: &str,
    label: &str,
) -> Option<Local<'s, Module>> {
    let label = v8::String::new(scope, label)?;
    let empty = v8::undefined(scope);
    let origin = v8::ScriptOrigin::new(
        scope,
        label.into(),
        0,
        0,
        false,
        0,
        empty.into(),
        false,
        false,
        true,
    );
    let text = v8::String::new(scope, source)?;
    v8::script_compiler::compile_module(
        scope,
        v8::script_compiler::Source::new(text, Some(&origin)),
    )
}

struct Modules(BTreeMap<&'static str, Global<Module>>);

fn resolve<'s>(
    context: Local<'s, Context>,
    specifier: Local<'s, v8::String>,
    _: Local<'s, FixedArray>,
    _: Local<'s, Module>,
) -> Option<Local<'s, Module>> {
    let scope = &mut unsafe { v8::CallbackScope::new(context) };
    let name = specifier.to_rust_string_lossy(scope);
    if let Some(module) = scope
        .get_slot::<Modules>()
        .and_then(|modules| modules.0.get(name.as_str()).cloned())
    {
        return Some(Local::new(scope, &module));
    }
    let message = v8::String::new(scope, &format!("Unretained module {name}")).expect("diagnostic");
    scope.throw_exception(message.into());
    None
}

fn evaluate(scope: &mut HandleScope, source: &str) -> Result<(), String> {
    let tc = &mut v8::TryCatch::new(scope);
    let result = v8::String::new(tc, source)
        .and_then(|text| v8::Script::compile(tc, text, None))
        .and_then(|script| script.run(tc));
    if result.is_some() {
        return Ok(());
    }
    Err(tc
        .exception()
        .map(|value| value.to_rust_string_lossy(tc))
        .unwrap_or_else(|| "JavaScript script terminated".into()))
}

fn install_text(
    scope: &mut HandleScope,
    global: Local<v8::Object>,
    name: &str,
    text: &str,
) -> Option<bool> {
    let name = v8::String::new(scope, name)?;
    let text = v8::String::new(scope, text)?;
    global.set(scope, name.into(), text.into())
}

fn global_text(scope: &mut HandleScope, global: Local<v8::Object>, name: &str) -> Option<String> {
    let key = v8::String::new(scope, name)?;
    let value = global.get(scope, key.into())?;
    if value.is_undefined() {
        return None;
    }
    Some(value.to_rust_string_lossy(scope))
}

#[repr(align(16))]
struct AlignedIcu([u8; 1690816]);
static ICU_DATA: AlignedIcu = AlignedIcu(*include_bytes!("../icu73.dat"));

fn init_v8() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("SEMCTX_DIAGNOSTIC_ICU").as_deref() == Ok("1") {
        v8::icu::set_common_data_73(&ICU_DATA.0)
            .map_err(|status| format!("ICU registration refused with {status}"))?;
    }
    v8::V8::set_flags_from_string("--max-old-space-size=768 --no-expose-wasm");
    v8::V8::initialize_platform(v8::new_default_platform(2, false).make_shared());
    v8::V8::initialize();
    Ok(())
}

fn locale_probe() -> Result<(), Box<dyn std::error::Error>> {
    init_v8()?;
    let mut isolate = v8::Isolate::new(Default::default());
    let scope = &mut HandleScope::new(&mut isolate);
    let context = Context::new(scope);
    let scope = &mut ContextScope::new(scope, context);
    let code =
        v8::String::new(scope, r#"'a'.localeCompare('b','en')"#).ok_or("locale control source")?;
    let result = v8::Script::compile(scope, code, None)
        .and_then(|script| script.run(scope))
        .ok_or("locale comparison refused")?;
    assert_eq!(result.int32_value(scope), Some(-1));
    println!(r#"{{"localeCompare":-1}}"#);
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("--probe-locale") {
        return locale_probe();
    }
    let script_assets = PathBuf::from(std::env::args().nth(1).ok_or("missing fixed host assets")?);
    let frozen = PathBuf::from(
        std::env::args_os()
            .nth(4)
            .ok_or("missing exact compiler directory")?,
    );
    let asset = |path: &str| std::fs::read_to_string(script_assets.join(path));
    let pinned = |name: &str, want: &str| -> Result<String, Box<dyn std::error::Error>> {
        let data = std::fs::read(frozen.join(name))?;
        if digest(&data) != want {
            return Err(format!("wrong producer asset {name}").into());
        }
        Ok(String::from_utf8(data)?)
    };
    let compiler = pinned(
        "typescript.js",
        "3ae902c92cc44dace175c0e69e13a4b0899f6983c6121d76b9ab8dd5795e7675",
    )?;
    let analyzer_pin = include_str!("../producer-inputs")
        .lines()
        .find_map(|line| line.strip_suffix(" analyzer.js"))
        .ok_or("missing analyzer producer pin")?;
    let analyzer = pinned("analyzer.js", analyzer_pin)?;
    let direct_types_pin = digest(include_bytes!("../direct-types-profile.json"));
    let direct_types = std::env::args_os()
        .nth(2)
        .is_some_and(|profile| profile == direct_types_pin.as_str());
    let (capture, retained, coverage) = read_fixture(direct_types)?;
    let physical = retained.physical_request.is_some();
    let coverage_pin = include_str!("../flat-test-coverage.sha256").trim();
    let coverage_module = if coverage {
        Some(pinned("flat-test-coverage.js", coverage_pin)?)
    } else {
        None
    };
    let compiler_host = asset("compiler.js")?;
    let compiler_host = if physical {
        observed_compiler(compiler_host)?
    } else {
        compiler_host
    };
    let modules=[
        ("node:path",asset("win32.js")?),("./posix.js",asset("posix.js")?),("node:fs",asset("fs.js")?),("node:crypto",asset("crypto.js")?),("typescript",compiler_host),
        ("node:fs/promises","const deny=()=>refuseHost('node:fs/promises'); export {deny as lstat,deny as readFile,deny as readdir};".into()),
        ("node:os","export function tmpdir(){return refuseHost('node:os.tmpdir');}".into()),
        ("node:child_process","const deny=()=>refuseHost('node:child_process'); export {deny as execFileSync,deny as spawnSync,deny as spawn};".into()),
        ("bun:sqlite","export class Database{constructor(){refuseHost('bun:sqlite');}}".into()),
        ("node:module","export const builtinModules=Object.freeze(JSON.parse(hostBuiltinModules)); export const isBuiltin=()=>refuseHost('node:module.isBuiltin');".into()),
    ];
    init_v8()?;
    let mut isolate = v8::Isolate::new(Default::default());
    let terminator = isolate.thread_safe_handle();
    let (finish, wait) = std::sync::mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        if wait.recv_timeout(Duration::from_secs(8))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            terminator.terminate_execution();
        }
    });
    let started = Instant::now();
    isolate.set_slot(retained);
    let scope = &mut HandleScope::new(&mut isolate);
    let context = Context::new(scope);
    context.set_allow_generation_from_strings(false);
    let scope = &mut ContextScope::new(scope, context);
    let global = context.global(scope);
    for (key, value) in [
        ("fixtureText", capture.as_str()),
        ("hostPlatform", "win32"),
        ("hostBuiltinModules", &asset("builtin-modules.json")?),
    ] {
        if install_text(scope, global, key, value) != Some(true) {
            return Err("cannot install exact host text".into());
        }
    }
    for (name, callback) in [
        ("hostSha", Function::new(scope, host_hash)),
        (
            "readRetainedDependency",
            Function::new(scope, read_dependency),
        ),
    ] {
        let key = v8::String::new(scope, name).ok_or("callback name too large")?;
        if global.set(
            scope,
            key.into(),
            callback.ok_or("cannot create closed host callback")?.into(),
        ) != Some(true)
        {
            return Err("cannot install callback".into());
        }
    }
    evaluate(
        scope,
        if direct_types {
            "globalThis.capturedEvaluation=false;globalThis.publicationRows=true;globalThis.publicationRootAdr=false;globalThis.publicationDirectTypeClaims=true;"
        } else if coverage {
            "globalThis.capturedEvaluation=false;globalThis.publicationRows=true;globalThis.publicationRootAdr=false;globalThis.publicationDirectTypeClaims=true;globalThis.publicationIncludeRetainedTests=true;"
        } else {
            "globalThis.capturedEvaluation=false;globalThis.publicationRows=false;globalThis.publicationRootAdr=false;"
        },
    )?;
    evaluate(scope, &asset("runtime-setup.js")?)?;
    evaluate(scope, &asset("globals.js")?)?;
    if physical {
        evaluate(scope, PHYSICAL_PROBE_SETUP)?;
    }
    evaluate(scope, &compiler)?;
    let compiler_elapsed = started.elapsed();
    let imports = modules
        .into_iter()
        .map(|(name, text)| {
            let result = compile(scope, &text, name)
                .ok_or(format!("cannot compile retained module {name}"))?;
            Ok::<_, String>((name, Global::new(scope, result)))
        })
        .collect::<Result<_, _>>()?;
    scope.set_slot(Modules(imports));
    let tc = &mut v8::TryCatch::new(scope);
    let entry = compile(tc, &analyzer, "analyzer").ok_or("cannot compile exact analyzer")?;
    if entry.instantiate_module(tc, resolve) != Some(true) {
        return Err(tc
            .exception()
            .map(|v| v.to_rust_string_lossy(tc))
            .unwrap_or_else(|| "cannot link retained analyzer".into())
            .into());
    }
    let result = entry.evaluate(tc).ok_or("analyzer evaluation terminated")?;
    tc.perform_microtask_checkpoint();
    let promise = Local::<v8::Promise>::try_from(result)?;
    if promise.state() != v8::PromiseState::Fulfilled {
        return Err(promise.result(tc).to_rust_string_lossy(tc).into());
    }
    if let Some(reason) = global_text(tc, global, "rejectedHostOperation")
        .or_else(|| global_text(tc, global, "rejectedCasePath"))
    {
        return Err(reason.into());
    }
    let output = global_text(tc, global, "analysis").ok_or("no analyzer output")?;
    let probes = if physical {
        Some(physical_dependency_trace(tc, global)?)
    } else {
        None
    };
    let retained = tc
        .get_slot_mut::<Retained>()
        .ok_or("lost retained contents")?;
    let request = retained.physical_request.clone();
    let reads = std::mem::take(&mut retained.reads);
    let mut trace = serde_json::json!({"engine":v8::V8::get_version(),"compilerLoadMs":compiler_elapsed.as_millis(),"elapsedMs":started.elapsed().as_millis(),"reads":reads});
    if let Some(request) = request {
        let stdout_digest = digest(format!("{output}\n").as_bytes());
        trace["windowsPhysicalFlatReadObservation"] = serde_json::json!({
            "requestSha256": request,
            "stdoutSha256": stdout_digest,
            "probes": probes.ok_or("missing physical dependency probes")?,
        });
        if let Some(source) = coverage_module {
            evaluate(tc, "globalThis.resetPhysicalDependencyTrace()")?;
            let proof = compile(tc, &source, "flat-test-coverage")
                .ok_or("cannot compile retained TypeScript test coverage proof")?;
            if proof.instantiate_module(tc, resolve) != Some(true) {
                return Err("cannot link retained TypeScript test coverage proof".into());
            }
            let evaluation = proof
                .evaluate(tc)
                .ok_or("retained TypeScript test coverage evaluation terminated")?;
            tc.perform_microtask_checkpoint();
            let promise = Local::<v8::Promise>::try_from(evaluation)?;
            if promise.state() != v8::PromiseState::Fulfilled {
                return Err(promise.result(tc).to_rust_string_lossy(tc).into());
            }
            if let Some(reason) = global_text(tc, global, "rejectedHostOperation")
                .or_else(|| global_text(tc, global, "rejectedCasePath"))
            {
                return Err(reason.into());
            }
            let receipt = global_text(tc, global, "flatTestCoverageProof")
                .ok_or("missing retained TypeScript test coverage proof")?;
            let receipt: Value = serde_json::from_str(&receipt)?;
            if serde_json::from_str::<Value>(&output)?["claimVerdict"] != "direct-types"
                || receipt["verdict"] != "direct-types-with-zero-test-coverage"
                || !receipt["configurations"].is_object()
            {
                return Err("retained TypeScript test coverage proof refused".into());
            }
            let proof_calls = physical_dependency_trace(tc, global)?;
            let retained = tc.get_slot::<Retained>().ok_or("lost retained contents")?;
            trace["flatTestCoverageProof"] = serde_json::json!({
                "requestSha256": request, "stdoutSha256": stdout_digest,
                "ledgerSha256": std::env::args().nth(2).ok_or("missing expected metadata pin")?,
                "proofModuleSha256": coverage_pin, "verdict": receipt["verdict"],
                "configurations": receipt["configurations"], "calls": proof_calls, "reads": retained.reads,
            });
        }
    }
    let _ = finish.send(());
    let _ = watchdog.join();
    eprintln!("{trace}");
    println!("{output}");
    Ok(())
}
