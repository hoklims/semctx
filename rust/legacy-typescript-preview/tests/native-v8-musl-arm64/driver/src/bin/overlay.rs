use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use v8::{
    Context, ContextScope, FixedArray, Function, FunctionCallbackArguments, Global, Local, Module,
    PinScope, ReturnValue,
};

fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

const CLAIM_PROOF_PIN: &str = include_str!("../../dependency-free-claim-proof.sha256");

struct Retained {
    root: PathBuf,
    contents: BTreeMap<String, String>,
    reads: BTreeSet<String>,
    dependency_free: bool,
    request_sha256: String,
    ledger_sha256: String,
}

const ZOD_DIAGNOSTIC_LEDGER: &str =
    "2199e32d18905dace65ccf9ce3b951cd3bd708be187592b76f2de1c9e9c4ba91";

fn read_fixture(
    sdk: &Value,
    installed_zod: bool,
    flat_dependencies: bool,
) -> Result<(String, Retained), Box<dyn std::error::Error>> {
    let mut input = Vec::new();
    io::stdin()
        .lock()
        .take(17 * 1024 * 1024 + 1)
        .read_to_end(&mut input)?;
    if input.len() > 17 * 1024 * 1024 {
        return Err("fixture input too large".into());
    }
    let request_sha256 = digest(&input);
    let mut input: Value = serde_json::from_slice(&input)?;
    let capture = input.get_mut("capture").ok_or("missing capture")?.take();
    let root = PathBuf::from(
        capture["root"]
            .as_str()
            .ok_or("missing exact fixture root")?,
    );
    if Some(root.as_os_str()) != std::env::args_os().nth(2).as_deref() {
        return Err("unexpected fixture root".into());
    }
    if capture.get("libraries") != Some(sdk) {
        return Err("wrong SDK in capture".into());
    }
    let overlay = &mut input["overlay"];
    let metadata_value = overlay["metadata"].take();
    let meta = metadata_value.as_str().ok_or("missing archive metadata")?;
    let ledger_digest = digest(meta.as_bytes());
    if ledger_digest
        != std::env::args()
            .nth(1)
            .ok_or("missing expected metadata pin")?
    {
        return Err("wrong archive metadata hash".into());
    }
    let metadata: Value = serde_json::from_str(meta)?;
    let inventory = metadata["files"]
        .as_object()
        .ok_or("wrong archive inventory")?;
    let contents: BTreeMap<String, String> = serde_json::from_value(overlay["contents"].take())?;
    let dependency_free =
        ledger_digest == "08f63901379a060ac37780e468dedcedeafef491f59d18f713fab40dc950ca82";
    if flat_dependencies {
        validate_flat_ledger(meta, &metadata, &capture, &contents)?;
    } else if installed_zod {
        let directories = metadata["directories"]
            .as_array()
            .ok_or("missing Zod diagnostic directories")?;
        if ledger_digest != ZOD_DIAGNOSTIC_LEDGER
            || inventory.len() != 840
            || directories.len() != 31
            || contents.len() != 258
            || !inventory
                .keys()
                .filter(|name| readable_dependency(name))
                .eq(contents.keys())
            || capture["retainedDependencyInventory"]
                != serde_json::json!({"files": inventory.keys().collect::<Vec<_>>(), "dirs": directories})
        {
            return Err("unexpected Zod diagnostic inventory".into());
        }
    } else if dependency_free {
        if !inventory.is_empty()
            || !contents.is_empty()
            || metadata["directories"] != serde_json::json!([])
            || capture["retainedDependencyInventory"] != serde_json::json!({"files":[],"dirs":[]})
        {
            return Err("unexpected dependency-free compiler inventory".into());
        }
    } else if contents.len() != 582
        || !inventory
            .keys()
            .filter(|name| readable_dependency(name))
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
            dependency_free,
            request_sha256,
            ledger_sha256: ledger_digest,
        },
    ))
}

