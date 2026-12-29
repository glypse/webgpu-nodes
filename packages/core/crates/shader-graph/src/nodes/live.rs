//! Nodes whose values the host measures outside the plan (`frame_ir::live`). Like the block
//! tier's, they have no shader code of their own: a pass reads them as frame values.

use crate::types::{
    InputControl, NodeCategory, NodeData, NodeDescriptor, NodeInputDef, NodeOutputDef, WgslType,
};
use frame_ir::live::{
    CURSOR_BUTTON_STATES, CURSOR_BUTTONS, GAMEPAD_BUTTONS, GAMEPADS, TOUCH_FINGERS,
};

pub const CURSOR: &str = "cursor";
pub const TOUCH: &str = "touch";
pub const GAMEPAD: &str = "gamepad";

/// The input that picks the finger of a Touch or the gamepad of a Gamepad, compiled in.
pub const DEVICE_INDEX: &str = "index";
/// A Gamepad's dead zone: the radius around the middle where a stick reads zero.
pub const DEAD_ZONE: &str = "dead_zone";
/// The dead zone a Gamepad has until it is edited.
pub const DEFAULT_DEAD_ZONE: f64 = 0.1;

/// Whether a node type reads live values. Those have no shader code of their own.
pub fn is_live_node(type_id: &str) -> bool {
    matches!(type_id, CURSOR | TOUCH | GAMEPAD) || super::tracking::is_tracking_node(type_id)
}

/// The output handles of a Gamepad's buttons, in the order of `GAMEPAD_BUTTONS`.
pub const GAMEPAD_BUTTON_HANDLES: [&str; 10] = [
    "south",
    "east",
    "west",
    "north",
    "left_bumper",
    "right_bumper",
    "select",
    "start",
    "left_stick_press",
    "right_stick_press",
];

/// The live name of a Gamepad's button output (`left_bumper`).
pub fn gamepad_button_name(index: usize, handle: &str) -> Option<String> {
    let at = GAMEPAD_BUTTON_HANDLES.iter().position(|h| *h == handle)?;
    Some(gamepad_name(
        index,
        &format!("button.{}", GAMEPAD_BUTTONS[at]),
    ))
}

fn gamepad_name(index: usize, channel: &str) -> String {
    frame_ir::live::gamepad(index, channel)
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
    vec![cursor, touch_node(), gamepad_node()]
}

/// An integer that is compiled in, within `0..count`: editing it recompiles, as it picks which
/// live names the plan reads.
fn device_index(count: usize) -> NodeInputDef {
    NodeInputDef::new(DEVICE_INDEX, "index", &[WgslType::I32]).control(InputControl::Number {
        min: Some(0.0),
        max: Some((count - 1) as f64),
        soft_min: None,
        soft_max: None,
        compiled: true,
    })
}

fn touch_node() -> NodeDescriptor {
    NodeDescriptor::new(TOUCH, "Touch", NodeCategory::Input)
        .aliases(&["Finger", "Multitouch", "Touch Screen"])
        .inputs(vec![device_index(TOUCH_FINGERS)])
        .defaults(NodeData::with_values([(DEVICE_INDEX, 0.0)]))
        .static_outputs()
        .outputs(vec![
            NodeOutputDef::new("position", "position", WgslType::Vec2f),
            NodeOutputDef::new("pixel", "pixel", WgslType::Vec2i),
            NodeOutputDef::new("down", "down", WgslType::Bool),
            NodeOutputDef::new("pressed", "pressed", WgslType::Bool),
            NodeOutputDef::new("pressure", "pressure", WgslType::F32),
            NodeOutputDef::new("id", "id", WgslType::I32),
            NodeOutputDef::new("count", "count", WgslType::I32),
        ])
}

fn gamepad_node() -> NodeDescriptor {
    let mut outputs = vec![
        NodeOutputDef::new("connected", "connected", WgslType::Bool),
        NodeOutputDef::new("left_stick", "left stick", WgslType::Vec2f),
        NodeOutputDef::new("right_stick", "right stick", WgslType::Vec2f),
        NodeOutputDef::new("left_trigger", "left trigger", WgslType::F32),
        NodeOutputDef::new("right_trigger", "right trigger", WgslType::F32),
        NodeOutputDef::new("dpad", "d-pad", WgslType::Vec2f),
    ];
    let labels = [
        "south",
        "east",
        "west",
        "north",
        "left bumper",
        "right bumper",
        "select",
        "start",
        "left stick press",
        "right stick press",
    ];
    for (handle, label) in GAMEPAD_BUTTON_HANDLES.iter().zip(labels) {
        outputs.push(NodeOutputDef::new(*handle, label, WgslType::Bool));
    }
    let dead_zone =
        NodeInputDef::new(DEAD_ZONE, "dead zone", &[WgslType::F32]).control(InputControl::Number {
            min: Some(0.0),
            max: Some(1.0),
            soft_min: None,
            soft_max: None,
            compiled: false,
        });
    NodeDescriptor::new(GAMEPAD, "Gamepad", NodeCategory::Input)
        .aliases(&[
            "Controller",
            "Joystick",
            "Xbox",
            "PlayStation",
            "Joypad",
            "A Button",
            "Cross",
        ])
        .inputs(vec![device_index(GAMEPADS), dead_zone])
        .defaults(NodeData::with_values([
            (DEVICE_INDEX, 0.0),
            (DEAD_ZONE, DEFAULT_DEAD_ZONE),
        ]))
        .static_outputs()
        .outputs(outputs)
}
