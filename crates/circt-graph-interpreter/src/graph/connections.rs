//! Bind conditional and dynamic connections in declaration order.
use super::*;

pub(super) fn statements(
    machine: &mut Machine,
    views: &[View],
    body: &[Json],
    guards: &mut Vec<Guard>,
    layers: &HashSet<String>,
    parent: &str,
    instance: &str,
) -> Result<()> {
    for stmt in body {
        let view = |key: &str| at(views, index(&stmt[key])?);
        let op = text(stmt, "op")?;
        let mut execute = || -> Result<()> {
            match op {
                "connect" => connect(machine, view("dst")?, Some(view("src")?), guards, false),
                "define" => services::define_probe(machine, view("dst")?, view("src")?, guards),
                "verify" => {
                    let mut check: crate::verify::Check =
                        serde_json::from_value(stmt.clone()).map_err(Error::json)?;
                    check_name(&check.name)?;
                    check.bind(instance, guards, |id| at(views, id)?.id())?;
                    machine.checks.push(check);
                    Ok(())
                }
                "layer" => {
                    let name = text(stmt, "name")?;
                    check_name(name)?;
                    let path = if parent.is_empty() {
                        name.to_owned()
                    } else {
                        format!("{parent}.{name}")
                    };
                    if !layers.contains(&path) {
                        return Err(Error::msg(format!("undeclared layer {path}")));
                    }
                    statements(
                        machine,
                        views,
                        array(stmt, "body")?,
                        guards,
                        layers,
                        &path,
                        instance,
                    )
                }
                "invalidate" => connect(machine, view("dst")?, None, guards, false),
                "when" => {
                    let cond = view("cond")?.id()?;
                    guards.push(Guard::When(cond, true));
                    statements(
                        machine,
                        views,
                        array(stmt, "then")?,
                        guards,
                        layers,
                        parent,
                        instance,
                    )?;
                    guards.pop();
                    if stmt.get("otherwise").is_some() {
                        guards.push(Guard::When(cond, false));
                        statements(
                            machine,
                            views,
                            array(stmt, "otherwise")?,
                            guards,
                            layers,
                            parent,
                            instance,
                        )?;
                        guards.pop();
                    }
                    Ok(())
                }
                _ => Err(Error::msg(format!("unsupported statement {op}"))),
            }
        };
        execute()
            .map_err(|e| Error::msg(format!("statement {op}{}: {e}", source(&stmt["loc"]))))?;
    }
    Ok(())
}

fn connect(
    m: &mut Machine,
    dst: &View,
    src: Option<&View>,
    guards: &[Guard],
    aggregate: bool,
) -> Result<()> {
    match dst {
        View::Vector(xs) => {
            if let Some(src) = src {
                if !matches!(src,View::Vector(ys) if xs.len()==ys.len()) {
                    return Err(Error::msg("vector size mismatch"));
                }
            }
            for (i, x) in xs.iter().enumerate() {
                connect(
                    m,
                    x,
                    src.map(|s| s.at(i)).transpose()?.as_ref(),
                    guards,
                    true,
                )?;
            }
        }
        View::Bundle(fields) => {
            if let Some(src) = src {
                if !matches!(src,View::Bundle(ys) if fields.len()==ys.len()) {
                    return Err(Error::msg("bundle size mismatch"));
                }
            }
            for field in fields.iter() {
                let right = src.map(|s| s.field(&field.name)).transpose()?;
                match &right {
                    Some(right) if field.flip => {
                        connect(m, right, Some(&field.value), guards, true)?
                    }
                    _ => connect(m, &field.value, right.as_ref(), guards, true)?,
                }
            }
        }
        View::Scalar {
            slot,
            writable,
            targets,
        } => {
            if !writable {
                if aggregate {
                    if let Some(right) = src {
                        return connect(m, right, Some(dst), guards, false);
                    }
                    return Ok(());
                }
                return Err(Error::msg("connection to a non-writable signal"));
            }
            let source = src.map(View::id).transpose()?;
            let mut add = |slot: Id, conditions: &[Guard]| -> Result<()> {
                let Some(Expr::Net(drivers)) = m.exprs.get_mut(slot) else {
                    return Err(Error::msg("invalid destination"));
                };
                // Only the selected lane participates in a dynamic write.
                // An unknown enable cannot invalidate unrelated lanes.
                let all = conditions
                    .iter()
                    .chain(guards)
                    .copied()
                    .collect::<Box<[_]>>();
                if all.is_empty() && m.types[slot].width != INFER {
                    drivers.clear();
                }
                drivers.push(Drive {
                    src: source,
                    guards: all,
                });
                Ok(())
            };
            if let Some(choices) = targets {
                for target in choices.iter() {
                    add(target.slot, &target.guards)?;
                }
            } else {
                add(*slot, &[])?;
            }
        }
        _ => return Err(Error::msg("cannot connect a memory or non-value")),
    }
    Ok(())
}
