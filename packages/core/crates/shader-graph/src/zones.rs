//! Zones: a pair of nodes that bound a region of the graph. The output
//! node owns the item list (`data.items`); the input node points at its
//! partner with `data.paired_output`. Item handle ids are shared by both.
//!
//! A repeat zone loops within one pixel's computation:
//!
//! ```text
//! Repeat Input  -- inputs:  iterations, initial value of every state item
//!               \- outputs: iteration index, current value of every item
//! Repeat Output -- inputs:  next value of every item
//!               \- outputs: final value of every item
//! ```
//!
//! A simulation zone steps once per frame, its state kept per pixel between
//! frames. A passes zone steps like one, as many times as it's told within
//! a frame, its items kept in textures between iterations.
//!
//! Which nodes are *inside* a zone is derived from the links, never stored:
//! anything downstream of the zone's input is computed in it.
//!
//! A simulation's and a passes zone's items may be textures: WGSL can't
//! carry one through a loop, but a texture of the previous step is kept.

use indexmap::{IndexMap, IndexSet};
use std::cell::RefCell;
use std::rc::Rc;

use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::graph::{GraphDocument, GraphEdge, GraphNode, GraphProject};
use crate::library::SharedFacts;
use crate::nodes::{INVOCATION, SHARED_HANDLE, WORKGROUP_READ, WORKGROUP_SHARE};
use crate::passes::{ItemSizeMode, item_size_handles, size_inputs};
use crate::types::{
    BufferElement, HandleType, InputValue, NodeCategory, NodeData, NodeDescriptor, NodeInputDef,
    NodeOutputDef, NodeSetting, TypeResolver, TypeVariable, WgslType, ZoneItem, bound_type,
};

pub const REPEAT_INPUT: &str = "repeat-input";
pub const REPEAT_OUTPUT: &str = "repeat-output";
pub const SIMULATION_INPUT: &str = "simulation-input";
pub const SIMULATION_OUTPUT: &str = "simulation-output";
pub const PASS_REPEAT_INPUT: &str = "pass-repeat-input";
pub const PASS_REPEAT_OUTPUT: &str = "pass-repeat-output";
pub const COMPUTE_INPUT: &str = "compute-input";
pub const COMPUTE_OUTPUT: &str = "compute-output";

/// Compute Input's outputs: the texel the invocation stands for, and its centre's UV.
pub const TEXEL_HANDLE: &str = "texel";
pub const COMPUTE_FROM_HANDLE: &str = "from";
pub const UV_HANDLE: &str = "uv";
/// Compute Output's settings: the workgroup's size, and the texels each workgroup covers.
pub const WORKGROUP_SETTING: &str = "workgroupSize";
pub const TEXELS_SETTING: &str = "texelsPerWorkgroup";
/// Compute Output's setting naming the item the dispatch covers (its size is the dispatch's);
/// absent, the first texture item. `DOMAIN_OF_SIZE` gives it a size of its own.
pub const DOMAIN_SETTING: &str = "domain";
/// The domain setting's value for a dispatch over the `domain size` input.
pub const DOMAIN_OF_SIZE: &str = "size";
/// Compute Output's input of the texels its dispatch covers, when not those of an item.
pub const DOMAIN_SIZE_HANDLE: &str = "domain_size";
pub const DEFAULT_DOMAIN_SIZE: f64 = 256.0;
pub const DEFAULT_BUFFER_LENGTH: f64 = 256.0;

/// The input of the element an invocation writes of the buffer item `item`.
pub fn buffer_index_handle(item: &str) -> String {
    format!("index:{item}")
}

/// The input of the elements the buffer item `item` has.
pub fn buffer_length_handle(item: &str) -> String {
    format!("length:{item}")
}

/// The input of the texel an invocation writes of the texture item `item`, when not its own.
pub fn texture_position_handle(item: &str) -> String {
    format!("position:{item}")
}

/// What a buffer item's buffer is made of; `None` for any other item.
pub fn item_buffer_element(item: &ZoneItem) -> Option<BufferElement> {
    item.buffer?;
    item.ty.fixed().and_then(BufferElement::of)
}

/// The element of a simulation's or passes zone's item that is a buffer, its `ty` being the
/// buffer itself; `None` for any other item.
pub fn kept_buffer_element(item: &ZoneItem) -> Option<BufferElement> {
    match (item.buffer, item.ty.fixed()) {
        (None, Some(WgslType::Buffer(element))) => Some(element),
        _ => None,
    }
}

/// Whether an item is a buffer, in any zone: it has a length, not a texture's format and size.
pub fn is_buffer_item(item: &ZoneItem) -> bool {
    item.buffer.is_some() || kept_buffer_element(item).is_some()
}

/// Whether a compute zone with these items and domain setting has a `domain size`
/// input: it asks for one, or has no texture to cover.
pub fn has_domain_size(items: &[ZoneItem], domain: Option<&str>) -> bool {
    !items.is_empty()
        && (domain == Some(DOMAIN_OF_SIZE) || items.iter().all(|i| i.buffer.is_some()))
}

/// The workgroup a compute zone starts with, and the texels it covers when not set.
pub const DEFAULT_WORKGROUP: &str = "8x8";
/// The workgroup sizes a compute zone offers, as `WxH` setting values (the first is the default).
/// Each has at most 256 invocations, WebGPU's default limit.
pub const WORKGROUP_SIZES: [(&str, &str); 3] =
    [("8x8", "8 × 8"), ("4x4", "4 × 4"), ("16x16", "16 × 16")];
/// The texels a workgroup covers: the workgroup's size by default, and invocations past the
/// texels a workgroup covers repeat its last one.
pub const TEXELS_PER_WORKGROUP: [(&str, &str); 5] = [
    ("8x8", "8 × 8"),
    ("1x1", "1 × 1"),
    ("2x2", "2 × 2"),
    ("4x4", "4 × 4"),
    ("16x16", "16 × 16"),
];

/// Why a compute zone's settings can't be run, in the model's words; `items` are the ids of the
/// zone's texture items. Texels that are absent are the workgroup's size, as the dispatch covers them.
pub fn check_compute_settings(
    settings: &BTreeMap<String, String>,
    items: &[&str],
) -> Result<(), String> {
    let workgroup_value = settings
        .get(WORKGROUP_SETTING)
        .map_or(DEFAULT_WORKGROUP, String::as_str);
    if !WORKGROUP_SIZES
        .iter()
        .any(|(option, _)| *option == workgroup_value)
    {
        return Err(format!("\"{workgroup_value}\" isn't a workgroup size"));
    }
    let texels_value = settings
        .get(TEXELS_SETTING)
        .map_or(workgroup_value, String::as_str);
    if !TEXELS_PER_WORKGROUP
        .iter()
        .any(|(option, _)| *option == texels_value)
    {
        return Err(format!("\"{texels_value}\" isn't a texel count"));
    }
    if let Some(domain) = settings.get(DOMAIN_SETTING)
        && domain != DOMAIN_OF_SIZE
        && !items.contains(&domain.as_str())
    {
        return Err(format!("\"{domain}\" isn't an item of the zone"));
    }
    let workgroup = parse_size_setting(workgroup_value);
    let texels = parse_size_setting(texels_value);
    if texels[0] > workgroup[0] || texels[1] > workgroup[1] {
        let label = |options: &[(&str, &str)], v: &str| {
            options
                .iter()
                .find(|(option, _)| *option == v)
                .map(|(_, label)| (*label).to_owned())
                .unwrap_or_default()
        };
        let texels_label = label(&TEXELS_PER_WORKGROUP, texels_value);
        let workgroup_label = label(&WORKGROUP_SIZES, workgroup_value);
        return Err(format!(
            "Texels per workgroup ({texels_label}) can't be more than the workgroup ({workgroup_label}): lower the texels first"
        ));
    }
    Ok(())
}

/// A `WxH` setting value as a size, the default when it's malformed.
pub fn parse_size_setting(value: &str) -> [u32; 2] {
    let parsed = value.split_once('x').and_then(|(w, h)| {
        let (w, h) = (w.parse::<u32>().ok()?, h.parse::<u32>().ok()?);
        (w > 0 && h > 0).then_some([w, h])
    });
    parsed.unwrap_or([8, 8])
}

/// Repeat Input's iteration count input.
pub const ITERATIONS_HANDLE: &str = "iterations";
/// Repeat Input's current-iteration-index output.
pub const ITERATION_HANDLE: &str = "iteration";
/// Simulation Input's output: seconds since the previous frame's step.
pub const DELTA_TIME_HANDLE: &str = "delta-time";
/// Simulation Output's input: keep the previous frame's state.
pub const SKIP_HANDLE: &str = "skip";
/// Virtual handle: dropping a link on it creates a new state item.
pub const NEW_ITEM_HANDLE: &str = "__new_item__";
pub const DEFAULT_ITERATIONS: i32 = 1;
pub const DEFAULT_MAX_ITERATIONS: u32 = 1024;
pub use crate::graph::{MAX_ITERATIONS, MAX_PASS_ITERATIONS};
/// The most iterations an unrolled repeat zone emits. A zone asking for more compiles as a loop, and is a diagnostic.
pub const MAX_UNROLL_ITERATIONS: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ZoneKind {
    Repeat,
    Simulation,
    /// Repeats passes, not a pixel's computation: stepped like a simulation,
    /// as many times as it's told within one frame, its items kept in
    /// textures between iterations.
    Passes,
    /// One dispatch of a compute pass: the nodes in it run once per invocation,
    /// each invocation computing one texel of the zone's items.
    Compute,
}

impl ZoneKind {
    /// The kind's name in the saved format.
    pub fn id(self) -> &'static str {
        match self {
            ZoneKind::Repeat => "repeat",
            ZoneKind::Simulation => "simulation",
            ZoneKind::Passes => "passes",
            ZoneKind::Compute => "compute",
        }
    }

    pub fn boundaries(self) -> (&'static str, &'static str) {
        match self {
            ZoneKind::Repeat => (REPEAT_INPUT, REPEAT_OUTPUT),
            ZoneKind::Simulation => (SIMULATION_INPUT, SIMULATION_OUTPUT),
            ZoneKind::Passes => (PASS_REPEAT_INPUT, PASS_REPEAT_OUTPUT),
            ZoneKind::Compute => (COMPUTE_INPUT, COMPUTE_OUTPUT),
        }
    }
}

pub fn is_zone_node_type(ty: &str) -> bool {
    zone_kind_of(ty).is_some()
}

/// The kind of zone a node type bounds, if it's a zone node.
pub fn zone_kind_of(ty: &str) -> Option<ZoneKind> {
    match ty {
        REPEAT_INPUT | REPEAT_OUTPUT => Some(ZoneKind::Repeat),
        SIMULATION_INPUT | SIMULATION_OUTPUT => Some(ZoneKind::Simulation),
        PASS_REPEAT_INPUT | PASS_REPEAT_OUTPUT => Some(ZoneKind::Passes),
        COMPUTE_INPUT | COMPUTE_OUTPUT => Some(ZoneKind::Compute),
        _ => None,
    }
}

pub fn is_zone_input(ty: &str) -> bool {
    ty == REPEAT_INPUT || ty == SIMULATION_INPUT || ty == PASS_REPEAT_INPUT || ty == COMPUTE_INPUT
}

pub fn is_zone_output(ty: &str) -> bool {
    ty == REPEAT_OUTPUT
        || ty == SIMULATION_OUTPUT
        || ty == PASS_REPEAT_OUTPUT
        || ty == COMPUTE_OUTPUT
}

/// The id of the zone output a zone input is paired with.
pub fn paired_output_id(node: &GraphNode) -> Option<&str> {
    if is_zone_input(&node.node_type) {
        node.data.paired_output.as_deref()
    } else {
        None
    }
}

/// The zone input paired with the zone output `output_id`, among `nodes`.
pub fn paired_input<'a>(nodes: &'a [GraphNode], output_id: &str) -> Option<&'a GraphNode> {
    nodes
        .iter()
        .find(|n| is_zone_input(&n.node_type) && n.data.paired_output.as_deref() == Some(output_id))
}

