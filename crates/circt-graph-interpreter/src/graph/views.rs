//! Aggregate fields and indexed views share the underlying scalar slots.
//! The views are only used during graph binding.
use super::*;

impl View {
    pub(super) fn leaf(slot: Id, writable: bool) -> Self {
        Self::Scalar {
            slot,
            writable,
            targets: None,
        }
    }
    pub(super) fn id(&self) -> Result<Id> {
        if let Self::Scalar { slot, .. } = self {
            Ok(*slot)
        } else {
            Err(Error::msg("expected a scalar signal"))
        }
    }
    pub(super) fn field(&self, name: &str) -> Result<View> {
        if let Self::Bundle(fields) = self {
            if let Some(field) = fields.iter().find(|f| f.name == name) {
                return Ok(field.value.clone());
            }
        }
        Err(Error::msg(format!("unknown field {name}")))
    }
    pub(super) fn at(&self, i: usize) -> Result<View> {
        if let Self::Vector(entries) = self {
            if let Some(v) = entries.get(i) {
                return Ok(v.clone());
            }
        }
        Err(Error::msg(format!("invalid element {i}")))
    }
    pub(super) fn map(&self, f: &mut impl FnMut(Id, bool) -> Result<View>) -> Result<View> {
        Ok(match self {
            Self::Scalar { slot, writable, .. } => f(*slot, *writable)?,
            Self::Probe(data) => Self::Probe(Rc::new(data.map(f)?)),
            Self::Bundle(fields) => Self::Bundle(Rc::new(
                fields
                    .iter()
                    .map(|field| {
                        Ok(Field {
                            name: field.name.clone(),
                            value: field.value.map(f)?,
                            flip: field.flip,
                        })
                    })
                    .collect::<Result<_>>()?,
            )),
            Self::Vector(elements) => Self::Vector(Rc::new(
                elements.iter().map(|v| v.map(f)).collect::<Result<_>>()?,
            )),
            _ => return Err(Error::msg("expected a hardware value")),
        })
    }
    pub(super) fn paired_slots(
        &self,
        init: Option<&View>,
        slots: &mut Vec<(Id, Option<Id>)>,
    ) -> Result<()> {
        match self {
            Self::Scalar {
                slot,
                writable: true,
                targets: None,
            } => slots.push((*slot, init.map(View::id).transpose()?)),
            Self::Bundle(fields) => {
                if init.is_some_and(|v| !matches!(v,View::Bundle(xs) if xs.len()==fields.len())) {
                    return Err(Error::msg("aggregate shape mismatch"));
                }
                for field in fields.iter() {
                    let value = init.map(|src| src.field(&field.name)).transpose()?;
                    field.value.paired_slots(value.as_ref(), slots)?;
                }
            }
            Self::Vector(values) => {
                if init.is_some_and(|v| !matches!(v,View::Vector(xs) if xs.len()==values.len())) {
                    return Err(Error::msg("aggregate shape mismatch"));
                }
                for (i, v) in values.iter().enumerate() {
                    let value = init.map(|src| src.at(i)).transpose()?;
                    v.paired_slots(value.as_ref(), slots)?;
                }
            }
            _ => return Err(Error::msg("expected a hardware value")),
        }
        Ok(())
    }
}

