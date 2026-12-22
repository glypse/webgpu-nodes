//! The Custom Compute node: a WGSL compute kernel of its own. It is a pass
//! like a compute zone, whose body is the user's code instead of nodes, and
//! its outputs are textures written one texel per invocation.

use crate::codegen::{FRAGMENT_VAR, RUNTIME_INVOCATION_VAR, storage_texture_name};
use crate::nodes::custom::{custom_call, is_socket_name};
use crate::passes::{ItemSizeMode, default_size_values, item_size_handles, size_inputs};
use crate::types::{
    CustomSockets, HandleDef, HandleType, NodeCategory, NodeData, NodeDescriptor, NodeInputDef,
    NodeOutputDef, NodeSetting, NodeWidget, WgslCtx, WgslType, ZoneItem,
};
use crate::zones::{TEXELS_PER_WORKGROUP, TEXELS_SETTING, WORKGROUP_SETTING, WORKGROUP_SIZES};

pub const CUSTOM_COMPUTE: &str = "custom-compute";

pub const DEFAULT_COMPUTE_CODE: &str =
    "color = vec4f(1.0 - textureLoad(image, texel, 0).rgb, 1.0);";

/// Names the kernel's body is given as parameters, so no socket can take them.
/// See `kernel_statements` for what each is.
const KERNEL_NAMES: [&str; 6] = ["gid", "lid", "wid", "lindex", "texel", "size"];

pub fn default_compute_sockets() -> CustomSockets {
    CustomSockets {
        inputs: vec![HandleDef::new("image", "image", WgslType::Texture)],
        outputs: Vec::new(),
    }
}

/// The inputs of a Custom Compute node: its value and texture sockets, as Custom WGSL's
/// (its outputs are its items).
pub fn compute_input_sockets(data: &NodeData) -> CustomSockets {
    let mut sockets = data.sockets.clone().unwrap_or_else(default_compute_sockets);
    sockets.outputs.clear();
    sockets
}

pub fn compute_items(data: &NodeData) -> Vec<ZoneItem> {
    data.items.clone().unwrap_or_else(default_compute_items)
}

fn default_compute_items() -> Vec<ZoneItem> {
    let mut color = ZoneItem::new("color", "color", HandleType::Fixed(WgslType::Vec4f));
    color.format = Some(crate::passes::TextureFormat::Rgba16Float.id().to_owned());
    color.size = Some(ItemSizeMode::Scale.id().to_owned());
    vec![color]
}

/// Whether `name` can name a socket or an item of a Custom Compute node: a Custom WGSL
/// name that isn't one the kernel's body is given.
pub fn is_compute_name(name: &str) -> bool {
    is_socket_name(name) && !KERNEL_NAMES.contains(&name)
}

/// Whether every input and item of a Custom Compute node has a name the kernel can use,
/// and no two share one.
pub fn has_valid_compute_names(data: &NodeData) -> bool {
    let inputs = compute_input_sockets(data);
    let items = compute_items(data);
    let labels: Vec<&str> = inputs
        .inputs
        .iter()
        .map(|s| s.label.as_str())
        .chain(items.iter().map(|i| i.label.as_str()))
        .collect();
    labels.iter().all(|l| is_compute_name(l))
        && labels
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == labels.len()
}

