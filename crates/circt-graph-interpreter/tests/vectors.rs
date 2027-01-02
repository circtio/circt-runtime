use circt_graph_interpreter::{Session, Value};
use serde_json::Value as Json;

fn value(v: &Json) -> Value {
    if v.is_null() {
        None
    } else {
        Some(v.as_str().unwrap().parse().unwrap())
    }
}

#[test]
fn replay_frontend_vectors() {
    let input = std::env::var("CIRCT_GRAPH_VECTORS");
    let bundled = input.is_err();
    let data = input
        .map(|path| std::fs::read_to_string(path).unwrap())
        .unwrap_or_else(|_| include_str!("graph-vectors.json").to_owned());
    let corpus: Json = serde_json::from_str(&data).unwrap();
    assert_eq!(corpus["format"], "circt.graph-vectors.v1");
    let mut count = 0;
    for case in corpus["cases"].as_array().unwrap() {
        let mut session = Session::from_json(&case["graph"].to_string()).unwrap();
        for (i, vector) in case["vectors"].as_array().unwrap().iter().enumerate() {
            for (pin, input) in vector["inputs"].as_object().unwrap() {
                session.poke(pin, value(input)).unwrap();
            }
            if vector["commit"] == true {
                session.commit().unwrap();
            } else {
                session.evaluate().unwrap();
            }
            for (pin, output) in vector["outputs"].as_object().unwrap() {
                assert_eq!(
                    session.peek(pin).unwrap(),
                    value(output),
                    "{} vector {i} output {pin}",
                    case["name"]
                );
            }
            count += 1;
        }
    }
    assert!(count > 0);
    if bundled {
        assert_eq!(corpus["cases"].as_array().unwrap().len(), 15);
        assert_eq!(count, 226);
    }
    eprintln!(
        "{} cases, {count} vectors",
        corpus["cases"].as_array().unwrap().len()
    );
}
