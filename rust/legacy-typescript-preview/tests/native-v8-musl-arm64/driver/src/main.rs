use std::process::ExitCode;

#[repr(align(16))]
struct Aligned<const N: usize>([u8; N]);

const DATA: &[u8] = include_bytes!("../icu78.dat");
static ICU: Aligned<{ DATA.len() }> = Aligned(*include_bytes!("../icu78.dat"));
static INVALID_ICU: Aligned<32> = Aligned([0; 32]);

fn main() -> ExitCode {
    let bad_data = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [arg] if arg == "--invalid-icu" => true,
        _ => return ExitCode::from(2),
    };
    let data: &'static [u8] = if bad_data { &INVALID_ICU.0 } else { &ICU.0 };
    if v8::icu::set_common_data_78(data).is_err() {
        eprintln!("ICU data rejected");
        return ExitCode::FAILURE;
    }
    if bad_data {
        eprintln!("Invalid ICU data accepted");
        return ExitCode::from(2);
    }

    let platform = v8::new_default_platform(0, false).make_shared();
    v8::V8::initialize_platform(platform);
    v8::V8::initialize();
    assert_eq!(v8::V8::get_version(), "15.8.62.23-rusty");
    {
        let isolate = &mut v8::Isolate::new(v8::CreateParams::default());
        v8::scope!(let handle_scope, isolate);
        let context = v8::Context::new(handle_scope, Default::default());
        let scope = &v8::ContextScope::new(handle_scope, context);
        let code = v8::String::new(
            scope,
            "const collator = new Intl.Collator('sv'); [collator.resolvedOptions().locale, Math.sign(collator.compare('z', 'ä'))].join(':')",
        )
        .expect("construct source");
        let script = v8::Script::compile(scope, code, None).expect("compile source");
        let value = script.run(scope).expect("evaluate Intl");
        let result = value.to_rust_string_lossy(scope);
        assert_eq!(result, "sv:-1");
        println!("v8={} intl={result}", v8::V8::get_version());
    }
    unsafe { v8::V8::dispose() };
    v8::V8::dispose_platform();
    ExitCode::SUCCESS
}
