use circt_graph_interpreter::{Result, Session, Value};
use serde_json::{json, Value as Json};

fn v(n: i64) -> Value {
    Some(n.into())
}

fn one(items: Json, body: Json) -> Json {
    json!({"format":"circt.construction.v2","top":"Main","modules":[{"name":"Main","items":items,"body":body}]})
}

fn pair() -> Json {
    // The same leaf module appears twice. The left and right data inputs
    // observe one another's state on separate, possibly simultaneous clocks.
    let mut graph = one(
        json!([
            {"op":"input","name":"c1","type":{"kind":"clock"}},
            {"op":"input","name":"c2","type":{"kind":"clock"}},
            {"op":"input","name":"reset","type":{"kind":"async_reset"}},
            {"op":"instance","name":"left","module":"Leaf"},
            {"op":"instance","name":"right","module":"Leaf"},
            {"op":"field","arg":3,"name":"clock"},
            {"op":"field","arg":4,"name":"clock"},
            {"op":"field","arg":3,"name":"rst"},
            {"op":"field","arg":4,"name":"rst"},
            {"op":"field","arg":3,"name":"d"},
            {"op":"field","arg":4,"name":"d"},
            {"op":"field","arg":3,"name":"q"},
            {"op":"field","arg":4,"name":"q"}
        ]),
        json!([
            {"op":"connect","dst":5,"src":0},{"op":"connect","dst":6,"src":1},
            {"op":"connect","dst":7,"src":2},{"op":"connect","dst":8,"src":2},
            {"op":"connect","dst":9,"src":12},{"op":"connect","dst":10,"src":11}
        ]),
    );
    graph["modules"].as_array_mut().unwrap().push(json!({
        "name":"Leaf","items":[
            {"op":"input","name":"clock","type":{"kind":"clock"}},
            {"op":"input","name":"rst","type":{"kind":"reset"}},
            {"op":"input","name":"d","type":{"kind":"uint","width":8}},
            {"op":"output","name":"q","type":{"kind":"uint"}},
            {"op":"literal","type":{"kind":"uint","width":8},"value":"17"},
            {"op":"reg","name":"state","clock":0,"reset":1,"init":4,"type":{"kind":"uint","width":8}}
        ],
        "body":[{"op":"connect","dst":5,"src":2},{"op":"connect","dst":3,"src":5}]
    }));
    graph
}

#[test]
fn simultaneous_edges_and_asynchronous_reset_cross_module_boundaries() -> Result<()> {
    fn send<T: Send>() {}
    send::<Session>();
    let graph = pair().to_string();
    let mut sim = Session::from_json(&graph)?;
    let other = Session::from_json(&graph)?;
    assert!(sim.poke("left.d", v(1)).is_err());
    assert!(sim.poke("unknown", v(1)).is_err());
    assert!(sim.write_register("left.d", v(1)).is_err());
    assert!(sim.write_register("left.q", v(1)).is_err());
    assert!(sim.write_register("c1", v(1)).is_err());
    assert!(sim.step_clocks(&["c1".into(), "c1".into()], 1).is_err());
    assert!(sim.step_clocks(&[], 1).is_err());
    sim.initialize("left.state", v(256 + 11))?;
    sim.initialize("right.state", v(22))?;
    sim.reset()?;
    assert_eq!(sim.peek("left.q")?, v(11));
    assert_eq!(sim.peek("right.q")?, v(22));
    sim.step_clocks(&["c1".into(), "c2".into()], 3)?;
    assert_eq!(sim.peek("left.q")?, v(22));
    assert_eq!(sim.peek("right.q")?, v(11));
    sim.step("c2", 1)?;
    assert_eq!(sim.read_register("right.state")?, v(22));
    sim.poke("reset", v(1))?;
    sim.evaluate()?;
    assert_eq!(sim.peek("left.q")?, v(17));
    assert_eq!(sim.peek("right.q")?, v(17));
    sim.poke("reset", v(0))?;
    sim.write_register("left.state", v(-1))?;
    assert_eq!(sim.peek("left.q")?, v(255));
    sim.reset()?;
    assert_eq!(sim.peek("left.q")?, v(11));
    assert_eq!(other.peek("left.q")?, None);
    Ok(())
}