/// A Custom Compute node: its inputs, its items as texture outputs with their sizes, and
/// the workgroup, texel and domain settings of a compute zone.
pub fn build_custom_compute_descriptor(data: &NodeData) -> NodeDescriptor {
    let inputs = compute_input_sockets(data);
    let items = compute_items(data);
    let mut node_inputs: Vec<NodeInputDef> = inputs
        .inputs
        .iter()
        .map(|s| {
            let mut input = NodeInputDef::new(s.id.clone(), s.label.clone(), &[s.ty]);
            // A value is the same for the whole frame: a pixel value can't be linked to it.
            input.frame = !s.ty.is_texture();
            input
        })
        .collect();
    for item in &items {
        let mode = ItemSizeMode::parse(item.size.as_deref());
        node_inputs.extend(size_inputs(
            &item_size_handles(&item.id),
            mode,
            Some(&item.label),
        ));
    }
    let outputs = items
        .iter()
        .map(|i| NodeOutputDef::new(i.id.clone(), i.label.clone(), WgslType::Texture))
        .collect();
    let sizes = items.iter().filter_map(|item| {
        let mode = ItemSizeMode::parse(item.size.as_deref())?;
        Some(default_size_values(&item_size_handles(&item.id), mode))
    });
    let defaults = NodeData {
        values: sizes.flatten().collect(),
        code: Some(DEFAULT_COMPUTE_CODE.to_owned()),
        sockets: Some(default_compute_sockets()),
        items: Some(default_compute_items()),
        ..Default::default()
    };
    let sockets = kernel_sockets(data);
    let mut descriptor = NodeDescriptor::new(CUSTOM_COMPUTE, "Custom Compute", NodeCategory::Misc)
        .aliases(&["Compute Shader", "Kernel", "GLSL TOP compute"])
        .inputs(node_inputs)
        .outputs(outputs)
        .settings(vec![
            NodeSetting::new(WORKGROUP_SETTING, "Workgroup", &WORKGROUP_SIZES),
            NodeSetting::new(TEXELS_SETTING, "Texels", &TEXELS_PER_WORKGROUP),
        ])
        .defaults(defaults)
        .static_outputs()
        .wgsl(move |ctx| kernel_statements(ctx, &sockets));
    descriptor.widget = Some(NodeWidget::Code);
    descriptor
}

/// The names a kernel's code reads and writes: its inputs, and its items as values of their type.
fn kernel_sockets(data: &NodeData) -> CustomSockets {
    CustomSockets {
        inputs: compute_input_sockets(data).inputs,
        outputs: compute_items(data)
            .into_iter()
            .map(|item| {
                let ty = item.ty.fixed().unwrap_or(WgslType::F32);
                HandleDef::new(item.id, item.label, ty)
            })
            .collect(),
    }
}

/// The variable holding what a kernel's code gave the item `label`, for the node's variable `node`.
pub fn kernel_output_variable(node: &str, label: &str) -> String {
    format!("{node}_{label}")
}

/// The statements of a kernel in the pass dispatching it: its code called once per
/// invocation, and each item's value bound. Other passes read its textures.
fn kernel_statements(ctx: &mut WgslCtx<'_>, sockets: &CustomSockets) -> Vec<String> {
    let Some([x, y]) = ctx.workgroup else {
        return Vec::new();
    };
    let at = |field: &str| format!("{RUNTIME_INVOCATION_VAR}.{field}");
    let (local, workgroup) = (at("local"), at("workgroup"));
    let domain = storage_texture_name(ctx.domain_storage.unwrap_or(0));
    let given = vec![
        (
            "gid",
            "vec3u",
            format!("vec3u({workgroup} * vec2u({x}u, {y}u) + {local}, 0u)"),
        ),
        ("lid", "vec3u", format!("vec3u({local}, 0u)")),
        ("wid", "vec3u", format!("vec3u({workgroup}, 0u)")),
        ("lindex", "u32", at("local_index")),
        ("texel", "vec2u", format!("vec2u({FRAGMENT_VAR}.position)")),
        (
            "size",
            "vec2u",
            format!("vec2u(textureDimensions({domain}))"),
        ),
    ];
    let node = ctx.var_name.clone();
    let bound = |s: &HandleDef, value: String| {
        format!("let {} = {value};", kernel_output_variable(&node, &s.label))
    };
    let call = custom_call(ctx, sockets, given);
    let outputs = sockets.outputs.iter();
    match call {
        Some(call) => std::iter::once(format!("let {node} = {call};"))
            .chain(outputs.map(|s| bound(s, format!("{node}.{}", s.label))))
            .collect(),
        None => outputs.map(|s| bound(s, s.ty.zero())).collect(),
    }
}
