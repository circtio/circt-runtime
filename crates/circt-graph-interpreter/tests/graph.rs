use circt_graph_interpreter::{Result, Session, Value};
use serde_json::{json, Value as Json};

fn v(n: i64) -> Value {
    Some(n.into())
}
fn graph(items: Json, body: Json) -> Json {
    json!({"format":"circt.construction.v2","top":"Impl","modules":[{"name":"Impl","items":items,"body":body}]})
}

#[test]
fn aggregate_connections_are_directional_and_dynamic_register_writes_are_guarded() -> Result<()> {
    let port = json!({"kind":"bundle","fields":[
        {"name":"valid","type":{"kind":"bool"}},
        {"name":"ready","type":{"kind":"bool"},"flip":true}
    ]});
    let lanes = json!({"kind":"vec","length":3,"element":{"kind":"uint","width":4}});
    let g = graph(
        json!([
            {"op":"input","name":"source","type":port},
            {"op":"output","name":"sink","type":port},
            {"op":"input","name":"clk","type":{"kind":"clock"}},
            {"op":"input","name":"index","type":{"kind":"uint","width":2}},
            {"op":"input","name":"data","type":{"kind":"uint","width":4}},
            {"op":"reg","name":"r","type":lanes,"clock":2,"preset":["3","4","5"]},
            {"op":"index","arg":5,"by":3},
            {"op":"node","name":"current","arg":6},
            {"op":"field","arg":0,"name":"valid"},
            {"op":"field","arg":1,"name":"ready"},
            {"op":"output","name":"q","type":lanes}
        ]),
        json!([
            {"op":"connect","dst":1,"src":0},
            {"op":"connect","dst":10,"src":5},
            {"op":"when","cond":8,"then":[
              {"op":"when","cond":9,"then":[{"op":"connect","dst":6,"src":4}]}]}
        ]),
    );
    let mut sim = Session::from_json(&g.to_string())?;
    sim.poke("source.valid", v(1))?;
    sim.poke("data", v(9))?;
    sim.poke("index", v(1))?;
    sim.step("clk", 1)?;
    assert_eq!(sim.peek("current")?, v(4));
    assert_eq!(sim.peek("sink.valid")?, v(1));
    sim.poke("sink.ready", v(1))?;
    sim.step("clk", 1)?;
    assert_eq!(sim.peek("source.ready")?, v(1));
    assert_eq!(sim.peek("current")?, v(9));
    sim.poke("index", v(3))?;
    sim.step("clk", 1)?;
    assert_eq!(sim.peek("current")?, None);
    assert_eq!(sim.peek("q.0")?, v(3));
    assert_eq!(sim.peek("q.1")?, v(9));
    assert_eq!(sim.peek("q.2")?, v(5));
    Ok(())
}

#[test]
fn generated_clocks_start_at_rest_and_require_a_concrete_rising_edge() -> Result<()> {
    let g = graph(
        json!([
            {"op":"input","name":"clk","type":{"kind":"bool"}},
            {"op":"prim","name":"not","args":[0]},
            {"op":"prim","name":"asClock","args":[1]},
            {"op":"reg","name":"q","type":{"kind":"uint","width":8},"clock":2,"preset":["0"]},
            {"op":"literal","type":{"kind":"uint"},"value":"1"},
            {"op":"prim","name":"add_wrap","args":[3,4]}
        ]),
        json!([{"op":"connect","dst":3,"src":5}]),
    );
    let mut sim = Session::from_json(&g.to_string())?;
    sim.commit()?;
    assert_eq!(sim.peek("q")?, v(0));
    sim.step("clk", 2)?;
    assert_eq!(sim.peek("q")?, v(2));
    sim.poke("clk", None)?;
    sim.commit()?;
    sim.poke("clk", v(0))?;
    sim.commit()?;
    assert_eq!(sim.peek("q")?, v(2));
    sim.poke("clk", v(1))?;
    sim.evaluate()?;
    sim.poke("clk", v(0))?;
    sim.evaluate()?;
    sim.commit()?;
    sim.commit()?;
    assert_eq!(sim.peek("q")?, v(3));
    Ok(())
}

