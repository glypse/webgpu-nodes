//! The Invocation node: what a compute zone's invocation knows of its place in the dispatch.

use crate::codegen::{FRAME_VAR, RUNTIME_INVOCATION_VAR, storage_texture_name};
use crate::types::{NodeCategory, NodeDescriptor, NodeInputDef, NodeOutputDef, WgslType};

pub const INVOCATION: &str = "invocation";
pub const INVOCATION_LOCAL: &str = "local";
pub const INVOCATION_WORKGROUP: &str = "workgroup";
pub const INVOCATION_LOCAL_INDEX: &str = "local_index";
pub const INVOCATION_WORKGROUP_SIZE: &str = "workgroup_size";
pub const INVOCATION_DOMAIN_SIZE: &str = "domain_size";

/// The Invocation node. Its values exist only inside a compute zone; elsewhere its links are invalid.
pub(super) fn invocation_descriptor() -> NodeDescriptor {
    NodeDescriptor::new(INVOCATION, "Invocation", NodeCategory::Zone)
        .outputs(vec![
            NodeOutputDef::new(INVOCATION_LOCAL, "local", WgslType::Vec2u),
            NodeOutputDef::new(INVOCATION_WORKGROUP, "workgroup", WgslType::Vec2u),
            NodeOutputDef::new(INVOCATION_LOCAL_INDEX, "local index", WgslType::U32),
            NodeOutputDef::new(INVOCATION_WORKGROUP_SIZE, "workgroup size", WgslType::Vec2u),
            NodeOutputDef::new(INVOCATION_DOMAIN_SIZE, "domain size", WgslType::Vec2u),
        ])
        .static_outputs()
        .wgsl(|ctx| {
            let field = |name: &str| format!("{RUNTIME_INVOCATION_VAR}.{name}");
            let size = match ctx.workgroup {
                Some([x, y]) => format!("vec2u({x}u, {y}u)"),
                None => field("workgroup_size"),
            };
            let value = |handle: &str| match handle {
                INVOCATION_LOCAL => field("local"),
                INVOCATION_WORKGROUP => field("workgroup"),
                INVOCATION_LOCAL_INDEX => field("local_index"),
                INVOCATION_WORKGROUP_SIZE => size.clone(),
                _ => match ctx.domain_storage {
                    Some(index) => {
                        format!("vec2u(textureDimensions({}))", storage_texture_name(index))
                    }
                    // A compute pass's resolution is what it's dispatched over.
                    None => format!("vec2u({FRAME_VAR}.resolution)"),
                },
            };
            [
                INVOCATION_LOCAL,
                INVOCATION_WORKGROUP,
                INVOCATION_LOCAL_INDEX,
                INVOCATION_WORKGROUP_SIZE,
                INVOCATION_DOMAIN_SIZE,
            ]
            .iter()
            .map(|handle| format!("let {} = {};", ctx.output_var(handle), value(handle)))
            .collect()
        })
}

pub const WORKGROUP_SHARE: &str = "workgroup-share";
pub const WORKGROUP_READ: &str = "workgroup-read";
/// The socket of workgroup memory: a Share's output, a Read's input.
pub const SHARED_HANDLE: &str = "shared";
pub const SHARE_VALUE: &str = "value";
pub const READ_INDEX: &str = "index";
const READ_VALUE: &str = "value";

/// Workgroup Share: each invocation writes its value at its local index of
/// workgroup memory. Barriers before and after the write make every invocation's
/// write visible to every read after it, and every invocation reaches both.
pub(super) fn workgroup_share_descriptor() -> NodeDescriptor {
    NodeDescriptor::new(WORKGROUP_SHARE, "Workgroup Share", NodeCategory::Zone)
        .inputs(vec![NodeInputDef::new(
            SHARE_VALUE,
            "value",
            &WgslType::ALL,
        )])
        .outputs(vec![NodeOutputDef::new(
            SHARED_HANDLE,
            "shared",
            WgslType::Shared,
        )])
        .static_outputs()
        .wgsl(|ctx| {
            let element = ctx.input_type(SHARE_VALUE).value_type();
            let array = ctx.workgroup_array(element);
            let value = ctx.promote_input(SHARE_VALUE);
            vec![
                "workgroupBarrier();".to_owned(),
                format!("{array}[{RUNTIME_INVOCATION_VAR}.local_index] = {value};"),
                "workgroupBarrier();".to_owned(),
            ]
        })
}

/// Workgroup Read: the value of workgroup memory at `index`, clamped to its
/// length, of the Share's value type.
pub(super) fn workgroup_read_descriptor() -> NodeDescriptor {
    NodeDescriptor::new(WORKGROUP_READ, "Workgroup Read", NodeCategory::Zone)
        .inputs(vec![
            NodeInputDef::new(SHARED_HANDLE, "shared", &[WgslType::Shared]),
            NodeInputDef::new(READ_INDEX, "index", &[WgslType::U32]),
        ])
        .outputs(vec![NodeOutputDef::new(READ_VALUE, "value", WgslType::F32)])
        .static_outputs()
        .wgsl(|ctx| {
            let Some(array) = ctx.operands(SHARED_HANDLE).first().cloned() else {
                return Vec::new();
            };
            let index = ctx.promote_input(READ_INDEX);
            let invocations = match ctx.workgroup {
                Some([x, y]) => format!("{}u", x * y),
                None => format!(
                    "({RUNTIME_INVOCATION_VAR}.workgroup_size.x * {RUNTIME_INVOCATION_VAR}.workgroup_size.y)"
                ),
            };
            let element = format!("{array}[min({index}, {invocations} - 1u)]");
            let value = ctx.output_var(READ_VALUE);
            if ctx.workgroup_uniform {
                vec![format!("let {value} = workgroupUniformLoad(&{element});")]
            } else {
                vec![format!("let {value} = {element};")]
            }
        })
}
