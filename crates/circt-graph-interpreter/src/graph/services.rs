//! Selected generator options have already been elaborated. Only the
//! chosen module and the layer blocks present in this graph are active.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Layer {
    name: String,
    style: String,
}

pub(super) fn layers(input: Vec<Layer>) -> Result<HashSet<String>> {
    let mut result = HashSet::new();
    for layer in input {
        let path = layer.name;
        for segment in path.split('.') {
            check_name(segment)?;
        }
        if !matches!(layer.style.as_str(), "inline" | "bind") || path.split('.').count() > 64 {
            return Err(Error::msg(format!("invalid layer {path}")));
        }
        if !result.insert(path) {
            return Err(Error::msg("duplicate layer"));
        }
    }
    for name in &result {
        if let Some((parent, _)) = name.rsplit_once('.') {
            if !result.contains(parent) {
                return Err(Error::msg(format!("undeclared layer {parent}")));
            }
        }
    }
    Ok(result)
}

fn interface(block: &Block<'_>) -> Result<HashMap<String, (String, Json)>> {
    let mut ports = HashMap::new();
    for item in &block.items {
        let item: Json = serde_json::from_str(item.get()).map_err(Error::json)?;
        let op = text(&item, "op")?;
        if matches!(op, "input" | "output") {
            let name = text(&item, "name")?.to_owned();
            if ports
                .insert(name, (op.to_owned(), item["type"].clone()))
                .is_some()
            {
                return Err(Error::msg(format!("duplicate port in {}", block.name)));
            }
        }
    }
    Ok(ports)
}

impl Builder<'_> {
    pub(super) fn check_choice(&self, item: &Json, default: Id) -> Result<()> {
        check_name(text(item, "option")?)?;
        let alternatives = item["choices"]
            .as_object()
            .filter(|x| !x.is_empty())
            .ok_or_else(|| Error::msg("expected nonempty instance choices"))?;
        let ports = interface(&self.modules[default])?;
        for (option, implementation) in alternatives {
            check_name(option)?;
            let name = implementation
                .as_str()
                .ok_or_else(|| Error::msg("invalid choice implementation"))?;
            let &id = self
                .names
                .get(name)
                .ok_or_else(|| Error::msg(format!("missing choice module {name}")))?;
            if id != default && ports != interface(&self.modules[id])? {
                return Err(Error::msg(format!("incompatible choice interface {name}")));
            }
        }
        Ok(())
    }
}

pub(super) fn read_only(item: &Json) -> Result<()> {
    if boolean(item, "writable")? {
        return Err(Error::msg("unsupported writable probe"));
    }
    Ok(())
}

impl View {
    pub(super) fn probe_data(&self) -> Result<&View> {
        match self {
            Self::Probe(data) => Ok(data),
            _ => Err(Error::msg("expected a read-only probe")),
        }
    }
    pub(super) fn immutable(&self) -> Result<Self> {
        if matches!(self, Self::Probe(_)) {
            return Err(Error::msg("nested probes are unsupported"));
        }
        self.map(&mut |slot, _| Ok(Self::leaf(slot, false)))
    }
}

pub(super) fn define_probe(
    m: &mut Machine,
    dst: &View,
    src: &View,
    guards: &[Guard],
) -> Result<()> {
    if !guards.is_empty() {
        return Err(Error::msg("a probe definition cannot be conditional"));
    }
    let mut leaves = Vec::new();
    dst.probe_data()?
        .paired_slots(Some(src.probe_data()?), &mut leaves)?;
    for (slot, source) in leaves {
        if !matches!(&m.exprs[slot],Expr::Net(drivers) if drivers.is_empty())
            || m.storage.contains_key(&slot)
        {
            return Err(Error::msg("invalid or repeated probe definition"));
        }
        m.exprs[slot] = Expr::Reference(source.ok_or_else(|| Error::msg("missing probe data"))?);
    }
    Ok(())
}
