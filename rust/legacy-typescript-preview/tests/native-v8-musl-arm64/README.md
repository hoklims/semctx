# ARM64 musl V8 and ICU diagnostic

Apply the `native-v8-musl-diagnostic` PR label before publishing the diagnostic
commit. The separate ARM64 job builds only the standalone Rust process.
It verifies the official V8 archive and bindings and embeds the measured
ICU 78.2 data. The build reuses an isolated lock and runs offline after
acquisition. The Cargo manifest is materialized in a disposable directory.

The job requires a static ARM64 ELF, exact V8 and Swedish collation output,
and refusal of invalid ICU data. It runs with empty PATH, no network and a
read-only root filesystem in the existing glibc 2.17 userspace image. The
receipt records the host kernel. Qualification of a specific older kernel
requires a runner or system VM that boots that kernel.

This diagnostic covers the standalone V8 and ICU startup and collation checks.