/// Whether a zone keeps its items in textures: a repeat zone's live in one pixel's computation.
pub fn keeps_textures(kind: Option<ZoneKind>) -> bool {
    matches!(kind, Some(ZoneKind::Simulation | ZoneKind::Passes))
}

/// Whether a zone's items are textures, with a format and a size: a simulation's or
/// passes zone's items are kept in textures, and a compute zone's are written as them.
pub fn has_texture_items(kind: Option<ZoneKind>) -> bool {
    keeps_textures(kind) || kind == Some(ZoneKind::Compute)
}

/// Whether a zone of `kind` can carry `item`: a repeat zone's items are never textures or
/// buffers, and a compute zone's buffers have elements their mode takes.
pub fn carries_item(kind: Option<ZoneKind>, item: &ZoneItem) -> bool {
    if let Some(mode) = item.buffer {
        return kind == Some(ZoneKind::Compute)
            && item_buffer_element(item).is_some_and(|element| mode.takes(element));
    }
    item.ty
        .fixed()
        .is_none_or(|t| keeps_textures(kind) || !t.is_resource())
}

/// The state items declared on a zone output node. A repeat zone has none
/// of a texture's: those a file gives it are left out.
pub fn zone_items(output: Option<&GraphNode>) -> Vec<ZoneItem> {
    let kind = output.and_then(|n| zone_kind_of(&n.node_type));
    let items = output
        .and_then(|n| n.data.items.clone())
        .unwrap_or_default();
    items
        .into_iter()
        .filter(|i| carries_item(kind, i))
        .collect()
}

/// The boundary node holding a zone's item size inputs: a passes zone's
/// output, so sizes can read the zone's own iteration, else its input. A
/// compute zone's items are sized by its output, which takes their values.
pub fn size_node_of<'a, T>(kind: ZoneKind, input: &'a T, output: &'a T) -> &'a T {
    match kind {
        ZoneKind::Passes | ZoneKind::Compute => output,
        _ => input,
    }
}

/// The safety cap applied to a zone's iteration count.
pub fn zone_max_iterations(input: &GraphNode) -> u32 {
    if input.is(PASS_REPEAT_INPUT) {
        return MAX_PASS_ITERATIONS;
    }
    input
        .data
        .max_iterations
        .unwrap_or(DEFAULT_MAX_ITERATIONS)
        .min(MAX_ITERATIONS)
}

pub fn is_inferred_item(item: &ZoneItem) -> bool {
    item.ty.is_inferred()
}

/// The family of an inferred item's sockets, in the `types` of both zone
/// nodes: the zone input's takes the type of the item's initial value, the
/// zone output's is forced to it.
pub fn inferred_item_family(item_id: &str) -> String {
    format!("inferred:{item_id}")
}

/// An item's input: a variable's items share its family, which takes the type
/// it's bound to; an inferred item's is in a family of its own. A texture
/// item's values are colours, computed per pixel like any other.
fn item_input(item: &ZoneItem, variables: &[TypeVariable]) -> NodeInputDef {
    let (id, label) = (item.id.clone(), item.label.clone());
    match &item.ty {
        HandleType::Fixed(t) => NodeInputDef::new(id, label, &[t.value_type()]),
        HandleType::Inferred => {
            NodeInputDef::new(id.clone(), label, &WgslType::ALL).family(inferred_item_family(&id))
        }
        HandleType::Variable { variable } => {
            let types = variables
                .iter()
                .find(|v| &v.id == variable)
                .map_or_else(|| vec![WgslType::F32], |v| v.types.clone());
            let mut input = NodeInputDef::new(id, label, &types);
            input.family = Some(variable.clone());
            input
        }
    }
}

fn item_output(item: &ZoneItem, variables: &[TypeVariable]) -> NodeOutputDef {
    NodeOutputDef::new(
        item.id.clone(),
        item.label.clone(),
        bound_type(&item.ty, variables, &BTreeMap::new()).unwrap_or(WgslType::F32),
    )
}

/// The inputs sizing a simulation's or passes zone's items: a texture item's size, or a
/// buffer item's length.
fn state_size_inputs(items: &[ZoneItem], inputs: &mut Vec<NodeInputDef>, data: &mut NodeData) {
    for item in items {
        if kept_buffer_element(item).is_some() {
            push_length_input(item, inputs, data);
            continue;
        }
        let mode = ItemSizeMode::parse(item.size.as_deref());
        inputs.extend(size_inputs(
            &item_size_handles(&item.id),
            mode,
            Some(&item.label),
        ));
    }
}

/// Adds the `domain size` input of a dispatch with a size of its own.
pub(crate) fn push_domain_size_input(inputs: &mut Vec<NodeInputDef>, data: &mut NodeData) {
    let mut input = NodeInputDef::new(DOMAIN_SIZE_HANDLE, "domain size", &[WgslType::Vec2i]);
    input.frame = true;
    inputs.push(input);
    data.values.insert(
        DOMAIN_SIZE_HANDLE.to_owned(),
        InputValue::vector(&[DEFAULT_DOMAIN_SIZE, DEFAULT_DOMAIN_SIZE]),
    );
}

pub(crate) fn push_length_input(
    item: &ZoneItem,
    inputs: &mut Vec<NodeInputDef>,
    data: &mut NodeData,
) {
    let id = buffer_length_handle(&item.id);
    let mut input = NodeInputDef::new(
        id.clone(),
        format!("{} length", item.label),
        &[WgslType::I32],
    );
    input.frame = true;
    inputs.push(input);
    data.values
        .insert(id, InputValue::from(DEFAULT_BUFFER_LENGTH));
}

fn base(ty: &str, label: &str) -> NodeDescriptor {
    let mut d = NodeDescriptor::new(ty, label, NodeCategory::Zone)
        .hidden()
        .static_outputs();
    d.wgsl = Arc::new(|_| Vec::new());
    d
}

/// The descriptor of a zone node. `variables`: the type variables of the
/// document the zone is in.
pub fn build_zone_descriptor(
    node: &GraphNode,
    project: &GraphProject,
    variables: &[TypeVariable],
) -> NodeDescriptor {
    let output_node = || paired_output_id(node).and_then(|id| project.resolve_node(id));
    match node.node_type.as_str() {
        REPEAT_INPUT => {
            let items = zone_items(output_node());
            let mut inputs = vec![NodeInputDef::new(
                ITERATIONS_HANDLE,
                "Iterations",
                &[WgslType::I32],
            )];
            inputs.extend(items.iter().map(|i| item_input(i, variables)));
            let mut outputs = vec![NodeOutputDef::new(
                ITERATION_HANDLE,
                "Iteration",
                WgslType::I32,
            )];
            outputs.extend(items.iter().map(|i| item_output(i, variables)));
            let mut data = NodeData::with_values([(ITERATIONS_HANDLE, DEFAULT_ITERATIONS)]);
            data.max_iterations = Some(DEFAULT_MAX_ITERATIONS);
            base(REPEAT_INPUT, "Repeat Input")
                .inputs(inputs)
                .outputs(outputs)
                .defaults(data)
        }
        SIMULATION_INPUT => {
            let items = zone_items(output_node());
            let mut outputs = vec![NodeOutputDef::new(
                DELTA_TIME_HANDLE,
                "Delta Time",
                WgslType::F32,
            )];
            outputs.extend(items.iter().map(|i| item_output(i, variables)));
            let mut inputs: Vec<NodeInputDef> =
                items.iter().map(|i| item_input(i, variables)).collect();
            let mut data = NodeData::default();
            state_size_inputs(&items, &mut inputs, &mut data);
            base(SIMULATION_INPUT, "Simulation Input")
                .inputs(inputs)
                .outputs(outputs)
                .defaults(data)
        }
        SIMULATION_OUTPUT => {
            let items = zone_items(Some(node));
            let mut skip = NodeInputDef::new(SKIP_HANDLE, "Skip", &[WgslType::Bool]);
            // A buffer has no pixel to skip at: the whole frame keeps it or doesn't.
            skip.frame = items.iter().any(|i| kept_buffer_element(i).is_some());
            let mut inputs = vec![skip];
            inputs.extend(items.iter().map(|i| item_input(i, variables)));
            let mut data = NodeData::with_values([(SKIP_HANDLE, false)]);
            data.items = Some(Vec::new());
            base(SIMULATION_OUTPUT, "Simulation Output")
                .inputs(inputs)
                .outputs(items.iter().map(|i| item_output(i, variables)).collect())
                .defaults(data)
        }
        PASS_REPEAT_INPUT => {
            let items = zone_items(output_node());
            let mut iterations =
                NodeInputDef::new(ITERATIONS_HANDLE, "Iterations", &[WgslType::I32]);
            iterations.frame = true;
            let mut inputs = vec![iterations];
            inputs.extend(items.iter().map(|i| item_input(i, variables)));
            let mut outputs = vec![NodeOutputDef::new(
                ITERATION_HANDLE,
                "Iteration",
                WgslType::I32,
            )];
            outputs.extend(items.iter().map(|i| item_output(i, variables)));
            let data = NodeData::with_values([(ITERATIONS_HANDLE, DEFAULT_ITERATIONS)]);
            base(PASS_REPEAT_INPUT, "Repeat Passes Input")
                .inputs(inputs)
                .outputs(outputs)
                .defaults(data)
        }
        PASS_REPEAT_OUTPUT => {
            // Here and not on the input, so an item can be sized by the iteration it's written in.
            let items = zone_items(Some(node));
            let mut inputs: Vec<NodeInputDef> =
                items.iter().map(|i| item_input(i, variables)).collect();
            let mut data = NodeData {
                items: Some(Vec::new()),
                ..Default::default()
            };
            state_size_inputs(&items, &mut inputs, &mut data);
            base(PASS_REPEAT_OUTPUT, "Repeat Passes Output")
                .inputs(inputs)
                .outputs(items.iter().map(|i| item_output(i, variables)).collect())
                .defaults(data)
        }
        COMPUTE_INPUT => {
            // Nothing reaches a compute zone's input but its own membership: a link into
            // `from` nests the zone in the zone the link comes from, as a repeat zone's
            // nodes are nested by their inputs. The value itself isn't read.
            let types: Vec<WgslType> = WgslType::ALL
                .into_iter()
                .chain([WgslType::Texture])
                .chain(BufferElement::ALL.map(WgslType::Buffer))
                .collect();
            let inputs = vec![NodeInputDef::new(COMPUTE_FROM_HANDLE, "from", &types)];
            let outputs = vec![
                NodeOutputDef::new(TEXEL_HANDLE, "Texel", WgslType::Vec2u),
                NodeOutputDef::new(UV_HANDLE, "UV", WgslType::Vec2f),
            ];
            base(COMPUTE_INPUT, "Compute Input")
                .inputs(inputs)
                .outputs(outputs)
                .static_outputs()
        }
        COMPUTE_OUTPUT => {
            // Items are textures written one texel per invocation, sized here, or
            // buffers written one element per invocation.
            let items = zone_items(Some(node));
            let mut data = NodeData {
                items: Some(Vec::new()),
                ..Default::default()
            };
            let mut inputs: Vec<NodeInputDef> = Vec::new();
            let domain = node.data.settings.get(DOMAIN_SETTING);
            if has_domain_size(&items, domain.map(String::as_str)) {
                push_domain_size_input(&mut inputs, &mut data);
            }
            for item in &items {
                inputs.push(item_input(item, variables));
                if item.buffer.is_some() {
                    let index = buffer_index_handle(&item.id);
                    inputs.push(NodeInputDef::new(
                        index.clone(),
                        format!("{} index", item.label),
                        &[WgslType::U32],
                    ));
                    data.values.insert(index, InputValue::from(0.0));
                } else {
                    // Unlinked, it has no value: the invocation's texel is written.
                    let mut position = NodeInputDef::new(
                        texture_position_handle(&item.id),
                        format!("{} position", item.label),
                        &[WgslType::Vec2i],
                    );
                    position.fallback = true;
                    inputs.push(position);
                }
            }
            for item in &items {
                if item.buffer.is_some() {
                    push_length_input(item, &mut inputs, &mut data);
                    continue;
                }
                let mode = ItemSizeMode::parse(item.size.as_deref());
                inputs.extend(size_inputs(
                    &item_size_handles(&item.id),
                    mode,
                    Some(&item.label),
                ));
            }
            base(COMPUTE_OUTPUT, "Compute Output")
                .inputs(inputs)
                .outputs(
                    items
                        .iter()
                        .map(|i| {
                            let ty =
                                item_buffer_element(i).map_or(WgslType::Texture, WgslType::Buffer);
                            NodeOutputDef::new(i.id.clone(), i.label.clone(), ty)
                        })
                        .collect(),
                )
                .settings(vec![
                    NodeSetting::new(WORKGROUP_SETTING, "Workgroup", &WORKGROUP_SIZES),
                    NodeSetting::new(TEXELS_SETTING, "Texels", &TEXELS_PER_WORKGROUP),
                ])
                .defaults(data)
        }
        _ => {
            let items = zone_items(Some(node));
            let data = NodeData {
                items: Some(Vec::new()),
                ..Default::default()
            };
            base(REPEAT_OUTPUT, "Repeat Output")
                .inputs(items.iter().map(|i| item_input(i, variables)).collect())
                .outputs(items.iter().map(|i| item_output(i, variables)).collect())
                .defaults(data)
        }
    }
}

