use circt_graph_interpreter::{Result, Session};
use serde_json::{json, Value as Json};

fn checks() -> Json {
    json!({"format":"circt.construction.v2","top":"Observed","modules":[{
        "name":"Observed","items":[
            {"op":"input","name":"clk","type":{"kind":"clock"}},
            {"op":"input","name":"enable","type":{"kind":"bool"}},
            {"op":"input","name":"ready","type":{"kind":"bool"}},
            {"op":"input","name":"data","type":{"kind":"sint","width":130}},
            {"op":"reg","name":"q","type":{"kind":"sint","width":130},"preset":["-9"],"clock":0},
            {"op":"input","name":"aux","type":{"kind":"clock"}}
        ],"body":[
            {"op":"connect","dst":4,"src":3},
            {"op":"verify","kind":"assert","clock":0,"enable":1,"predicate":2,"name":"valid","message":"must hold","loc":["check.rb",40]},
            {"op":"verify","kind":"assume","clock":0,"enable":1,"predicate":2,"name":"legal"},
            {"op":"verify","kind":"cover","clock":0,"enable":1,"predicate":2,"name":"seen"},
            {"op":"verify","kind":"printf","clock":0,"enable":1,"message":"q=%d d=%d","args":[4,3],"name":"trace"},
            {"op":"verify","kind":"stop","clock":5,"enable":1,"code":23,"name":"done"}
        ]
    }]})
}

#[test]
fn read_only_verification_opens_and_does_not_override_hardware() -> Result<()> {
    let mut sim = Session::from_json(&checks().to_string())?;
    sim.poke("enable", Some(1.into()))?;
    sim.poke("data", Some(38.into()))?;
    sim.step_clocks(&["clk".into(), "aux".into()], 1)?;
    assert_eq!(sim.peek("q")?, Some(38.into()));
    Ok(())
}

#[test]
fn unsupported_or_malformed_actions_fail_when_opening_the_graph() {
    for invalid in [
        json!({"kind":"flush"}),
        json!({"kind":"write"}),
        json!({"kind":"printf","file":"danger.log"}),
        json!({"file_args":[3]}),
        json!({"predicate":2}),
        json!({"args":[99]}),
        json!({"clock":2}),
        json!({"enable":4}),
        json!({"kind":"assert","args":[]}),
        json!({"kind":"assume","args":[],"predicate":3}),
        json!({"code":256}),
        json!({"name":"foo.bar"}),
        json!({"kind":"stop","message":"","args":[2]}),
    ] {
        let mut g = checks();
        g["modules"][0]["body"][4]
            .as_object_mut()
            .unwrap()
            .extend(invalid.as_object().unwrap().clone());
        assert!(
            Session::from_json(&g.to_string()).is_err(),
            "accepted {invalid}"
        );
    }
}

#[test]
fn only_committed_active_rises_sample_pre_edge_arguments_once() -> Result<()> {
    use circt_graph_interpreter::{BigInt, EventKind::*};
    let mut sim = Session::from_json(&checks().to_string())?;
    sim.step("aux", 1)?;
    assert!(sim.drain_events().is_empty());
    let wide = -(BigInt::from(1) << 127usize) - BigInt::from(3);
    sim.poke("enable", Some(1.into()))?;
    sim.poke("clk", Some(1.into()))?;
    sim.poke("aux", Some(1.into()))?;
    sim.poke("data", Some(wide.clone()))?;
    sim.evaluate()?;
    assert!(sim.drain_events().is_empty());
    sim.commit()?;
    sim.commit()?;
    assert_eq!(sim.peek("q")?, Some(wide.clone()));
    let events = sim.drain_events();
    let kinds = |rows: &[circt_graph_interpreter::VerificationEvent]| {
        rows.iter().map(|r| r.kind).collect::<Vec<_>>()
    };
    assert_eq!(kinds(&events), [Assert, Assume, Printf, Stop]);
    assert_eq!(
        json!(events[0]),
        json!({
            "kind":"assert","path":"valid","name":"valid","message":"must hold",
            "args":[],"code":0,"loc":["check.rb",40]
        })
    );
    assert_eq!(events[2].args, [Some("-9".into()), Some(wide.to_string())]);
    assert_eq!(events[3].code, 23);
    assert!(sim.drain_events().is_empty());
    sim.poke("ready", Some(1.into()))?;
    sim.poke("data", None)?;
    sim.step("clk", 1)?;
    let events = sim.drain_events();
    assert_eq!(kinds(&events), [Cover, Printf]);
    assert_eq!(events[1].args, [Some(wide.to_string()), None]);
    sim.poke("ready", None)?;
    sim.step("clk", 1)?;
    assert_eq!(kinds(&sim.drain_events()), [Assert, Assume, Printf]);
    sim.poke("enable", None)?;
    sim.step("clk", 1)?;
    assert!(sim.drain_events().is_empty());
    Ok(())
}

