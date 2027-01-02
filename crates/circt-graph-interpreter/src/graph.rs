//! Bind ordered module-local references to instance-local scalar slots.
//! The wire contract remains the typed construction graph. No FIRRTL,
//! generated code, executable host objects or external symbols are loaded.
use crate::machine::{Bank, Collision, Control, Drive, Expr, Guard, Machine, Port, Write};
use crate::value::{integer, Id, Kind, Prim, Ty, Word, INFER, MAX_BITS};
use crate::{Error, MemoryInfo, Result, SignalInfo};
use serde::Deserialize;
use serde_json::{value::RawValue, Value as Json};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

mod connections;
mod resolve;
mod services;
mod views;

use connections::statements;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Graph<'a> {
    format: String,
    top: String,
    #[serde(default)]
    fragment: bool,
    #[serde(borrow)]
    modules: Vec<Block<'a>>,
    #[serde(default)]
    layers: Vec<services::Layer>,
}

#[derive(Deserialize)]
struct Block<'a> {
    name: String,
    #[serde(borrow)]
    items: Vec<&'a RawValue>,
    #[serde(default)]
    body: Vec<Json>,
    #[serde(default)]
    annotations: Vec<Json>,
    external: Option<Json>,
    loc: Option<Json>,
}

pub(crate) fn build(source: &str) -> Result<Machine> {
    let graph: Graph = serde_json::from_str(source).map_err(Error::json)?;
    if graph.format != "circt.construction.v2" || graph.fragment {
        return Err(Error::msg(
            "expected a complete circt.construction.v2 graph",
        ));
    }
    let mut names = HashMap::new();
    for (id, block) in graph.modules.iter().enumerate() {
        check_name(&block.name)?;
        if names.insert(block.name.clone(), id).is_some() {
            return Err(Error::msg(format!("duplicate module {}", block.name)));
        }
    }
    let top = *names
        .get(&graph.top)
        .ok_or_else(|| Error::msg(format!("unknown top module {}", graph.top)))?;
    let mut b = Builder {
        modules: graph.modules,
        layers: services::layers(graph.layers)?,
        names,
        active: HashSet::new(),
        machine: Machine::default(),
        origins: Vec::new(),
        inferred: HashMap::new(),
        presets: Vec::new(),
        here: (0, 0),
        declarations: 0,
    };
    b.instance(top, "", 0)?;
    b.resolve()?;
    Ok(b.machine)
}

struct Builder<'a> {
    modules: Vec<Block<'a>>,
    layers: HashSet<String>,
    names: HashMap<String, usize>,
    active: HashSet<usize>,
    machine: Machine,
    // Only needed while validating and ordering the graph.
    origins: Vec<(usize, usize)>,
    // All instances of the same module share declaration types. Vector
    // lanes repeat one element type, including any unsized bundle fields.
    inferred: HashMap<(usize, usize, usize), Vec<Id>>,
    presets: Vec<(Id, crate::BigInt)>,
    here: (usize, usize),
    declarations: usize,
}

// A static selection is just another view of a leaf. Dynamic selections
// carry their guarded destinations only while the module is being bound.
#[derive(Clone)]
enum View {
    Scalar {
        slot: Id,
        writable: bool,
        targets: Option<Rc<Vec<Target>>>,
    },
    Bundle(Rc<Vec<Field>>),
    Vector(Rc<Vec<View>>),
    Probe(Rc<View>),
    Bank(Id),
    Void,
}
#[derive(Clone)]
struct Target {
    slot: Id,
    guards: Vec<Guard>,
}
struct Field {
    name: String,
    value: View,
    flip: bool,
}

