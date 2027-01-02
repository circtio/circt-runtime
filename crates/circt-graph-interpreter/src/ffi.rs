//! Versioned C boundary shared by Ruby and Node. A result handle keeps the
//! bytes in Rust until the caller copies them, including diagnostic replies.
use crate::{BigInt, Error, Result, Session, Value};
use serde::Deserialize;
use serde_json::{json, value::RawValue, Value as Json};
use std::collections::{BTreeMap, HashMap};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, OnceLock};

type Word = Option<String>;
type Ports = BTreeMap<String, Word>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Open<'a> {
    op: String,
    #[serde(borrow)]
    graph: &'a RawValue,
    #[serde(default)]
    registers: Ports,
    #[serde(default)]
    memories: Ports,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vector {
    #[serde(default)]
    inputs: Ports,
    #[serde(default)]
    commit: bool,
    #[serde(default)]
    outputs: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Describe {},
    Events {},
    Run(Vector),
    Peek {
        outputs: Vec<String>,
    },
    Vectors {
        vectors: Vec<Vector>,
    },
    Batch {
        inputs: Vec<String>,
        outputs: Vec<String>,
        rows: Vec<Vec<Word>>,
        #[serde(default)]
        commit: bool,
    },
    Step {
        clocks: Vec<String>,
        cycles: usize,
        #[serde(default)]
        inputs: Ports,
        #[serde(default)]
        outputs: Vec<String>,
    },
    Reset {},
    Snapshot {},
    Restore {
        snapshot: String,
    },
    WriteMemory {
        path: String,
        offset: usize,
        values: Vec<Word>,
    },
    ReadMemory {
        path: String,
        offset: usize,
        count: usize,
    },
    WriteRegister {
        path: String,
        value: Json,
    },
    ReadRegister {
        path: String,
    },
}

fn parse(value: Word) -> Result<Value> {
    value
        .map(|s| {
            let digits = s.strip_prefix('-').unwrap_or(&s);
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                if let Some(number) = BigInt::parse_bytes(s.as_bytes(), 10) {
                    return Ok(number);
                }
            }
            Err(Error("expected a signed decimal string or null".into()))
        })
        .transpose()
}

fn format(value: Value) -> Word {
    value.map(|v| v.to_string())
}

fn words(row: Vec<Word>) -> Result<Vec<Value>> {
    row.into_iter().map(parse).collect()
}

fn drive(session: &mut Session, inputs: Ports) -> Result<()> {
    for (path, value) in inputs {
        session.poke(&path, parse(value)?)?;
    }
    Ok(())
}

fn sample(session: &Session, outputs: Vec<String>) -> Result<Json> {
    let mut result = serde_json::Map::new();
    for path in outputs {
        let value = format(session.peek(&path)?);
        result.insert(path, Json::from(value));
    }
    Ok(Json::Object(result))
}

fn run(session: &mut Session, vector: Vector) -> Result<Json> {
    drive(session, vector.inputs)?;
    if vector.commit {
        session.commit()?;
    } else {
        session.evaluate()?;
    }
    sample(session, vector.outputs)
}

fn execute(session: &mut Session, request: Request) -> Result<Json> {
    match request {
        Request::Describe {} => {
            return Ok(json!({
                "signals": session.signals(),
                "memories": session.memories(),
            }))
        }
        Request::Peek { outputs } => return sample(session, outputs),
        Request::Events {} => return Ok(json!(session.drain_events())),
        Request::Run(vector) => return run(session, vector),
        Request::Vectors { vectors } => {
            let mut results = Vec::with_capacity(vectors.len());
            for (i, vector) in vectors.into_iter().enumerate() {
                results.push(run(session, vector).map_err(|e| Error(format!("vector {i}: {e}")))?);
            }
            return Ok(Json::Array(results));
        }
        Request::Batch {
            inputs,
            outputs,
            rows,
            commit,
        } => {
            let rows = rows.into_iter().map(words).collect::<Result<Vec<_>>>()?;
            let results = session.batch(&inputs, &outputs, &rows, commit)?;
            return Ok(Json::Array(
                results
                    .into_iter()
                    .map(|row| {
                        Json::Array(row.into_iter().map(|v| Json::from(format(v))).collect())
                    })
                    .collect(),
            ));
        }
        Request::Step {
            clocks,
            cycles,
            inputs,
            outputs,
        } => {
            if clocks.is_empty() {
                return Err(Error("step requires at least one clock".into()));
            }
            drive(session, inputs)?;
            session.step_clocks(&clocks, cycles)?;
            return sample(session, outputs);
        }
        Request::Reset {} => session.reset()?,
        Request::Snapshot {} => return session.snapshot().map(Json::String),
        Request::Restore { snapshot } => session.restore(&snapshot)?,
        Request::WriteMemory {
            path,
            offset,
            values,
        } => {
            session.load_memory(&path, offset, &words(values)?)?;
        }
        Request::ReadMemory {
            path,
            offset,
            count,
        } => {
            let data = session.read_memory(&path, offset, count)?;
            return Ok(Json::Array(
                data.into_iter().map(|v| Json::from(format(v))).collect(),
            ));
        }
        Request::WriteRegister { path, value } => {
            let value = serde_json::from_value(value).map_err(malformed)?;
            session.write_register(&path, parse(value)?)?;
        }
        Request::ReadRegister { path } => {
            return Ok(Json::from(format(session.read_register(&path)?)))
        }
    }
    Ok(Json::Null)
}

