//! Nodes whose values the host measures outside the plan (`frame_ir::live`). Like the block
//! tier's, they have no shader code of their own: a pass reads them as frame values.

use crate::types::{NodeCategory, NodeDescriptor, NodeOutputDef, WgslType};
use frame_ir::live::{CURSOR_BUTTON_STATES, CURSOR_BUTTONS};

pub const CURSOR: &str = "cursor";

/// Whether a node type reads live values. Those have no shader code of their own.
pub fn is_live_node(type_id: &str) -> bool {
    type_id == CURSOR
}

/// The live name of a Cursor's button output (`left_down`: the button, then what it reports).
pub fn cursor_button_name(handle: &str) -> Option<String> {
    let (button, state) = handle.split_once('_')?;
    (CURSOR_BUTTONS.contains(&button) && CURSOR_BUTTON_STATES.contains(&state))
        .then(|| frame_ir::live::cursor_button(button, state))
}

fn capitalised(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

pub(super) fn live_nodes() -> Vec<NodeDescriptor> {
    let mut outputs = vec![
        NodeOutputDef::new("position", "position", WgslType::Vec2f),
        NodeOutputDef::new("pixel", "pixel", WgslType::Vec2i),
        NodeOutputDef::new("inside", "inside", WgslType::Bool),
        NodeOutputDef::new("wheel", "wheel", WgslType::Vec2f),
    ];
    for button in CURSOR_BUTTONS {
        for state in CURSOR_BUTTON_STATES {
            outputs.push(NodeOutputDef::new(
                format!("{button}_{state}"),
                format!("{} {state}", capitalised(button)),
                WgslType::Bool,
            ));
        }
    }
    let cursor = NodeDescriptor::new(CURSOR, "Cursor", NodeCategory::Input)
        .aliases(&["Mouse", "Pointer", "Mouse Position", "iMouse"])
        .static_outputs()
        .outputs(outputs);
    vec![cursor]
}