#[test]
fn pending_events_survive_snapshots_and_are_resettable() -> Result<()> {
    let mut sim = Session::from_json(&checks().to_string())?;
    sim.poke("enable", Some(1.into()))?;
    sim.poke("clk", Some(1.into()))?;
    sim.commit()?;
    let state = sim.snapshot()?;
    let expected = sim.drain_events();
    assert_eq!(expected.len(), 3);
    sim.restore(&state)?;
    sim.commit()?;
    assert_eq!(sim.drain_events(), expected);
    for invalid in [
        json!({"check":999,"args":[]}),
        json!({"check":0,"args":["0"]}),
        json!({"check":3,"args":["not an integer",null]}),
    ] {
        let mut damaged: Json = serde_json::from_str(&state).unwrap();
        damaged["events"][0] = invalid;
        assert!(sim.restore(&damaged.to_string()).is_err());
        assert!(sim.drain_events().is_empty());
    }
    sim.restore(&state)?;
    sim.reset()?;
    assert!(sim.drain_events().is_empty());
    Ok(())
}

#[test]
fn queue_overflow_does_not_partially_commit_or_lose_a_clock() -> Result<()> {
    let mut sim = Session::from_json(&checks().to_string())?;
    sim.poke("enable", Some(1.into()))?;
    sim.step("clk", 1365)?; // 4095 events, one slot remains
    sim.poke("data", Some(99.into()))?;
    sim.poke("clk", Some(1.into()))?;
    let err = sim.commit().unwrap_err();
    assert!(err.to_string().contains("verification event queue full"));
    assert_eq!(sim.peek("q")?, Some(0.into()));
    assert_eq!(sim.drain_events().len(), 4095);
    sim.commit()?;
    assert_eq!(sim.drain_events().len(), 3);
    assert_eq!(sim.peek("q")?, Some(99.into()));
    Ok(())
}

#[test]
fn verification_only_children_honor_layers_guards_and_batch_edges() -> Result<()> {
    let g = json!({"format":"circt.construction.v2","top":"Root",
        "layers":[{"name":"Log","style":"inline"}],
        "modules":[{"name":"Reporter","items":[
            {"op":"input","name":"clk","type":{"kind":"clock"}},
            {"op":"input","name":"go","type":{"kind":"bool"}},
            {"op":"literal","type":{"kind":"bool"},"value":"1"}
        ],"body":[{"op":"layer","name":"Log","body":[
            {"op":"when","cond":1,"then":[
                {"op":"verify","kind":"printf","clock":0,"enable":2,"name":"hit","message":"high"}
            ],"otherwise":[
                {"op":"verify","kind":"printf","clock":0,"enable":2,"name":"miss","message":"low"}
            ]}
        ]}]},{"name":"Root","items":[
            {"op":"input","name":"clock","type":{"kind":"clock"}},
            {"op":"input","name":"run","type":{"kind":"bool"}},
            {"op":"instance","name":"child","module":"Reporter"},
            {"op":"field","arg":2,"name":"clk"},
            {"op":"field","arg":2,"name":"go"}
        ],"body":[
            {"op":"connect","dst":3,"src":0},{"op":"connect","dst":4,"src":1}
        ]}]
    });
    let mut sim = Session::from_json(&g.to_string())?;
    let one = Some(1.into());
    let zero = Some(0.into());
    let rows = vec![
        vec![one.clone(), zero.clone()],
        vec![one.clone(), one.clone()],
        vec![zero.clone(), one.clone()],
        vec![one.clone(), one.clone()],
        vec![zero, None],
        vec![one, None],
    ];
    sim.batch(&["clock".into(), "run".into()], &[], &rows, true)?;
    let events = sim.drain_events();
    assert_eq!(events.len(), 2);
    assert_eq!(
        json!(events[0]),
        json!({"kind":"printf","path":"child.miss","name":"miss","message":"low","args":[],"code":0,"loc":null})
    );
    assert_eq!(events[1].path, "child.hit");
    Ok(())
}

#[test]
fn large_printf_templates_cannot_defeat_the_queue_payload_limit() -> Result<()> {
    let mut g = checks();
    g["modules"][0]["body"][4]["message"] = json!(" ".repeat(16_384));
    let mut sim = Session::from_json(&g.to_string())?;
    sim.poke("enable", Some(1.into()))?;
    sim.poke("ready", Some(1.into()))?;
    let error = sim.step("clk", 512).unwrap_err();
    assert!(error.to_string().contains("queue full"));
    let queued = sim.drain_events().len();
    assert!(queued > 0 && queued < 1024 && queued % 2 == 0);
    sim.commit()?;
    assert_eq!(sim.drain_events().len(), 2);
    Ok(())
}