// ── Analysis ─────────────────────────────────────────────────────────────────

/// Nodes that can never live inside a zone: the document's sinks, and a
/// simulation's start, which a loop or another frame's step can't run.
fn root_only(node: &GraphNode, simulating: &FxHashSet<String>) -> bool {
    matches!(
        node.node_type.as_str(),
        "frag-output" | "group-output" | SIMULATION_INPUT
    ) || node
        .definition_ref()
        .is_some_and(|r| simulating.contains(r))
}

const SIMULATION_REASON: &str = "A simulation steps once a frame, so it can't be inside a zone.";
pub const INVOCATION_REASON: &str = "An Invocation's values exist only inside a compute zone.";
pub const WORKGROUP_REASON: &str = "Workgroup memory exists only inside a compute zone.";
const WORKGROUP_ZONE_REASON: &str = "Workgroup memory is shared by one compute zone's invocations: a Workgroup Read must be in the zone its Workgroup Share is.";
const PASSES_IN_COMPUTE_REASON: &str =
    "A repeat passes zone runs whole passes, so it can't be inside a compute zone.";
const COMPUTE_IN_REPEAT_REASON: &str = "A compute zone is a pass of its own, so it can't be inside a repeat zone; use a Repeat Passes zone.";
const COMPUTE_IN_COMPUTE_REASON: &str =
    "A compute zone is a pass of its own, so it can't be inside another compute zone.";
const MUTUAL_NESTING_REASON: &str =
    "Two zones can't each be inside the other: this link would close that loop.";
const REPEAT_REASON: &str =
    "A repeat zone runs inside one pass, for each pixel: it can't repeat whole passes.";

/// Insertion-ordered: what reaches output (zones in document order) must not depend on key order.
pub type OrderedMap<V> = IndexMap<String, V, FxBuildHasher>;

pub type OrderedSet = IndexSet<String, FxBuildHasher>;

#[derive(Clone, Debug, Default)]
pub struct ZoneOptions {
    /// Group nodes computing a simulation zone, themselves or through groups
    /// they nest: they can't be in a zone either.
    pub simulating: FxHashSet<String>,
    /// Group nodes computing a passes zone, themselves or through groups
    /// they nest: they can't be in a repeat zone, which is one pixel's computation.
    pub looping: FxHashSet<String>,
    /// Group nodes holding a value that varies between a compute zone's invocations,
    /// themselves or through groups they nest.
    pub varying: FxHashSet<String>,
    /// Group nodes computing a compute zone, themselves or through groups they nest.
    pub computing: FxHashSet<String>,
    /// Group nodes holding an Invocation outside any compute zone of their own,
    /// themselves or through groups they nest: only a compute zone can call them.
    pub invoking: FxHashSet<String>,
    /// As `invoking`, for a Workgroup Share.
    pub sharing: FxHashSet<String>,
    /// As `invoking`, for a Workgroup Read.
    pub reading: FxHashSet<String>,
}

/// The zones of a document of `project`, analysed again only when what the
/// analysis reads changed: its nodes' ids, types, pairings and group refs, its
/// links, and `options`. Moves and value edits keep it.
pub fn cached_zone_analysis(
    resolver: &TypeResolver,
    project: &GraphProject,
    doc: &GraphDocument,
    options: &ZoneOptions,
) -> std::rc::Rc<ZoneAnalysis> {
    cached_zone_analysis_stamped(resolver, project, doc, options, None)
}

/// `cached_zone_analysis` for the document of definition `key`, with `options` the project's
/// (`zone_options`): the document as it was and the same structure keep the analysis without
/// reading the document again to tell.
pub fn cached_zone_analysis_of(
    resolver: &TypeResolver,
    project: &GraphProject,
    doc: &GraphDocument,
    key: &str,
    options: &ZoneOptions,
) -> std::rc::Rc<ZoneAnalysis> {
    let stamp = project
        .doc_stamp(key)
        .filter(|_| !doc.has_changes())
        .map(|(born, revision)| (born, revision, options_digest(project, options)));
    cached_zone_analysis_stamped(resolver, project, doc, options, stamp)
}

/// The analysis of the project's root as `analyze_zones` gives it, without the workgroup
/// checks. A root holding no workgroup memory is left as it is by `analyze_zones_checked`, so
/// then the analysis is the one the plan's instances want, and is kept for them, or found
/// where they kept it already. `None` for a root that does hold some, or has changes.
pub fn root_analysis_unchecked(
    project: &GraphProject,
    options: &ZoneOptions,
) -> Option<std::rc::Rc<ZoneAnalysis>> {
    let root = project.root();
    if root.has_changes()
        || root
            .nodes()
            .iter()
            .any(|n| crate::compute::holds_workgroup_memory(n, options))
    {
        return None;
    }
    let (born, revision) = project.doc_stamp(crate::graph::ROOT_ID)?;
    let stamp = (born, revision, options_digest(project, options));
    let key = std::ptr::from_ref(root) as usize;
    if !is_root(project, root) {
        return None;
    }
    if let Some(found) = project.handles.zones.borrow().get(&key)
        && found.2 == Some(stamp)
    {
        return Some(found.1.clone());
    }
    let fingerprint = zone_fingerprint(root, options, true);
    let analysis = std::rc::Rc::new(analyze_zones(root.nodes(), root.edges(), options, true));
    project.handles.zones.borrow_mut().insert(
        key,
        (
            fingerprint,
            analysis.clone(),
            Some(stamp),
            project.analysis_revision(),
        ),
    );
    Some(analysis)
}

fn cached_zone_analysis_stamped(
    resolver: &TypeResolver,
    project: &GraphProject,
    doc: &GraphDocument,
    options: &ZoneOptions,
    stamp: Option<(u64, u64, u128)>,
) -> std::rc::Rc<ZoneAnalysis> {
    let key = std::ptr::from_ref(doc) as usize;
    let cache = &project.handles.zones;
    if let Some(stamp) = stamp
        && let Some(found) = cache.borrow().get(&key)
        && found.2 == Some(stamp)
    {
        return found.1.clone();
    }
    // The analysis depends on whether `doc` is the root, which the address and the
    // content don't tell: a freed document's address can come back for another.
    let root = is_root(project, doc);
    if root
        && let Some(stamp) = stamp
        && let Some(found) = cache.borrow_mut().get_mut(&key)
        && carries_over_edits(project, options, stamp, found)
    {
        found.0 = NO_FINGERPRINT;
        found.2 = Some(stamp);
        found.3 = project.analysis_revision();
        return found.1.clone();
    }
    let fingerprint = zone_fingerprint(doc, options, root);
    if let Some(found) = cache.borrow_mut().get_mut(&key)
        && found.0 == fingerprint
    {
        found.2 = stamp;
        return found.1.clone();
    }
    let analysis = std::rc::Rc::new(analyze_zones_checked(
        resolver,
        project,
        doc,
        doc.nodes(),
        doc.edges(),
        options,
    ));
    let mut cache = cache.borrow_mut();
    // Documents move in memory when definitions are added or replaced, which
    // leaves entries under addresses no document has.
    if cache.len() > 2 * project.definitions.len() + 8 {
        let live: rustc_hash::FxHashSet<usize> = project
            .definitions
            .values()
            .map(|doc| std::ptr::from_ref(doc) as usize)
            .collect();
        cache.retain(|key, _| live.contains(key));
    }
    cache.insert(
        key,
        (
            fingerprint,
            analysis.clone(),
            stamp,
            project.analysis_revision(),
        ),
    );
    analysis
}

/// What an entry kept for the root whose fingerprint isn't known holds, which no fingerprint is.
const NO_FINGERPRINT: u128 = 0;

/// Whether the root's analysis `found` holds after the edits since, which touched nothing but
/// nodes of the root with no links, none of which a zone or a compute zone's rules read: such a
/// node is in no zone, and adds no pairing, no link, and no workgroup read, so the analysis of
/// the rest is as it was (it lists only nodes that are in a zone).
fn carries_over_edits(
    project: &GraphProject,
    options: &ZoneOptions,
    stamp: (u64, u64, u128),
    found: &crate::graph::ZoneEntry,
) -> bool {
    let Some((born, _, digest)) = found.2 else {
        return false;
    };
    if (born, digest) != (stamp.0, stamp.2) {
        return false;
    }
    let Some(touched) = project.unlinked_nodes_touched_since(found.3) else {
        return false;
    };
    let root = project.root();
    let analysis = &found.1;
    touched.iter().all(|id| {
        // A node taken out that the analysis names was in a zone, or a boundary of one.
        let named = analysis.unpaired.contains(id)
            || analysis.zone_of_boundary.contains_key(id)
            || analysis.node_zone.contains_key(id)
            || analysis.uniform_reads.contains(id);
        !named
            && root.node(id).is_none_or(|n| {
                !is_zone_node_type(&n.node_type)
                    && !needs_compute_zone(n)
                    && !crate::compute::holds_workgroup_memory(n, options)
            })
    })
}

/// What `options` say, as a digest, found again only when the project's structure revision
/// moves (they are the project's `zone_options`).
pub(crate) fn options_digest(project: &GraphProject, options: &ZoneOptions) -> u128 {
    let revision = project.structure_revision();
    if let Some((at, digest)) = *project.handles.zone_options_digest.borrow()
        && at == revision
    {
        return digest;
    }
    let mut bytes: Vec<u8> = Vec::new();
    for set in options_sets(options) {
        let mut sorted: Vec<&str> = set.iter().map(String::as_str).collect();
        sorted.sort_unstable();
        bytes.extend_from_slice(b"|set");
        for s in sorted {
            bytes.extend_from_slice(&(s.len() as u64).to_le_bytes());
            bytes.extend_from_slice(s.as_bytes());
        }
    }
    let digest = xxhash_rust::xxh3::xxh3_128(&bytes);
    *project.handles.zone_options_digest.borrow_mut() = Some((revision, digest));
    digest
}

fn options_sets(options: &ZoneOptions) -> [&FxHashSet<String>; 7] {
    [
        &options.simulating,
        &options.looping,
        &options.varying,
        &options.computing,
        &options.invoking,
        &options.sharing,
        &options.reading,
    ]
}

fn zone_fingerprint(doc: &GraphDocument, options: &ZoneOptions, root: bool) -> u128 {
    // Written to one buffer and hashed once: a call per piece costs more than the hashing.
    let mut bytes: Vec<u8> = Vec::with_capacity(64 * (doc.nodes().len() + doc.edges().len()) + 256);
    let mut text = |s: &str| {
        bytes.extend_from_slice(&(s.len() as u64).to_le_bytes());
        bytes.extend_from_slice(s.as_bytes());
    };
    text(if root { "|root" } else { "|definition" });
    for set in [
        &options.simulating,
        &options.looping,
        &options.varying,
        &options.computing,
        &options.invoking,
        &options.sharing,
        &options.reading,
    ] {
        let mut sorted: Vec<&str> = set.iter().map(String::as_str).collect();
        sorted.sort_unstable();
        text("|set");
        for s in sorted {
            text(s);
        }
    }
    text("|nodes");
    for node in doc.nodes() {
        text(&node.id);
        text(&node.node_type);
        text(node.data.paired_output.as_deref().unwrap_or("\0"));
        text(node.definition_ref().unwrap_or("\0"));
    }
    text("|edges");
    for edge in doc.edges() {
        text(&edge.id);
        text(&edge.source);
        text(&edge.source_handle);
        text(&edge.target);
        text(&edge.target_handle);
    }
    xxhash_rust::xxh3::xxh3_128(&bytes)
}