impl Builder<'_> {
    pub(super) fn remember_widths(&mut self, view: &View, mut field: usize) -> usize {
        match view {
            View::Probe(data) => return self.remember_widths(data, field),
            View::Scalar { slot, .. } => {
                if self.machine.types[*slot].width == INFER {
                    self.inferred
                        .entry((self.here.0, self.here.1, field))
                        .or_default()
                        .push(*slot);
                }
                field += 1;
            }
            View::Bundle(fields) => {
                for f in fields.iter() {
                    field = self.remember_widths(&f.value, field);
                }
            }
            View::Vector(values) => {
                let base = field;
                for v in values.iter() {
                    field = self.remember_widths(v, base);
                }
            }
            _ => unreachable!(),
        }
        field
    }

    pub(super) fn declare(
        &mut self,
        path: &str,
        decl: &Json,
        kind: &str,
        top: bool,
        flip: bool,
    ) -> Result<View> {
        self.declarations += 1;
        if self.declarations > 16_777_216 {
            return Err(Error::msg("too many aggregate leaves"));
        }
        match text(decl, "kind")? {
            "probe" => {
                services::read_only(decl)?;
                if let Some(layer) = decl.get("layer").and_then(Json::as_str) {
                    if !self.layers.contains(layer) {
                        return Err(Error::msg(format!("undeclared probe layer {layer}")));
                    }
                }
                if kind == "reg" || decl["element"]["kind"] == "probe" {
                    return Err(Error::msg("invalid probe declaration"));
                }
                let data = self.declare(path, &decl["element"], kind, top, flip)?;
                Ok(View::Probe(Rc::new(data)))
            }
            "bundle" => {
                let mut fields = Vec::new();
                for field in array(decl, "fields")? {
                    let key = text(field, "name")?;
                    if key.is_empty()
                        || !key
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'$')
                    {
                        return Err(Error::msg("invalid bundle field name"));
                    }
                    let reverse = boolean(field, "flip")?;
                    let value = self.declare(
                        &format!("{path}.{key}"),
                        &field["type"],
                        kind,
                        top,
                        flip ^ reverse,
                    )?;
                    fields.push(Field {
                        name: key.to_owned(),
                        value,
                        flip: reverse,
                    });
                }
                Ok(View::Bundle(Rc::new(fields)))
            }
            "vec" => {
                let n = index(&decl["length"])?;
                if n > 1_048_576 {
                    return Err(Error::msg("vector too large"));
                }
                let elements = (0..n)
                    .map(|i| {
                        self.declare(&format!("{path}.{i}"), &decl["element"], kind, top, flip)
                    })
                    .collect::<Result<_>>()?;
                Ok(View::Vector(Rc::new(elements)))
            }
            "const" => self.declare(path, &decl["element"], kind, top, flip),
            _ => {
                let t = ty(decl)?;
                let port = matches!(kind, "input" | "output");
                let input = port && ((kind == "input") ^ flip);
                let id = if top && input {
                    let id = self.push(t, Expr::Source, Word::ZERO);
                    self.machine.inputs.push(id);
                    id
                } else {
                    self.push(t, Expr::Net(Vec::new()), Word::X)
                };
                self.name(
                    path,
                    id,
                    if !top || !port {
                        "internal"
                    } else if input {
                        "input"
                    } else {
                        "output"
                    },
                    kind == "reg",
                )?;
                Ok(View::leaf(id, !input))
            }
        }
    }

    pub(super) fn alias(&mut self, path: &str, view: &View) -> Result<()> {
        match view {
            View::Scalar { slot, .. } => self.name(path, *slot, "internal", false)?,
            View::Bundle(fields) => {
                for field in fields.iter() {
                    self.alias(&format!("{path}.{}", field.name), &field.value)?;
                }
            }
            View::Vector(elements) => {
                for (i, value) in elements.iter().enumerate() {
                    self.alias(&format!("{path}.{i}"), value)?;
                }
            }
            _ => return Err(Error::msg("expected a signal")),
        }
        Ok(())
    }
    pub(super) fn primitive(&mut self, prim: Prim) -> View {
        View::leaf(self.push(Ty::AUTO, Expr::Prim(prim), Word::X), false)
    }
    pub(super) fn mux(&mut self, cond: Id, yes: &View, no: &View) -> Result<View> {
        match yes {
            View::Scalar { slot, .. } => {
                Ok(self.primitive(Prim::new("mux", &[cond, *slot, no.id()?], &[], false)?))
            }
            View::Vector(xs) if matches!(no, View::Vector(ys) if xs.len() == ys.len()) => {
                Ok(View::Vector(Rc::new(
                    xs.iter()
                        .enumerate()
                        .map(|(i, v)| self.mux(cond, v, &no.at(i)?))
                        .collect::<Result<_>>()?,
                )))
            }
            View::Bundle(fields) if matches!(no, View::Bundle(ys) if fields.len() == ys.len()) => {
                Ok(View::Bundle(Rc::new(
                    fields
                        .iter()
                        .map(|field| {
                            Ok(Field {
                                name: field.name.clone(),
                                value: self.mux(cond, &field.value, &no.field(&field.name)?)?,
                                flip: field.flip,
                            })
                        })
                        .collect::<Result<_>>()?,
                )))
            }
            _ => Err(Error::msg("invalid mux arms")),
        }
    }
    pub(super) fn select(&mut self, by: Id, elements: &[View]) -> Result<View> {
        let first = elements
            .first()
            .ok_or_else(|| Error::msg("empty dynamic selection"))?;
        Ok(match first {
            View::Vector(v) => View::Vector(Rc::new(
                (0..v.len())
                    .map(|i| {
                        let entries = elements
                            .iter()
                            .map(|e| e.at(i))
                            .collect::<Result<Vec<_>>>()?;
                        self.select(by, &entries)
                    })
                    .collect::<Result<_>>()?,
            )),
            View::Bundle(fields) => View::Bundle(Rc::new(
                fields
                    .iter()
                    .map(|field| {
                        let entries = elements
                            .iter()
                            .map(|e| e.field(&field.name))
                            .collect::<Result<Vec<_>>>()?;
                        Ok(Field {
                            name: field.name.clone(),
                            value: self.select(by, &entries)?,
                            flip: field.flip,
                        })
                    })
                    .collect::<Result<_>>()?,
            )),
            View::Scalar { writable, .. } => {
                let mut ids = Vec::with_capacity(elements.len());
                let mut outputs = Vec::new();
                for (i, v) in elements.iter().enumerate() {
                    let View::Scalar { slot, targets, .. } = v else {
                        return Err(Error::msg("invalid mixed vector"));
                    };
                    ids.push(*slot);
                    if *writable {
                        let guard = Guard::At(by, i);
                        if let Some(ts) = targets {
                            for t in ts.iter() {
                                let mut target = t.clone();
                                target.guards.push(guard);
                                outputs.push(target);
                            }
                        } else {
                            outputs.push(Target {
                                slot: *slot,
                                guards: vec![guard],
                            });
                        }
                    }
                }
                let slot = self.push(Ty::AUTO, Expr::Select(by, ids.into_boxed_slice()), Word::X);
                View::Scalar {
                    slot,
                    writable: *writable,
                    targets: writable.then(|| Rc::new(outputs)),
                }
            }
            _ => return Err(Error::msg("invalid indexed value")),
        })
    }
}
