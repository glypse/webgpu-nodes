//! ELK, the layout engine, behind plain data: a graph in the engine's binary form in, the
//! positions of its nodes out. The crate holds nothing else of the editor, so it can be a module
//! of its own that the page loads when it first lays out.
//!
//! What it is given is a frame around the engine's graph, which the core writes (`binary` in
//! `shader-graph`'s layout): the number of nodes whose positions are asked, for each the index in
//! the graph of the node it is (`u32::MAX` for none), and the graph.

use elk_layout::graph_json::org::eclipse::elk::graph::json::binary_api::{
    STATUS_OK, layout_binary_into,
};

/// The index of a graph's node that stands for no node.
const NONE: u32 = u32::MAX;
const NODE_RECORD_BYTES: usize = 56;
const HEADER_BYTES: usize = 40;

fn word(bytes: &[u8], at: usize) -> Result<u32, String> {
    bytes
        .get(at..at + 4)
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| "the graph to lay out is cut short".to_owned())
}

/// Lays out the graph in `framed` and gives the top-left corner of each node asked of: `x, y`
/// for each in turn, summing the offsets of the blocks it sits in, `NaN` for one the graph has
/// no node for.
pub fn layout_positions(framed: &[u8]) -> Result<Vec<f64>, String> {
    let asked = word(framed, 0)? as usize;
    let graph_at = 4 + asked * 4;
    let graph = framed
        .get(graph_at..)
        .ok_or_else(|| "the graph to lay out is cut short".to_owned())?;

    let mut answer = Vec::new();
    layout_binary_into(graph, &mut answer)?;
    if word(&answer, 0)? != STATUS_OK {
        return Err("the layout engine can't lay this graph out in its binary form".to_owned());
    }

    // Each node's offset in its parent, `x, y, width, height` in turn, after the status.
    let nodes = word(graph, 8)? as usize;
    let mut at = vec![(0.0, 0.0); nodes];
    for index in 1..nodes {
        let parent = word(graph, HEADER_BYTES + index * NODE_RECORD_BYTES)? as usize;
        let from = at
            .get(parent)
            .copied()
            .ok_or("a node's parent comes after it")?;
        let own = 4 + index * 32;
        let (x, y) = (read_f64(&answer, own)?, read_f64(&answer, own + 8)?);
        at[index] = (from.0 + x, from.1 + y);
    }

    let mut out = vec![f64::NAN; asked * 2];
    for slot in 0..asked {
        let index = word(framed, 4 + slot * 4)?;
        if index == NONE {
            continue;
        }
        let (x, y) = at
            .get(index as usize)
            .ok_or("a node asked of isn't in the graph")?;
        out[slot * 2] = *x;
        out[slot * 2 + 1] = *y;
    }
    Ok(out)
}

fn read_f64(bytes: &[u8], at: usize) -> Result<f64, String> {
    bytes
        .get(at..at + 8)
        .and_then(|b| b.try_into().ok())
        .map(f64::from_le_bytes)
        .ok_or_else(|| "the layout engine's answer is cut short".to_owned())
}

#[cfg(target_arch = "wasm32")]
mod module {
    use wasm_bindgen::prelude::*;

    /// `layout_positions`, for the page: the framed graph in, the positions out.
    #[wasm_bindgen(js_name = layoutPositions)]
    pub fn layout_positions(framed: &[u8]) -> Result<Vec<f64>, JsError> {
        super::layout_positions(framed).map_err(|e| JsError::new(&e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word_bytes(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    /// Two nodes, `a` linked to `b`, framed asking for `a`, `b` and a node it has none for.
    fn graph() -> Vec<u8> {
        let mut out = Vec::new();
        for value in [3, 1, 2, u32::MAX] {
            word_bytes(&mut out, value);
        }
        // The header: nodes, ports, edges, labels, endpoints, options, strings (offset, length).
        let strings = "elk.algorithmlayeredelk.directionRIGHT";
        let tables = HEADER_BYTES + 3 * NODE_RECORD_BYTES + 36 + 8 + 2 * 16;
        for value in [
            0x454C_4B42,
            1,
            3,
            0,
            1,
            0,
            2,
            2,
            tables as u32,
            strings.len() as u32,
        ] {
            word_bytes(&mut out, value);
        }
        // The root has the options, `a` and `b` a size of 10.
        for (parent, options, size) in [(u32::MAX, 2, None), (0, 0, Some(10.0)), (0, 0, Some(10.0))]
        {
            for value in [
                parent,
                0,
                0,
                if size.is_some() { 12 } else { 0 },
                0,
                options,
            ] {
                word_bytes(&mut out, value);
            }
            for value in [0.0, 0.0, size.unwrap_or(0.0), size.unwrap_or(0.0)] {
                out.extend_from_slice(&f64::to_le_bytes(value));
            }
        }
        // The edge from node `a` (index 1) to node `b` (index 2), held by the root.
        for value in [0, 0, 0, 0, 1, 1, 1, 0, 0] {
            word_bytes(&mut out, value);
        }
        for value in [1 << 1, 2 << 1] {
            word_bytes(&mut out, value);
        }
        for (name, value) in [((0, 13), (13, 7)), ((20, 13), (33, 5))] {
            for v in [name.0, name.1, value.0, value.1] {
                word_bytes(&mut out, v);
            }
        }
        out.extend_from_slice(strings.as_bytes());
        out
    }

    #[test]
    fn a_linked_node_is_placed_to_the_right_of_its_source() {
        let at = layout_positions(&graph()).expect("lays out");
        assert_eq!(at.len(), 6);
        assert!(at[2] > at[0]);
        assert!(
            at[4].is_nan() && at[5].is_nan(),
            "a node the graph lacks has no position"
        );
    }
}
