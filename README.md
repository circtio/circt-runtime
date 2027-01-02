# CIRCT runtime

This Cargo workspace owns the Rust simulation engines and their C interfaces.
The [graph interpreter](crates/circt-graph-interpreter) accepts complete typed
construction graphs directly from a frontend. Its in-process Rust, IRB and
Node sessions run without a compiler or external worker.

The other engines run lowered models. Building a new execution plan requires
the [pinned host compiler](https://github.com/circtio/circt-host/tree/main).
The host accepts MLIR text or bytecode and lowers it separately for the
selected backend. A saved model runs without Ruby or an installed compiler.

## Packages

| Cargo package | Responsibility |
| --- | --- |
| circt-runtime | Rust session with checked port I/O and optional waveform capture |
| circt-plan | RHDP payload, version, model ID and checksum validation |
| circt-ffi | Dynamic loading, native context lifetime and error ownership |
| circt-trace | VCD tracing and streaming |
| circt-graph-interpreter | Interactive Rust session and [graph ABI](crates/circt-graph-interpreter/ABI.md) for circt.construction.v2 |
| circt-interpreter | Interpreter shared library named ir_interpreter |
| circt-jit | Cranelift shared library named ir_jit |
| circt-compiler | Code generator, compiler and shared library named ir_compiler |
| circt-gates | Gate evaluator with selectable interpreter, JIT and compiler |
| circt-wasm | WebAssembly interpreter with the browser ABI |

The source in `ir/` and `netlist/` belongs to this workspace. Its six legacy
Cargo manifests are intentionally excluded from the workspace so existing
Ruby and browser builds retain their own lockfiles, artifact names and target
directories. The workspace manifests compile those same files.
[The integration workspace](https://github.com/circtio/circt-workspace/tree/main)
links compatibility paths to this repository. The [Ruby gem builders](https://github.com/circtio/circt-rb/tree/main)
expand the links into regular files using `ruby_sources.rb`. Publication to
crates.io is disabled while the packages use local source dependencies.

## Identify a loaded backend

Native IR libraries export `uint32_t sim_backend_kind(void)`. A loader can
check the engine before creating a context, even when the shared library
has been renamed. The Rust API exposes the reported number through
`circt_ffi::Backend::kind()`, also available on `circt_runtime::Backend`.

| Engine | ID |
| --- | --- |
| Interpreter | 1 |
| Cranelift JIT | 2 |
| Compiler, including AOT builds | 3 |

Earlier libraries without the symbol still load. Their Rust getter returns
`None`. Callers that require a particular engine can reject a missing or
unexpected ID. The existing `sim_get_caps` flags describe supported operations
and do not change. The browser ABI has no backend identity export.

## Local checks

For graph-only work, run `cargo test --locked -p circt-graph-interpreter`.
This checks the Rust API with a standalone copy of the frontend vectors.

Use Rust stable. From this repository, the first two commands test the
engines and generate their shared libraries. Use each gate feature separately
because the evaluators export the same symbols.

```sh
cargo test --locked --workspace
cargo build --locked --workspace
cargo test --locked -p circt-gates --features jit
cargo test --locked -p circt-gates --features compiler
cargo run --locked --example check -- --expect-kind 1 target/debug/libir_interpreter.so
cargo run --locked --example check -- --expect-kind 2 target/debug/libir_jit.so
cargo run --locked --example check -- --compile --expect-kind 3 target/debug/libir_compiler.so
```

The `--expect-kind` option checks the library's identity before running the
register. Omit it to exercise a legacy library.

These examples use Linux library names. On macOS use a dylib suffix. Supply
only trusted native libraries with the matching IR ABI. The example uses
`test/register.rhdp`, an eight-bit register lowered by the Ruby compiler.
The Rust API checks integrity and can check an expected model ID. Neither
check establishes the origin of a model. Compile and execute trusted inputs.

The AOT path accepts generated code for one specific model.

```sh
cargo run --locked -p circt-compiler --bin aot_codegen -- test/register.rhdp "$PWD/target/register.rs"
RHDL_AOT_SOURCE="$PWD/target/register.rs" cargo build --locked -p circt-compiler --lib --features aot
cargo run --locked --example check -- --expect-kind 3 target/debug/libir_compiler.so
```

With the `wasm32-unknown-unknown` target installed for Rust stable, Node.js
22 can exercise the same register using the standalone WebAssembly build.

```sh
cargo build --locked -p circt-wasm --release --target wasm32-unknown-unknown
node test/wasm.mjs target/wasm32-unknown-unknown/release/circt_wasm.wasm
cargo run --locked -p circt-compiler --bin aot_codegen -- test/register.rhdp "$PWD/target/register.rs"
RHDL_AOT_SOURCE="$PWD/target/register.rs" cargo build --locked -p circt-compiler --lib --features aot --release --target wasm32-unknown-unknown
node test/wasm.mjs target/wasm32-unknown-unknown/release/ir_compiler.wasm
```

Pass the matching [browser interpreter](https://github.com/circtio/circt-web/blob/main/assets/pkg/ir_interpreter.wasm)
or [AOT compiler](https://github.com/circtio/circt-web/blob/main/assets/pkg/ir_compiler.wasm)
as an optional second file argument to compare the complete export list.
With Ruby 3.3, `ruby test/layout.rb --standalone` additionally checks that
the local Cargo targets and Ruby package sources stay inside this checkout.

## Cross-package checks

From the root of a recursive [circt-workspace](https://github.com/circtio/circt-workspace/tree/main)
checkout, validate the linked source inventory, regenerate the fixture in a
scratch file and run the [Rust frontend](https://github.com/circtio/circt-rs/tree/main) through the Ruby host
and Rust runtime. The conformance check verifies the model ID, clock behavior
and trace for the register and the shared counter cases. Omit `--all` to use
the interpreter only.

```sh
ruby packages/circt-runtime/test/layout.rb
ruby -Ilib packages/circt-runtime/test/emit_plan.rb /tmp/register.rhdp
cmp /tmp/register.rhdp packages/circt-runtime/test/register.rhdp
ruby -Ilib packages/circt-runtime/test/conformance.rb --all
```