/// What a document's own nodes hold of what `ZoneOptions` lists.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ZoneHoldings {
    pub simulating: bool,
    pub looping: bool,
    pub varying: bool,
    pub computing: bool,
    /// Whether it has a node whose values exist only inside a compute zone.
    pub in_call: bool,
}

impl ZoneHoldings {
    pub(crate) fn of(doc: &GraphDocument) -> Self {
        let mut holds = Self::default();
        for node in doc.nodes() {
            holds.simulating |= node.is(SIMULATION_INPUT);
            holds.looping |= node.is(PASS_REPEAT_INPUT);
            holds.varying |= crate::compute::varies_by_itself(node);
            holds.computing |= node.is(COMPUTE_INPUT);
            holds.in_call |= needs_compute_zone(node);
        }
        holds
    }
}

/// A document a zone rule reads, with what holds of it when it is the library's own.
type ZoneDocument<'a> = (&'a String, &'a GraphDocument, Option<&'static SharedFacts>);

/// What a project's zones need to know about the groups nesting them, for the groups the project
/// holds: a placed group is always held, with those it calls.
pub fn zone_options(project: &GraphProject) -> Rc<ZoneOptions> {
    options_cached(project, &project.handles.zone_options, || {
        project.definitions.iter_with_facts().collect()
    })
}

/// `zone_options` over the whole library, held or not: what the menus ask, since a group
/// nobody placed may hold what a zone rule is about.
pub fn zone_options_with_library(project: &GraphProject) -> Rc<ZoneOptions> {
    options_cached(project, &project.handles.zone_options_with_library, || {
        project.documents_with_library().collect()
    })
}

/// Found again only when the project's structure revision moves, which is when its groups, nodes
/// and links can change what it comes to (the same revision `Reach::zones` is kept by).
fn options_cached<'p>(
    project: &'p GraphProject,
    cell: &RefCell<Option<(u64, Rc<ZoneOptions>)>>,
    documents: impl FnOnce() -> Vec<ZoneDocument<'p>>,
) -> Rc<ZoneOptions> {
    let revision = project.structure_revision();
    if let Some((at, known)) = &*cell.borrow()
        && *at == revision
    {
        return known.clone();
    }
    let made = Rc::new(zone_options_of(project, &documents()));
    *cell.borrow_mut() = Some((revision, made.clone()));
    made
}

fn zone_options_of(project: &GraphProject, documents: &[ZoneDocument]) -> ZoneOptions {
    let mut simulating = FxHashSet::default();
    let mut looping = FxHashSet::default();
    let mut varying = FxHashSet::default();
    let mut computing = FxHashSet::default();
    let mut in_call = false;
    for &(key, doc, facts) in documents {
        let holds = facts.map_or_else(|| ZoneHoldings::of(doc), |f| f.holds);
        in_call |= holds.in_call;
        for (set, held) in [
            (&mut simulating, holds.simulating),
            (&mut looping, holds.looping),
            (&mut varying, holds.varying),
            (&mut computing, holds.computing),
        ] {
            if held {
                set.insert(key.clone());
            }
        }
    }
    let [invoking, sharing, reading] = if in_call {
        held_outside_compute(project, documents, &computing)
    } else {
        Default::default()
    };
    ZoneOptions {
        simulating: holding_through_groups(documents, simulating),
        looping: holding_through_groups(documents, looping),
        varying: holding_through_groups(documents, varying),
        computing: holding_through_groups(documents, computing),
        invoking,
        sharing,
        reading,
    }
}

/// Whether a node's values exist only inside a compute zone.
fn needs_compute_zone(node: &GraphNode) -> bool {
    node.is(INVOCATION) || node.is(WORKGROUP_SHARE) || node.is(WORKGROUP_READ)
}

/// The definitions holding an Invocation, a Workgroup Share and a Workgroup Read (in
/// that order) outside the compute zones of `zoned`, the definitions that have some.
fn held_outside_compute(
    project: &GraphProject,
    documents: &[ZoneDocument],
    zoned: &FxHashSet<String>,
) -> [FxHashSet<String>; 3] {
    let outside: FxHashMap<&str, Vec<&GraphNode>> = documents
        .iter()
        .map(|&(key, doc, facts)| {
            let nodes_at = |places: &[usize]| -> Vec<&GraphNode> {
                places
                    .iter()
                    .filter_map(|&at| doc.nodes().get(at))
                    .collect()
            };
            let nodes = match facts {
                Some(facts) => nodes_at(&facts.outside_compute),
                None => nodes_at(&outside_compute(project, key, doc, zoned.contains(key))),
            };
            (key.as_str(), nodes)
        })
        .collect();
    [INVOCATION, WORKGROUP_SHARE, WORKGROUP_READ].map(|kind| {
        let mut holding: FxHashSet<String> = FxHashSet::default();
        loop {
            let found: Vec<String> = outside
                .iter()
                .filter(|(key, nodes)| {
                    !holding.contains(**key)
                        && nodes.iter().any(|n| {
                            n.is(kind) || n.definition_ref().is_some_and(|r| holding.contains(r))
                        })
                })
                .map(|(key, _)| (*key).to_owned())
                .collect();
            if found.is_empty() {
                return holding;
            }
            holding.extend(found);
        }
    })
}

/// `outside_compute_zones`, found again only when the document changes: every front end's
/// queries ask after each edit, and most edit one document.
fn outside_compute(
    project: &GraphProject,
    key: &str,
    doc: &GraphDocument,
    zoned: bool,
) -> Rc<Vec<usize>> {
    let Some(stamp) = project.doc_stamp(key).filter(|_| !doc.has_changes()) else {
        return Rc::new(outside_compute_zones(doc, zoned));
    };
    let cache = &project.handles.outside_compute;
    if let Some((known, places)) = cache.borrow().get(key)
        && *known == stamp
    {
        return places.clone();
    }
    let places = Rc::new(outside_compute_zones(doc, zoned));
    let mut cache = cache.borrow_mut();
    if cache.len() > 2 * project.definitions.len() + 8 {
        cache.retain(|key, _| project.definitions.contains_key(key));
    }
    cache.insert(key.to_owned(), (stamp, places.clone()));
    places
}

/// The places of the nodes of `doc` that need a compute zone, or nest a group, and are in
/// none of its own (it has some when `zoned`).
pub(crate) fn outside_compute_zones(doc: &GraphDocument, zoned: bool) -> Vec<usize> {
    let analysis =
        zoned.then(|| analyze_zones(doc.nodes(), doc.edges(), &ZoneOptions::default(), false));
    doc.nodes()
        .iter()
        .enumerate()
        .filter(|(_, n)| needs_compute_zone(n) || n.definition_ref().is_some())
        .filter(|(_, n)| {
            analysis
                .as_ref()
                .is_none_or(|a| compute_zone_of(&a.zones, &a.node_zone, &n.id).is_none())
        })
        .map(|(at, _)| at)
        .collect()
}

/// `holding` with the definitions that nest one of them, through any depth of groups.
fn holding_through_groups(
    documents: &[ZoneDocument],
    mut holding: FxHashSet<String>,
) -> FxHashSet<String> {
    while !holding.is_empty() {
        let before = holding.len();
        for &(key, doc, _) in documents {
            if !holding.contains(key) && doc.group_refs().any(|r| holding.contains(r)) {
                holding.insert(key.clone());
            }
        }
        if holding.len() == before {
            break;
        }
    }
    holding
}

#[derive(Clone, Debug)]
pub struct Zone {
    /// The zone's id: its input node's id.
    pub id: String,
    pub kind: ZoneKind,
    pub input_id: String,
    pub output_id: String,
    /// Id of the directly enclosing zone, or `None` at the document's top level.
    pub parent: Option<String>,
    /// 0 for top-level zones.
    pub depth: usize,
    /// Every node inside the zone (nested zones included), boundaries excluded.
    pub members: OrderedSet,
}

#[derive(Clone, Debug, Default)]
pub struct ZoneAnalysis {
    /// In document order of the zones' input nodes.
    pub zones: OrderedMap<Zone>,
    /// Zone id of every paired zone input / output node.
    pub zone_of_boundary: FxHashMap<String, String>,
    /// Innermost zone containing each node that is in one. Boundary nodes map to their own zone.
    pub node_zone: FxHashMap<String, String>,
    /// Links breaking zone rules: drawn red, treated as disconnected by codegen.
    pub invalid_edges: FxHashSet<String>,
    /// Why some of them do, by link, when it's a nesting rule, in document order of the links.
    pub reasons: OrderedMap<&'static str>,
    /// Zone nodes missing their partner.
    pub unpaired: FxHashSet<String>,
    /// Workgroup Reads that load with `workgroupUniformLoad`: their index and the control
    /// flow around them are the same for every invocation of their dispatch.
    pub uniform_reads: FxHashSet<String>,
}

impl ZoneAnalysis {
    pub fn zone_of(&self, node: &str) -> Option<&Zone> {
        self.zones.get(self.zone_of_boundary.get(node)?)
    }

    /// Whether the zone a node is in (`zone`, `None` at the top level), or one around it, makes its
    /// values unfit to be frame values of the node's shader. A Repeat zone is a loop inside the
    /// shader, and a Simulation or Compute zone computes its nodes for each pixel or invocation: all
    /// refuse. A Passes zone's rounds are passes of their own, and each one's frame block holds its
    /// iteration, so a node there may give frame values like one at the top level.
    pub fn refuses_frame_values(&self, zone: Option<&str>) -> bool {
        let mut current = zone;
        while let Some(id) = current {
            let Some(found) = self.zones.get(id) else {
                return true;
            };
            if found.kind != ZoneKind::Passes {
                return true;
            }
            current = found.parent.as_deref();
        }
        false
    }
}

/// Whether a link `source -> target` would close a cycle, accounting for the
/// implicit zone input -> zone output dependency of every zone.
pub fn would_create_cycle(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    source: &str,
    target: &str,
) -> bool {
    if source == target {
        return true;
    }
    let mut adjacency: FxHashMap<&str, Vec<&str>> = FxHashMap::default();
    for e in edges {
        adjacency.entry(&e.source).or_default().push(&e.target);
    }
    let outputs: FxHashSet<&str> = nodes
        .iter()
        .filter(|n| is_zone_output(&n.node_type))
        .map(|n| n.id.as_str())
        .collect();
    for n in nodes {
        if let Some(out) = paired_output_id(n).filter(|o| outputs.contains(o)) {
            adjacency.entry(&n.id).or_default().push(out);
        }
    }
    let mut seen = FxHashSet::from_iter([target]);
    let mut stack = vec![target];
    while let Some(current) = stack.pop() {
        if current == source {
            return true;
        }
        for next in adjacency.get(current).into_iter().flatten() {
            if seen.insert(next) {
                stack.push(next);
            }
        }
    }
    false
}

/// The compute zone a node is in, however deeply it's nested in repeat zones.
pub fn compute_zone_of(
    zones: &OrderedMap<Zone>,
    node_zone: &FxHashMap<String, String>,
    node: &str,
) -> Option<String> {
    let mut current = node_zone.get(node).cloned();
    while let Some(id) = current {
        let zone = zones.get(&id)?;
        if zone.kind == ZoneKind::Compute {
            return Some(id);
        }
        current = zone.parent.clone();
    }
    None
}

/// Whether `edge` brings a value from outside a compute zone into it. Such a
/// value is per pixel or per invocation of another dispatch, never the zone's own.
pub fn enters_compute_zone(zones: &ZoneAnalysis, edge: &GraphEdge) -> bool {
    zones
        .zones
        .values()
        .filter(|z| z.kind == ZoneKind::Compute)
        .any(|z| {
            let inside = |id: &str| z.members.contains(id) || id == z.input_id || id == z.output_id;
            inside(&edge.target) && !inside(&edge.source)
        })
}