fn at(views: &[View], idx: usize) -> Result<&View> {
    views
        .get(idx)
        .ok_or_else(|| Error::msg(format!("invalid or forward item reference {idx}")))
}
fn text<'a>(item: &'a Json, key: &str) -> Result<&'a str> {
    item[key]
        .as_str()
        .ok_or_else(|| Error::msg(format!("missing or invalid {key}")))
}
fn boolean(item: &Json, key: &str) -> Result<bool> {
    match item.get(key) {
        None => Ok(false),
        Some(Json::Bool(v)) => Ok(*v),
        _ => Err(Error::msg(format!("invalid {key} flag"))),
    }
}
fn array<'a>(item: &'a Json, key: &str) -> Result<&'a [Json]> {
    item[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| Error::msg(format!("expected array {key}")))
}
fn index(n: &Json) -> Result<usize> {
    n.as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .map(|v| v as usize)
        .ok_or_else(|| Error::msg("expected a nonnegative item index or size"))
}
fn check_name(name: &str) -> Result<()> {
    if !name
        .as_bytes()
        .first()
        .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'$')
    {
        return Err(Error::msg(format!("invalid hardware identifier {name:?}")));
    }
    Ok(())
}
fn ty(decl: &Json) -> Result<Ty> {
    use Kind::*;
    let kind = match text(decl, "kind")? {
        "uint" | "bool" => Uint,
        "sint" => Sint,
        "clock" => Clock,
        "reset" => Reset,
        "async_reset" => AsyncReset,
        "const" => return ty(&decl["element"]),
        other => return Err(Error::msg(format!("unsupported scalar type {other}"))),
    };
    let width = if matches!(text(decl, "kind")?, "uint" | "sint") {
        if decl["width"].is_null() {
            INFER
        } else {
            let w = index(&decl["width"])? as u32;
            if w > MAX_BITS || (w == 0 && kind == Sint) {
                return Err(Error::msg("invalid hardware bit width"));
            }
            w
        }
    } else {
        1
    };
    Ok(Ty { width, kind })
}
fn source(loc: &Json) -> String {
    match (loc[0].as_str(), loc[1].as_u64()) {
        (Some(file), Some(line)) => format!(" at {file}:{line}"),
        _ => String::new(),
    }
}

