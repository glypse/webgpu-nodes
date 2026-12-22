//! The nodes reading a buffer.

use crate::types::{
    BufferElement, NodeCategory, NodeDescriptor, NodeInputDef, NodeOutputDef, WgslType,
};

pub const READ_BUFFER: &str = "read-buffer";
pub const BUFFER_LENGTH: &str = "buffer-length";
/// Read Buffer's and Buffer Length's buffer input.
pub const BUFFER_INPUT: &str = "buffer";
pub const BUFFER_INDEX: &str = "index";
pub const BUFFER_VALUE: &str = "value";
pub const BUFFER_LENGTH_OUTPUT: &str = "length";

fn buffer_input() -> NodeInputDef {
    let types = BufferElement::ALL.map(WgslType::Buffer);
    NodeInputDef::new(BUFFER_INPUT, "buffer", &types)
}

/// A buffer's element at `index`, clamped to the last one.
pub(super) fn read_buffer_descriptor() -> NodeDescriptor {
    NodeDescriptor::new(READ_BUFFER, "Read Buffer", NodeCategory::Texture)
        .aliases(&[
            "Buffer Read",
            "Array Element",
            "Load Buffer",
            "Storage Buffer",
        ])
        .inputs(vec![
            buffer_input(),
            NodeInputDef::new(BUFFER_INDEX, "index", &[WgslType::U32]),
        ])
        .outputs(vec![NodeOutputDef::new(
            BUFFER_VALUE,
            "value",
            WgslType::F32,
        )])
        .static_outputs()
        .wgsl(|ctx| {
            let value = ctx.output_var(BUFFER_VALUE);
            let Some(buffer) = ctx.operands(BUFFER_INPUT).first().cloned() else {
                return vec![format!("let {value} = {};", ctx.output_type.zero())];
            };
            let index = ctx.promote_input(BUFFER_INDEX);
            vec![format!(
                "let {value} = {buffer}[min({index}, arrayLength(&{buffer}) - 1u)];"
            )]
        })
}

/// How many elements a buffer has.
pub(super) fn buffer_length_descriptor() -> NodeDescriptor {
    NodeDescriptor::new(BUFFER_LENGTH, "Buffer Length", NodeCategory::Texture)
        .aliases(&["Array Length", "arrayLength", "Buffer Size"])
        .inputs(vec![buffer_input()])
        .outputs(vec![NodeOutputDef::new(
            BUFFER_LENGTH_OUTPUT,
            "length",
            WgslType::U32,
        )])
        .static_outputs()
        .wgsl(|ctx| {
            let length = ctx.output_var(BUFFER_LENGTH_OUTPUT);
            match ctx.operands(BUFFER_INPUT).first() {
                Some(buffer) => vec![format!("let {length} = arrayLength(&{buffer});")],
                None => vec![format!("let {length} = 0u;")],
            }
        })
}
