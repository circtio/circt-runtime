use circt_graph_interpreter::{Result, Session};
use serde_json::{json, Value as Json};

fn probe(ty: Json) -> Json {
    json!({"format":"circt.construction.v2","top":"Observe","modules":[{
        "name":"Observe","items":[
            {"op":"input","name":"i","type":ty},
            {"op":"output","name":"o","type":ty},
            {"op":"wire","name":"tap","type":{"kind":"probe","element":ty,"writable":false}},
            {"op":"probe","arg":0,"writable":false},
            {"op":"read_probe","arg":2}
        ],"body":[
            {"op":"define","dst":2,"src":3},
            {"op":"connect","dst":1,"src":4}
        ]
    }]})
}

#[test]
fn immutable_probe_tracks_scalar_and_aggregate_data() -> Result<()> {
    let graph = probe(json!({"kind":"uint","width":8}));
    let mut sim = Session::from_json(&graph.to_string())?;
    for value in [Some(77.into()), None, Some(128.into())] {
        sim.poke("i", value.clone())?;
        sim.evaluate()?;
        assert_eq!(sim.peek("o")?, value);
        assert_eq!(sim.peek("tap")?, value);
    }
    let graph = probe(json!({"kind":"bundle","fields":[
        {"name":"ready","type":{"kind":"bool"}},
        {"name":"data","type":{"kind":"vec","length":2,"element":{"kind":"sint","width":71}}}
    ]}));
    let mut sim = Session::from_json(&graph.to_string())?;
    sim.poke("i.data.1", Some((-7).into()))?;
    sim.evaluate()?;
    assert_eq!(sim.peek("o.data.1")?, Some((-7).into()));
    assert!(
        !sim.signals()
            .iter()
            .find(|s| s.name == "tap.ready")
            .unwrap()
            .register
    );
    assert!(sim.write_register("tap.data.1", None).is_err());
    Ok(())
}

#[test]
fn writable_invalid_or_mismatched_probes_fail_explicitly() {
    let g = probe(json!({"kind":"uint","width":8}));
    for path in [
        "/modules/0/items/2/type/writable",
        "/modules/0/items/3/writable",
    ] {
        let mut wrong = g.clone();
        *wrong.pointer_mut(path).unwrap() = json!(true);
        assert!(Session::from_json(&wrong.to_string())
            .unwrap_err()
            .to_string()
            .contains("writable probe"));
    }
    for bad in [
        json!({"op":"define","dst":2,"src":3}),
        json!({"op":"force","probe":2,"value":0}),
        json!({"op":"release","probe":2}),
        json!({"op":"when","cond":0,"then":[{"op":"define","dst":2,"src":3}]}),
        json!({"op":"connect","dst":2,"src":0}),
        json!({"op":"verify","kind":"assert","name":"observer","clock":0,"enable":0,"predicate":0}),
    ] {
        let mut wrong = g.clone();
        wrong["modules"][0]["body"]
            .as_array_mut()
            .unwrap()
            .push(bad);
        assert!(Session::from_json(&wrong.to_string()).is_err());
    }
    let mut wrong = g;
    wrong["modules"][0]["items"][2]["type"]["element"]["width"] = json!(9);
    assert!(Session::from_json(&wrong.to_string()).is_err());
}

#[test]
fn enabled_layers_bind_nested_connections_and_respect_guards() -> Result<()> {
    let mut g = json!({
        "format":"circt.construction.v2","top":"Debug",
        "layers":[{"name":"Log","style":"inline"},{"name":"Log.Values","style":"bind"}],
        "modules":[{"name":"Debug","items":[
            {"op":"input","name":"enabled","type":{"kind":"bool"}},
            {"op":"input","name":"data","type":{"kind":"uint","width":8}},
            {"op":"wire","name":"status","type":{"kind":"uint","width":8}}
        ],"body":[{"op":"layer","name":"Log","body":[
            {"op":"when","cond":0,"then":[{"op":"layer","name":"Values","body":[
                {"op":"connect","dst":2,"src":1}
            ]}]}
        ]}]}]
    });
    let mut sim = Session::from_json(&g.to_string())?;
    sim.poke("data", Some(77.into()))?;
    sim.evaluate()?;
    assert_eq!(sim.peek("status")?, None);
    sim.poke("enabled", Some(1.into()))?;
    sim.evaluate()?;
    assert_eq!(sim.peek("status")?, Some(77.into()));
    g["layers"].as_array_mut().unwrap().pop();
    assert!(Session::from_json(&g.to_string())
        .unwrap_err()
        .to_string()
        .contains("Log.Values"));
    Ok(())
}

#[test]
fn choice_uses_the_elaborated_default_and_checks_alternative_interfaces() -> Result<()> {
    let t = json!({"kind":"bool"});
    let leaf = |name: &str, negative: bool| {
        json!({"name":name,"items":[
        {"op":"input","name":"d","type":t},
        {"op":"output","name":"q","type":t},
        {"op":"prim","name":"not","args":[0]}
    ],"body":[{"op":"connect","dst":1,"src":if negative {2} else {0}}]})
    };
    let mut g = json!({"format":"circt.construction.v2","top":"Choice","modules":[
        leaf("Identity",false),leaf("Invert",true),
        {"name":"Choice","items":[
            {"op":"input","name":"d","type":t},
            {"op":"choice","name":"selected","option":"Mode","module":"Identity","choices":{"Fast":"Invert","Slow":"Identity"}},
            {"op":"field","arg":1,"name":"d"}
        ],"body":[{"op":"connect","dst":2,"src":0}]}
    ]});
    for (name, expected) in [("Identity", 1), ("Invert", 0)] {
        g["modules"][2]["items"][1]["module"] = json!(name);
        let mut sim = Session::from_json(&g.to_string())?;
        sim.poke("d", Some(1.into()))?;
        sim.evaluate()?;
        assert_eq!(sim.peek("selected.q")?, Some(expected.into()));
    }
    g["modules"][0]["items"][0]["name"] = json!("wrong");
    assert!(Session::from_json(&g.to_string()).is_err());
    g["modules"][2]["items"][1]["choices"]["Slow"] = json!("Missing");
    assert!(Session::from_json(&g.to_string())
        .unwrap_err()
        .to_string()
        .contains("Missing"));
    Ok(())
}