/// Whether `doc` is the project's root, the one document where workgroup memory
/// and Invocation values must sit in a compute zone themselves.
pub fn is_root(project: &GraphProject, doc: &GraphDocument) -> bool {
    project
        .definitions
        .get(crate::graph::ROOT_ID)
        .is_some_and(|root| std::ptr::eq(root, doc))
}

/// `analyze_zones` for `doc` (whose `nodes` and `edges` may be a candidate's), then the
/// workgroup checks that need the types of nodes (`compute.rs`).
pub fn analyze_zones_checked(
    resolver: &TypeResolver,
    project: &GraphProject,
    doc: &GraphDocument,
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    options: &ZoneOptions,
) -> ZoneAnalysis {
    let analysis = analyze_zones(nodes, edges, options, is_root(project, doc));
    crate::compute::check_workgroups(resolver, project, doc, nodes, edges, options, analysis)
}

/// The number of an id that is no node: a link's end that names nothing.
const NO_NUMBER: u32 = u32::MAX;

/// Ids as numbers, by first appearance. The analysis works on these; only its result is ids.
#[derive(Default)]
struct Names<'a> {
    index: FxHashMap<&'a str, u32>,
    list: Vec<&'a str>,
}

impl<'a> Names<'a> {
    fn intern(&mut self, id: &'a str) -> u32 {
        if let Some(&number) = self.index.get(id) {
            return number;
        }
        let number = self.list.len() as u32;
        self.index.insert(id, number);
        self.list.push(id);
        number
    }

    fn get(&self, id: &str) -> Option<u32> {
        self.index.get(id).copied()
    }
}

fn bits_has(bits: &[u64], zone: usize) -> bool {
    bits[zone / 64] >> (zone % 64) & 1 == 1
}

fn bits_set(bits: &mut [u64], zone: usize) {
    bits[zone / 64] |= 1 << (zone % 64);
}

fn bits_clear(bits: &mut [u64], zone: usize) {
    bits[zone / 64] &= !(1 << (zone % 64));
}

fn bits_or(into: &mut [u64], from: &[u64]) {
    for (into, from) in into.iter_mut().zip(from) {
        *into |= *from;
    }
}

fn bits_any(bits: &[u64]) -> bool {
    bits.iter().any(|word| *word != 0)
}

fn bits_count(bits: &[u64]) -> usize {
    bits.iter().map(|word| word.count_ones() as usize).sum()
}

/// The zones in a set, in ascending order. Zones are numbered by id, so this is id order.
fn bits_members(bits: &[u64]) -> Vec<usize> {
    let mut members = Vec::new();
    for (word_at, &word) in bits.iter().enumerate() {
        let mut rest = word;
        while rest != 0 {
            members.push(word_at * 64 + rest.trailing_zeros() as usize);
            rest &= rest - 1;
        }
    }
    members
}

/// Rows of `count` keys: the values of key `r` are `list[start[r]..start[r + 1]]`, in the order given.
fn rows(
    count: usize,
    pairs: impl Iterator<Item = (usize, usize)> + Clone,
) -> (Vec<usize>, Vec<usize>) {
    let mut start = vec![0usize; count + 1];
    for (key, _) in pairs.clone() {
        start[key + 1] += 1;
    }
    for row in 0..count {
        start[row + 1] += start[row];
    }
    let mut fill = start.clone();
    let mut list = vec![0usize; start[count]];
    for (key, value) in pairs {
        list[fill[key]] = value;
        fill[key] += 1;
    }
    (start, list)
}

/// The innermost zone of a flag set: the one with the most enclosing zones, ties to the smallest id.
fn innermost_zone(
    flags: &[u64],
    inside: &[u64],
    zone_output: &[u32],
    words: usize,
) -> Option<usize> {
    let mut best: Option<(usize, usize)> = None;
    for zone in bits_members(flags) {
        let output = zone_output[zone] as usize;
        let depth = bits_count(&inside[output * words..(output + 1) * words]);
        if best.is_none_or(|(_, d)| depth > d) {
            best = Some((zone, depth));
        }
    }
    best.map(|(zone, _)| zone)
}

/// Topological order of the places by number, then the places nothing orders, as ids. `place_id`
/// is the id at each place of the nodes, `last_place` the last place of each id that is a node
/// (`NO_NUMBER` otherwise); nodes caught in a cycle come last, in place order.
fn topo_numbers(
    place_id: &[u32],
    last_place: &[u32],
    links: &[(u32, u32)],
    id_count: usize,
) -> Vec<u32> {
    let edges: Vec<(usize, usize)> = links
        .iter()
        .filter_map(|&(source, target)| {
            let source = last_place[source as usize];
            let target = last_place[target as usize];
            (source != NO_NUMBER && target != NO_NUMBER)
                .then_some((source as usize, target as usize))
        })
        .collect();
    let sorted = crate::topo::topological_indices(place_id.len(), &edges);
    let mut placed = vec![false; id_count];
    let mut order = Vec::with_capacity(place_id.len());
    for place in sorted {
        placed[place_id[place] as usize] = true;
        order.push(place_id[place]);
    }
    order.extend(place_id.iter().copied().filter(|&id| !placed[id as usize]));
    order
}

/// `invocation_zones` by number: for each node that needs a compute zone, the compute zones
/// whose outputs it reaches, as bits. Other ids keep none.
fn invocation_bits(
    nodes: &[GraphNode],
    place_id: &[u32],
    link_source: &[u32],
    link_target: &[u32],
    compute_output: &[Option<usize>],
    options: &ZoneOptions,
    (id_count, words): (usize, usize),
) -> Vec<u64> {
    let mut bits = vec![0u64; id_count * words];
    if compute_output.iter().all(Option::is_none) {
        return bits;
    }
    let (start, list) = rows(
        id_count,
        link_source
            .iter()
            .zip(link_target)
            .map(|(&source, &target)| (source as usize, target as usize)),
    );
    let mut seen = vec![0u32; id_count];
    let mut stamp = 0u32;
    for (place, node) in nodes.iter().enumerate() {
        let needs_zone = needs_compute_zone(node)
            || node.definition_ref().is_some_and(|r| {
                [&options.invoking, &options.sharing, &options.reading]
                    .iter()
                    .any(|set| set.contains(r))
            });
        if !needs_zone {
            continue;
        }
        let from = place_id[place] as usize;
        stamp += 1;
        seen[from] = stamp;
        let mut stack = vec![from];
        let mut reached = vec![0u64; words];
        while let Some(current) = stack.pop() {
            if let Some(zone) = compute_output[current] {
                bits_set(&mut reached, zone);
                continue;
            }
            for &next in &list[start[current]..start[current + 1]] {
                if seen[next] != stamp {
                    seen[next] = stamp;
                    stack.push(next);
                }
            }
        }
        bits[from * words..(from + 1) * words].copy_from_slice(&reached);
    }
    bits
}

/// The last zone in document order that is inside itself by way of its ancestors, with the first
/// ancestor (by id) that leads back to it.
fn zone_inside_itself_numbers(
    document_order: &[usize],
    ancestors: &[u64],
    words: usize,
) -> Option<(usize, usize)> {
    let zone_count = document_order.len();
    for &zone in document_order.iter().rev() {
        for outer in bits_members(&ancestors[zone * words..(zone + 1) * words]) {
            let mut seen = vec![false; zone_count];
            let mut stack = vec![outer];
            while let Some(current) = stack.pop() {
                if current == zone {
                    return Some((zone, outer));
                }
                if !seen[current] {
                    seen[current] = true;
                    stack.extend(bits_members(
                        &ancestors[current * words..(current + 1) * words],
                    ));
                }
            }
        }
    }
    None
}

