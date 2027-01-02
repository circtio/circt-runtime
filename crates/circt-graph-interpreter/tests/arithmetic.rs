use circt_graph_interpreter::{BigInt, Result, Session};
use serde_json::json;

fn unit(width: usize) -> Result<Session> {
    let t = json!({"kind":"sint","width":width});
    let mut items = vec![
        json!({"op":"input","name":"x","type":t}),
        json!({"op":"input","name":"y","type":t}),
        json!({"op":"input","name":"amount","type":{"kind":"uint","width":4}}),
        json!({"op":"input","name":"large","type":{"kind":"uint","width":200}}),
    ];
    let mut node = |name: &str, op: &str, args: &[u32], params: &[u32]| {
        let index = items.len();
        items.push(json!({"op":"prim","name":op,"args":args,"params":params,
            "signed":matches!(op,"add_wrap"|"sub_wrap")}));
        items.push(json!({"op":"node","name":name,"arg":index}));
    };
    for op in [
        "add", "sub", "mul", "add_wrap", "sub_wrap", "div", "rem", "lt", "gt", "leq", "geq", "eq",
        "neq", "and", "or", "xor", "cat",
    ] {
        node(op, op, &[0, 1], &[]);
    }
    for op in [
        "andr", "orr", "xorr", "asUInt", "asSInt", "neg", "not", "cvt",
    ] {
        node(op, op, &[0], &[]);
    }
    for op in ["shl", "shr", "head", "tail"] {
        node(op, op, &[0], &[3]);
    }
    node("pad", "pad", &[0], &[512]);
    node("bits", "bits", &[0], &[6, 3]);
    for op in ["dshl", "dshlw", "dshr"] {
        node(op, op, &[0, 2], &[]);
    }
    node("far_right", "dshr", &[0, 3], &[]);
    node("far_left", "dshlw", &[0, 3], &[]);
    Session::from_json(&json!({"format":"circt.construction.v2","top":"Ops","modules":[{"name":"Ops","items":items}]}).to_string())
}

#[test]
fn signed_arithmetic_crosses_the_native_integer_boundary() -> Result<()> {
    for width in [8, 65, 127, 128, 129, 257] {
        let mut sim = unit(width)?;
        let modulus = BigInt::from(1) << width;
        let min = -(&modulus >> 1usize);
        sim.poke("x", Some((-19).into()))?;
        sim.poke("y", Some(6.into()))?;
        sim.poke("amount", Some(3.into()))?;
        sim.poke("large", Some(BigInt::from(1) << 180usize))?;
        sim.evaluate()?;
        for (name, n) in [
            ("add", -13),
            ("sub", -25),
            ("mul", -114),
            ("div", -3),
            ("rem", -1),
            ("add_wrap", -13),
            ("sub_wrap", -25),
            ("lt", 1),
            ("leq", 1),
            ("gt", 0),
            ("geq", 0),
            ("eq", 0),
            ("neq", 1),
            ("andr", 0),
            ("orr", 1),
            ("and", 4),
            ("not", 18),
            ("neg", 19),
            ("pad", -19),
            ("cvt", -19),
            ("asSInt", -19),
            ("bits", 13),
            ("head", 7),
            ("shl", -152),
            ("shr", -3),
            ("dshl", -152),
            ("dshr", -3),
            ("far_right", -1),
            ("far_left", 0),
        ] {
            assert_eq!(
                sim.peek(name)?,
                Some(n.into()),
                "width {width} operation {name}"
            );
        }
        assert_eq!(sim.peek("xorr")?, Some((width % 2).into()));
        assert_eq!(
            sim.peek("dshlw")?,
            Some(if width == 8 {
                104.into()
            } else {
                (-152).into()
            })
        );
        assert_eq!(sim.peek("tail")?, Some((&modulus >> 3usize) - 19));
        assert_eq!(sim.peek("asUInt")?, Some(&modulus - 19));
        assert_eq!(sim.peek("cat")?, Some(((&modulus - 19) << width) + 6));
        assert_eq!(sim.peek("or")?, Some(&modulus - 17));
        assert_eq!(sim.peek("xor")?, Some(&modulus - 21));
        sim.poke("x", Some(min.clone()))?;
        sim.poke("y", Some((-1).into()))?;
        sim.evaluate()?;
        assert_eq!(sim.peek("div")?, Some(-&min));
        assert_eq!(sim.peek("add_wrap")?, Some(-&min - 1));
        assert_eq!(sim.peek("add")?, Some(&min - 1));
        sim.poke("x", Some(-&min - 1))?;
        sim.evaluate()?;
        assert_eq!(sim.peek("sub_wrap")?, Some(min));
        sim.poke("x", Some((-1).into()))?;
        sim.poke("y", Some(0.into()))?;
        sim.evaluate()?;
        assert_eq!(sim.peek("div")?, None);
        assert_eq!(sim.peek("rem")?, None);
        assert_eq!(sim.peek("andr")?, Some(1.into()));
        sim.poke("x", None)?;
        sim.evaluate()?;
        assert_eq!(sim.peek("and")?, Some(0.into()));
        assert_eq!(sim.peek("or")?, None);
    }
    Ok(())
}

#[test]
fn wrapping_uses_the_explicit_result_signedness() -> Result<()> {
    let graph = json!({"format":"circt.construction.v2","top":"Ops","modules":[{
        "name":"Ops","items":[
            {"op":"literal","type":{"kind":"sint","width":4},"value":"-1"},
            {"op":"literal","type":{"kind":"sint","width":4},"value":"1"},
            {"op":"prim","name":"sub_wrap","args":[0,1]},
            {"op":"prim","name":"sub_wrap","args":[0,1],"signed":true},
            {"op":"node","name":"bits","arg":2},
            {"op":"node","name":"signed","arg":3}
        ]
    }]});
    let sim = Session::from_json(&graph.to_string())?;
    assert_eq!(sim.peek("bits")?, Some(14.into()));
    assert_eq!(sim.peek("signed")?, Some((-2).into()));
    Ok(())
}
