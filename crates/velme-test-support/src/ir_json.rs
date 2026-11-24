//! Builders of IR nodes as JSON, for the tests that write a goal's body by hand.

use serde_json::{Value as Json, json};

/// The type `Number`.
pub fn number() -> Json {
    json!({"t": "Number"})
}

/// The type `List<Number>`.
pub fn numbers() -> Json {
    json!({"t": "List", "of": number()})
}

/// A read of the input `name`.
pub fn input(name: &str) -> Json {
    json!({"kind": "input", "name": name})
}

/// A read of the local `name`.
pub fn local(name: &str) -> Json {
    json!({"kind": "local", "name": name})
}

/// A `Number` literal.
pub fn literal(value: i64) -> Json {
    json!({"kind": "literal", "type": number(), "value": value})
}

/// `left op right`.
pub fn binary(op: &str, left: Json, right: Json) -> Json {
    json!({"kind": "binary", "op": op, "left": left, "right": right})
}

/// A call of the builtin `name`.
pub fn builtin(name: &str, args: &[Json]) -> Json {
    json!({"kind": "builtin", "name": name, "args": args})
}

/// `if cond then then else otherwise`.
pub fn condition(cond: Json, then: Json, otherwise: Json) -> Json {
    json!({"kind": "if", "cond": cond, "then": then, "else": otherwise})
}

/// A function of a `letfn` group: its parameters, each a name and a type, its output type and its body.
pub fn function(name: &str, params: &[(&str, Json)], output: Json, body: Json) -> Json {
    let params: Vec<Json> = params.iter().map(|(name, ty)| json!([name, ty])).collect();
    json!({"name": name, "params": params, "output": output, "body": body})
}

/// The `letfn` group `fns` around `body`, which only the root of a goal's body may be (R-IR-31).
pub fn letfn(fns: &[Json], body: Json) -> Json {
    json!({"kind": "letfn", "fns": fns, "body": body})
}

/// A call of the local function `name` (R-IR-32).
pub fn apply(name: &str, args: &[Json]) -> Json {
    json!({"kind": "apply", "fn": name, "args": args})
}

/// `decode_json`: the JSON in `text` read as the type `ty` (`language/14` R-BLT-13).
pub fn decode(text: Json, ty: Json) -> Json {
    json!({"kind": "decode", "text": text, "as": ty})
}
