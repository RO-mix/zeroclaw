//! Grafeo HTTP `/cypher` parameter encoding.
//!
//! Grafeo deserializes Cypher `params` into a Bolt-style tagged [`Value`] enum (Rust), not plain
//! JSON primitives. A bare JSON string is rejected with errors like
//! `invalid params: unknown variant '…', expected one of Null, Bool, Int64, …`.
//!
//! **Wire shape:** each parameter value is a tagged object, for example:
//! - string → `{"String": "hello"}`
//! - integer → `{"Int64": 42}`
//! - float → `{"Float64": 1.5}`
//! - bool → `{"Bool": true}`
//! - null → `{"Null": null}`
//! - array → `{"List": [ … encoded elements … ]}`
//! - object → `{"Map": { "key": … encoded value … }}`
//!
//! The top-level `params` object remains a JSON object; only **values** are wrapped recursively.

use serde_json::{Map, Number, Value};

/// Encode a Cypher `params` map (`serde_json::Value` object) for Grafeo HTTP.
///
/// Non-object `params` are treated as empty (Grafeo expects a map of parameter names to values).
pub fn encode_cypher_params(params: Option<&Value>) -> Value {
    let Some(Value::Object(map)) = params else {
        return Value::Object(Map::new());
    };
    let mut out = Map::new();
    for (k, v) in map {
        out.insert(k.clone(), encode_bolt_value(v));
    }
    Value::Object(out)
}

fn encode_bolt_value(v: &Value) -> Value {
    match v {
        Value::Null => serde_json::json!({ "Null": null }),
        Value::Bool(b) => serde_json::json!({ "Bool": *b }),
        Value::Number(n) => encode_number(n),
        Value::String(s) => serde_json::json!({ "String": s }),
        Value::Array(items) => {
            let list: Vec<Value> = items.iter().map(encode_bolt_value).collect();
            serde_json::json!({ "List": list })
        }
        Value::Object(map) => {
            let mut inner = Map::new();
            for (k, val) in map {
                inner.insert(k.clone(), encode_bolt_value(val));
            }
            serde_json::json!({ "Map": inner })
        }
    }
}

fn encode_number(n: &Number) -> Value {
    if let Some(i) = n.as_i64() {
        return serde_json::json!({ "Int64": i });
    }
    if let Some(u) = n.as_u64() {
        if let Ok(i) = i64::try_from(u) {
            return serde_json::json!({ "Int64": i });
        }
        return serde_json::json!({ "String": u.to_string() });
    }
    if let Some(f) = n.as_f64() {
        return serde_json::json!({ "Float64": f });
    }
    serde_json::json!({ "Null": null })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn golden_simple_string_params() {
        let input = json!({
            "id": "node-1",
            "name": "Alice",
        });
        let wire = encode_cypher_params(Some(&input));
        let expected = json!({
            "id": { "String": "node-1" },
            "name": { "String": "Alice" },
        });
        assert_eq!(wire, expected);
    }

    #[test]
    fn golden_nested_map_and_list() {
        let input = json!({
            "nodes": [
                { "id": "a", "label": "X" },
                { "id": "b", "label": "Y" }
            ],
            "meta": { "n": 2, "ok": true }
        });
        let wire = encode_cypher_params(Some(&input));
        let expected = json!({
            "nodes": {
                "List": [
                    {
                        "Map": {
                            "id": { "String": "a" },
                            "label": { "String": "X" }
                        }
                    },
                    {
                        "Map": {
                            "id": { "String": "b" },
                            "label": { "String": "Y" }
                        }
                    }
                ]
            },
            "meta": {
                "Map": {
                    "n": { "Int64": 2 },
                    "ok": { "Bool": true }
                }
            }
        });
        assert_eq!(wire, expected);
    }

    #[test]
    fn golden_null_bool_float() {
        let input = json!({
            "flag": null,
            "on": false,
            "score": 0.25
        });
        let wire = encode_cypher_params(Some(&input));
        let expected = json!({
            "flag": { "Null": null },
            "on": { "Bool": false },
            "score": { "Float64": 0.25 }
        });
        assert_eq!(wire, expected);
    }

    #[test]
    fn none_means_empty_object() {
        assert_eq!(encode_cypher_params(None), Value::Object(Map::new()));
    }
}