fn validate_flat_ledger(
    raw: &str,
    metadata: &Value,
    capture: &Value,
    contents: &BTreeMap<String, String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let files = metadata["files"].as_object().ok_or("missing flat files")?;
    let directories: BTreeSet<String> = serde_json::from_value(metadata["directories"].clone())?;
    if raw
        != serde_json::to_string(&serde_json::json!({"directories": directories, "files": files}))?
        || files.is_empty()
        || files.len() + directories.len() > 1024
        || !directories.contains("node_modules")
        || capture["retainedDependencyInventory"]
            != serde_json::json!({"files": files.keys().collect::<Vec<_>>(), "dirs": directories})
        || !files
            .keys()
            .filter(|path| readable_dependency(path))
            .eq(contents.keys())
    {
        return Err("unbound flat dependency ledger".into());
    }
    let mut names = BTreeSet::new();
    let mut total = 0;
    for name in directories.iter().chain(files.keys()) {
        if name.len() > 1024
            || !name.is_ascii()
            || !names.insert(name.to_ascii_lowercase())
            || name.split('/').count() > 32
            || name.split('/').skip(1).any(|part| {
                part.is_empty()
                    || part.starts_with('.')
                    || part == "node_modules"
                    || part
                        .bytes()
                        .any(|byte| matches!(byte, b'\\' | b':' | 0..=32 | 127))
            })
            || (name != "node_modules"
                && (!name.starts_with("node_modules/")
                    || !name
                        .rsplit_once('/')
                        .is_some_and(|(parent, _)| directories.contains(parent))))
        {
            return Err("invalid flat dependency path".into());
        }
        if let Some(item) = files.get(name) {
            let size = item[0].as_u64().ok_or("invalid flat dependency size")?;
            let hash = item[1].as_str().ok_or("invalid flat dependency digest")?;
            if !item.as_array().is_some_and(|array| array.len() == 2)
                || size > 12 * 1024 * 1024
                || hash.len() != 64
                || !hash
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return Err("invalid flat dependency file".into());
            }
            total += size;
        }
    }
    if total > 64 * 1024 * 1024 {
        return Err("flat dependency tree exceeds byte bound".into());
    }
    Ok(())
}

fn readable_dependency(name: &str) -> bool {
    [
        "/package.json",
        "/tsconfig.json",
        ".d.ts",
        ".d.mts",
        ".d.cts",
    ]
    .iter()
    .any(|suffix| name.ends_with(suffix))
}

fn read_dependency(scope: &mut PinScope, args: FunctionCallbackArguments, mut out: ReturnValue) {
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
    let Some(text) = retained.contents.get(key) else {
        return;
    };
    let data = text
        .strip_prefix(char::from_u32(0xfeff).unwrap())
        .unwrap_or(text)
        .to_owned();
    retained.reads.insert(key.to_owned());
    if let Some(value) = v8::String::new(scope, &data) {
        out.set(value.into());
    }
}

fn host_hash(scope: &mut PinScope, args: FunctionCallbackArguments, mut out: ReturnValue) {
    let text = args.get(0).to_rust_string_lossy(scope);
    if let Some(value) = v8::String::new(scope, &digest(text.as_bytes())) {
        out.set(value.into());
    }
}

fn compile<'s>(
    scope: &mut PinScope<'s, '_>,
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
        Some(empty.into()),
        false,
        false,
        true,
        None,
    );
    let text = v8::String::new(scope, source)?;
    v8::script_compiler::compile_module(
        scope,
        &mut v8::script_compiler::Source::new(text, Some(&origin)),
    )
}

struct Modules(BTreeMap<&'static str, Global<Module>>);

fn resolve<'s>(
    context: Local<'s, Context>,
    specifier: Local<'s, v8::String>,
    _: Local<'s, FixedArray>,
    _: Local<'s, Module>,
) -> Option<Local<'s, Module>> {
    v8::callback_scope!(unsafe scope, context);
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

