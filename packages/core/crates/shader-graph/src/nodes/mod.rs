//! The node registry: every node type's descriptor.

pub mod block;
pub(crate) mod buffer;
mod builders;
pub(crate) mod color_ramp;
pub(crate) mod compute;
pub mod cpu;
mod curve;
mod custom;
mod custom_compute;
mod dev;
pub(crate) mod dynamic;
pub mod live;
mod media;
mod render_texture;
mod standard;
mod texture;
pub mod tracking;

use rustc_hash::FxHashMap;
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

pub use buffer::*;
pub use builders::*;
pub use color_ramp::*;
pub use compute::*;
pub use custom::*;
pub use custom_compute::*;
pub use dynamic::*;
pub use media::*;
pub use render_texture::*;
pub use standard::{
    COMPONENT_COUNT, COMPONENT_COUNT_INPUT, FALLBACK, FALLBACK_DEFAULT, FALLBACK_VALUE,
};
pub use texture::*;

use crate::enums::{EnumDocument, MATCH, MATCH_SELECTOR};
use crate::graph::{GROUP_INPUT, GROUP_OUTPUT, GraphNode, GraphProject, NODE_GROUP};
use crate::types::{NodeData, NodeDescriptor};
use crate::zones::{build_zone_descriptor, is_zone_node_type};

/// Node types whose descriptor is built from their node, not registered.
pub const DYNAMIC_NODE_TYPES: [&str; 19] = [
    dev::ARRAY_RAMP,
    dev::ARRAY_SUM,
    GROUP_INPUT,
    GROUP_OUTPUT,
    crate::zones::REPEAT_INPUT,
    crate::zones::REPEAT_OUTPUT,
    crate::zones::SIMULATION_INPUT,
    crate::zones::SIMULATION_OUTPUT,
    crate::zones::PASS_REPEAT_INPUT,
    crate::zones::PASS_REPEAT_OUTPUT,
    crate::zones::COMPUTE_INPUT,
    crate::zones::COMPUTE_OUTPUT,
    NODE_GROUP,
    MATCH,
    INDEX_SWITCH,
    RENDER_TEXTURE,
    CUSTOM_WGSL,
    CUSTOM_COMPUTE,
    COLOR_RAMP,
];

struct Registry {
    ordered: Vec<Arc<NodeDescriptor>>,
    by_type: FxHashMap<String, Arc<NodeDescriptor>>,
}

static REGISTRY: LazyLock<Registry> = LazyLock::new(|| {
    let mut all = Vec::new();
    all.extend(standard::input_nodes());
    all.extend(live::live_nodes());
    all.extend(tracking::tracking_nodes());
    let mut math = standard::math_nodes();
    let after_pow = math
        .iter()
        .position(|d| d.type_id == "pow")
        .map_or(math.len(), |i| i + 1);
    math.insert(after_pow, curve::curve_node());
    all.extend(math);
    all.extend(standard::vector_nodes());
    all.extend(standard::logic_nodes());
    // Registered without a type family, so the add menu doesn't offer a Match
    // per type: one is of no use before an enum is linked to it.
    let mut match_node = build_match_descriptor(&[]);
    match_node.type_family = None;
    all.push(match_node);
    all.push(build_index_switch_descriptor(&NodeData::default()));
    all.push(width_switch_node());
    all.extend(standard::integer_nodes());
    all.extend(standard::converter_nodes());
    all.push(color_ramp::color_ramp_node());
    all.extend(standard::color_nodes());
    all.push(media::image_node());
    all.push(media::video_node());
    all.push(media::webcam_node());
    all.extend(texture::texture_nodes());
    all.push(buffer::read_buffer_descriptor());
    all.push(buffer::buffer_length_descriptor());
    all.push(compute::invocation_descriptor());
    all.push(compute::workgroup_share_descriptor());
    all.push(compute::workgroup_read_descriptor());
    all.push(build_render_texture_descriptor(&NodeData::default()));
    let mut misc = standard::misc_nodes();
    let after_reroute = misc
        .iter()
        .position(|d| d.type_id == "reroute")
        .map_or(0, |i| i + 1);
    misc.insert(
        after_reroute,
        build_custom_wgsl_descriptor(&NodeData::default()),
    );
    misc.insert(
        after_reroute + 1,
        build_custom_compute_descriptor(&NodeData::default()),
    );
    all.extend(misc);
    all.extend(block::block_nodes());
    all.extend(dev::dev_nodes());
    let ordered: Vec<_> = all
        .into_iter()
        .map(|mut d| {
            d.kernel = d.kernel.take().or_else(|| cpu::standard_kernel(&d.type_id));
            d.cpu = d
                .cpu
                .take()
                .or_else(|| d.kernel.clone().map(cpu::kernel_cpu))
                .or_else(|| cpu::standard_cpu(&d.type_id));
            Arc::new(d)
        })
        .collect();
    let by_type = ordered
        .iter()
        .map(|d| (d.type_id.clone(), d.clone()))
        .collect();
    Registry { ordered, by_type }
});