#[test]
fn feedback_requires_an_explicit_latch_and_settles_without_a_clock() -> Result<()> {
    let mut g = graph(
        json!([
            {"op":"input","name":"g","type":{"kind":"bool"}},
            {"op":"input","name":"d","type":{"kind":"uint","width":3}},
            {"op":"output","name":"q","type":{"kind":"uint","width":3},"loc":["feedback.rb",36]},
            {"op":"prim","name":"mux","args":[0,1,2]}
        ]),
        json!([{"op":"connect","dst":2,"src":3}]),
    );
    let msg = Session::from_json(&g.to_string()).unwrap_err().to_string();
    assert!(
        msg.contains("combinational cycle") && msg.contains("feedback.rb:36"),
        "{msg}"
    );
    g["modules"][0]["annotations"] = json!([{"kind":"latch","signal":"q"}]);
    let mut sim = Session::from_json(&g.to_string())?;
    sim.poke("g", v(1))?;
    sim.poke("d", v(7))?;
    sim.evaluate()?;
    assert_eq!(sim.peek("q")?, v(7));
    sim.poke("g", v(0))?;
    sim.poke("d", v(4))?;
    sim.evaluate()?;
    assert_eq!(sim.peek("q")?, v(7));
    g["modules"][0]["items"][3] = json!({"op":"prim","name":"not","args":[2]});
    assert!(Session::from_json(&g.to_string())
        .unwrap_err()
        .to_string()
        .contains("did not settle"));
    Ok(())
}

#[test]
fn conditional_writes_take_priority_and_invalidation_propagates_unknown() -> Result<()> {
    let g = graph(
        json!([
            {"op":"input","name":"allow","type":{"kind":"bool"}},
            {"op":"input","name":"override","type":{"kind":"bool"}},
            {"op":"output","name":"q","type":{"kind":"uint"}},
            {"op":"literal","value":"4","type":{"kind":"uint"}},
            {"op":"literal","value":"31","type":{"kind":"uint"}}
        ]),
        json!([
            {"op":"when","cond":0,"then":[{"op":"connect","dst":2,"src":3}],
             "otherwise":[{"op":"invalidate","dst":2}]},
            {"op":"when","cond":1,"then":[{"op":"connect","dst":2,"src":4}]}
        ]),
    );
    let mut sim = Session::from_json(&g.to_string())?;
    assert_eq!(
        sim.signals().iter().find(|s| s.name == "q").unwrap().width,
        5
    );
    let rows = vec![
        vec![v(0), v(0)],
        vec![v(1), v(0)],
        vec![None, v(0)],
        vec![None, v(1)],
    ];
    assert_eq!(
        sim.batch(
            &["allow".into(), "override".into()],
            &["q".into()],
            &rows,
            false
        )?,
        vec![vec![None], vec![v(4)], vec![None], vec![v(31)]]
    );
    Ok(())
}

#[test]
fn long_shared_expressions_use_bounded_stack_space() -> Result<()> {
    let mut items = vec![json!({"op":"input","name":"data","type":{"kind":"uint","width":8}})];
    for i in 0..8192 {
        items.push(json!({"op":"prim","name":"or","args":[i,i]}));
    }
    items.push(json!({"op":"node","name":"q","arg":8192}));
    let mut sim = Session::from_json(&graph(Json::Array(items), json!([])).to_string())?;
    sim.poke("data", v(37))?;
    sim.evaluate()?;
    assert_eq!(sim.peek("q")?, v(37));
    Ok(())
}

