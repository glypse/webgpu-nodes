//! ELK, the layout engine, behind plain data: an ELK graph in JSON in, the positions of its
//! nodes out. The crate holds nothing else of the editor, so it
//! can be a module of its own that the page loads when it first lays out.

use std::collections::HashMap;

use serde_json::Value;

/// Lays out one graph in elkjs's JSON shape.
pub fn layout(graph: Value) -> Result<Value, String> {
    elk_layout::layout_value(graph, "{}")
}

/// The top-left corner of each node of `ids` in a laid-out graph, summing the offsets of the
/// blocks it sits in: `x, y` for each id in turn, `NaN` for an id the graph doesn't hold.
pub fn positions(laid_out: &Value, ids: &[String]) -> Vec<f64> {
    let wanted: HashMap<&str, usize> = ids.iter().map(String::as_str).zip(0..).collect();
    let mut out = vec![f64::NAN; ids.len() * 2];
    collect(laid_out, (0.0, 0.0), &wanted, &mut out);
    out
}

fn collect(parent: &Value, offset: (f64, f64), wanted: &HashMap<&str, usize>, out: &mut [f64]) {
    let Some(children) = parent.get("children").and_then(Value::as_array) else {
        return;
    };
    for child in children {
        let Some(id) = child.get("id").and_then(Value::as_str) else {
            continue;
        };
        let at = (offset.0 + coord(child, "x"), offset.1 + coord(child, "y"));
        if let Some(&index) = wanted.get(id) {
            out[index * 2] = at.0;
            out[index * 2 + 1] = at.1;
        } else {
            collect(child, at, wanted, out);
        }
    }
}

/// ELK leaves a coordinate out when it's 0.
fn coord(node: &Value, key: &str) -> f64 {
    node.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

/// Lays out a graph given as JSON text and reads the positions of the nodes `ids` (a JSON array
/// of ids) names, as `positions` does.
pub fn layout_positions(graph: &str, ids: &str) -> Result<Vec<f64>, String> {
    let graph: Value = serde_json::from_str(graph).map_err(|e| e.to_string())?;
    let ids: Vec<String> = serde_json::from_str(ids).map_err(|e| e.to_string())?;
    Ok(positions(&layout(graph)?, &ids))
}

#[cfg(target_arch = "wasm32")]
mod module {
    use wasm_bindgen::prelude::*;

    /// `layout_positions`, for the page: the graph as text in, the positions out.
    #[wasm_bindgen(js_name = layoutPositions)]
    pub fn layout_positions(graph: &str, ids: &str) -> Result<Vec<f64>, JsError> {
        super::layout_positions(graph, ids).map_err(|e| JsError::new(&e))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn graph() -> Value {
        json!({
            "id": "root",
            "layoutOptions": { "elk.algorithm": "layered", "elk.direction": "RIGHT" },
            "children": [
                { "id": "a", "width": 10, "height": 10 },
                { "id": "b", "width": 10, "height": 10 },
            ],
            "edges": [{ "id": "e", "sources": ["a"], "targets": ["b"] }],
        })
    }

    #[test]
    fn a_linked_node_is_placed_to_the_right_of_its_source() {
        let at = layout_positions(&graph().to_string(), r#"["a","b","gone"]"#).expect("lays out");
        assert_eq!(at.len(), 6);
        assert!(at[2] > at[0]);
        assert!(
            at[4].is_nan() && at[5].is_nan(),
            "an id the graph lacks has no position"
        );
    }
}
