//! In-process simulation of elaborated `circt.construction.v2` graphs.
//!
//! A session owns all storage. Poke one or more input leaves, then evaluate
//! combinational logic or commit every rising edge in one transaction.
//! Dots select instance, bundle and vector members (e.g. `core.in.words.0`).
mod events;
mod ffi;
mod graph;
mod machine;
mod snapshot;
mod value;
mod verify;
pub use verify::{EventKind, VerificationEvent};

use machine::Machine;
pub use num_bigint::BigInt;
use serde::Serialize;
use sha2::{Digest, Sha256};
use value::{Id, Word};

/// Scalars use mathematical signed or unsigned values. None denotes unknown.
pub type Value = Option<BigInt>;
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone)]
pub struct Error(String);
impl Error {
    fn msg(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    fn json(err: serde_json::Error) -> Self {
        Self(format!("invalid graph data: {err}"))
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}

#[derive(Debug, Serialize)]
pub struct SignalInfo {
    pub name: String,
    pub width: usize,
    pub signed: bool,
    /// Top-level leaf direction (input/output) or internal.
    pub direction: String,
    /// True for a declared register leaf, never for a wire alias.
    #[serde(skip)]
    pub register: bool,
}
#[derive(Debug, Serialize)]
pub struct MemoryInfo {
    pub name: String,
    pub width: usize,
    pub signed: bool,
    pub depth: usize,
}

#[derive(Debug)]
pub struct Session {
    graph_id: String,
    m: Machine,
}

impl Session {
    /// Accept only an elaborated, complete, typed construction graph.
    pub fn from_json(source: &str) -> Result<Self> {
        Ok(Self {
            graph_id: format!("{:x}", Sha256::digest(source.as_bytes())),
            m: graph::build(source)?,
        })
    }
    pub fn signals(&self) -> &[SignalInfo] {
        &self.m.signals
    }
    pub fn memories(&self) -> &[MemoryInfo] {
        &self.m.memory_info
    }

    fn signal(&self, path: &str, input: bool) -> Result<Id> {
        let index = *self
            .m
            .names
            .get(path)
            .ok_or_else(|| Error::msg(format!("unknown signal {path}")))?;
        if input && self.m.signals[index].direction != "input" {
            return Err(Error::msg(format!("{path} is not a top-level input")));
        }
        Ok(self.m.pins[index])
    }
    fn bank(&self, path: &str) -> Result<usize> {
        self.m
            .memory_names
            .get(path)
            .copied()
            .ok_or_else(|| Error::msg(format!("unknown memory {path}")))
    }
    fn register(&self, path: &str) -> Result<usize> {
        self.m
            .names
            .get(path)
            .filter(|&&index| self.m.signals[index].register)
            .and_then(|&index| self.m.storage.get(&self.m.pins[index]).copied())
            .ok_or_else(|| Error::msg(format!("{path} is not a register")))
    }
    fn put(&mut self, id: Id, value: Value) {
        self.m.set(id, Word::from_value(value, self.m.types[id]));
    }

    /// Drive an input. The next evaluate or commit settles derived signals.
    pub fn poke(&mut self, path: &str, value: Value) -> Result<()> {
        let id = self.signal(path, true)?;
        self.put(id, value);
        Ok(())
    }
    pub fn peek(&self, path: &str) -> Result<Value> {
        Ok(self.m.values[self.signal(path, false)?].value())
    }
    pub fn evaluate(&mut self) -> Result<()> {
        self.m.sample(false)
    }
    pub fn commit(&mut self) -> Result<()> {
        self.m.sample(true)
    }
    pub fn reset(&mut self) -> Result<()> {
        self.m.clear()
    }

    pub fn step(&mut self, clock: &str, cycles: usize) -> Result<()> {
        self.step_clocks(&[clock.to_owned()], cycles)
    }
    /// Drive the selected clocks low, high and low together for each cycle.
    pub fn step_clocks(&mut self, clocks: &[String], cycles: usize) -> Result<()> {
        if clocks.is_empty() {
            return Err(Error::msg("at least one clock is required"));
        }
        let mut ids = Vec::with_capacity(clocks.len());
        for path in clocks {
            let id = self.signal(path, true)?;
            if self.m.types[id].width != 1 || ids.contains(&id) {
                return Err(Error::msg(format!(
                    "expected a unique one-bit clock input: {path}"
                )));
            }
            ids.push(id);
        }
        if cycles == 0 {
            return self.evaluate();
        }
        for &id in &ids {
            self.m.set(id, Word::ZERO);
        }
        self.commit()?;
        for _ in 0..cycles {
            for &id in &ids {
                self.m.set(id, Word::ONE);
            }
            self.commit()?;
            for &id in &ids {
                self.m.set(id, Word::ZERO);
            }
            self.commit()?;
        }
        Ok(())
    }

    /// Set a simulation-only startup default. An explicit hardware preset
    /// always wins. After seeding a group, reset once to sample resting clocks.
    pub fn initialize(&mut self, path: &str, value: Value) -> Result<()> {
        let key = self.register(path)?;
        let slot = self.m.cells[key].slot;
        if self.m.cells[key].preset.is_none() {
            let word = Word::from_value(value, self.m.types[slot]);
            self.m.cells[key].initial = word.clone();
            self.m.set(slot, word);
        }
        Ok(())
    }
    pub fn write_register(&mut self, path: &str, value: Value) -> Result<()> {
        let slot = self.m.cells[self.register(path)?].slot;
        self.put(slot, value);
        self.m.settle()
    }
    pub fn read_register(&self, path: &str) -> Result<Value> {
        let slot = self.m.cells[self.register(path)?].slot;
        Ok(self.m.values[slot].value())
    }
    pub fn initialize_memory(&mut self, path: &str, fill: Value) -> Result<()> {
        let index = self.bank(path)?;
        let bank = &mut self.m.banks[index];
        if bank.image.is_none() {
            bank.fill = Word::from_value(fill, bank.ty);
            self.m.bank_changed(index);
        }
        Ok(())
    }
    fn bounds(&self, path: &str, start: usize, count: usize) -> Result<usize> {
        let bank = self.bank(path)?;
        let depth = self.m.banks[bank].depth;
        if start > depth || count > depth - start {
            return Err(Error::msg(format!(
                "memory range out of bounds for {path}, depth {depth}"
            )));
        }
        Ok(bank)
    }
    pub fn load_memory(&mut self, path: &str, start: usize, words: &[Value]) -> Result<()> {
        let index = self.bounds(path, start, words.len())?;
        let bank = &mut self.m.banks[index];
        for (i, word) in words.iter().enumerate() {
            bank.changes
                .insert(start + i, Word::from_value(word.clone(), bank.ty));
        }
        self.m.bank_changed(index);
        self.m.settle()
    }
    pub fn read_memory(&self, path: &str, start: usize, count: usize) -> Result<Vec<Value>> {
        let bank = &self.m.banks[self.bounds(path, start, count)?];
        if count > 1 << 24 {
            return Err(Error::msg("memory request too large, read in chunks"));
        }
        Ok((start..start + count)
            .map(|i| bank.word(i).value())
            .collect())
    }

    /// Resolve a fixed list of pins once for a vector batch.
    pub fn batch(
        &mut self,
        inputs: &[String],
        outputs: &[String],
        rows: &[Vec<Value>],
        commit: bool,
    ) -> Result<Vec<Vec<Value>>> {
        let incoming = inputs
            .iter()
            .map(|name| self.signal(name, true))
            .collect::<Result<Vec<_>>>()?;
        let outgoing = outputs
            .iter()
            .map(|name| self.signal(name, false))
            .collect::<Result<Vec<_>>>()?;
        if let Some(row) = rows.iter().position(|row| row.len() != incoming.len()) {
            return Err(Error::msg(format!("input count mismatch in row {row}")));
        }
        let mut results = Vec::with_capacity(rows.len());
        for row in rows {
            for (&id, value) in incoming.iter().zip(row) {
                self.put(id, value.clone());
            }
            self.m.sample(commit)?;
            results.push(
                outgoing
                    .iter()
                    .map(|&id| self.m.values[id].value())
                    .collect(),
            );
        }
        Ok(results)
    }
}
