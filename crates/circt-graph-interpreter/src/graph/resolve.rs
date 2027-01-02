use super::*;
use std::collections::VecDeque;

impl Builder<'_> {
    // Instances are bound before scheduling. Connections can flow both
    // down and up the hierarchy, and declaration order is not execution order.
    fn schedule(&self) -> Result<(Vec<Id>, Vec<Vec<Id>>)> {
        let m = &self.machine;
        let n = m.exprs.len();
        let mut uses = vec![Vec::new(); n];
        let mut pending = vec![0_usize; n];
        let mut ready = VecDeque::new();
        for (id, expr) in m.exprs.iter().enumerate() {
            if !m.storage.contains_key(&id) {
                expr.for_each_input(|src| {
                    uses[src].push(id);
                    pending[id] += 1;
                });
            }
            if pending[id] == 0 {
                ready.push_back(id);
            }
        }
        let mut order = Vec::with_capacity(n);
        while let Some(id) = ready.pop_front() {
            order.push(id);
            for &child in &uses[id] {
                pending[child] -= 1;
                if pending[child] == 0 {
                    ready.push_back(child);
                }
            }
        }
        if order.len() != n {
            let id = pending.iter().position(|count| *count > 0).unwrap();
            return Err(Error::msg(format!(
                "combinational cycle at {}",
                self.location(id)
            )));
        }
        Ok((order, uses))
    }

    fn infer(&self, id: Id, decl: Ty) -> Result<Ty> {
        let m = &self.machine;
        let types = &m.types;
        Ok(match &m.exprs[id] {
            Expr::Source | Expr::Read(_) => decl,
            Expr::Reference(src) if decl.width == INFER => Ty {
                width: types[*src].width,
                ..decl
            },
            Expr::Reference(_) => decl,
            Expr::Prim(p) => p.infer(types)?,
            Expr::Select(_, entries) => {
                let mut out = types[entries[0]];
                for &src in &entries[1..] {
                    out = out.merge(types[src]);
                }
                out
            }
            Expr::Net(drivers) => {
                let mut t = decl;
                if decl.width == INFER {
                    t.width = types[id].width;
                }
                if decl.width == INFER || decl.kind == Kind::Reset {
                    let init = m
                        .storage
                        .get(&id)
                        .and_then(|&cell| match m.cells[cell].control {
                            Control::Reg {
                                reset: Some((_, init)),
                                ..
                            } => Some(init),
                            _ => None,
                        });
                    for src in drivers.iter().filter_map(|d| d.src).chain(init) {
                        if decl.width == INFER && types[src].width != INFER {
                            t.width = if t.width == INFER {
                                types[src].width
                            } else {
                                t.width.max(types[src].width)
                            };
                        }
                        if decl.kind == Kind::Reset && types[src].kind == Kind::AsyncReset {
                            t.kind = Kind::AsyncReset;
                        }
                    }
                }
                t
            }
        })
    }

    fn validate(&self, id: Id) -> Result<()> {
        let m = &self.machine;
        m.types[id].check()?;
        if let Some(Control::Reg { clock, reset }) = m.storage.get(&id).map(|&c| m.cells[c].control)
        {
            check_clock(m, clock)?;
            if reset.is_some_and(|(rst, _)| m.types[rst].width != 1) {
                return Err(Error::msg("reset must be one bit"));
            }
        }
        match &m.exprs[id] {
            Expr::Reference(src) if m.types[id] != m.types[*src] => {
                return Err(Error::msg("probe type mismatch"));
            }
            Expr::Net(drivers) => {
                for d in drivers {
                    for &guard in &d.guards {
                        match guard {
                            Guard::When(c, _) if m.types[c].width != 1 => {
                                return Err(Error::msg("condition must be one bit"))
                            }
                            Guard::At(i, _) if m.types[i].signed() => {
                                return Err(Error::msg("index must be unsigned"))
                            }
                            _ => {}
                        }
                    }
                }
            }
            Expr::Select(by, _) if m.types[*by].signed() => {
                return Err(Error::msg("index must be unsigned"))
            }
            Expr::Read(port) => check_port(m, *port)?,
            _ => {}
        }
        Ok(())
    }

    pub(super) fn resolve(&mut self) -> Result<()> {
        let (order, uses) = self.schedule()?;
        let declared = self.machine.types.clone();
        // Storage and common element types may introduce backward width
        // constraints. A slice can become legal after another lane widens.
        let common: Vec<_> = self.inferred.values().filter(|ids| ids.len() > 1).collect();
        let mut changed = true;
        for _ in 0..=(self.machine.cells.len() + common.len()).min(1024) + 1 {
            changed = false;
            let mut deferred = None;
            for &id in &order {
                let ty = match self.infer(id, declared[id]) {
                    Ok(t) => t,
                    Err(e) => {
                        deferred.get_or_insert((id, e));
                        continue;
                    }
                };
                if self.machine.types[id] != ty {
                    changed = true;
                    self.machine.types[id] = ty;
                }
            }
            for ids in &common {
                let types = &mut self.machine.types;
                if let Some(width) = ids
                    .iter()
                    .map(|&id| types[id].width)
                    .filter(|&w| w != INFER)
                    .max()
                {
                    for &id in ids.iter() {
                        changed |= types[id].width != width;
                        types[id].width = width;
                    }
                }
            }
            if !changed {
                if let Some((id, error)) = deferred {
                    return Err(Error::msg(format!("{}: {error}", self.location(id))));
                }
                break;
            }
        }
        if changed {
            return Err(Error::msg("width inference did not converge"));
        }
        for id in order {
            self.validate(id)
                .map_err(|e| Error::msg(format!("{}: {e}", self.location(id))))?;
            let m = &mut self.machine;
            if !m.storage.contains_key(&id) && !matches!(m.exprs[id], Expr::Source) {
                m.order.push(id);
            }
        }
        let m = &mut self.machine;
        for (slot, value) in self.presets.drain(..) {
            m.cells[m.storage[&slot]].preset = Some(Word::from_big(value, m.types[slot]));
        }
        for write in &m.writes {
            check_port(m, write.port)?;
        }
        for check in &m.checks {
            check_clock(m, check.clock)?;
            for id in std::iter::once(check.enable)
                .chain(check.predicate)
                .chain(check.guards.iter().map(|g| g.signal()))
            {
                if m.types[id].width != 1 || m.types[id].kind != Kind::Uint {
                    return Err(Error::msg(format!(
                        "verification {} requires a one-bit condition",
                        check.path
                    )));
                }
            }
        }
        for (&id, info) in m.pins.iter().zip(&mut m.signals) {
            let t = m.types[id];
            info.width = t.width as usize;
            info.signed = t.signed();
        }
        m.events = crate::events::Events::new(&m.order, uses, &m.exprs, m.banks.len());
        m.collect_clocks();
        m.clear()
    }
}

fn check_clock(m: &Machine, c: Id) -> Result<()> {
    if m.types[c].kind != Kind::Clock {
        return Err(Error::msg("clock must have Clock type"));
    }
    Ok(())
}
fn check_port(m: &Machine, port: Port) -> Result<()> {
    check_clock(m, port.clock)?;
    if m.types[port.addr].kind != Kind::Uint {
        return Err(Error::msg("memory address must be unsigned"));
    }
    if m.types[port.enable].width != 1 {
        return Err(Error::msg("memory enable must be one bit"));
    }
    Ok(())
}
