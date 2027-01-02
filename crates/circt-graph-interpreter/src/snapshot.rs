//! Snapshots contain mutable data only. A graph identity binds slot order,
//! widths, presets and read-only memory images to the original input.
use crate::value::{integer, Ty, Word};
use crate::verify::{Queue, Sample};
use crate::{Error, Result, Session};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
type Scalar = Option<String>;
const FORMAT: &str = "circt.graph-snapshot.v1";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    format: String,
    graph: String,
    inputs: Vec<Scalar>,
    state: Vec<Scalar>,
    initial: Vec<Scalar>,
    clocks: Vec<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    events: Vec<Sample>,
    banks: Vec<Image>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Image {
    fill: Scalar,
    words: BTreeMap<usize, Scalar>,
}
fn format(word: &Word) -> Scalar {
    word.value().map(|n| n.to_string())
}
pub(crate) fn parse(word: Scalar, ty: Ty) -> Result<Word> {
    let Some(text) = word else {
        return Ok(Word::X);
    };
    let n = integer(&text)?;
    let v = Word::from_big(n.clone(), ty);
    if v.value() != Some(n) {
        return Err(Error::msg("out of range snapshot value"));
    }
    Ok(v)
}

impl Session {
    pub fn snapshot(&self) -> Result<String> {
        let m = &self.m;
        let value = Snapshot {
            format: FORMAT.into(),
            graph: self.graph_id.clone(),
            inputs: m.inputs.iter().map(|&id| format(&m.values[id])).collect(),
            state: m.cells.iter().map(|c| format(&m.values[c.slot])).collect(),
            initial: m.cells.iter().map(|c| format(&c.initial)).collect(),
            clocks: m.clocks.iter().map(|&clk| m.levels[clk]).collect(),
            events: m.queue.samples.clone(),
            banks: m
                .banks
                .iter()
                .map(|bank| Image {
                    fill: format(&bank.fill),
                    words: bank.changes.iter().map(|(&i, v)| (i, format(v))).collect(),
                })
                .collect(),
        };
        serde_json::to_string(&value).map_err(Error::json)
    }
    pub fn restore(&mut self, snapshot: &str) -> Result<()> {
        let data: Snapshot = serde_json::from_str(snapshot).map_err(Error::json)?;
        let m = &mut self.m;
        if data.format != FORMAT
            || data.graph != self.graph_id
            || data.inputs.len() != m.inputs.len()
            || data.clocks.len() != m.clocks.len()
            || data.clocks.iter().any(|&c| c > 2)
            || data.state.len() != m.cells.len()
            || data.initial.len() != m.cells.len()
            || data.banks.len() != m.banks.len()
        {
            return Err(Error::msg("snapshot does not match this graph"));
        }
        // Validate the entire payload before applying the first write.
        let queue = Queue::restore(data.events, m)?;
        let inputs = data
            .inputs
            .into_iter()
            .zip(&m.inputs)
            .map(|(value, &id)| parse(value, m.types[id]))
            .collect::<Result<Vec<_>>>()?;
        let registers = data
            .state
            .into_iter()
            .zip(data.initial)
            .zip(&m.cells)
            .map(|((q, init), cell)| {
                let ty = m.types[cell.slot];
                Ok((parse(q, ty)?, parse(init, ty)?))
            })
            .collect::<Result<Vec<_>>>()?;
        let banks = data
            .banks
            .into_iter()
            .zip(&m.banks)
            .map(|(image, bank)| {
                let words = image
                    .words
                    .into_iter()
                    .map(|(addr, value)| {
                        if addr >= bank.depth {
                            return Err(Error::msg("invalid snapshot memory address"));
                        }
                        Ok((addr, parse(value, bank.ty)?))
                    })
                    .collect::<Result<BTreeMap<_, _>>>()?;
                Ok((parse(image.fill, bank.ty)?, words))
            })
            .collect::<Result<Vec<_>>>()?;
        for (&id, value) in m.inputs.iter().zip(inputs) {
            m.values[id] = value;
        }
        for (cell, (value, initial)) in m.cells.iter_mut().zip(registers) {
            m.values[cell.slot] = value;
            cell.initial = initial;
        }
        for (bank, (fill, changes)) in m.banks.iter_mut().zip(banks) {
            bank.fill = fill;
            bank.changes = changes;
        }
        for (&clk, level) in m.clocks.iter().zip(data.clocks) {
            m.levels[clk] = level;
        }
        m.queue = queue;
        m.recompute()
    }
}