fn evaluate(scope: &mut PinScope, source: &str) -> Result<(), String> {
    v8::tc_scope!(let tc, scope);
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
    scope: &mut PinScope,
    global: Local<v8::Object>,
    name: &str,
    text: &str,
) -> Option<bool> {
    let name = v8::String::new(scope, name)?;
    let text = v8::String::new(scope, text)?;
    global.set(scope, name.into(), text.into())
}

fn global_text(scope: &mut PinScope, global: Local<v8::Object>, name: &str) -> Option<String> {
    let key = v8::String::new(scope, name)?;
    let value = global.get(scope, key.into())?;
    if value.is_undefined() {
        return None;
    }
    Some(value.to_rust_string_lossy(scope))
}

#[repr(align(16))]
struct AlignedIcu<const N: usize>([u8; N]);
const ICU_DATA_LENGTH: usize = include_bytes!("../../icu78.dat").len();
static ICU_DATA: AlignedIcu<ICU_DATA_LENGTH> = AlignedIcu(*include_bytes!("../../icu78.dat"));

fn init_v8() -> Result<(), Box<dyn std::error::Error>> {
    v8::icu::set_common_data_78(&ICU_DATA.0)
        .map_err(|status| format!("ICU registration refused with {status}"))?;
    v8::V8::set_flags_from_string("--max-old-space-size=768");
    v8::V8::initialize_platform(v8::new_default_platform(2, false).make_shared());
    v8::V8::initialize();
    if v8::V8::get_version() != "15.8.62.23-rusty" {
        return Err("wrong V8 version".into());
    }
    Ok(())
}

unsafe extern "C" fn deny_wasm(_: Local<Context>, _: Local<v8::String>) -> bool {
    false
}

fn wasm_global_absent(scope: &PinScope, global: Local<v8::Object>) -> Result<(), &'static str> {
    let name = v8::String::new(scope, "WebAssembly").ok_or("cannot construct Wasm global key")?;
    if global.has(scope, name.into()) != Some(false) {
        return Err("WebAssembly global is still available");
    }
    Ok(())
}

fn hide_wasm(scope: &PinScope, global: Local<v8::Object>) -> Result<(), &'static str> {
    let name = v8::String::new(scope, "WebAssembly").ok_or("cannot construct Wasm global key")?;
    if global.delete(scope, name.into()) != Some(true) {
        return Err("cannot remove WebAssembly global");
    }
    wasm_global_absent(scope, global)
}

