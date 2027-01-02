//! Each hardware leaf owns a slot. Expressions and instance connections share
//! slots, while each instance's state, memory and sampled clocks are distinct.
use crate::events::Events;
use crate::value::{Id, Kind, Prim, Ty, Word};
use crate::verify::{Check, Queue};
use crate::{Error, MemoryInfo, Result, SignalInfo};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Copy)]
pub(crate) enum Guard {
    When(Id, bool),
    At(Id, usize),
}
impl Guard {
    pub fn signal(self) -> Id {
        match self {
            Self::When(i, _) | Self::At(i, _) => i,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Drive {
    pub src: Option<Id>,
    pub guards: Box<[Guard]>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Port {
    pub clock: Id,
    pub bank: Id,
    pub addr: Id,
    pub enable: Id,
}
#[derive(Debug)]
pub(crate) struct Write {
    pub data: Id,
    pub port: Port,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Collision {
    Old,
    New,
    Undefined,
}

#[derive(Debug)]
pub(crate) struct Bank {
    pub ty: Ty,
    pub depth: usize,
    pub image: Option<Vec<Word>>,
    pub fill: Word,
    pub changes: BTreeMap<usize, Word>,
    pub sync: bool,
    pub collision: Collision,
}
impl Bank {
    pub fn word(&self, addr: usize) -> &Word {
        self.changes
            .get(&addr)
            .or_else(|| self.image.as_ref()?.get(addr))
            .unwrap_or(&self.fill)
    }
}

#[derive(Debug)]
pub(crate) enum Expr {
    Source,
    Reference(Id),
    Net(Vec<Drive>),
    Prim(Prim),
    Select(Id, Box<[Id]>),
    Read(Port),
}
impl Expr {
    pub fn for_each_input(&self, mut f: impl FnMut(Id)) {
        match self {
            Self::Source => {}
            Self::Reference(src) => f(*src),
            Self::Net(drivers) => {
                for d in drivers {
                    for test in &d.guards {
                        f(test.signal())
                    }
                    if let Some(src) = d.src {
                        f(src)
                    }
                }
            }
            Self::Prim(prim) => prim.inputs().iter().copied().for_each(f),
            Self::Select(by, entries) => {
                f(*by);
                entries.iter().copied().for_each(f);
            }
            Self::Read(r) => {
                f(r.addr);
                f(r.enable);
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Control {
    Reg { clock: Id, reset: Option<(Id, Id)> },
    Latch,
    SyncRead(Port),
}
#[derive(Debug)]
pub(crate) struct Cell {
    pub slot: Id,
    pub control: Control,
    pub preset: Option<Word>,
    pub initial: Word,
}

#[derive(Debug, Default)]
pub(crate) struct Machine {
    pub signals: Vec<SignalInfo>,
    pub names: HashMap<String, usize>,
    pub pins: Vec<Id>,
    pub inputs: Vec<Id>,
    pub memory_info: Vec<MemoryInfo>,
    pub memory_names: HashMap<String, Id>,
    pub banks: Vec<Bank>,
    pub writes: Vec<Write>,
    pub types: Vec<Ty>,
    pub exprs: Vec<Expr>,
    pub values: Vec<Word>,
    pub cells: Vec<Cell>,
    pub storage: HashMap<Id, usize>,
    pub clocks: Vec<Id>,
    pub levels: Vec<u8>,
    pub order: Vec<Id>,
    pub events: Events,
    pub checks: Vec<Check>,
    pub queue: Queue,
    pub transparent: Vec<usize>,
    dirty: bool,
    updates: Vec<(Id, Word)>,
    stores: Vec<(Id, usize, Word)>,
}

impl Machine {
    pub fn clear(&mut self) -> Result<()> {
        self.queue = Queue::default();
        for &id in &self.inputs {
            self.values[id] = Word::ZERO;
        }
        for c in &self.cells {
            self.values[c.slot] = c.preset.as_ref().unwrap_or(&c.initial).clone();
        }
        for bank in &mut self.banks {
            bank.changes.clear();
        }
        self.recompute()?;
        self.levels.resize(self.exprs.len(), 0);
        for &clk in &self.clocks {
            self.levels[clk] = u8::from(self.values[clk] == Word::ONE);
        }
        Ok(())
    }
    pub fn address(&self, r: Port) -> Option<usize> {
        if self.values[r.enable] != Word::ONE {
            return None;
        }
        self.values[r.addr]
            .index()
            .filter(|&a| a < self.banks[r.bank].depth)
    }
    #[inline]
    fn drive(&self, dst: Id, drivers: &[Drive], hold: &Word) -> Word {
        'choice: for driver in drivers.iter().rev() {
            for &guard in &driver.guards {
                let ok = match guard {
                    Guard::When(cond, positive) => match &self.values[cond] {
                        Word::X => return Word::X,
                        Word::Small(1) => positive,
                        _ => !positive,
                    },
                    Guard::At(index, position) => self.values[index].index() == Some(position),
                };
                if !ok {
                    continue 'choice;
                }
            }
            return match driver.src {
                None => Word::X,
                Some(src) => self.values[src].cast(self.types[dst]),
            };
        }
        hold.clone()
    }
    #[inline]
    fn eval(&self, id: Id) -> Word {
        match &self.exprs[id] {
            Expr::Source => unreachable!(),
            Expr::Reference(src) => self.values[*src].clone(),
            Expr::Net(drivers) => self.drive(id, drivers, &Word::X),
            Expr::Prim(p) => p.run(&self.values, &self.types, self.types[id]),
            Expr::Select(index, entries) => self.values[*index]
                .index()
                .and_then(|i| entries.get(i))
                .map_or(Word::X, |&slot| self.values[slot].cast(self.types[id])),
            Expr::Read(port) => self
                .address(*port)
                .map_or(Word::X, |addr| self.banks[port.bank].word(addr).clone()),
        }
    }
    fn capture(&self, id: Id) -> Word {
        let Expr::Net(drivers) = &self.exprs[id] else {
            unreachable!()
        };
        self.drive(id, drivers, &self.values[id])
    }
    fn apply(&mut self) {
        while let Some((id, value)) = self.updates.pop() {
            self.set(id, value);
        }
    }

    // Initial loads, resets and restores replace all source values at once.
    pub fn recompute(&mut self) -> Result<()> {
        self.events.clear();
        for &id in &self.order {
            self.values[id] = self.eval(id);
        }
        self.dirty = true;
        self.settle()
    }

    // A combinational evaluation must not consume a rising edge. Transparent
    // latches and asserted asynchronous resets do change storage immediately.
    pub fn settle(&mut self) -> Result<()> {
        if !self.dirty {
            return Ok(());
        }
        for _ in 0..(self.transparent.len() + 2) {
            while let Some(rank) = self.events.pop() {
                let id = self.order[rank];
                self.set(id, self.eval(id));
            }
            self.dirty = false;
            for &index in &self.transparent {
                let cell = &self.cells[index];
                let next = match cell.control {
                    Control::Latch => self.capture(cell.slot),
                    Control::Reg {
                        reset: Some((reset, init)),
                        ..
                    } if self.values[reset] == Word::Small(1) => {
                        self.values[init].cast(self.types[cell.slot])
                    }
                    _ => continue,
                };
                if self.values[cell.slot] != next {
                    self.updates.push((cell.slot, next));
                }
            }
            if self.updates.is_empty() {
                return Ok(());
            }
            self.apply();
        }
        Err(Error::msg("asynchronous feedback did not settle"))
    }
    pub fn rises(&self, clk: Id) -> bool {
        self.levels[clk] == 0 && self.values[clk] == Word::ONE
    }
    fn collect_writes(&mut self) {
        for write in &self.writes {
            if !self.rises(write.port.clock) {
                continue;
            }
            let Some(addr) = self.address(write.port) else {
                continue;
            };
            let bank = write.port.bank;
            let mem = &self.banks[bank];
            let value = self.values[write.data].cast(mem.ty);
            if let Some((_, _, prior)) = self
                .stores
                .iter_mut()
                .find(|(m, a, _)| *m == bank && *a == addr)
            {
                // Image-backed vector stores have ordered assignments. Two
                // independent RAM ports must agree to yield a known value.
                if mem.image.is_some() {
                    *prior = value;
                } else if prior != &value {
                    *prior = Word::X;
                }
            } else {
                self.stores.push((bank, addr, value));
            }
        }
    }
    fn sample_read(&self, r: Port) -> Word {
        let Some(addr) = self.address(r) else {
            return Word::X;
        };
        let bank = &self.banks[r.bank];
        if bank.collision != Collision::Old {
            if let Some((_, _, new)) = self
                .stores
                .iter()
                .find(|(m, a, _)| *m == r.bank && *a == addr)
            {
                return if bank.collision == Collision::New {
                    new.clone()
                } else {
                    Word::X
                };
            }
        }
        bank.word(addr).clone()
    }

    pub fn sample(&mut self, commit: bool) -> Result<()> {
        self.settle()?;
        // First sample all next states from the *same* settled frame, across
        // every child and clock. No write is visible until sampling finishes.
        if commit {
            if !self.checks.is_empty() {
                self.observe()?;
            }
            self.collect_writes();
            for cell in &self.cells {
                let next = match cell.control {
                    Control::Reg { clock, reset } if self.rises(clock) => {
                        if let Some((_, init)) =
                            reset.filter(|(rst, _)| self.values[*rst] == Word::ONE)
                        {
                            self.values[init].cast(self.types[cell.slot])
                        } else {
                            self.capture(cell.slot)
                        }
                    }
                    Control::SyncRead(port) if self.rises(port.clock) => self.sample_read(port),
                    _ => continue,
                };
                if next != self.values[cell.slot] {
                    self.updates.push((cell.slot, next));
                }
            }
        }
        for &clk in &self.clocks {
            if self.values[clk] == Word::ZERO {
                self.levels[clk] = 0;
            } else if commit {
                self.levels[clk] = if self.values[clk] == Word::ONE { 1 } else { 2 };
            }
        }
        self.apply();
        while let Some((bank, addr, value)) = self.stores.pop() {
            self.banks[bank].changes.insert(addr, value);
            self.bank_changed(bank);
        }
        self.settle()
    }

    pub fn set(&mut self, id: Id, value: Word) {
        if self.values[id] != value {
            self.values[id] = value;
            self.events.changed(id);
            self.dirty = true;
        }
    }

    pub fn bank_changed(&mut self, bank: Id) {
        self.events.changed(self.exprs.len() + bank);
        self.dirty = true;
    }

    pub fn add_cell(&mut self, slot: Id, control: Control) {
        let initial = if matches!(control, Control::Latch) {
            Word::ZERO
        } else {
            Word::X
        };
        self.storage.insert(slot, self.cells.len());
        self.cells.push(Cell {
            slot,
            control,
            preset: None,
            initial,
        });
    }
    pub fn collect_clocks(&mut self) {
        for (index, cell) in self.cells.iter().enumerate() {
            match cell.control {
                Control::Latch => self.transparent.push(index),
                Control::SyncRead(port) => self.clocks.push(port.clock),
                Control::Reg { clock, reset } => {
                    self.clocks.push(clock);
                    if reset.is_some_and(|(r, _)| self.types[r].kind == Kind::AsyncReset) {
                        self.transparent.push(index);
                    }
                }
            }
        }
        self.clocks.extend(self.writes.iter().map(|p| p.port.clock));
        self.clocks.extend(self.checks.iter().map(|c| c.clock));
        self.clocks.sort_unstable();
        self.clocks.dedup();
    }
}
