//! The Invocation node: what a compute zone's invocation knows of its place in the dispatch.

use crate::codegen::{RUNTIME_INVOCATION_VAR, storage_texture_name};
use crate::types::{NodeCategory, NodeDescriptor, NodeOutputDef, WgslType};

pub const INVOCATION: &str = "invocation";
pub const INVOCATION_LOCAL: &str = "local";
pub const INVOCATION_WORKGROUP: &str = "workgroup";
pub const INVOCATION_LOCAL_INDEX: &str = "localIndex";
pub const INVOCATION_WORKGROUP_SIZE: &str = "workgroupSize";
pub const INVOCATION_DOMAIN_SIZE: &str = "domainSize";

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
            let value = |handle: &str| match handle {
                INVOCATION_LOCAL => field("local"),
                INVOCATION_WORKGROUP => field("workgroup"),
                INVOCATION_LOCAL_INDEX => field("local_index"),
                INVOCATION_WORKGROUP_SIZE => field("workgroup_size"),
                // The dispatch covers the zone's first item, which is also the frame value's size.
                _ => format!("vec2u(textureDimensions({}))", storage_texture_name(0)),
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