fn probe_wasm() -> Result<(), Box<dyn std::error::Error>> {
    init_v8()?;
    let mut isolate = v8::Isolate::new(Default::default());
    v8::scope!(let handle_scope, &mut isolate);
    let context = Context::new(handle_scope, Default::default());
    let scope = &mut ContextScope::new(handle_scope, context);
    let global = context.global(scope);
    evaluate(
        scope,
        "new WebAssembly.Module(new Uint8Array([0,97,115,109,1,0,0,0]));",
    )?;
    scope.set_allow_wasm_code_generation_callback(deny_wasm);
    evaluate(
        scope,
        r#"
let denied = false;
try {
  new WebAssembly.Module(new Uint8Array([0,97,115,109,1,0,0,0]));
} catch (error) {
  denied = error instanceof WebAssembly.CompileError;
}
if (!denied) throw Error("valid Wasm compiled with policy");
"#,
    )?;
    hide_wasm(scope, global)?;
    println!(
        r#"{{"compileBeforePolicy":true,"compileDeniedByPolicy":true,"wasmGlobalAbsent":true}}"#
    );
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ObservationMode {
    Bare,
    Overlay,
    DependencyFreeClaimShadow,
    ClosedClaimless,
    ClosedDirectTypes,
    ClosedAuto,
    ZodDependencyDiagnostic,
    InstalledZod,
    FlatDependencyDiagnostic,
    FlatDependencyProof,
    FlatTestCoverageDiagnostic,
}

const FLAT_TEST_COVERAGE_PIN: &str = include_str!("../../flat-test-coverage.sha256");

const FLAT_CLAIMS_PROOF_PIN: &str = include_str!("../../flat-claims-proof.sha256");

const INSTALLED_ZOD_PROOF_PIN: &str = include_str!("../../installed-zod-claim-proof.sha256");

const CLOSED_DIRECT_TYPES_PROOF_PIN: &str = include_str!("../../closed-direct-types-proof.sha256");

const CLOSED_CLAIMLESS_PROOF_PIN: &str = include_str!("../../closed-claimless-proof.sha256");

const ZOD_PROBE_SETUP: &str = r#"
(() => {
  const root = globalThis.fixtureInput.root;
  const prefix = root + "/node_modules/zod";
  const calls = new Set();
  let overflow = false;
  globalThis.zodProbe = (operation, path, result) => {
    if (typeof path !== "string" || (path !== prefix && !path.startsWith(prefix + "/"))) return;
    if (path.length > root.length + 1024 || calls.size >= 4096) {
      overflow = true;
      return;
    }
    const value = typeof result === "string" && result.startsWith(root + "/")
      ? result.slice(root.length + 1) : result;
    calls.add(JSON.stringify([operation, path.slice(root.length + 1), value]));
  };
  globalThis.resetZodProbe = () => { calls.clear(); overflow = false; };
  globalThis.zodProbeResult = () => JSON.stringify({
    overflow, calls: [...calls].sort().map(call => JSON.parse(call))
  });
})();
"#;

fn trace_zod_compiler_host(source: &str) -> Result<String, String> {
    let mut source = source.to_owned();
    for (operation, function, outcome) in [
        ("readFile", "readCompiler", "typeof result === \"string\""),
        ("fileExists", "compilerFileExists", "result"),
        ("directoryExists", "compilerDirectoryExists", "result"),
        ("realpath", "systemRealpath", "result"),
    ] {
        let field = format!("{operation}: {function},");
        if source.matches(&field).count() != 1 {
            return Err(format!(
                "Zod diagnostic compiler host seam changed: {field}"
            ));
        }
        let wrapper = format!(
            "{operation}: (...args) => {{ const result = {function}(...args); \
                globalThis.zodProbe(\"{operation}\", args[0], {outcome}); return result; }},"
        );
        source = source.replacen(&field, &wrapper, 1);
    }
    Ok(source)
}

fn capture_dependency_probes(
    scope: &mut PinScope,
    global: Local<v8::Object>,
) -> Result<Value, Box<dyn std::error::Error>> {
    evaluate(
        scope,
        "globalThis.zodProbeOutput = globalThis.zodProbeResult()",
    )?;
    let probes = global_text(scope, global, "zodProbeOutput").ok_or("missing Zod probe output")?;
    let probes: Value = serde_json::from_str(&probes)?;
    if probes["overflow"] != false {
        return Err("Zod probe observation exceeded limits".into());
    }
    Ok(probes["calls"].clone())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("--probe-wasm") {
        return probe_wasm();
    }
    let frozen = PathBuf::from(
        std::env::args_os()
            .nth(3)
            .ok_or("missing exact compiler directory")?,
    );
    let mode = match std::env::args().nth(4).as_deref() {
        None => ObservationMode::Bare,
        Some("--publication-dto") => ObservationMode::Overlay,
        Some("--dependency-free-claim-shadow") => ObservationMode::DependencyFreeClaimShadow,
        Some("--closed-claimless-proof") => ObservationMode::ClosedClaimless,
        Some("--closed-direct-types-proof") => ObservationMode::ClosedDirectTypes,
        Some("--closed-auto-proof") => ObservationMode::ClosedAuto,
        Some("--zod-dependency-diagnostic") => ObservationMode::ZodDependencyDiagnostic,
        Some("--installed-zod-claim-proof") => ObservationMode::InstalledZod,
        Some("--flat-dependency-diagnostic") => ObservationMode::FlatDependencyDiagnostic,
        Some("--flat-test-coverage-diagnostic") => ObservationMode::FlatTestCoverageDiagnostic,
        Some("--flat-dependency-proof") => ObservationMode::FlatDependencyProof,
        Some(_) => return Err("unsupported observation mode".into()),
    };
    let publication = mode != ObservationMode::Bare;
    let zod_diagnostic = mode == ObservationMode::ZodDependencyDiagnostic;
    let installed_zod = zod_diagnostic || mode == ObservationMode::InstalledZod;
    let flat_dependencies = matches!(
        mode,
        ObservationMode::FlatDependencyDiagnostic
            | ObservationMode::FlatDependencyProof
            | ObservationMode::FlatTestCoverageDiagnostic
    );
    let trace_dependencies = installed_zod || flat_dependencies;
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
    let producer_pin = |name: &str| {
        include_str!("../../producer-inputs")
            .lines()
            .filter_map(|line| line.split_once(' '))
            .find_map(|(digest, asset)| (asset == name).then_some(digest))
            .ok_or("missing producer pin")
    };
    let analyzer = pinned("analyzer.js", producer_pin("analyzer.js")?)?;
    let sdk = serde_json::from_str(&pinned("sdk.json", producer_pin("sdk.json")?)?)?;
    let compiler_host = include_str!("../../host-assets/compiler.js");
    let traced_host = trace_dependencies
        .then(|| trace_zod_compiler_host(compiler_host))
        .transpose()?;
    let compiler_host = traced_host.as_deref().unwrap_or(compiler_host);
    let modules = [
        ("node:path", include_str!("../../host-assets/posix.js")),
        ("node:fs", include_str!("../../host-assets/fs.js")),
        ("node:crypto", include_str!("../../host-assets/crypto.js")),
        ("typescript", compiler_host),
        (
            "node:fs/promises",
            "const deny=()=>refuseHost('node:fs/promises'); export {deny as lstat,deny as readFile,deny as readdir};",
        ),
        (
            "node:os",
            "export function tmpdir(){return refuseHost('node:os.tmpdir');}",
        ),
        (
            "node:child_process",
            "const deny=()=>refuseHost('node:child_process'); export {deny as execFileSync,deny as spawnSync,deny as spawn};",
        ),
        (
            "bun:sqlite",
            "export class Database{constructor(){refuseHost('bun:sqlite');}}",
        ),
        (
            "node:module",
            "export const builtinModules=Object.freeze(JSON.parse(hostBuiltinModules)); export const isBuiltin=()=>refuseHost('node:module.isBuiltin');",
        ),
    ];
    let (capture, retained) = read_fixture(&sdk, installed_zod, flat_dependencies)?;
    let dependency_free = retained.dependency_free;
    let load_claim_proof = |mode| {
        let proof = match mode {
            ObservationMode::DependencyFreeClaimShadow => Some((
                "dependency-free-claim-proof.js",
                CLAIM_PROOF_PIN.trim(),
                "legacyClaimsProof",
            )),
            ObservationMode::ClosedDirectTypes => Some((
                "closed-direct-types-proof.js",
                CLOSED_DIRECT_TYPES_PROOF_PIN.trim(),
                "legacyClosedDirectTypesProof",
            )),
            ObservationMode::ClosedClaimless => Some((
                "closed-claimless-proof.js",
                CLOSED_CLAIMLESS_PROOF_PIN.trim(),
                "legacyClosedClaimlessProof",
            )),
            ObservationMode::FlatTestCoverageDiagnostic => Some((
                "flat-test-coverage.js",
                FLAT_TEST_COVERAGE_PIN.trim(),
                "flatTestCoverageProof",
            )),
            ObservationMode::FlatDependencyProof => Some((
                "flat-claims-proof.js",
                FLAT_CLAIMS_PROOF_PIN.trim(),
                "flatDependencyClaimsProof",
            )),
            ObservationMode::InstalledZod => Some((
                "installed-zod-claim-proof.js",
                INSTALLED_ZOD_PROOF_PIN.trim(),
                "legacyInstalledZodClaimsProof",
            )),
            _ => None,
        };
        if let Some((asset, pin, global)) = proof {
            if !matches!(
                mode,
                ObservationMode::InstalledZod
                    | ObservationMode::FlatDependencyProof
                    | ObservationMode::FlatTestCoverageDiagnostic
            ) && !dependency_free
            {
                return Err("claim shadow requires the empty dependency ledger".into());
            }
            Ok::<_, Box<dyn std::error::Error>>(Some((pinned(asset, pin)?, global)))
        } else {
            Ok(None)
        }
    };
    if mode == ObservationMode::ClosedAuto && !dependency_free {
        return Err("closed auto proof requires the empty dependency ledger".into());
    }
    let claim_proof = load_claim_proof(mode)?;
    drop(sdk);
    init_v8()?;
    let mut isolate = v8::Isolate::new(Default::default());
    isolate.set_allow_wasm_code_generation_callback(deny_wasm);
    let terminator = isolate.thread_safe_handle();
    let (finish, wait) = std::sync::mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        wait.recv_timeout(Duration::from_secs(8)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            && terminator.terminate_execution()
    });
    let started = Instant::now();
    isolate.set_slot(retained);
    v8::scope!(let handle_scope, &mut isolate);
    let context = Context::new(handle_scope, Default::default());
    context.set_allow_generation_from_strings(false);
    let scope = &mut ContextScope::new(handle_scope, context);
    let global = context.global(scope);
    hide_wasm(scope, global)?;
    for (key, value) in [
        ("fixtureText", capture.as_str()),
        ("hostPlatform", std::env::consts::OS),
        (
            "hostBuiltinModules",
            include_str!("../../host-assets/builtin-modules.json"),
        ),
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
        &format!(
            "globalThis.capturedEvaluation=false;globalThis.publicationRows={publication};globalThis.publicationRootAdr={publication};globalThis.publicationDirectTypeClaims={publication};globalThis.publicationIncludeRetainedTests={publication};"
        ),
    )?;
    evaluate(scope, include_str!("../../host-assets/runtime-setup.js"))?;
    evaluate(scope, include_str!("../../host-assets/globals.js"))?;
    if flat_dependencies {
        let setup = ZOD_PROBE_SETUP.replace("/node_modules/zod\"", "/node_modules\"");
        evaluate(scope, &setup)?;
    } else if installed_zod {
        evaluate(scope, ZOD_PROBE_SETUP)?;
    }
    evaluate(scope, &compiler)?;
    let compiler_elapsed = started.elapsed();
    let imports = modules
        .into_iter()
        .map(|(name, text)| {
            let result = compile(scope, text, name)
                .ok_or(format!("cannot compile retained module {name}"))?;
            Ok::<_, String>((name, Global::new(scope, result)))
        })
        .collect::<Result<_, _>>()?;
    scope.set_slot(Modules(imports));
    v8::tc_scope!(let tc, scope);
    let entry = compile(tc, &analyzer, "analyzer").ok_or("cannot compile exact analyzer")?;
    if entry.instantiate_module(tc, resolve) != Some(true) {
        return Err(tc
            .exception()
            .map(|v| v.to_rust_string_lossy(tc))
            .unwrap_or_else(|| "cannot link retained analyzer".into())
            .into());
    }
    let Some(result) = entry.evaluate(tc) else {
        if mode == ObservationMode::FlatDependencyDiagnostic {
            let elapsed = started.elapsed();
            let terminated = tc.has_terminated();
            let caught = tc.has_caught();
            let _ = finish.send(());
            let cause = match (watchdog.join().ok(), terminated, caught) {
                (Some(true), true, _) => Some("watchdog"),
                (Some(false), false, true) => Some("synchronous-exception"),
                _ => None,
            };
            if let Some(cause) = cause {
                return Err(format!(
                    "analyzer evaluation terminated: cause={cause} compilerLoadMs={} elapsedMs={}",
                    compiler_elapsed.as_millis(),
                    elapsed.as_millis()
                )
                .into());
            }
        }
        return Err("analyzer evaluation terminated".into());
    };
    tc.perform_microtask_checkpoint();
    let promise = Local::<v8::Promise>::try_from(result)?;
    if promise.state() != v8::PromiseState::Fulfilled {
        return Err(promise.result(tc).to_rust_string_lossy(tc).into());
    }
    let output = global_text(tc, global, "analysis").ok_or("no analyzer output")?;
    let (mode, claim_proof) = if mode == ObservationMode::ClosedAuto {
        let dto: Value = serde_json::from_str(&output)?;
        let mode = match dto["claimVerdict"].as_str() {
            Some("claimless") => ObservationMode::ClosedClaimless,
            Some("direct-types") => ObservationMode::ClosedDirectTypes,
            _ => return Err("closed auto claim profile refused".into()),
        };
        (mode, load_claim_proof(mode)?)
    } else {
        (mode, claim_proof)
    };
    let mut observation_phase = None;
    if mode == ObservationMode::FlatTestCoverageDiagnostic {
        let probes = capture_dependency_probes(tc, global)?;
        let retained = tc
            .get_slot_mut::<Retained>()
            .ok_or("lost retained contents")?;
        observation_phase = Some((probes, std::mem::take(&mut retained.reads)));
        evaluate(tc, "globalThis.resetZodProbe()")?;
    }
    let claims = if let Some((source, receipt_global)) = claim_proof {
        let proof = compile(tc, &source, "claims-proof").ok_or("cannot compile claim shadow")?;
        if proof.instantiate_module(tc, resolve) != Some(true) {
            return Err("cannot link claim shadow".into());
        }
        let result = proof
            .evaluate(tc)
            .ok_or("claim shadow evaluation terminated")?;
        tc.perform_microtask_checkpoint();
        let promise = Local::<v8::Promise>::try_from(result)?;
        if promise.state() != v8::PromiseState::Fulfilled {
            return Err(promise.result(tc).to_rust_string_lossy(tc).into());
        }
        let proof =
            global_text(tc, global, receipt_global).ok_or("missing claim shadow receipt")?;
        Some(serde_json::from_str::<Value>(&proof)?)
    } else {
        None
    };
    let _ = finish.send(());
    let _ = watchdog.join();
    if let Some(reason) = global_text(tc, global, "rejectedHostOperation")
        .or_else(|| global_text(tc, global, "rejectedCasePath"))
    {
        return Err(reason.into());
    }
    wasm_global_absent(tc, global)?;
    let mut dependency_probes = if trace_dependencies {
        Some(capture_dependency_probes(tc, global)?)
    } else {
        None
    };
    let retained = tc.get_slot::<Retained>().ok_or("lost retained contents")?;
    let (reads, proof_phase) = if let Some((probes, reads)) = observation_phase {
        let proof_probes = dependency_probes
            .replace(probes)
            .ok_or("missing proof probes")?;
        (reads, Some((proof_probes, &retained.reads)))
    } else {
        (retained.reads.clone(), None)
    };
    let mut trace = serde_json::json!({"engine":v8::V8::get_version(),"compilerLoadMs":compiler_elapsed.as_millis(),"elapsedMs":started.elapsed().as_millis(),"reads":reads,"wasmGlobalAbsent":true});
    if let Some(claims) = claims {
        let request_sha256 = &retained.request_sha256;
        let stdout_sha256 = digest(format!("{output}\n").as_bytes());
        if mode == ObservationMode::ClosedClaimless {
            if claims != serde_json::json!({"verdict":"claimless"}) || !retained.reads.is_empty() {
                return Err("closed claimless proof refused".into());
            }
            trace["closedClaimlessProof"] = serde_json::json!({
                "requestSha256": request_sha256,
                "stdoutSha256": stdout_sha256,
                "proofModuleSha256": CLOSED_CLAIMLESS_PROOF_PIN.trim(),
                "verdict": "claimless",
            });
        } else if mode == ObservationMode::ClosedDirectTypes {
            if claims != serde_json::json!({"verdict":"direct-types"}) || !retained.reads.is_empty()
            {
                return Err("closed direct type proof refused".into());
            }
            trace["closedDirectTypesProof"] = serde_json::json!({
                "requestSha256": request_sha256, "stdoutSha256": stdout_sha256,
                "proofModuleSha256": CLOSED_DIRECT_TYPES_PROOF_PIN.trim(), "verdict": "direct-types",
            });
        } else if mode == ObservationMode::FlatTestCoverageDiagnostic {
            if claims
                != serde_json::json!({"verdict":"direct-types-with-zero-test-coverage", "configurations":claims["configurations"]})
                || !claims["configurations"].is_object()
            {
                return Err("retained TypeScript test coverage proof refused".into());
            }
            let (probes, reads) = proof_phase.ok_or("missing test coverage proof observations")?;
            trace["flatTestCoverageProof"] = serde_json::json!({
                "requestSha256": request_sha256,
                "stdoutSha256": stdout_sha256,
                "ledgerSha256": retained.ledger_sha256,
                "proofModuleSha256": FLAT_TEST_COVERAGE_PIN.trim(),
                "verdict": claims["verdict"],
                "configurations": claims["configurations"],
                "calls": probes,
                "reads": reads,
            });
        } else if mode == ObservationMode::FlatDependencyProof {
            let verdict = claims["verdict"]
                .as_str()
                .ok_or("missing flat dependency verdict")?;
            if !matches!(verdict, "claimless" | "direct-types")
                || claims != serde_json::json!({"verdict": verdict})
                || serde_json::from_str::<Value>(&output)?["claimVerdict"] != verdict
            {
                return Err("flat dependency claims refused".into());
            }
            let probes = dependency_probes
                .as_ref()
                .ok_or("missing flat dependency proof probes")?;
            trace["flatDependencyClaimsProof"] = serde_json::json!({
                "requestSha256": request_sha256, "stdoutSha256": stdout_sha256,
                "ledgerSha256": retained.ledger_sha256,
                "probesSha256": digest(&serde_json::to_vec(probes)?),
                "proofModuleSha256": FLAT_CLAIMS_PROOF_PIN.trim(), "verdict": verdict,
            });
        } else if mode == ObservationMode::InstalledZod {
            if claims
                != serde_json::json!({"contractClaims":20,"behaviorClaims":22,"reciprocalPairs":38})
            {
                return Err("installed Zod claim proof refused".into());
            }
            trace["installedZodClaimProof"] = serde_json::json!({
                "requestSha256": request_sha256,
                "stdoutSha256": stdout_sha256,
                "ledgerSha256": ZOD_DIAGNOSTIC_LEDGER,
                "proofModuleSha256": INSTALLED_ZOD_PROOF_PIN.trim(),
                "partition": claims,
            });
        } else {
            trace["dependencyFreeClaimShadow"] = serde_json::json!({
                "requestSha256": request_sha256,
                "stdoutSha256": stdout_sha256,
                "proofModuleSha256": CLAIM_PROOF_PIN.trim(),
                "partition": claims,
            });
        }
    }
    let output = if zod_diagnostic {
        for path in [
            "node_modules/zod/package.json",
            "node_modules/zod/v3/ZodError.d.cts",
        ] {
            if !retained.reads.contains(path) {
                return Err(format!("missing Zod diagnostic read {path}").into());
            }
        }
        let observation: Value = serde_json::from_str(&output)?;
        serde_json::json!({"zodDependencyDiagnostic": observation}).to_string()
    } else {
        output
    };
    if let Some(probes) = dependency_probes {
        let key = if flat_dependencies {
            "flatFilesystemProbeObservation"
        } else {
            "zodFilesystemProbeObservation"
        };
        trace[key] = serde_json::json!({
            "requestSha256": retained.request_sha256,
            "stdoutSha256": digest(format!("{output}\n").as_bytes()),
            "ledgerSha256": retained.ledger_sha256,
            "calls": probes,
        });
    }
    eprintln!("{trace}");
    println!("{output}");
    Ok(())
}
