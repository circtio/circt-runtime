# CIRCT graph interpreter

Load a complete `circt.construction.v2` JSON graph, drive inputs and inspect
the result in one process. This crate builds as a Rust library and as a
shared library with a small [C ABI](ABI.md). The runtime never launches a
compiler, executes frontend callbacks or loads generated code.

## A Rust session

```rust
use circt_graph_interpreter::{Result, Session};

fn check_counter(graph: &str) -> Result<()> {
    let mut dut = Session::from_json(graph)?;
    dut.poke("reset", Some(1.into()))?;
    dut.step("clock", 1)?;
    dut.poke("reset", Some(0.into()))?;
    dut.poke("enable", Some(1.into()))?;
    let checkpoint = dut.snapshot()?;
    dut.step("clock", 3)?;
    assert_eq!(dut.peek("count")?, Some(3.into()));
    dut.restore(&checkpoint)?;
    Ok(())
}
```

Use `signals()` and `memories()` to discover names, widths and directions.
Names are relative to the top, e.g. `left.saved`, `packet.words.0` and
`core.ram`. Each module instance has independent state. A signal value is
`Option<BigInt>`. A known signed word uses its mathematical value, and
`None` represents a whole unknown word. Every write obeys its declared bit
width. Operations implementing an unknown operand AND zero return zero.

* `poke` updates one top-level input. `evaluate` settles combinational paths,
  transparent latches and asynchronous resets. It leaves rising edges available
  for a later `commit`. `peek` reads the last settled result.
* `commit` samples every rising clock from the same frame before making any
  register or memory update visible. Another commit at the same high level
  preserves the state. `step_clocks` drives one or more one-bit inputs low,
  high and low together. `batch` resolves input and output names once for a
  sequence of vectors.
* `initialize` and `initialize_memory` set persistent simulation defaults.
  Call `reset` after setting them to restore the startup frame and resting
  clock levels. Explicit presets and memory images take precedence. Otherwise
  registers and uninitialized banks start unknown, inputs and latches at zero.
* `read_register` and `write_register` address declared register leaves.
  `read_memory` and `load_memory` operate on bounded ranges of words. Writes
  through these interfaces settle their downstream signals and last until
  overwritten or reset. Read large ranges in chunks of at most 16,777,216 words.
* `snapshot` includes inputs, storage, startup defaults, clock history,
  pending verification events and sparse changes to memory. Restore it with
  the identical graph JSON bytes. Snapshots contain no compiled code.

## Verification

Call `Session::drain_events()` to collect raw `verify` actions. A committed
rising edge samples enabled checks and their arguments before any register
or memory update. Every enclosing condition must select the action.
An assertion or assumption reports a zero or unknown predicate. A cover
reports a one. Printf records its original format string and decimal
arguments, including unknowns. Stop reports its exit code so the host can
decide whether to halt. No action writes to stdout or a file.

Events accumulate across commits, steps and batches until drained or
reset. A full queue rejects the entire rising edge and preserves previous
events. See the [ABI guide](ABI.md#verification-events) for the event
format, queue limits and recovery. The Ruby test harness can also project
checks into hardware monitor outputs and process those directly.

## Execution model

The loader resolves module-local references, scalar paths and inferred widths.
It checks the combinational dependencies once. During simulation an ordered
set of changed signals propagates through their users. RAM is sparse unless
the graph provides an initial image. Arithmetic uses immediate integers for
the common narrow path and arbitrary-precision integers for wide words.

Both asynchronous reads and clocked reads are supported. A disabled or
out-of-range read is unknown. Same-address clocked reads use the declared
`old`, `new` or `undefined` collision policy. Independent RAM ports writing
different values to one word produce an unknown word. Image-backed vector
stores have ordered writes.

A session follows the selected module on each instance choice and checks
alternative interfaces. The frontend selects layers during elaboration.
The interpreter evaluates the layer blocks included in the graph. Read-only
probes track the referenced value, including bundle fields and vector lanes.

Provide a complete elaboration and concrete implementations for reachable
modules. The interpreter rejects compiler fragments, unresolved widths, implicit
combinational cycles, recursive instantiation, hierarchies deeper than 128
levels, external modules, analog connections, writable probes, force and
release, file output, flush and other unsupported operations.
Diagnostics include source locations when available. The simulator consumes
digital hardware and explicit latch annotations. It ignores non-hardware
metadata such as object properties.

## Verify

From the runtime workspace, run the focused checks or prepare an independent
Cargo archive for a frontend package.

```sh
cargo test --locked -p circt-graph-interpreter
cargo build --locked --release -p circt-graph-interpreter
cargo package --locked --no-verify -p circt-graph-interpreter
```

[The bundled vectors](tests/graph-vectors.json) come from
`circt-rb/test/graph_vectors.rb` with repository-relative locations.
Set `CIRCT_GRAPH_VECTORS` to a fresh Ruby or JavaScript vector corpus to
test it with `cargo test --locked -p circt-graph-interpreter --test vectors`.
The [C test](tests/abi.c) exercises the installed header, 129-bit values,
verification events, invalid requests and handle lifetimes.