#[test]
fn unsupported_graphs_fail_at_the_source_location() {
    for item in [
        json!({"op":"intrinsic","name":"host_callback"}),
        json!({"op":"callback"}),
        json!({"op":"prim","name":"other","args":[]}),
        json!({"op":"instance","name":"bad","module":"Impl"}),
        json!({"op":"node","name":"loop","arg":9}),
        json!({"op":"wire","name":"undriven","type":{"kind":"sint","width":0}}),
    ] {
        let mut g = graph(json!([item]), json!([]));
        g["modules"][0]["items"][0]["loc"] = json!(["body.js", 82]);
        let err = Session::from_json(&g.to_string()).unwrap_err().to_string();
        assert!(err.contains("body.js:82"), "{err}");
    }
    let bad = graph(
        json!([]),
        json!([{"op":"attach","args":[],"loc":["x.rb",13]}]),
    );
    assert!(Session::from_json(&bad.to_string())
        .unwrap_err()
        .to_string()
        .contains("x.rb:13"));
    let mut partial = graph(json!([]), json!([]));
    partial["fragment"] = json!(true);
    assert!(Session::from_json(&partial.to_string()).is_err());
    assert!(
        Session::from_json(r#"{"format":"circt.construction.v1","top":"S","modules":[]}"#).is_err()
    );
}

#[test]
fn vector_mux_requires_equal_shapes() {
    let mut g = graph(
        json!([
            {"op":"input","name":"sel","type":{"kind":"bool"}},
            {"op":"input","name":"a","type":{"kind":"vec","length":1,"element":{"kind":"bool"}}},
            {"op":"input","name":"b","type":{"kind":"vec","length":2,"element":{"kind":"bool"}}},
            {"op":"prim","name":"mux","args":[0,1,2]}
        ]),
        json!([]),
    );
    assert!(Session::from_json(&g.to_string()).is_err());
    g["modules"][0]["items"][1]["type"]["length"] = json!(2);
    assert!(Session::from_json(&g.to_string()).is_ok());
}

#[test]
fn inferred_vector_width_is_shared_by_all_lanes_and_reaches_slices() -> Result<()> {
    let g = graph(
        json!([
            {"op":"output","name":"lanes","type":{"kind":"vec","length":3,"element":{"kind":"uint"}}},
            {"op":"at","arg":0,"index":0},{"op":"at","arg":0,"index":1},
            {"op":"literal","value":"1","type":{"kind":"uint"}},
            {"op":"literal","value":"17","type":{"kind":"uint"}},
            {"op":"prim","name":"bits","args":[1],"params":[4,3]},
            {"op":"node","name":"slice","arg":5}
        ]),
        json!([{"op":"connect","dst":1,"src":3},{"op":"connect","dst":2,"src":4}]),
    );
    let sim = Session::from_json(&g.to_string())?;
    assert_eq!(
        sim.signals().iter().map(|s| s.width).collect::<Vec<_>>(),
        vec![5, 5, 5, 2]
    );
    assert_eq!(sim.peek("lanes.2")?, None);
    assert_eq!(sim.peek("slice")?, v(0));
    Ok(())
}

#[test]
fn dynamic_destination_checks_the_lane_before_an_unknown_write_condition() -> Result<()> {
    let g = graph(
        json!([
            {"op":"input","name":"clk","type":{"kind":"clock"}},
            {"op":"input","name":"we","type":{"kind":"bool"}},
            {"op":"input","name":"addr","type":{"kind":"bool"}},
            {"op":"reg","clock":0,"name":"r","type":{"kind":"vec","length":2,"element":{"kind":"bool"}},"preset":["0","1"]},
            {"op":"index","arg":3,"by":2}
        ]),
        json!([{"op":"when","cond":1,"then":[{"op":"connect","dst":4,"src":2}]}]),
    );
    let mut sim = Session::from_json(&g.to_string())?;
    sim.poke("we", None)?;
    sim.poke("addr", v(1))?;
    sim.step("clk", 1)?;
    assert_eq!(sim.peek("r.0")?, v(0));
    assert_eq!(sim.peek("r.1")?, None);
    Ok(())
}

#[test]
fn complete_graphs_may_explicitly_disable_fragment_mode() {
    let mut g = graph(json!([]), json!([]));
    g["fragment"] = json!(false);
    assert!(Session::from_json(&g.to_string()).is_ok());
}

#[test]
fn shared_module_inputs_infer_one_width_for_all_instances() -> Result<()> {
    let mut g = graph(
        json!([
            {"op":"instance","module":"Child","name":"first"},
            {"op":"instance","module":"Child","name":"second"},
            {"op":"field","name":"x","arg":0},
            {"op":"field","name":"x","arg":1},
            {"op":"literal","type":{"kind":"uint"},"value":"1"},
            {"op":"literal","type":{"kind":"uint"},"value":"31"}
        ]),
        json!([{"op":"connect","dst":2,"src":4},{"op":"connect","dst":3,"src":5}]),
    );
    g["modules"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"Child","items":[
            {"op":"input","name":"x","type":{"kind":"uint"}},
            {"op":"prim","name":"not","args":[0]},
            {"op":"node","name":"y","arg":1}
        ]}));
    let sim = Session::from_json(&g.to_string())?;
    assert_eq!(sim.peek("first.y")?, v(30));
    assert_eq!(sim.peek("second.y")?, v(0));
    Ok(())
}