/// The registered descriptors, in the order the add menu lists them.
pub fn registered_nodes() -> &'static [Arc<NodeDescriptor>] {
    &REGISTRY.ordered
}

/// A registered node type's descriptor.
pub fn registered(node_type: &str) -> Option<Arc<NodeDescriptor>> {
    REGISTRY.by_type.get(node_type).cloned()
}

/// Whether `node_type` is a type a saved node may have.
pub fn is_known_node_type(node_type: &str) -> bool {
    REGISTRY.by_type.contains_key(node_type) || DYNAMIC_NODE_TYPES.contains(&node_type)
}

/// Default node data for a registered type.
pub fn default_data_for_type(node_type: &str) -> NodeData {
    registered(node_type)
        .map(|d| d.default_data.clone())
        .unwrap_or_default()
}

/// A node's descriptor: registered, or built from the node and its document.
pub fn resolve_descriptor(node: &GraphNode, project: &GraphProject) -> Arc<NodeDescriptor> {
    let doc = || project.document_of(&node.id);
    match node.node_type.as_str() {
        GROUP_INPUT => {
            let doc = doc();
            Arc::new(build_group_input_descriptor(
                doc.map_or(&[][..], |d| &d.inputs),
                doc.map_or(&[][..], |d| &d.type_variables),
            ))
        }
        GROUP_OUTPUT => {
            let doc = doc();
            Arc::new(build_group_output_descriptor(
                doc.map_or(&[][..], |d| &d.outputs),
                doc.map_or(&[][..], |d| &d.type_variables),
            ))
        }
        NODE_GROUP => {
            let constants = match node
                .definition_ref()
                .and_then(|reference| project.document(reference))
            {
                Some(definition) if definition.inputs.iter().any(takes_constant) => {
                    node_constants(node, project)
                }
                _ => BTreeMap::new(),
            };
            group_descriptor(node, project, &constants)
        }
        t if is_zone_node_type(t) => {
            let variables = doc().map_or(&[][..], |d| d.type_variables.as_slice());
            Arc::new(build_zone_descriptor(node, project, variables))
        }
        CUSTOM_WGSL => Arc::new(build_custom_wgsl_descriptor(&node.data)),
        CUSTOM_COMPUTE => Arc::new(build_custom_compute_descriptor(&node.data)),
        block::SPECTRUM => Arc::new(block::spectrum_descriptor(&node.data)),
        block::BANDS => Arc::new(block::bands_descriptor(&node.data)),
        dev::ARRAY_RAMP => Arc::new(dev::array_ramp_descriptor(&node.data)),
        dev::ARRAY_SUM => Arc::new(dev::array_sum_descriptor(&node.data)),
        COLOR_RAMP => Arc::new(build_color_ramp_descriptor(&node.data)),
        "curve" => Arc::new(curve::build_curve_descriptor(&node.data)),
        INDEX_SWITCH => Arc::new(build_index_switch_descriptor(&node.data)),
        RENDER_TEXTURE => Arc::new(build_render_texture_descriptor(&node.data)),
        MATCH => {
            let variants = doc()
                .and_then(|d| {
                    EnumDocument::of(d)
                        .enum_at(&node.id, MATCH_SELECTOR)
                        .map(<[_]>::to_vec)
                })
                .unwrap_or_default();
            Arc::new(build_match_descriptor(&variants))
        }
        other => registered(other)
            .or_else(|| registered("declare"))
            .expect("the registry has Declare"),
    }
}
