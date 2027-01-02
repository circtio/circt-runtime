# Interactive graph ABI 1

The shared library exports the functions in [circt_graph.h](include/circt_graph.h).
It loads a construction graph in process. It uses neither CIRCT tools nor an
external simulator or a compiler worker. [abi.c](tests/abi.c) is an executable
C client that transfers a 129-bit value and checks handle lifetimes.

Check the ABI version before opening a session. Send a JSON request, read
the result size, copy the bytes and release the result handle. The reply is
`{"ok":true,"value":...}` on success or `{"ok":false,"error":"..."}` for a
diagnostic. A successful command without data returns a null value.
Always release replies, even diagnostics. Closing a session is a separate
call to `circt_graph_release`. Each handle belongs to the library that
issued it. Zero is reserved for opening sessions.

## Requests

First pass the following request with session zero. Substitute a complete
`circt.construction.v2` object for the abbreviated graph.

```json
{"op":"open","graph":{"format":"circt.construction.v2","top":"Adder","modules":[]}}
```

Parse the returned decimal string as an unsigned 64-bit session handle.
Native bindings can use `circt_graph_result_session(result)` before releasing
the reply to record ownership even if the caller exits during JSON decoding.
This returns the same handle and creates no additional session. A failed
open, another operation or a stale result returns zero.

Optional `registers` and `memories` maps seed named registers and entire
banks before the first evaluation and subsequent resets. Pass an integer
signal value as a signed decimal **string**, or null for an unknown word.
Offsets, counts and cycle counts are nonnegative JSON integers. Use the
paths returned by `describe`, including dotted fields, instances and indices.

| Operation | Fields | Result |
| --- | --- | --- |
| `describe` | None | Signal and memory descriptors |
| `run` | Optional `inputs` map, `commit` boolean, `outputs` path list | Named values after evaluation or commit |
| `peek` | `outputs` path list | Current named values |
| `step` | `clocks` path list, `cycles`, optional `inputs`, `outputs` | Named values after clock cycles |
| `vectors` | `vectors` array of run fields without the operation name | One result per vector |
| `batch` | Ordered `inputs` and `outputs` path lists, `rows` of input words and optional `commit` | Rows in requested output order |
| `events` | None | Pending verification events in order, removed on read |
| `read_memory` | `path`, `offset`, `count` | Array of words |
| `write_memory` | `path`, `offset`, `values` array | None |
| `read_register` | `path` | Word |
| `write_register` | `path`, `value` | None |
| `reset` | None | None |
| `snapshot` | None | Opaque state string |
| `restore` | `snapshot` from a matching graph | None |

An omitted input retains its previous drive. A missing output list returns
an empty map. A run without `commit:true` settles combinational logic and
leaves the clock edge available for a later commit. Only a low-to-high
transition consumes a rising edge. Batched work executes in order. A
diagnostic may follow earlier state changes. Restore a prior snapshot to
undo a run. The library never executes a Ruby or JavaScript callback.

Independent sessions can run in parallel. Within a session calls serialize.
Close sessions after use to release large graphs and memories immediately.

## Verification events

After a commit, step or batch, send `{"op":"events"}` to collect the
events recorded by raw verification statements. A second read without
another committed edge returns an empty array.

```json
{"ok":true,"value":[{"kind":"printf","path":"unit.trace","name":"trace","message":"q=%d d=%d","args":["42",null],"code":0,"loc":["counter.rb",12]}]}
```

`path` joins the instance path and check name without the top module.
`name` is the local name. `loc` is the source file and line, or null.
`message` is the original text. Arguments are decimal strings or null.
`code` is a stop code from 0 to 255 and defaults to zero.

* The graph samples enabled actions on rising edges, in the settled
  pre-update frame. Evaluating without a commit emits nothing.
* `assert` and `assume` emit on zero or unknown. `cover` emits on one.
  `printf` and `stop` emit whenever enabled. The host decides whether to
  print or halt. Graphs requesting file output or flushing are rejected.
* Reset clears pending events. Snapshots save and restore the queue.
  Drain regularly. The limit is 4,096 events or 8 MiB of text and argument
  storage. If an edge exceeds either limit, the request fails before that
  edge updates storage or clock history. Earlier events and earlier edges
  in the same request remain intact. For a single edge, drain and retry
  with `{"op":"run","commit":true}`. Before large batches, save a snapshot
  so you can restore and replay smaller batches if needed. If one edge
  exceeds the limit by itself, reduce the number or size of its actions.