fn malformed(error: serde_json::Error) -> Error {
    Error(format!("invalid graph request: {error}"))
}

enum Entry {
    Session(Arc<Mutex<Session>>),
    Result { bytes: Arc<[u8]>, opened: u64 },
}

#[derive(Default)]
struct Handles {
    last: u64,
    live: HashMap<u64, Entry>,
}

fn handles() -> std::sync::MutexGuard<'static, Handles> {
    static TABLE: OnceLock<Mutex<Handles>> = OnceLock::new();
    TABLE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn store(entry: Entry) -> u64 {
    let mut table = handles();
    // Never recycle a stale session or result ID.
    let Some(id) = table.last.checked_add(1) else {
        return 0;
    };
    table.last = id;
    table.live.insert(id, entry);
    id
}

fn dispatch(handle: u64, bytes: &[u8]) -> Result<(Json, u64)> {
    if handle == 0 {
        let open: Open<'_> = serde_json::from_slice(bytes).map_err(malformed)?;
        if open.op != "open" {
            return Err(Error("session 0 requires op open".into()));
        }
        let mut session = Session::from_json(open.graph.get())?;
        let initialized = !open.registers.is_empty() || !open.memories.is_empty();
        for (path, value) in open.registers {
            session.initialize(&path, parse(value)?)?;
        }
        for (path, fill) in open.memories {
            session.initialize_memory(&path, parse(fill)?)?;
        }
        if initialized {
            // Settle once with all overrides present, including generated clocks.
            session.reset()?;
        }
        let id = store(Entry::Session(Arc::new(Mutex::new(session))));
        if id == 0 {
            return Err(Error("graph handle capacity exhausted".into()));
        }
        return Ok((Json::String(id.to_string()), id));
    }
    let session = match handles().live.get(&handle) {
        Some(Entry::Session(session)) => Arc::clone(session),
        _ => return Err(Error("invalid or closed graph session".into())),
    };
    // Only the target session is locked during a request. Other sessions may
    // advance concurrently and a racing release cannot free a live request.
    let request: Request = serde_json::from_slice(bytes).map_err(malformed)?;
    let mut session = session
        .lock()
        .map_err(|_| Error("graph session failed, reopen it".into()))?;
    Ok((execute(&mut session, request)?, 0))
}

#[no_mangle]
pub extern "C" fn circt_graph_abi_version() -> u32 {
    1
}

/// # Safety
/// The caller supplies a readable buffer of len bytes for this call.
#[no_mangle]
pub unsafe extern "C" fn circt_graph_request(session: u64, data: *const u8, len: usize) -> u64 {
    let request = catch_unwind(AssertUnwindSafe(|| {
        if data.is_null() || len == 0 || len > isize::MAX as usize {
            return Err(Error("expected a nonempty graph request".into()));
        }
        // SAFETY: the caller owns the readable span. No reference is retained.
        dispatch(session, unsafe { std::slice::from_raw_parts(data, len) })
    }));
    let opened = match &request {
        Ok(Ok((_, id))) => *id,
        _ => 0,
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        let reply = match request {
            Ok(Ok((value, _))) => json!({"ok":true,"value":value}),
            Ok(Err(e)) => json!({"ok":false,"error":e.to_string()}),
            Err(_) => json!({"ok":false,"error":"unexpected graph interpreter failure"}),
        };
        match serde_json::to_vec(&reply) {
            Ok(bytes) => store(Entry::Result {
                bytes: bytes.into(),
                opened,
            }),
            Err(_) => 0,
        }
    }))
    .unwrap_or(0);
    if result == 0 && opened != 0 {
        // The caller has no way to recover the session without a reply.
        circt_graph_release(opened);
    }
    result
}

#[no_mangle]
pub extern "C" fn circt_graph_result_session(id: u64) -> u64 {
    catch_unwind(|| match handles().live.get(&id) {
        Some(Entry::Result { opened, .. }) => *opened,
        _ => 0,
    })
    .unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn circt_graph_result_size(id: u64) -> usize {
    catch_unwind(|| match handles().live.get(&id) {
        Some(Entry::Result { bytes, .. }) => bytes.len(),
        _ => 0,
    })
    .unwrap_or(0)
}

/// # Safety
/// The caller provides capacity writable bytes, disjoint from Rust storage.
#[no_mangle]
pub unsafe extern "C" fn circt_graph_result_copy(id: u64, out: *mut u8, capacity: usize) -> usize {
    catch_unwind(|| {
        if out.is_null() {
            return 0;
        }
        let bytes = match handles().live.get(&id) {
            Some(Entry::Result { bytes, .. }) if bytes.len() <= capacity => Arc::clone(bytes),
            _ => return 0,
        };
        // SAFETY: checked length and non-null destination, independent storage.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
        bytes.len()
    })
    .unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn circt_graph_release(id: u64) -> i32 {
    catch_unwind(|| {
        let entry = handles().live.remove(&id);
        i32::from(entry.is_none())
    })
    .unwrap_or(-1)
}