#[test]
fn snapshots_preserve_clock_consumption_presets_and_startup_overrides() -> Result<()> {
    let mut pair = pair();
    pair["modules"][1]["items"][5]["preset"] = json!(["7"]);
    let graph = pair.to_string();
    let mut sim = Session::from_json(&graph)?;
    sim.initialize("left.state", v(42))?;
    sim.reset()?;
    assert_eq!(sim.peek("left.q")?, v(7));
    sim.write_register("right.state", v(88))?;
    sim.poke("c1", v(1))?;
    sim.evaluate()?;
    let pending = sim.snapshot()?;
    assert_eq!(sim.peek("left.q")?, v(7));
    sim.commit()?;
    assert_eq!(sim.peek("left.q")?, v(88));
    let consumed = sim.snapshot()?;
    let mut replay = Session::from_json(&graph)?;
    for (state, expected) in [(pending, 99), (consumed, 88)] {
        replay.restore(&state)?;
        replay.write_register("right.state", v(99))?;
        replay.commit()?;
        assert_eq!(replay.peek("left.q")?, v(expected));
        let before = replay.snapshot()?;
        let mut bad: Json = serde_json::from_str(&state).unwrap();
        bad["state"][1] = json!("256");
        assert!(replay.restore(&bad.to_string()).is_err());
        assert_eq!(replay.snapshot()?, before);
        pair["modules"][1]["items"][5]["preset"] = json!(["8"]);
        assert!(Session::from_json(&pair.to_string())?
            .restore(&state)
            .is_err());
    }
    Ok(())
}

fn ram(sync: bool, policy: &str, initial: bool) -> Result<Session> {
    let mut g = one(
        json!([
            {"op":"input","name":"clk","type":{"kind":"clock"}},
            {"op":"input","name":"addr","type":{"kind":"uint","width":2}},
            {"op":"input","name":"en","type":{"kind":"bool"}},
            {"op":"input","name":"we","type":{"kind":"bool"}},
            {"op":"input","name":"we2","type":{"kind":"bool"}},
            {"op":"input","name":"data","type":{"kind":"sint","width":9}},
            {"op":"input","name":"data2","type":{"kind":"sint","width":9}},
            {"op":"memory","name":"bank","type":{"kind":"sint","width":9},"depth":3,"sync":sync,"read_under_write":policy},
            {"op":"read","memory":7,"addr":1,"enable":2,"clock":0},
            {"op":"write","memory":7,"addr":1,"enable":3,"data":5,"clock":0},
            {"op":"write","memory":7,"addr":1,"enable":4,"data":6,"clock":0},
            {"op":"output","name":"q","type":{"kind":"sint","width":9}}
        ]),
        json!([{"op":"connect","dst":11,"src":8}]),
    );
    if initial {
        g["modules"][0]["items"][7]["initial"] = json!(["12", "23", "34"]);
    }
    Session::from_json(&g.to_string())
}