#[test]
fn preset_casts_follow_inferred_register_widths() -> Result<()> {
    let g = graph(
        json!([
            {"op":"input","name":"clk","type":{"kind":"clock"}},
            {"op":"literal","type":{"kind":"uint","width":4},"value":"2"},
            {"op":"reg","name":"r","clock":0,"type":{"kind":"uint"},"preset":["9"]}
        ]),
        json!([{"op":"connect","dst":2,"src":1}]),
    );
    let mut sim = Session::from_json(&g.to_string())?;
    assert_eq!(sim.peek("r")?, v(9));
    sim.step("clk", 1)?;
    assert_eq!(sim.peek("r")?, v(2));
    Ok(())
}

#[test]
fn hierarchy_limit_is_checked_before_recursion_can_overflow() {
    for count in [96, 129] {
        let modules:Vec<_>=(0..count).map(|i|json!({
            "name":format!("U{i}"),
            "items":if i+1==count {json!([])} else {json!([{"op":"instance","module":format!("U{}",i+1),"name":"child"}])}
        })).collect();
        let g = json!({"format":"circt.construction.v2","top":"U0","modules":modules});
        let result = Session::from_json(&g.to_string());
        if count <= 128 {
            assert!(result.is_ok());
        } else {
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("excessive hierarchy"));
        }
    }
}

#[test]
fn bulk_wire_connections_reverse_only_flipped_fields() -> Result<()> {
    let t = json!({"kind":"bundle","fields":[
        {"name":"forward","type":{"kind":"bool"}},
        {"name":"reply","type":{"kind":"bool"},"flip":true}
    ]});
    let g = graph(
        json!([
            {"op":"wire","name":"target","type":t},
            {"op":"wire","name":"source","type":t},
            {"op":"field","name":"forward","arg":1},
            {"op":"field","name":"reply","arg":0},
            {"op":"literal","type":{"kind":"uint","width":1},"value":"1"},
            {"op":"literal","type":{"kind":"uint","width":1},"value":"0"}
        ]),
        json!([
            {"op":"connect","dst":2,"src":4},{"op":"connect","dst":3,"src":5},
            {"op":"connect","dst":0,"src":1}
        ]),
    );
    let sim = Session::from_json(&g.to_string())?;
    assert_eq!(sim.peek("target.forward")?, v(1));
    assert_eq!(sim.peek("source.reply")?, v(0));
    Ok(())
}

#[test]
fn reset_values_follow_bundle_names_and_reject_different_shapes() -> Result<()> {
    let fields = json!([
        {"name":"a","type":{"kind":"uint","width":4}},
        {"name":"b","type":{"kind":"uint","width":4}}
    ]);
    let reversed = json!([fields[1], fields[0]]);
    let mut g = graph(
        json!([
            {"op":"input","name":"clk","type":{"kind":"clock"}},
            {"op":"input","name":"reset","type":{"kind":"reset"}},
            {"op":"input","name":"init","type":{"kind":"bundle","fields":reversed}},
            {"op":"reg","name":"pair","type":{"kind":"bundle","fields":fields},"clock":0,"reset":1,"init":2}
        ]),
        json!([]),
    );
    let mut sim = Session::from_json(&g.to_string())?;
    sim.poke("init.a", v(5))?;
    sim.poke("init.b", v(8))?;
    sim.poke("reset", v(1))?;
    sim.step("clk", 1)?;
    assert_eq!(sim.peek("pair.a")?, v(5));
    assert_eq!(sim.peek("pair.b")?, v(8));
    g["modules"][0]["items"][2]["type"] =
        json!({"kind":"vec","length":2,"element":{"kind":"uint","width":4}});
    assert!(Session::from_json(&g.to_string()).is_err());
    Ok(())
}

#[test]
fn reject_ill_typed_memory_ports_and_malformed_modes() {
    let mut g = graph(
        json!([
            {"op":"input","name":"clk","type":{"kind":"bool"}},
            {"op":"input","name":"addr","type":{"kind":"bool"}},
            {"op":"memory","name":"ram","type":{"kind":"uint","width":8},"depth":2},
            {"op":"read","memory":2,"addr":1,"enable":1,"clock":0,"loc":["bank.js",17]}
        ]),
        json!([]),
    );
    let msg = Session::from_json(&g.to_string()).unwrap_err().to_string();
    assert!(msg.contains("bank.js:17") && msg.contains("Clock"), "{msg}");
    g["modules"][0]["items"][0]["type"]["kind"] = json!("clock");
    assert!(Session::from_json(&g.to_string()).is_ok());
    g["modules"][0]["items"][2]["read_under_write"] = json!(false);
    assert!(Session::from_json(&g.to_string()).is_err());
}
