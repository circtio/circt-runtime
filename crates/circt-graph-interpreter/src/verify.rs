//! Raw verification actions sample the same settled frame as storage.
//! The host decides how to display printf, stop, and failed checks.
use crate::machine::{Guard, Machine};
use crate::value::{Id, Word};
use crate::{Error, Result, Session};
use serde::{Deserialize, Serialize};

// Bound both pending samples and the payload returned by a drain. A single
// message or wide printf argument can be much larger than the record itself.
const MAX_EVENTS: usize = 4096;
const MAX_PAYLOAD: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Assert,
    Assume,
    Cover,
    Printf,
    Stop,
}

/// A committed verification action. The message is an unformatted template.
/// Arguments are signed decimal strings, or None for an unknown word.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct VerificationEvent {
    pub kind: EventKind,
    pub path: String,
    pub name: String,
    pub message: String,
    pub args: Vec<Option<String>>,
    pub code: u8,
    pub loc: Option<(String, u32)>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Check {
    #[serde(rename = "op")]
    _op: String,
    pub kind: EventKind,
    pub name: String,
    pub clock: Id,
    pub enable: Id,
    pub predicate: Option<Id>,
    #[serde(default)]
    pub args: Vec<Id>,
    #[serde(default)]
    message: String,
    #[serde(default)]
    code: u8,
    loc: Option<(String, u32)>,
    file: Option<String>,
    #[serde(default)]
    file_args: Vec<Id>,
    #[serde(skip)]
    pub guards: Box<[Guard]>,
    #[serde(skip)]
    pub path: String,
}

impl Check {
    pub fn bind(
        &mut self,
        path: &str,
        guards: &[Guard],
        slot: impl Fn(Id) -> Result<Id>,
    ) -> Result<()> {
        if self.file.is_some() || !self.file_args.is_empty() {
            return Err(Error::msg("unsupported verification file output"));
        }
        let valid = match self.kind {
            EventKind::Assert | EventKind::Assume | EventKind::Cover => {
                self.predicate.is_some() && self.args.is_empty() && self.code == 0
            }
            EventKind::Printf => self.predicate.is_none() && self.code == 0,
            EventKind::Stop => {
                self.predicate.is_none() && self.args.is_empty() && self.message.is_empty()
            }
        };
        if !valid
            || self
                .loc
                .as_ref()
                .is_some_and(|(file, line)| file.is_empty() || *line == 0)
        {
            return Err(Error::msg("invalid verification arguments"));
        }
        self.path = format!("{path}{}", self.name);
        self.guards = guards.into();
        self.clock = slot(self.clock)?;
        self.enable = slot(self.enable)?;
        self.predicate = self.predicate.map(&slot).transpose()?;
        for id in &mut self.args {
            *id = slot(*id)?;
        }
        Ok(())
    }
    fn active(&self, m: &Machine) -> bool {
        if !m.rises(self.clock) || m.values[self.enable] != Word::ONE {
            return false;
        }
        for &guard in &self.guards {
            let enabled = match guard {
                Guard::When(id, true) => m.values[id] == Word::ONE,
                Guard::When(id, false) => m.values[id] == Word::ZERO,
                Guard::At(id, index) => m.values[id].index() == Some(index),
            };
            if !enabled {
                return false;
            }
        }
        match self.predicate {
            None => true,
            Some(id) if self.kind == EventKind::Cover => m.values[id] == Word::ONE,
            Some(id) => m.values[id] != Word::ONE,
        }
    }
    fn base_cost(&self) -> usize {
        self.path.len()
            + self.name.len()
            + self.message.len()
            + self.loc.as_ref().map_or(0, |(file, _)| file.len())
            + std::mem::size_of::<Option<String>>() * self.args.len()
    }
}

// Only variable inputs and the rule index belong in a snapshot. Names,
// locations and message text always come from the original graph.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Sample {
    pub check: usize,
    pub args: Vec<Option<String>>,
}

#[derive(Debug, Default)]
pub(crate) struct Queue {
    pub samples: Vec<Sample>,
    bytes: usize,
}

fn full() -> Error {
    Error::msg("verification event queue full (4096 events or 8 MiB), edge was not consumed")
}

impl Queue {
    pub fn restore(samples: Vec<Sample>, m: &Machine) -> Result<Self> {
        if samples.len() > MAX_EVENTS {
            return Err(full());
        }
        let mut bytes = 0;
        for sample in &samples {
            let check = m
                .checks
                .get(sample.check)
                .filter(|c| c.args.len() == sample.args.len())
                .ok_or_else(|| Error::msg("invalid verification sample"))?;
            bytes += check.base_cost();
            for (value, &id) in sample.args.iter().zip(&check.args) {
                bytes += value.as_ref().map_or(0, String::len);
                if bytes > MAX_PAYLOAD {
                    return Err(full());
                }
                crate::snapshot::parse(value.clone(), m.types[id])?;
            }
        }
        if bytes > MAX_PAYLOAD {
            return Err(full());
        }
        Ok(Self { samples, bytes })
    }
}

impl Machine {
    pub fn observe(&mut self) -> Result<()> {
        let start = self.queue.samples.len();
        let mut bytes = self.queue.bytes;
        for (index, check) in self.checks.iter().enumerate() {
            if !check.active(self) {
                continue;
            }
            bytes += check.base_cost();
            if self.queue.samples.len() >= MAX_EVENTS || bytes > MAX_PAYLOAD {
                self.queue.samples.truncate(start);
                return Err(full());
            }
            let mut args = Vec::with_capacity(check.args.len());
            for &id in &check.args {
                let value = self.values[id].value().map(|v| v.to_string());
                bytes += value.as_ref().map_or(0, String::len);
                if bytes > MAX_PAYLOAD {
                    self.queue.samples.truncate(start);
                    return Err(full());
                }
                args.push(value);
            }
            self.queue.samples.push(Sample { check: index, args });
        }
        self.queue.bytes = bytes;
        Ok(())
    }
}

impl Session {
    /// Remove and return all undelivered verification events in sampling order.
    pub fn drain_events(&mut self) -> Vec<VerificationEvent> {
        let queue = std::mem::take(&mut self.m.queue);
        queue
            .samples
            .into_iter()
            .map(|sample| {
                let check = &self.m.checks[sample.check];
                VerificationEvent {
                    kind: check.kind,
                    path: check.path.clone(),
                    name: check.name.clone(),
                    message: check.message.clone(),
                    code: check.code,
                    loc: check.loc.clone(),
                    args: sample.args,
                }
            })
            .collect()
    }
}