#[test]
fn collisions_obey_the_declared_latency_and_memory_kind() -> Result<()> {
    for (policy, expected) in [("new", v(-1)), ("old", v(12)), ("undefined", None)] {
        let mut sim = ram(true, policy, false)?;
        sim.load_memory("bank", 0, &[v(12)])?;
        sim.poke("en", v(1))?;
        sim.poke("we", v(1))?;
        sim.poke("data", v(511))?;
        sim.step("clk", 1)?;
        assert_eq!(sim.peek("q")?, expected);
        assert_eq!(sim.read_memory("bank", 0, 1)?, vec![v(-1)]);
        sim.poke("we2", v(1))?;
        sim.poke("data2", v(18))?;
        sim.step("clk", 1)?;
        assert_eq!(sim.read_memory("bank", 0, 1)?, vec![None]);
        sim.poke("data", v(18))?;
        sim.step("clk", 1)?;
        assert_eq!(sim.read_memory("bank", 0, 1)?, vec![v(18)]);
        sim.poke("we", v(0))?;
        sim.poke("we2", v(0))?;
        sim.step("clk", 1)?;
        assert_eq!(sim.peek("q")?, v(18));
        sim.poke("en", v(0))?;
        sim.step("clk", 1)?;
        assert_eq!(sim.peek("q")?, None);
    }
    let mut sim = ram(false, "undefined", true)?;
    sim.initialize_memory("bank", v(0))?;
    sim.poke("en", v(1))?;
    sim.poke("we", v(1))?;
    sim.poke("we2", v(1))?;
    sim.poke("data", v(18))?;
    sim.poke("data2", v(27))?;
    sim.step("clk", 1)?;
    assert_eq!(sim.peek("q")?, v(27));
    sim.poke("addr", v(3))?;
    sim.step("clk", 1)?;
    assert_eq!(sim.peek("q")?, None);
    assert_eq!(sim.read_memory("bank", 0, 3)?, vec![v(27), v(23), v(34)]);
    sim.reset()?;
    assert_eq!(sim.read_memory("bank", 0, 3)?, vec![v(12), v(23), v(34)]);
    Ok(())
}

#[test]
fn memory_edits_settle_and_restore_using_sparse_deltas() -> Result<()> {
    let mut sim = ram(false, "undefined", false)?;
    assert_eq!(sim.read_memory("bank", 0, 2)?, vec![None, None]);
    assert!(sim.read_memory("bank", 1, usize::MAX).is_err());
    assert!(sim.read_memory("bank", usize::MAX, 2).is_err());
    assert!(sim.load_memory("bank", 2, &[v(11), v(22)]).is_err());
    assert!(sim.load_memory("bad", 0, &[]).is_err());
    sim.initialize_memory("bank", v(3))?;
    sim.reset()?;
    sim.poke("en", v(1))?;
    sim.evaluate()?;
    assert_eq!(sim.peek("q")?, v(3));
    sim.load_memory("bank", 0, &[v(42), None])?;
    assert_eq!(sim.peek("q")?, v(42));
    let snapshot = sim.snapshot()?;
    sim.initialize_memory("bank", v(4))?;
    sim.reset()?;
    sim.restore(&snapshot)?;
    assert_eq!(sim.peek("q")?, v(42));
    assert_eq!(sim.read_memory("bank", 0, 3)?, vec![v(42), None, v(3)]);
    sim.reset()?;
    assert_eq!(sim.read_memory("bank", 0, 3)?, vec![v(3), v(3), v(3)]);
    Ok(())
}

#[test]
fn clocked_batches_validate_before_the_first_drive() -> Result<()> {
    let mut sim = ram(true, "new", false)?;
    let inputs = ["clk", "en", "data", "we"].map(String::from);
    let outputs = ["q", "data"].map(String::from);
    let rows = vec![
        vec![v(1), v(1), v(88), v(1)],
        vec![v(1), v(1), v(99), v(1)],
        vec![v(0), v(1), v(77), v(0)],
        vec![v(1), v(1), v(77), v(1)],
    ];
    assert!(sim
        .batch(&inputs, &outputs, &[rows[0].clone(), vec![]], true)
        .is_err());
    assert_eq!(sim.peek("clk")?, v(0));
    assert_eq!(
        sim.batch(&inputs, &outputs, &rows, true)?,
        vec![
            vec![v(88), v(88)],
            vec![v(88), v(99)],
            vec![v(88), v(77)],
            vec![v(77), v(77)]
        ]
    );
    assert_eq!(sim.read_memory("bank", 0, 1)?, vec![v(77)]);
    Ok(())
}