/// Work out zone membership, nesting and invalid links for one document,
/// following these rules:
///
/// - "inside" flags propagate forward along links: a zone input sets its
///   zone's flag; a zone output inherits its input's flags (implicit link),
///   clears its own zone and marks downstream nodes as "after" the zone.
/// - A node can't be both inside and after the same zone, nor inside two
///   unrelated zones, and sinks are always outside, as are simulation zones:
///   the incoming links causing such conflicts are invalid, and the analysis
///   is re-run until it is stable.
/// - Remaining links may only stay in a zone or enter a nested one, never leave.
///
/// Invocations and workgroup memory must be in a compute zone at the project's
/// root. Elsewhere, in a group's definition, they may sit outside one, since the
/// group may be called from inside one: the links of a group node holding them
/// are then checked where it's called, at the root.
///
/// Nodes and links are worked on by their place, zones by their rank in id order, and each
/// node's flags are bits; only the result is made of ids. Two nodes with one id could leave the
/// chain of parents without an end: loading a project refuses them (`document_issues`).
pub fn analyze_zones(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    options: &ZoneOptions,
    root: bool,
) -> ZoneAnalysis {
    let node_by_id: FxHashMap<&str, &GraphNode> =
        nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut zones: OrderedMap<Zone> = OrderedMap::default();
    let mut zone_of_boundary: FxHashMap<String, String> = FxHashMap::default();
    let mut unpaired: FxHashSet<String> = FxHashSet::default();

    // 1. Pair boundary nodes.
    let mut claimed: FxHashSet<String> = FxHashSet::default();
    for node in nodes {
        if !is_zone_input(&node.node_type) {
            continue;
        }
        let kind = zone_kind_of(&node.node_type).unwrap_or(ZoneKind::Repeat);
        let output = paired_output_id(node).and_then(|id| node_by_id.get(id).copied());
        let Some(output) = output.filter(|o| {
            is_zone_output(&o.node_type)
                && zone_kind_of(&o.node_type) == Some(kind)
                && !claimed.contains(&o.id)
        }) else {
            unpaired.insert(node.id.clone());
            continue;
        };
        claimed.insert(output.id.clone());
        zones.insert(
            node.id.clone(),
            Zone {
                id: node.id.clone(),
                kind,
                input_id: node.id.clone(),
                output_id: output.id.clone(),
                parent: None,
                depth: 0,
                members: OrderedSet::default(),
            },
        );
        zone_of_boundary.insert(node.id.clone(), node.id.clone());
        zone_of_boundary.insert(output.id.clone(), node.id.clone());
    }
    for node in nodes {
        if is_zone_output(&node.node_type) && !claimed.contains(&node.id) {
            unpaired.insert(node.id.clone());
        }
    }

    // Numbers: every id a node or a link names, by first appearance.
    let mut names = Names::default();
    let place_id: Vec<u32> = nodes.iter().map(|n| names.intern(&n.id)).collect();
    let link_source: Vec<u32> = edges.iter().map(|e| names.intern(&e.source)).collect();
    let link_target: Vec<u32> = edges.iter().map(|e| names.intern(&e.target)).collect();
    let mut link_names = Names::default();
    let link_id: Vec<u32> = edges.iter().map(|e| link_names.intern(&e.id)).collect();
    let id_count = names.list.len();
    let link_count = link_names.list.len();
    let mut last_place = vec![NO_NUMBER; id_count];
    for (place, &id) in place_id.iter().enumerate() {
        last_place[id as usize] = place as u32;
    }
    let node_at = |id: usize| -> Option<&GraphNode> {
        (last_place[id] != NO_NUMBER).then(|| &nodes[last_place[id] as usize])
    };

    // Zones are numbered by id: `zone_at[k]` is the k-th by id, and `number_of_place[p]` the
    // number of the zone at place `p` of `zones`, which is document order.
    let zone_count = zones.len();
    let mut place_of_number: Vec<usize> = (0..zone_count).collect();
    {
        let keys: Vec<&String> = zones.keys().collect();
        place_of_number.sort_by(|&a, &b| keys[a].cmp(keys[b]));
    }
    let mut number_of_place = vec![0usize; zone_count];
    for (number, &place) in place_of_number.iter().enumerate() {
        number_of_place[place] = number;
    }
    let zone_at: Vec<&Zone> = place_of_number
        .iter()
        .map(|&place| {
            zones
                .get_index(place)
                .map(|(_, zone)| zone)
                .expect("zone place")
        })
        .collect();
    let zone_input: Vec<u32> = zone_at
        .iter()
        .map(|z| names.get(&z.input_id).unwrap_or(NO_NUMBER))
        .collect();
    let zone_output: Vec<u32> = zone_at
        .iter()
        .map(|z| names.get(&z.output_id).unwrap_or(NO_NUMBER))
        .collect();
    let zone_kind: Vec<ZoneKind> = zone_at.iter().map(|z| z.kind).collect();
    let mut zone_of_id: Vec<Option<usize>> = vec![None; id_count];
    for (id, zone) in &zone_of_boundary {
        if let (Some(number), Some(place)) = (names.get(id), zones.get_index_of(zone)) {
            zone_of_id[number as usize] = Some(number_of_place[place]);
        }
    }

    let mut invalid: Vec<bool> = vec![false; link_count];
    let mut unpaired_id = vec![false; id_count];
    for id in &unpaired {
        if let Some(number) = names.get(id) {
            unpaired_id[number as usize] = true;
        }
    }
    for link in 0..edges.len() {
        if unpaired_id[link_source[link] as usize] || unpaired_id[link_target[link] as usize] {
            invalid[link_id[link] as usize] = true;
        }
    }

    let words = zone_count.div_ceil(64);
    let mut refused: Vec<Option<&'static str>> = vec![None; id_count];
    let mut node_zone: Vec<Option<usize>> = vec![None; id_count];
    let mut parent: Vec<Option<usize>> = vec![None; zone_count];
    let mut depth: Vec<usize> = vec![0; zone_count];
    let mut members: Vec<OrderedSet> = (0..zone_count).map(|_| OrderedSet::default()).collect();

    // Without a zone, no flag is propagated and no link breaks a zone's rules.
    if !(zones.is_empty() && unpaired.is_empty()) {
        // The zones' numbers in document order.
        let document_order = &number_of_place;
        let root_only_id: Vec<bool> = (0..id_count)
            .map(|id| node_at(id).is_some_and(|n| root_only(n, &options.simulating)))
            .collect();
        let holds_at = |id: usize, input: &str, groups: &FxHashSet<String>| {
            node_at(id).is_some_and(|n| {
                n.is(input) || n.definition_ref().is_some_and(|r| groups.contains(r))
            })
        };
        let held_pass: Vec<bool> = (0..id_count)
            .map(|id| holds_at(id, PASS_REPEAT_INPUT, &options.looping))
            .collect();
        let held_compute: Vec<bool> = (0..id_count)
            .map(|id| holds_at(id, COMPUTE_INPUT, &options.computing))
            .collect();
        let mut compute_output: Vec<Option<usize>> = vec![None; id_count];
        for (number, kind) in zone_kind.iter().enumerate() {
            if *kind == ZoneKind::Compute {
                compute_output[zone_output[number] as usize] = Some(number);
            }
        }
        // The implicit links, zone input to zone output, in document order.
        let implicit: Vec<(u32, u32)> = document_order
            .iter()
            .map(|&number| (zone_input[number], zone_output[number]))
            .collect();
        let invocation = invocation_bits(
            nodes,
            &place_id,
            &link_source,
            &link_target,
            &compute_output,
            options,
            (id_count, words),
        );
        let mut inside = vec![0u64; id_count * words];
        let mut after = vec![0u64; id_count * words];
        let mut ancestors = vec![0u64; zone_count * words];
        let mut ins = vec![0u64; words];
        let mut aft = vec![0u64; words];
        let mut newly: Vec<usize> = Vec::new();

        // 2. Propagate flags until no new link has to be invalidated.
        for _ in 0..=edges.len() {
            let valid: Vec<usize> = (0..edges.len())
                .filter(|&link| !invalid[link_id[link] as usize])
                .collect();
            let (incoming_start, incoming) = rows(
                id_count,
                valid.iter().map(|&link| (link_target[link] as usize, link)),
            );
            let links: Vec<(u32, u32)> = valid
                .iter()
                .map(|&link| (link_source[link], link_target[link]))
                .chain(implicit.iter().copied())
                .collect();
            inside.fill(0);
            after.fill(0);
            newly.clear();
            for id in topo_numbers(&place_id, &last_place, &links, id_count) {
                let id = id as usize;
                let own_links = &incoming[incoming_start[id]..incoming_start[id + 1]];
                ins.fill(0);
                aft.fill(0);
                for &link in own_links {
                    let source = link_source[link] as usize;
                    bits_or(&mut ins, &inside[source * words..(source + 1) * words]);
                    bits_or(&mut aft, &after[source * words..(source + 1) * words]);
                }
                bits_or(&mut ins, &invocation[id * words..(id + 1) * words]);
                if root_only_id[id] {
                    let sink = node_at(id).is_some_and(|n| {
                        matches!(n.node_type.as_str(), "frag-output" | "group-output")
                    });
                    if bits_any(&ins) && !sink {
                        refused[id] = Some(SIMULATION_REASON);
                    }
                    ins.fill(0);
                }
                for (held, in_repeat, in_compute) in [
                    (held_pass[id], REPEAT_REASON, PASSES_IN_COMPUTE_REASON),
                    (
                        held_compute[id],
                        COMPUTE_IN_REPEAT_REASON,
                        COMPUTE_IN_COMPUTE_REASON,
                    ),
                ] {
                    if !held {
                        continue;
                    }
                    for zone in bits_members(&ins) {
                        let reason = match zone_kind[zone] {
                            ZoneKind::Repeat => in_repeat,
                            ZoneKind::Compute => in_compute,
                            _ => continue,
                        };
                        refused[id] = Some(reason);
                        bits_clear(&mut ins, zone);
                    }
                }
                if let Some(zone) = zone_of_id[id] {
                    if id as u32 == zone_input[zone] {
                        bits_set(&mut ins, zone);
                    }
                    if id as u32 == zone_output[zone] {
                        let input = zone_input[zone] as usize;
                        bits_or(&mut ins, &inside[input * words..(input + 1) * words]);
                        bits_clear(&mut ins, zone);
                        bits_set(&mut aft, zone);
                    }
                }
                // Inside and after the same zone: the links bringing the inside flag in are
                // the culprits.
                for zone in bits_members(&ins) {
                    if !bits_has(&aft, zone) {
                        continue;
                    }
                    for &link in own_links {
                        let source = link_source[link] as usize;
                        if bits_has(&inside[source * words..(source + 1) * words], zone) {
                            newly.push(link_id[link] as usize);
                        }
                    }
                }
                inside[id * words..(id + 1) * words].copy_from_slice(&ins);
                after[id * words..(id + 1) * words].copy_from_slice(&aft);
            }

            // Inside two unrelated zones: keep the innermost chain, drop links bringing in
            // foreign zones.
            for zone in 0..zone_count {
                let output = zone_output[zone] as usize;
                ancestors[zone * words..(zone + 1) * words]
                    .copy_from_slice(&inside[output * words..(output + 1) * words]);
            }
            for &id in &place_id {
                let id = id as usize;
                let mut flags = inside[id * words..(id + 1) * words].to_vec();
                if let Some(own) = zone_of_id[id] {
                    bits_clear(&mut flags, own);
                }
                let Some(keep) = innermost_zone(&flags, &inside, &zone_output, words) else {
                    continue;
                };
                let mut chain = ancestors[keep * words..(keep + 1) * words].to_vec();
                bits_set(&mut chain, keep);
                let foreign: Vec<usize> = bits_members(&flags)
                    .into_iter()
                    .filter(|&zone| !bits_has(&chain, zone))
                    .collect();
                if foreign.is_empty() {
                    continue;
                }
                let mut suspects: Vec<usize> =
                    incoming[incoming_start[id]..incoming_start[id + 1]].to_vec();
                if let Some(own) = zone_of_id[id].filter(|&own| zone_output[own] as usize == id) {
                    let input = zone_input[own] as usize;
                    suspects.extend_from_slice(
                        &incoming[incoming_start[input]..incoming_start[input + 1]],
                    );
                }
                for link in suspects {
                    let source = link_source[link] as usize;
                    let source_flags = &inside[source * words..(source + 1) * words];
                    if foreign.iter().any(|&zone| bits_has(source_flags, zone)) {
                        newly.push(link_id[link] as usize);
                    }
                }
            }
            // A zone inside itself, through the zones it's inside, would leave the chain of
            // parents without an end. No cycle of links need show it.
            if newly.is_empty()
                && let Some((zone, outer)) =
                    zone_inside_itself_numbers(document_order, &ancestors, words)
            {
                for id in [zone_input[zone] as usize, zone_output[zone] as usize] {
                    for &link in &incoming[incoming_start[id]..incoming_start[id + 1]] {
                        let source = link_source[link] as usize;
                        if bits_has(&inside[source * words..(source + 1) * words], outer) {
                            newly.push(link_id[link] as usize);
                            refused[id] = Some(MUTUAL_NESTING_REASON);
                        }
                    }
                }
            }
            if newly.is_empty() {
                break;
            }
            for &link in &newly {
                invalid[link] = true;
            }
        }

        // 3. Nesting, depth and membership.
        for zone in 0..zone_count {
            let outer = ancestors[zone * words..(zone + 1) * words].to_vec();
            parent[zone] = innermost_zone(&outer, &inside, &zone_output, words);
            depth[zone] = bits_count(&outer);
        }
        let mut memberships: Vec<(usize, usize)> = Vec::new();
        for &id in &place_id {
            let id = id as usize;
            if let Some(own) = zone_of_id[id] {
                node_zone[id] = Some(own);
                continue;
            }
            let zone = innermost_zone(
                &inside[id * words..(id + 1) * words],
                &inside,
                &zone_output,
                words,
            );
            node_zone[id] = zone;
            let mut current = zone;
            while let Some(outer) = current {
                memberships.push((outer, id));
                current = parent[outer];
            }
        }
        for (zone, id) in memberships {
            members[zone].insert(names.list[id].to_owned());
        }
        for &zone in document_order {
            let mut current = parent[zone];
            while let Some(outer) = current {
                members[outer].insert(zone_at[zone].input_id.clone());
                members[outer].insert(zone_at[zone].output_id.clone());
                current = parent[outer];
            }
        }

        // 4. Links may stay in a zone or enter nested zones, never leave one.
        let side = |id: usize, output_side: bool| -> Option<usize> {
            if let Some(zone) = zone_of_id[id] {
                let boundary = if output_side {
                    zone_output[zone]
                } else {
                    zone_input[zone]
                };
                if id as u32 == boundary {
                    return parent[zone];
                }
            }
            node_zone[id]
        };
        let contains = |outer: usize, inner: Option<usize>| -> bool {
            let mut current = inner;
            while let Some(zone) = current {
                if zone == outer {
                    return true;
                }
                current = parent[zone];
            }
            false
        };
        let mut leaving: Vec<usize> = Vec::new();
        for link in 0..edges.len() {
            if invalid[link_id[link] as usize] {
                continue;
            }
            if let Some(from) = side(link_source[link] as usize, true)
                && !contains(from, side(link_target[link] as usize, false))
            {
                leaving.push(link_id[link] as usize);
            }
        }
        for link in leaving {
            invalid[link] = true;
        }
    }

    // Reasons, by link, in document order of the links.
    let mut reasons: OrderedMap<&'static str> = OrderedMap::default();
    for link in 0..edges.len() {
        let id = link_id[link] as usize;
        if !invalid[id] {
            continue;
        }
        if let Some(reason) = refused[link_target[link] as usize] {
            reasons.insert(link_names.list[id].to_owned(), reason);
        }
    }
    let compute_zone_of = |id: usize| -> Option<usize> {
        let mut current = node_zone[id];
        while let Some(zone) = current {
            if zone_kind[zone] == ZoneKind::Compute {
                return Some(zone);
            }
            current = parent[zone];
        }
        None
    };
    // An Invocation's values exist only per invocation of a compute zone.
    for link in 0..edges.len() {
        let id = link_id[link] as usize;
        let source = link_source[link] as usize;
        if invalid[id] || !node_at(source).is_some_and(|n| n.is(INVOCATION)) {
            continue;
        }
        if root && compute_zone_of(source).is_none() {
            invalid[id] = true;
            reasons.insert(link_names.list[id].to_owned(), INVOCATION_REASON);
        }
    }
    // Workgroup memory exists only inside one compute zone: a Share or Read outside one is
    // invalid, and a shared link must join nodes of the same zone.
    for link in 0..edges.len() {
        let id = link_id[link] as usize;
        if invalid[id] {
            continue;
        }
        let source = link_source[link] as usize;
        let target = link_target[link] as usize;
        let source_is_share = node_at(source).is_some_and(|n| n.is(WORKGROUP_SHARE));
        let target_is_read = node_at(target).is_some_and(|n| n.is(WORKGROUP_READ));
        let shared_link = (source_is_share && edges[link].source_handle == SHARED_HANDLE)
            || (target_is_read && edges[link].target_handle == SHARED_HANDLE);
        let loose_memory = |at: usize| {
            node_at(at).is_some_and(|n| n.is(WORKGROUP_SHARE) || n.is(WORKGROUP_READ))
                && compute_zone_of(at).is_none()
        };
        let reason = if root && (loose_memory(source) || loose_memory(target)) {
            Some(WORKGROUP_REASON)
        } else if shared_link && compute_zone_of(source) != compute_zone_of(target) {
            Some(WORKGROUP_ZONE_REASON)
        } else {
            None
        };
        if let Some(reason) = reason {
            invalid[id] = true;
            reasons.insert(link_names.list[id].to_owned(), reason);
        }
    }
    // A group holding workgroup memory or an Invocation is refused outside a compute zone the way
    // its nodes would be, with the reason for what it holds.
    if root {
        let mut incident_pairs: Vec<(usize, usize)> = Vec::with_capacity(2 * edges.len());
        for link in 0..edges.len() {
            let source = link_source[link] as usize;
            let target = link_target[link] as usize;
            incident_pairs.push((source, link));
            if target != source {
                incident_pairs.push((target, link));
            }
        }
        let (incident_start, incident) = rows(id_count, incident_pairs.iter().copied());
        for (place, node) in nodes.iter().enumerate() {
            let id = place_id[place] as usize;
            if compute_zone_of(id).is_some() {
                continue;
            }
            let Some(definition) = node.definition_ref() else {
                continue;
            };
            let reason = if options.invoking.contains(definition) {
                INVOCATION_REASON
            } else if options.sharing.contains(definition) || options.reading.contains(definition) {
                WORKGROUP_REASON
            } else {
                continue;
            };
            for &link in &incident[incident_start[id]..incident_start[id + 1]] {
                let link_at = link_id[link] as usize;
                if !invalid[link_at] {
                    invalid[link_at] = true;
                    reasons.insert(link_names.list[link_at].to_owned(), reason);
                }
            }
        }
    }

    let zone_list: Vec<Zone> = (0..zone_count)
        .map(|place| {
            let number = number_of_place[place];
            let zone = zone_at[number];
            Zone {
                id: zone.id.clone(),
                kind: zone.kind,
                input_id: zone.input_id.clone(),
                output_id: zone.output_id.clone(),
                parent: parent[number].map(|outer| zone_at[outer].id.clone()),
                depth: depth[number],
                members: std::mem::take(&mut members[number]),
            }
        })
        .collect();
    let zones: OrderedMap<Zone> = zone_list
        .into_iter()
        .map(|zone| (zone.id.clone(), zone))
        .collect();
    let node_zone: FxHashMap<String, String> = place_id
        .iter()
        .filter_map(|&id| {
            let id = id as usize;
            let zone = node_zone[id]?;
            Some((names.list[id].to_owned(), zone_at[zone].id.clone()))
        })
        .collect();
    let invalid_edges: FxHashSet<String> = invalid
        .iter()
        .enumerate()
        .filter(|(_, invalid)| **invalid)
        .map(|(id, _)| link_names.list[id].to_owned())
        .collect();
    ZoneAnalysis {
        zones,
        zone_of_boundary,
        node_zone,
        invalid_edges,
        reasons,
        unpaired,
        uniform_reads: FxHashSet::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{GroupRef, Point};
    use crate::types::HandleType;

    const ACC: &str = "acc";

    fn node(id: &str, node_type: &str) -> GraphNode {
        GraphNode::new(id, node_type, Point::default())
    }

    fn group(id: &str, definition: &str) -> GraphNode {
        let mut n = node(id, "node-group");
        n.group = Some(GroupRef {
            definition_ref: definition.into(),
            locked: false,
        });
        n
    }

    fn acc() -> ZoneItem {
        ZoneItem::new(ACC, "Accumulator", HandleType::Fixed(WgslType::F32))
    }

    /// A zone of `kind` named `id`: its input `<id>_in` pairs with `<id>_out`.
    fn zone(id: &str, kind: ZoneKind) -> Vec<GraphNode> {
        let (input, output) = kind.boundaries();
        let mut input_node = node(&format!("{id}_in"), input);
        input_node.data.paired_output = Some(format!("{id}_out"));
        let mut output_node = node(&format!("{id}_out"), output);
        output_node.data.items = Some(vec![acc()]);
        vec![input_node, output_node]
    }

    fn edge(source: &str, source_handle: &str, target: &str, target_handle: &str) -> GraphEdge {
        GraphEdge {
            id: format!("{source}.{source_handle}->{target}.{target_handle}"),
            source: source.into(),
            target: target.into(),
            source_handle: source_handle.into(),
            target_handle: target_handle.into(),
        }
    }

    fn analyze(nodes: &[GraphNode], edges: &[GraphEdge]) -> ZoneAnalysis {
        analyze_zones(nodes, edges, &ZoneOptions::default(), true)
    }

    fn with_nodes(parts: Vec<Vec<GraphNode>>) -> Vec<GraphNode> {
        parts.into_iter().flatten().collect()
    }

    #[test]
    fn nodes_downstream_of_the_input_are_inside_and_invariants_are_not() {
        let nodes = with_nodes(vec![
            zone("z", ZoneKind::Repeat),
            vec![
                node("init", "declare"),
                node("body", "add"),
                node("out", "frag-output"),
            ],
        ]);
        let edges = [
            edge("init", "value", "z_in", ACC),
            edge("z_in", ACC, "body", "operands"),
            edge("body", "result", "z_out", ACC),
            edge("z_out", ACC, "out", "color"),
        ];
        let analysis = analyze(&nodes, &edges);
        assert_eq!(
            analysis.zones.get("z_in").map(|z| z.output_id.as_str()),
            Some("z_out")
        );
        assert_eq!(analysis.node_zone.get("body"), Some(&"z_in".to_owned()));
        assert_eq!(analysis.node_zone.get("init"), None);
        assert_eq!(analysis.node_zone.get("out"), None);
        let members: Vec<&String> = analysis
            .zones
            .get("z_in")
            .expect("zone")
            .members
            .iter()
            .collect();
        assert_eq!(members, vec!["body"]);
        assert!(analysis.invalid_edges.is_empty());
    }

    #[test]
    fn links_leaving_a_zone_into_a_sink_are_invalid() {
        let nodes = with_nodes(vec![
            zone("z", ZoneKind::Repeat),
            vec![node("body", "add"), node("out", "frag-output")],
        ]);
        let edges = [
            edge("z_in", ACC, "body", "operands"),
            edge("body", "result", "z_out", ACC),
            edge("body", "result", "out", "color"),
        ];
        let analysis = analyze(&nodes, &edges);
        assert!(analysis.invalid_edges.contains("body.result->out.color"));
    }

    #[test]
    fn a_node_both_inside_and_after_a_zone_drops_the_link_bringing_it_in() {
        let nodes = with_nodes(vec![
            zone("z", ZoneKind::Repeat),
            vec![
                node("body", "add"),
                node("mix", "add"),
                node("out", "frag-output"),
            ],
        ]);
        let edges = [
            edge("z_in", ACC, "body", "operands"),
            edge("body", "result", "z_out", ACC),
            edge("body", "result", "mix", "operands"),
            edge("z_out", ACC, "mix", "operands"),
            edge("mix", "result", "out", "color"),
        ];
        let analysis = analyze(&nodes, &edges);
        let invalid: Vec<&String> = analysis.invalid_edges.iter().collect();
        assert_eq!(invalid, vec!["body.result->mix.operands"]);
        assert_eq!(analysis.node_zone.get("mix"), None);
    }

    #[test]
    fn links_merging_two_unrelated_zones_drop_one_of_them() {
        let nodes = with_nodes(vec![
            zone("a", ZoneKind::Repeat),
            zone("b", ZoneKind::Repeat),
            vec![node("both", "add")],
        ]);
        let edges = [
            edge("a_in", ACC, "both", "operands"),
            edge("b_in", ACC, "both", "operands"),
            edge("a_in", ACC, "a_out", ACC),
            edge("b_in", ACC, "b_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        assert_eq!(analysis.invalid_edges.len(), 1);
        assert!(analysis.node_zone.contains_key("both"));
    }

    #[test]
    fn a_zone_whose_output_depends_on_another_zones_body_nests_in_it() {
        let nodes = with_nodes(vec![
            zone("a", ZoneKind::Repeat),
            zone("b", ZoneKind::Repeat),
            vec![node("both", "add")],
        ]);
        let edges = [
            edge("a_in", ACC, "both", "operands"),
            edge("b_in", ACC, "both", "operands"),
            edge("both", "result", "a_out", ACC),
            edge("a_out", ACC, "b_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        assert_eq!(
            analysis
                .zones
                .get("a_in")
                .and_then(|z| z.parent.clone())
                .as_deref(),
            Some("b_in")
        );
        assert!(analysis.invalid_edges.is_empty());
    }

    #[test]
    fn zones_fed_from_another_zones_body_nest_with_depth() {
        let nodes = with_nodes(vec![
            zone("outer", ZoneKind::Repeat),
            zone("inner", ZoneKind::Repeat),
        ]);
        let edges = [
            edge("outer_in", ACC, "inner_in", ACC),
            edge("inner_out", ACC, "outer_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        let inner = analysis.zones.get("inner_in").expect("inner zone");
        assert_eq!(inner.parent.as_deref(), Some("outer_in"));
        assert_eq!(inner.depth, 1);
        assert!(
            analysis
                .zones
                .get("outer_in")
                .expect("outer")
                .members
                .contains("inner_out")
        );
        assert!(analysis.invalid_edges.is_empty());
    }

    #[test]
    fn unpaired_zone_nodes_are_flagged_and_their_links_invalid() {
        let mut lonely = node("lonely", "repeat-output");
        lonely.data.items = Some(vec![acc()]);
        let nodes = vec![lonely, node("out", "frag-output")];
        let edges = [edge("lonely", ACC, "out", "color")];
        let analysis = analyze(&nodes, &edges);
        assert!(analysis.unpaired.contains("lonely"));
        assert_eq!(analysis.invalid_edges.len(), 1);
    }

    #[test]
    fn a_cycle_through_the_implicit_input_to_output_link_is_detected() {
        let nodes = with_nodes(vec![
            zone("z", ZoneKind::Repeat),
            vec![node("init", "declare"), node("body", "add")],
        ]);
        let edges = [
            edge("init", "value", "z_in", ACC),
            edge("z_in", ACC, "body", "operands"),
            edge("body", "result", "z_out", ACC),
        ];
        assert!(would_create_cycle(&nodes, &edges, "z_out", "z_in"));
        assert!(!would_create_cycle(&nodes, &edges, "init", "body"));
    }

    /// Each zone's output reads a node of the other's body, which no cycle of links shows.
    #[test]
    fn two_zones_reading_each_others_bodies_dont_nest_in_each_other() {
        let nodes = with_nodes(vec![
            zone("a", ZoneKind::Repeat),
            zone("b", ZoneKind::Repeat),
            vec![node("x", "add"), node("y", "add")],
        ]);
        let edges = [
            edge("a_in", ACC, "x", "operands"),
            edge("x", "result", "b_out", ACC),
            edge("b_in", ACC, "y", "operands"),
            edge("y", "result", "a_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        assert_eq!(analysis.invalid_edges.len(), 1);
        let reason = analysis.invalid_edges.iter().next().expect("one link");
        assert!(analysis.reasons.contains_key(reason));
    }

    #[test]
    fn an_invocation_belongs_to_the_first_compute_zone_it_reaches() {
        let nodes = with_nodes(vec![
            zone("a", ZoneKind::Compute),
            zone("b", ZoneKind::Compute),
            zone("c", ZoneKind::Compute),
            vec![
                node("inv", INVOCATION),
                node("first", "read-buffer"),
                node("second", "read-buffer"),
            ],
        ]);
        let edges = [
            edge("inv", "local_index", "a_out", ACC),
            edge("a_out", ACC, "first", "buffer"),
            edge("first", "value", "b_out", ACC),
            edge("a_out", ACC, "second", "buffer"),
            edge("second", "value", "c_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        assert!(analysis.invalid_edges.is_empty());
        assert_eq!(analysis.node_zone.get("inv"), Some(&"a_in".to_owned()));
        assert!(analysis.zones.values().all(|z| z.parent.is_none()));
    }

    #[test]
    fn passes_zones_pair_and_keep_what_they_repeat_inside() {
        let nodes = with_nodes(vec![
            zone("p", ZoneKind::Passes),
            vec![node("init", "declare"), node("body", "add")],
        ]);
        let edges = [
            edge("init", "value", "p_in", ACC),
            edge("p_in", ACC, "body", "operands"),
            edge("body", "result", "p_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        assert_eq!(
            analysis.zones.get("p_in").map(|z| z.kind),
            Some(ZoneKind::Passes)
        );
        assert_eq!(
            analysis.zone_of_boundary.get("p_out"),
            Some(&"p_in".to_owned())
        );
        assert!(analysis.unpaired.is_empty());
        assert_eq!(analysis.node_zone.get("body"), Some(&"p_in".to_owned()));
        assert_eq!(analysis.node_zone.get("init"), None);
    }

    #[test]
    fn a_passes_zone_inside_a_repeat_zone_is_invalid_with_a_reason() {
        let nodes = with_nodes(vec![
            zone("r", ZoneKind::Repeat),
            zone("p", ZoneKind::Passes),
        ]);
        let edges = [
            edge("r_in", ACC, "p_in", ACC),
            edge("p_in", ACC, "p_out", ACC),
            edge("p_out", ACC, "r_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        let invalid: Vec<&String> = analysis.invalid_edges.iter().collect();
        assert_eq!(invalid, vec!["r_in.acc->p_in.acc"]);
        let reason = analysis
            .reasons
            .get("r_in.acc->p_in.acc")
            .copied()
            .unwrap_or_default();
        assert!(reason.contains("runs inside one pass"), "{reason}");
    }

    #[test]
    fn a_repeat_zone_inside_a_passes_zone_is_valid() {
        let nodes = with_nodes(vec![
            zone("p", ZoneKind::Passes),
            zone("r", ZoneKind::Repeat),
        ]);
        let edges = [
            edge("p_in", ACC, "r_in", ACC),
            edge("r_in", ACC, "r_out", ACC),
            edge("r_out", ACC, "p_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        assert!(analysis.invalid_edges.is_empty());
        assert_eq!(
            analysis
                .zones
                .get("r_in")
                .and_then(|z| z.parent.clone())
                .as_deref(),
            Some("p_in")
        );
    }

    #[test]
    fn a_passes_zone_inside_a_simulation_is_valid_and_the_reverse_is_not() {
        let nodes = with_nodes(vec![
            zone("s", ZoneKind::Simulation),
            zone("p", ZoneKind::Passes),
        ]);
        let inside = [
            edge("s_in", ACC, "p_in", ACC),
            edge("p_in", ACC, "p_out", ACC),
            edge("p_out", ACC, "s_out", ACC),
        ];
        assert!(analyze(&nodes, &inside).invalid_edges.is_empty());

        let nodes = with_nodes(vec![
            zone("p", ZoneKind::Passes),
            zone("s", ZoneKind::Simulation),
        ]);
        let reversed = [
            edge("p_in", ACC, "s_in", ACC),
            edge("s_in", ACC, "s_out", ACC),
            edge("s_out", ACC, "p_out", ACC),
        ];
        let analysis = analyze(&nodes, &reversed);
        let invalid: Vec<&String> = analysis.invalid_edges.iter().collect();
        assert_eq!(invalid, vec!["p_in.acc->s_in.acc"]);
        let reason = analysis
            .reasons
            .get("p_in.acc->s_in.acc")
            .copied()
            .unwrap_or_default();
        assert!(reason.contains("steps once a frame"), "{reason}");
    }

    #[test]
    fn passes_zones_nest_in_passes_zones() {
        let nodes = with_nodes(vec![
            zone("outer", ZoneKind::Passes),
            zone("inner", ZoneKind::Passes),
        ]);
        let edges = [
            edge("outer_in", ACC, "inner_in", ACC),
            edge("inner_in", ACC, "inner_out", ACC),
            edge("inner_out", ACC, "outer_out", ACC),
        ];
        let analysis = analyze(&nodes, &edges);
        assert!(analysis.invalid_edges.is_empty());
        assert_eq!(
            analysis.zones.get("inner_in").map(|z| z.kind),
            Some(ZoneKind::Passes)
        );
    }

    #[test]
    fn a_group_computing_passes_is_refused_in_a_repeat_zone() {
        let nodes = with_nodes(vec![zone("r", ZoneKind::Repeat), vec![group("g", "loop")]]);
        let edges = [edge("r_in", ACC, "g", ACC), edge("g", ACC, "r_out", ACC)];
        let mut options = ZoneOptions::default();
        options.looping.insert("loop".into());
        let analysis = analyze_zones(&nodes, &edges, &options, true);
        let invalid: Vec<&String> = analysis.invalid_edges.iter().collect();
        assert_eq!(invalid, vec!["r_in.acc->g.acc"]);
        let reason = analysis
            .reasons
            .get("r_in.acc->g.acc")
            .copied()
            .unwrap_or_default();
        assert!(reason.contains("runs inside one pass"), "{reason}");
        assert!(analyze(&nodes, &edges).invalid_edges.is_empty());
    }

    #[test]
    fn a_group_computing_a_compute_zone_is_refused_in_a_repeat_or_compute_zone() {
        for (kind, reason) in [
            (ZoneKind::Repeat, COMPUTE_IN_REPEAT_REASON),
            (ZoneKind::Compute, COMPUTE_IN_COMPUTE_REASON),
        ] {
            let nodes = with_nodes(vec![zone("z", kind), vec![group("g", "dispatch")]]);
            let edges = [edge("z_in", ACC, "g", ACC), edge("g", ACC, "z_out", ACC)];
            let mut options = ZoneOptions::default();
            options.computing.insert("dispatch".into());
            let analysis = analyze_zones(&nodes, &edges, &options, true);
            let invalid: Vec<&String> = analysis.invalid_edges.iter().collect();
            assert_eq!(invalid, vec!["z_in.acc->g.acc"]);
            assert_eq!(analysis.reasons.get("z_in.acc->g.acc"), Some(&reason));
        }
    }

    #[test]
    fn a_compute_zone_is_refused_in_a_repeat_zone() {
        let nodes = with_nodes(vec![
            zone("r", ZoneKind::Repeat),
            zone("c", ZoneKind::Compute),
        ]);
        let edges = [
            edge("r_in", ACC, "c_in", ACC),
            edge("c_in", ACC, "c_out", ACC),
            edge("c_out", ACC, "r_out", ACC),
        ];
        let analysis = analyze_zones(&nodes, &edges, &ZoneOptions::default(), true);
        assert!(analysis.invalid_edges.contains("r_in.acc->c_in.acc"));
        assert_eq!(
            analysis.reasons.get("r_in.acc->c_in.acc"),
            Some(&COMPUTE_IN_REPEAT_REASON)
        );
    }

    #[test]
    fn a_group_computing_a_simulation_is_refused_in_a_passes_zone() {
        let nodes = with_nodes(vec![zone("p", ZoneKind::Passes), vec![group("g", "sim")]]);
        let edges = [edge("p_in", ACC, "g", ACC), edge("g", ACC, "p_out", ACC)];
        let mut options = ZoneOptions::default();
        options.simulating.insert("sim".into());
        let analysis = analyze_zones(&nodes, &edges, &options, true);
        let invalid: Vec<&String> = analysis.invalid_edges.iter().collect();
        assert_eq!(invalid, vec!["p_in.acc->g.acc"]);
        let reason = analysis
            .reasons
            .get("p_in.acc->g.acc")
            .copied()
            .unwrap_or_default();
        assert!(reason.contains("steps once a frame"), "{reason}");
    }

    #[test]
    fn zone_items_of_a_passes_zone_may_be_textures_and_a_repeat_zones_may_not() {
        let texture = ZoneItem::new("img", "Image", HandleType::Fixed(WgslType::Texture));
        let mut passes = node("p_out", "pass-repeat-output");
        passes.data.items = Some(vec![texture.clone()]);
        assert_eq!(zone_items(Some(&passes)).len(), 1);
        let mut repeat = node("r_out", "repeat-output");
        repeat.data.items = Some(vec![texture]);
        assert!(zone_items(Some(&repeat)).is_empty());
    }

    #[test]
    fn passes_iterations_are_capped_at_max_pass_iterations() {
        assert_eq!(MAX_PASS_ITERATIONS, 4096);
        let mut input = node("p_in", PASS_REPEAT_INPUT);
        input.data.max_iterations = Some(1_000_000_000);
        assert_eq!(zone_max_iterations(&input), MAX_PASS_ITERATIONS);
    }

    #[test]
    fn a_document_made_the_root_is_analysed_as_one_though_it_was_a_definition() {
        // Root-ness is the project's, not the document's, and the cache is keyed by address:
        // the same document must not keep its definition's analysis once it is the root.
        let mut project = GraphProject::default();
        let doc = Arc::new(GraphDocument::from_parts(
            vec![node("inv", INVOCATION), node("sink", "read-buffer")],
            vec![edge("inv", "local_index", "sink", "buffer")],
        ));
        let resolver = TypeResolver::new();
        let options = ZoneOptions::default();
        project
            .definitions
            .insert_shared("definition".to_owned(), doc.clone());
        let as_definition = cached_zone_analysis(&resolver, &project, &doc, &options);
        assert!(as_definition.invalid_edges.is_empty());
        // Re-keying the same document as the root keeps its address: an existing key
        // would copy it instead.
        project.definitions.shift_remove(crate::graph::ROOT_ID);
        project
            .definitions
            .insert_shared(crate::graph::ROOT_ID.to_owned(), doc.clone());
        let as_root = cached_zone_analysis(&resolver, &project, &doc, &options);
        assert_eq!(as_root.invalid_edges.len(), 1);
    }

    #[test]
    fn the_roots_analysis_the_hash_makes_is_the_one_the_plan_finds() {
        let mut project = GraphProject::default();
        let root = project.root().clone();
        let mut nodes = root.nodes().to_vec();
        nodes.push(node("inv", INVOCATION));
        nodes.push(node("sink", "read-buffer"));
        let doc = Arc::new(GraphDocument::from_parts(
            nodes,
            vec![edge("inv", "local_index", "sink", "buffer")],
        ));
        project.definitions.shift_remove(crate::graph::ROOT_ID);
        project
            .definitions
            .insert_shared(crate::graph::ROOT_ID.to_owned(), doc);
        let model = crate::graph::GraphModel::new(project);
        let project = model.project();
        let options = ZoneOptions::default();
        let made =
            root_analysis_unchecked(project, &options).expect("a root with no workgroup memory");
        assert_eq!(made.invalid_edges.len(), 1);
        let found = cached_zone_analysis_of(
            &TypeResolver::new(),
            project,
            project.root(),
            crate::graph::ROOT_ID,
            &options,
        );
        assert!(std::rc::Rc::ptr_eq(&made, &found));
        let again = root_analysis_unchecked(project, &options).expect("kept");
        assert!(std::rc::Rc::ptr_eq(&made, &again));
    }
}