impl Builder<'_> {
    fn location(&self, slot: Id) -> String {
        let (m, i) = self.origins[slot];
        let block = &self.modules[m];
        let op: Json = serde_json::from_str(block.items[i].get()).unwrap_or_default();
        format!(
            "{}.{}{}",
            block.name,
            op["name"].as_str().unwrap_or("item"),
            source(&op["loc"])
        )
    }
    fn push(&mut self, ty: Ty, expr: Expr, initial: Word) -> Id {
        let id = self.machine.exprs.len();
        self.machine.types.push(ty);
        self.machine.exprs.push(expr);
        self.machine.values.push(initial);
        self.origins.push(self.here);
        id
    }
    fn name(&mut self, path: &str, id: Id, direction: &str, register: bool) -> Result<()> {
        let name = path.to_owned();
        let m = &mut self.machine;
        if m.names.insert(name.clone(), m.signals.len()).is_some()
            || m.memory_names.contains_key(&name)
        {
            return Err(Error::msg(format!("duplicate signal {path}")));
        }
        m.signals.push(SignalInfo {
            name,
            width: 0,
            signed: false,
            direction: direction.into(),
            register,
        });
        m.pins.push(id);
        Ok(())
    }
    fn instance(&mut self, m: usize, path: &str, depth: usize) -> Result<View> {
        if depth >= 128 || !self.active.insert(m) {
            return Err(Error::msg(format!(
                "cyclic or excessive hierarchy at {path}"
            )));
        }
        if self.modules[m].external.is_some() {
            let module = &self.modules[m];
            return Err(Error::msg(format!(
                "unsupported external module {}{}",
                module.name,
                source(module.loc.as_ref().unwrap_or(&Json::Null))
            )));
        }
        let mut views = Vec::with_capacity(self.modules[m].items.len());
        let mut ports = Vec::new();
        let mut declared = HashSet::new();
        for i in 0..self.modules[m].items.len() {
            self.here = (m, i);
            let item: Json =
                serde_json::from_str(self.modules[m].items[i].get()).map_err(Error::json)?;
            let op = text(&item, "op")?;
            let named = matches!(
                op,
                "input" | "output" | "wire" | "reg" | "node" | "instance" | "choice" | "memory"
            );
            let name = if named { text(&item, "name")? } else { "" };
            if named {
                check_name(name)?;
                if !declared.insert(name.to_owned()) {
                    return Err(Error::msg(format!("duplicate declaration {path}{name}")));
                }
            }
            // Descend before allocating the expression binder's stack frame.
            let result = if matches!(op, "instance" | "choice") {
                self.child(&item, &format!("{path}{name}."), depth + 1)
            } else {
                self.bind(&item, &views, path, depth, name)
            };
            let view = result.map_err(|e| {
                Error::msg(format!(
                    "{} item {i} ({op}){}: {e}",
                    self.modules[m].name,
                    source(&item["loc"])
                ))
            })?;
            if matches!(op, "input" | "output") && depth != 0 {
                ports.push(Field {
                    name: name.to_owned(),
                    value: view.map(&mut |slot, writable| Ok(View::leaf(slot, !writable)))?,
                    flip: op == "input",
                });
            }
            views.push(view);
        }
        let module = &self.modules[m];
        for a in &module.annotations {
            if a["kind"] == "latch" {
                let full = format!("{path}{}", text(a, "signal")?);
                let idx = *self
                    .machine
                    .names
                    .get(&full)
                    .ok_or_else(|| Error::msg(format!("unknown latch {full}")))?;
                let id = self.machine.pins[idx];
                if !matches!(&self.machine.exprs[id], Expr::Net(_))
                    || self.machine.storage.contains_key(&id)
                {
                    return Err(Error::msg(format!("invalid latch {full}")));
                }
                self.machine.add_cell(id, Control::Latch);
            }
        }
        statements(
            &mut self.machine,
            &views,
            &module.body,
            &mut Vec::new(),
            &self.layers,
            "",
            path,
        )
        .map_err(|e| Error::msg(format!("module {}: {e}", module.name)))?;
        self.active.remove(&m);
        Ok(View::Bundle(Rc::new(ports)))
    }

    fn child(&mut self, item: &Json, path: &str, depth: usize) -> Result<View> {
        let module = text(item, "module")?;
        let child = *self
            .names
            .get(module)
            .ok_or_else(|| Error::msg(format!("unknown child module {module}")))?;
        if item["op"] == "choice" {
            self.check_choice(item, child)?;
        }
        if let Some(params) = item.get("parameters") {
            for (key, value) in params
                .as_object()
                .ok_or_else(|| Error::msg("invalid instance parameters"))?
            {
                if !self.modules[child]
                    .annotations
                    .iter()
                    .any(|a| a["kind"] == "parameter" && a["name"] == *key && &a["value"] == value)
                {
                    return Err(Error::msg(format!(
                        "unmatched bound parameter {module}.{key}"
                    )));
                }
            }
        }
        self.instance(child, path, depth)
    }

    fn bind(
        &mut self,
        item: &Json,
        views: &[View],
        path: &str,
        depth: usize,
        name: &str,
    ) -> Result<View> {
        let op = text(item, "op")?;
        let view = |key: &str| at(views, index(&item[key])?);
        let id = |key: &str| view(key)?.id();
        match op {
            "input" | "output" | "wire" | "reg" => {
                let first = self.machine.types.len();
                let v = self.declare(
                    &format!("{path}{name}"),
                    &item["type"],
                    op,
                    depth == 0,
                    false,
                )?;
                if self.machine.types[first..].iter().any(|t| t.width == INFER) {
                    self.remember_widths(&v, 0);
                }
                if op == "reg" {
                    let clock = id("clock")?;
                    let mut slots = Vec::new();
                    let reset = if item["reset"].is_null() {
                        if !item["init"].is_null() {
                            return Err(Error::msg("register init without reset"));
                        }
                        None
                    } else {
                        Some((id("reset")?, view("init")?))
                    };
                    v.paired_slots(reset.map(|(_, init)| init), &mut slots)?;
                    let preset = if item["preset"].is_null() {
                        None
                    } else {
                        Some(array(item, "preset")?)
                    };
                    if preset.is_some_and(|values| values.len() != slots.len()) {
                        return Err(Error::msg("register preset length mismatch"));
                    }
                    for (i, (slot, init)) in slots.into_iter().enumerate() {
                        if let Some(values) = preset {
                            let value = values[i]
                                .as_str()
                                .ok_or_else(|| Error::msg("invalid preset"))?;
                            self.presets.push((slot, integer(value)?));
                        }
                        let control = Control::Reg {
                            clock,
                            reset: reset.map(|(r, _)| r).zip(init),
                        };
                        self.machine.add_cell(slot, control);
                    }
                }
                Ok(v)
            }
            "literal" => {
                let mut t = ty(&item["type"])?;
                let v = integer(text(item, "value")?)?;
                if t.width == INFER {
                    let n = if v.sign() == num_bigint::Sign::Minus {
                        (!&v).bits()
                    } else {
                        v.bits()
                    };
                    t.width = u32::try_from((n + u64::from(t.signed())).max(1))
                        .map_err(|_| Error::msg("literal too wide"))?;
                }
                let word = Word::from_big(v, t.check()?);
                Ok(View::leaf(self.push(t, Expr::Source, word), false))
            }
            "field" => view("arg")?.field(text(item, "name")?),
            "at" => view("arg")?.at(index(&item["index"])?),
            "index" => {
                let View::Vector(elements) = view("arg")? else {
                    return Err(Error::msg("index requires a vector"));
                };
                self.select(id("by")?, elements)
            }
            "node" => {
                let v = view("arg")?;
                self.alias(&format!("{path}{name}"), v)?;
                v.map(&mut |slot, _| Ok(View::leaf(slot, false)))
            }
            "domain_cast" => view("arg")?.map(&mut |slot, _| Ok(View::leaf(slot, false))),
            "probe" => {
                services::read_only(item)?;
                Ok(View::Probe(Rc::new(view("arg")?.immutable()?)))
            }
            "read_probe" => view("arg")?.probe_data()?.immutable(),
            "prim" => {
                let name = text(item, "name")?;
                let args = array(item, "args")?
                    .iter()
                    .map(|n| at(views, index(n)?))
                    .collect::<Result<Vec<_>>>()?;
                let params = item
                    .get("params")
                    .map(|_| array(item, "params"))
                    .transpose()?
                    .unwrap_or_default()
                    .iter()
                    .map(|v| index(v).map(|u| u as u32))
                    .collect::<Result<Vec<_>>>()?;
                let signed = boolean(item, "signed")?;
                if name == "mux" && args.len() == 3 && params.is_empty() && !signed {
                    return self.mux(args[0].id()?, args[1], args[2]);
                }
                let ids = args.iter().map(|v| v.id()).collect::<Result<Vec<_>>>()?;
                let prim = Prim::new(name, &ids, &params, signed)?;
                Ok(self.primitive(prim))
            }
            "memory" => {
                let ty = ty(&item["type"])?.check()?;
                let depth = index(&item["depth"])?;
                if depth == 0 || ty.width == 0 {
                    return Err(Error::msg("memory needs a nonzero depth and width"));
                }
                let sync = boolean(item, "sync")?;
                let mode = item
                    .get("read_under_write")
                    .map(|_| text(item, "read_under_write"))
                    .transpose()?;
                let collision = match mode.unwrap_or("undefined") {
                    "old" if sync => Collision::Old,
                    "new" if sync => Collision::New,
                    "undefined" => Collision::Undefined,
                    _ => return Err(Error::msg("unsupported read-under-write mode")),
                };
                let image = if !item["initial"].is_null() {
                    let words = array(item, "initial")?;
                    if words.len() != depth {
                        return Err(Error::msg("memory image length mismatch"));
                    }
                    Some(
                        words
                            .iter()
                            .map(|v| {
                                Word::parse(
                                    v.as_str().ok_or_else(|| Error::msg("invalid image word"))?,
                                    ty,
                                )
                            })
                            .collect::<Result<Vec<_>>>()?,
                    )
                } else {
                    None
                };
                let full = format!("{path}{name}");
                let idx = self.machine.banks.len();
                self.machine.memory_names.insert(full.clone(), idx);
                self.machine.memory_info.push(MemoryInfo {
                    name: full,
                    width: ty.width as usize,
                    signed: ty.signed(),
                    depth,
                });
                self.machine.banks.push(Bank {
                    ty,
                    depth,
                    image,
                    sync,
                    collision,
                    changes: Default::default(),
                    fill: Word::X,
                });
                Ok(View::Bank(idx))
            }
            "read" | "write" => {
                let View::Bank(bank) = *view("memory")? else {
                    return Err(Error::msg("expected a memory bank"));
                };
                let port = Port {
                    bank,
                    addr: id("addr")?,
                    enable: id("enable")?,
                    clock: id("clock")?,
                };
                if op == "write" {
                    self.machine.writes.push(Write {
                        data: id("data")?,
                        port,
                    });
                    Ok(View::Void)
                } else {
                    let slot = self.push(self.machine.banks[bank].ty, Expr::Read(port), Word::X);
                    if self.machine.banks[bank].sync {
                        self.machine.add_cell(slot, Control::SyncRead(port));
                    }
                    Ok(View::leaf(slot, false))
                }
            }
            _ => Err(Error::msg(format!("unsupported graph operation {op}"))),
        }
    }
}
