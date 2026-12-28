//! WGSL generation: the root document becomes `frag`, each group a function
//! returning a struct of its outputs, each repeat zone a `for` loop.

use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use indexmap::IndexMap;

/// An `IndexMap` with the fast hasher: its keys are ours, not an attacker's.
type FxIndexMap<K, V> = IndexMap<K, V, rustc_hash::FxBuildHasher>;
use serde::Deserialize;
use thiserror::Error;

use super::dependencies::{DepsCache, SizeStability};
use super::fold::{Known, KnownInputs};
use super::helpers::HelperRegistry;
use super::lets::{placeholders, simplify_body, writes};
use super::literals::{
    UniformInput, UniformValue, format_wgsl_literal, ident_suffix, param_value, push_ident_suffix,
    uniform_name, uniform_value,
};
use super::program::{
    BufferAccess, BufferBinding, FRAGMENT_VAR, FRAME_VALUES_VAR, FRAME_VAR, FrameValueUse,
    SIMULATION_DELTA_FIELD, SamplerBinding, TextureBinding, UNIFORMS_VAR, UniformScalar,
    buffer_name, texture_levels_field,
};
use super::target::{ComputeBuffer, ComputeItem, Probe, ProbeKind, ShaderTarget, SimulationStage};
use super::texture_read::{ReadEnv, ReadOptions, read_texture, texel_as_color};
use super::uniform_names::UniformId;
use crate::compatibility::NodePath;
use crate::enums::{
    EdgeList, EnumDocument, MATCH, MATCH_SELECTOR, WIDTH_SWITCH, WIDTH_SWITCH_VALUE, case_handle,
    group_constants, varying_handle,
};
use crate::frame::{FrameCompiler, frame_value_field};
use crate::graph::{
    FRAG_OUTPUT, GROUP_INPUT, GROUP_OUTPUT, GraphDocument, GraphEdge, GraphNode, GraphProject,
    NODE_GROUP, REROUTE, ROOT_ID,
};
use crate::nodes::block::{BLOCK_TO_FRAME, is_block_tier_node};
use crate::nodes::live::is_live_node;
use crate::nodes::{
    BUFFER_LENGTH, CUSTOM_COMPUTE, CUSTOM_WGSL, INDEX_SWITCH, INDEX_SWITCH_INDEX, READ_BUFFER,
    RENDER_TEXTURE, SAMPLE_TEXTURE, SAMPLE_TEXTURE_UV, TEXTURE_SIZE, compute_input_sockets,
    compute_items, index_switch_case, index_switch_cases, kernel_output_variable, match_case,
    resolve_descriptor, texture_coordinates,
};
use crate::passes::texel_type;
use crate::passes::{
    BufferSource, DispatchDomain, Instance, LoopRead, SimulationRef, StateItem, StateRead,
    TextureFormat, TextureSize, TextureSource, TextureSources, item_size_input_ids, loop_source,
    pack_state, same_size, state_source, unpack_state,
};
use crate::topo::topological_indices;
use crate::types::{
    CtxEnv, GroupHandleDef, HelperName, InputValue, NodeDescriptor, ResolvedNodeTypes,
    SamplerAddress, SamplerFilter, ScalarKind, TypeBindings, TypeResolver, Value, WgslType,
    ZoneItem, bound_type, complete_bindings, convert_var, input_control, is_connection_compatible,
    make_type,
};
use crate::zones::{
    DEFAULT_ITERATIONS, DELTA_TIME_HANDLE, ITERATION_HANDLE, ITERATIONS_HANDLE,
    MAX_UNROLL_ITERATIONS, PASS_REPEAT_INPUT, PASS_REPEAT_OUTPUT, REPEAT_INPUT, REPEAT_OUTPUT,
    SIMULATION_INPUT, SIMULATION_OUTPUT, SKIP_HANDLE, Zone, ZoneAnalysis, ZoneKind,
    paired_output_id, zone_items, zone_max_iterations,
};
use crate::zones::{TEXEL_HANDLE, UV_HANDLE, buffer_index_handle, texture_position_handle};
use crate::zones::{enters_compute_zone, keeps_textures, zone_options};

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CodegenError {
    #[error("Cycle detected in the node graph - cannot generate shader")]
    Cycle,
    #[error("{0}")]
    Unsupported(String),
}

/// What generation reads: the project and its type resolver.
#[derive(Clone, Copy)]
pub struct CodegenGraph<'a> {
    pub project: &'a GraphProject,
    pub resolver: &'a TypeResolver,
}

#[derive(Clone, Debug, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ShaderOptions {
    /// The definitions (`ROOT_ID` for the root) whose unlinked input values
    /// are read from uniforms rather than written into the shader: editing
    /// them then only changes the uniforms. Values of other documents stay literals.
    pub uniform_scopes: Vec<String>,
    /// Within the scopes, only the root's group inputs (its interface, the props)
    /// are uniforms: every other unlinked value is compiled in, as in a locked
    /// document. An export's element writes only the props, so nothing else needs one.
    pub interface_only: bool,
    /// Whether every program also carries its GLSL ES 3.00 translation (for WebGL2).
    pub glsl: bool,
    /// Writes every node's statements as they are, rather than evaluating the
    /// nodes whose inputs are all literals while generating.
    pub no_folding: bool,
    /// Computes every node in the shader, rather than reading the frame values
    /// the frame program computes once a frame.
    pub no_hoisting: bool,
}

/// A generated fragment (defining `frag`) and the uniform values it reads.
#[derive(Clone, Debug, PartialEq)]
pub struct ShaderSource {
    pub fragment: String,
    /// In the order the shader declares them.
    pub uniforms: Vec<(UniformId, UniformValue)>,
    /// The lines of `fragment` each node's statements are on, by node id.
    pub line_map: BTreeMap<String, Range<usize>>,
    /// The textures the shader reads, in binding order.
    pub textures: Vec<TextureBinding>,
    /// The buffers the shader reads, in binding order.
    pub buffers: Vec<BufferBinding>,
    pub samplers: Vec<SamplerBinding>,
    /// The types of the colour attachments it draws into; a colour without.
    pub targets: Option<Vec<WgslType>>,
    /// The simulation it computes something of (by `SimulationRef::id`), if any.
    pub simulation: Option<String>,
    /// The frame values it reads from the frame values block.
    pub frame_values: Vec<FrameValueUse>,
    /// Whether the one colour it draws is the level 0 texel of its one texture at the pixel,
    /// unchanged: what its nodes pass on of a read, through reroutes, switches and groups, and
    /// nothing else of any texture. The texture's size and format may still differ from the target's.
    pub copies_texture: bool,
    /// The unlinked inputs its uniforms hold, by uniform name, in the order they are met.
    pub uniform_inputs: Vec<(UniformId, UniformInput)>,
    /// The Custom WGSL nodes whose code it holds, in emission order.
    pub custom_nodes: Vec<NodePath>,
    /// The developer nodes it holds, in emission order.
    pub dev_nodes: Vec<NodePath>,
    /// The unrolled repeat zones that compile as loops, and why.
    pub unroll_refused: Vec<UnrollRefusal>,
    /// The Custom WGSL nodes whose code isn't emitted, and why.
    pub custom_refused: Vec<CustomRefusal>,
    /// What of the graph it was generated from, for a later plan to tell whether it still holds.
    pub reads: PassReads,
    /// The bytes of the workgroup memory it declares.
    pub workgroup_memory: u32,
}

/// A `var<workgroup>` array a Workgroup Share writes, one element per invocation of its workgroup.
struct WorkgroupArray {
    key: String,
    name: String,
    element: WgslType,
    length: u32,
}

/// The bytes one element of a workgroup array takes: WGSL aligns vec3 to 16.
fn workgroup_stride(ty: WgslType) -> u32 {
    match ty.components() {
        1 => 4,
        2 => 8,
        _ => 16,
    }
}

/// What generating a shader read of the graph: the root's nodes it emitted
/// code from, what it asked of the frame compiler, and the textures, buffers and
/// kept zone states it looked up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PassReads {
    /// What it asked the frame compiler, with the answers (see `FrameRead`).
    pub frame: Vec<Rc<super::reads::FrameRead>>,
    /// The root's nodes it was generated from, found when it is complete.
    pub root: Option<super::reads::RootRead>,
    pub textures: Vec<TextureRead>,
    pub buffers: Vec<BufferRead>,
    /// The textures read for groups' fingerprints, which plans keep per instance.
    pub fingerprints: Vec<Rc<[TextureRead]>>,
    pub states: Vec<KeptStateRead>,
}

/// A Texture socket's source: an input's (`input`) or an output's.
#[derive(Clone, Debug, PartialEq)]
pub struct TextureRead {
    pub path: Rc<[String]>,
    pub node: String,
    pub handle: String,
    pub input: bool,
    pub source: Rc<crate::passes::TextureResolution>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BufferRead {
    pub path: Vec<String>,
    pub node: String,
    pub input: String,
    pub source: Option<BufferSource>,
}

/// A kept zone's state: a Repeat Passes zone's (`looping`) or a simulation's.
#[derive(Clone, Debug, PartialEq)]
pub struct KeptStateRead {
    pub path: Vec<String>,
    pub zone: String,
    pub looping: bool,
    pub state: Option<crate::passes::SimulationState>,
}

// ── Graph walking ────────────────────────────────────────────────────────────

/// Walk backwards from the `seed_type` nodes (and `seeds`) through edges to
/// find every node contributing to them. A zone output implicitly depends on
/// its input, but a simulation's that `computes` says is read rather than
/// computed (from the textures keeping its state).
/// The nodes reaching a `seed_type` node or a seed, in the order they're found
/// (seeds first, in document order, then breadth first), which frame values
/// are hoisted in.
pub(super) fn find_reachable<'e>(
    nodes: &'e [GraphNode],
    edges: impl IntoIterator<Item = &'e GraphEdge>,
    seed_type: &str,
    seeds: &FxHashSet<&str>,
    computes: &dyn Fn(&GraphNode) -> bool,
) -> Vec<&'e str> {
    let mut reverse: FxHashMap<&'e str, Vec<&'e str>> = FxHashMap::default();
    for e in edges {
        reverse
            .entry(e.target.as_str())
            .or_default()
            .push(e.source.as_str());
    }
    for n in nodes {
        if let Some(output) = paired_output_id(n).filter(|_| computes(n)) {
            reverse.entry(output).or_default().push(&n.id);
        }
    }
    let mut reachable: FxHashSet<&'e str> = FxHashSet::default();
    let mut order: Vec<&'e str> = Vec::new();
    let mut queue: VecDeque<&'e str> = VecDeque::new();
    for n in nodes
        .iter()
        .filter(|n| n.is(seed_type) || seeds.contains(n.id.as_str()))
    {
        if reachable.insert(&n.id) {
            order.push(&n.id);
        }
        queue.push_back(&n.id);
    }
    while let Some(current) = queue.pop_front() {
        for &source in reverse.get(current).into_iter().flatten() {
            if reachable.insert(source) {
                order.push(source);
                queue.push_back(source);
            }
        }
    }
    order
}

/// What a scope emits in one piece: a node, or a child zone.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Unit<'a> {
    Node(&'a str),
    Zone(&'a str),
}

type LiveItems<'a> = BTreeMap<&'a str, BTreeSet<&'a str>>;

/// A group instance's fingerprint, and what making it read.
type Fingerprint = (Rc<str>, Rc<[TextureRead]>, Rc<[BufferRead]>);

/// The inputs of a group node that computing its outputs `read` uses; `None`
/// where they are all to be followed.
type LiveInputs<'f> = dyn FnMut(&GraphNode, &BTreeSet<&str>) -> Option<Rc<FxHashSet<String>>> + 'f;

struct Needed<'a> {
    edges: Vec<&'a GraphEdge>,
    /// Whether a link into a group node was left out as its input is unused.
    pruned: bool,
    /// The reachable nodes, in the order `find_reachable` found them.
    reachable_order: Vec<&'a str>,
    live_items: LiveItems<'a>,
}

/// The edges needed to compute the `seed_type` nodes, and the state items of
/// each repeat zone (by Repeat Output id) they need. An item is needed when
/// its final value is read, or when its current value is read inside the loop
/// by something needed: others are left out, with what only they used. A
/// simulation's items are all computed by the passes computing its state.
/// Likewise, a link into a group node is needed only where the group uses the
/// input for the outputs read, as `live_inputs` says.
/// `read` holds zone items and group outputs read without a link, by node id
/// (a Repeat Output's for its zone's items).
fn needed_edges<'a, 'g: 'a>(
    instance: &Instance<'g>,
    edges: &[&'a GraphEdge],
    seed_type: &str,
    seeds: &FxHashSet<&str>,
    read: &LiveItems<'a>,
    computes: &dyn Fn(&GraphNode) -> bool,
    live_inputs: &mut LiveInputs<'_>,
) -> Needed<'a> {
    // Nodes by index: the document's, then ids links name that it doesn't have.
    let doc: &'a GraphDocument = instance.doc;
    let nodes = doc.nodes();
    let mut extra: Vec<&'a str> = Vec::new();
    let mut index_of = |id: &'a str| -> usize {
        doc.node_index(id).unwrap_or_else(|| {
            let at = extra.iter().position(|e| *e == id).unwrap_or_else(|| {
                extra.push(id);
                extra.len() - 1
            });
            nodes.len() + at
        })
    };
    let ends: Vec<(usize, usize)> = edges
        .iter()
        .map(|e| match instance.ends_of(e) {
            (Some(source), Some(target)) => (source, target),
            _ => (index_of(&e.source), index_of(&e.target)),
        })
        .collect();
    let count = nodes.len() + extra.len();
    let id_of = |i: usize| -> &'a str {
        if i < nodes.len() {
            &nodes[i].id
        } else {
            extra[i - nodes.len()]
        }
    };
    // Zone outputs depend on their inputs, where those are computed.
    let mut paired: Vec<(usize, usize)> = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        if let Some(output) = paired_output_id(n).filter(|_| computes(n))
            && let Some(o) = doc.node_index(output)
        {
            paired.push((o, i));
        }
    }
    let seeded: Vec<usize> = nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.is(seed_type) || seeds.contains(n.id.as_str()))
        .map(|(i, _)| i)
        .collect();
    let item_owner = |node: usize, handle: &str| -> Option<&'a str> {
        let node = nodes.get(node)?;
        if node.is(REPEAT_OUTPUT) {
            return Some(node.id.as_str());
        }
        if node.is(REPEAT_INPUT) && handle != ITERATIONS_HANDLE && handle != ITERATION_HANDLE {
            return paired_output_id(node);
        }
        None
    };
    let is_live = |live: &LiveItems, node: usize, handle: &str| match item_owner(node, handle) {
        None => true,
        Some(owner) => live.get(owner).is_some_and(|items| items.contains(handle)),
    };
    let mut live_items: LiveItems<'a> = read.clone();
    loop {
        let active: Vec<usize> = (0..edges.len())
            .filter(|&k| is_live(&live_items, ends[k].1, &edges[k].target_handle))
            .collect();
        // The nodes reaching a seed, seeds first in document order, then breadth first.
        // The links and pairs into each node, in order, as runs of one list each.
        let (reverse_at, reverse) = runs(count, active.iter().map(|&k| (ends[k].1, k)));
        let (paired_at, paired_into) = runs(count, paired.iter().copied());
        // What is read of each node so far: a group node's grows as its readers
        // are found, and it's gone through again for the inputs that adds.
        let mut read_of: FxHashMap<usize, BTreeSet<&str>> = FxHashMap::default();
        for (node, handles) in read {
            if let Some(i) = doc.node_index(node) {
                read_of.insert(i, handles.clone());
            }
        }
        let nothing_read: BTreeSet<&str> = BTreeSet::new();
        let mut followed = vec![false; edges.len()];
        let mut pruned = false;
        let mut reachable = vec![false; count];
        let mut order: Vec<usize> = Vec::new();
        let mut queue: VecDeque<usize> = VecDeque::new();
        for &i in &seeded {
            if !reachable[i] {
                reachable[i] = true;
                order.push(i);
            }
            queue.push_back(i);
        }
        let mut linked: Vec<(usize, Option<&str>)> = Vec::new();
        while let Some(current) = queue.pop_front() {
            let into = &reverse[reverse_at[current]..reverse_at[current + 1]];
            let used = nodes
                .get(current)
                .filter(|n| n.is(NODE_GROUP) && !into.is_empty())
                .and_then(|n| live_inputs(n, read_of.get(&current).unwrap_or(&nothing_read)));
            linked.clear();
            for &k in into {
                let used = used
                    .as_ref()
                    .is_none_or(|used| used.contains(&edges[k].target_handle));
                pruned |= !used;
                if !used || followed[k] {
                    continue;
                }
                followed[k] = true;
                linked.push((ends[k].0, Some(edges[k].source_handle.as_str())));
            }
            linked.extend(
                paired_into[paired_at[current]..paired_at[current + 1]]
                    .iter()
                    .map(|&input| (input, None)),
            );
            for &(source, handle) in &linked {
                // Only a group node's reads are asked for again, so only its are kept.
                let more = handle.is_some_and(|h| {
                    nodes.get(source).is_some_and(|n| n.is(NODE_GROUP))
                        && read_of.entry(source).or_default().insert(h)
                });
                if !reachable[source] {
                    reachable[source] = true;
                    order.push(source);
                    queue.push_back(source);
                } else if more && nodes.get(source).is_some_and(|n| n.is(NODE_GROUP)) {
                    queue.push_back(source);
                }
            }
        }
        let mut grew = false;
        for &k in &active {
            let (source, _) = ends[k];
            let e = edges[k];
            if !followed[k] || is_live(&live_items, source, &e.source_handle) {
                continue;
            }
            let Some(owner) = item_owner(source, &e.source_handle) else {
                continue;
            };
            live_items
                .entry(owner)
                .or_default()
                .insert(e.source_handle.as_str());
            grew = true;
        }
        if !grew {
            let needed = active
                .into_iter()
                .filter(|&k| followed[k])
                .map(|k| edges[k])
                .collect();
            return Needed {
                edges: needed,
                pruned,
                reachable_order: order.into_iter().map(id_of).collect(),
                live_items,
            };
        }
    }
}

/// `pairs` (a key below `count`, a value) as the runs of values each key has, in order: the
/// offsets of the runs and the values, so the run of key `k` is `values[offsets[k]..offsets[k + 1]]`.
fn runs(
    count: usize,
    pairs: impl Iterator<Item = (usize, usize)> + Clone,
) -> (Vec<usize>, Vec<usize>) {
    let mut offsets = vec![0usize; count + 2];
    for (key, _) in pairs.clone() {
        offsets[key + 2] += 1;
    }
    for at in 2..offsets.len() {
        offsets[at] += offsets[at - 1];
    }
    let mut values = vec![0usize; offsets[count + 1]];
    for (key, value) in pairs {
        values[offsets[key + 1]] = value;
        offsets[key + 1] += 1;
    }
    offsets.pop();
    (offsets, values)
}

fn prefixed_ident(prefix: &str, id: &str) -> String {
    let mut name = String::with_capacity(prefix.len() + id.len());
    name.push_str(prefix);
    push_ident_suffix(&mut name, id);
    name
}

pub(crate) fn var_name(node_id: &str) -> String {
    prefixed_ident("v_", node_id)
}

fn sanitize_ident(id: &str) -> String {
    prefixed_ident("h_", id)
}

// ── Code generation ──────────────────────────────────────────────────────────

/// A group's generated function: its source, name and parameters' types by handle id.
#[derive(Clone)]
struct GroupDecl {
    decl: String,
    fn_name: String,
    param_types: BTreeMap<String, WgslType>,
    /// The struct fields that hold a texel as it is, or a parameter as it is.
    copies: BTreeMap<String, Copied>,
}

/// A group function or output struct of one shader. Its name is decided once
/// the shader is complete, since numbering depends on the other instances of
/// the same group the shader holds; until then code refers to it by
/// `group_placeholder`.
pub(crate) struct GroupName {
    /// The name when the shader holds the only instance of its group in its family.
    pub(crate) base: String,
    /// The group and kind of name (a function or a struct): instances in one family are numbered together.
    pub(crate) family: String,
}

const GROUP_PLACEHOLDER: char = '\u{1}';

pub(crate) fn group_placeholder(index: usize) -> String {
    format!("{GROUP_PLACEHOLDER}{index}{GROUP_PLACEHOLDER}")
}

/// Each slot's final name: its base, or the base numbered from 1 in order of
/// first appearance when its family holds several instances.
pub(crate) fn resolve_group_names(names: &[GroupName]) -> Vec<String> {
    let mut counts: FxHashMap<&str, usize> = FxHashMap::default();
    for name in names {
        *counts.entry(name.family.as_str()).or_default() += 1;
    }
    let mut seen: FxHashMap<&str, usize> = FxHashMap::default();
    names
        .iter()
        .map(|name| {
            if counts[name.family.as_str()] == 1 {
                return name.base.clone();
            }
            let number = seen.entry(name.family.as_str()).or_default();
            *number += 1;
            format!("{}_{number}", name.base)
        })
        .collect()
}

/// `code` with each placeholder replaced by its slot's name.
pub(crate) fn replace_group_names(code: &str, names: &[String]) -> String {
    let mut out = String::with_capacity(code.len());
    let mut rest = code;
    while let Some(start) = rest.find(GROUP_PLACEHOLDER) {
        out.push_str(&rest[..start]);
        let after = &rest[start + GROUP_PLACEHOLDER.len_utf8()..];
        let end = after.find(GROUP_PLACEHOLDER).unwrap_or(after.len());
        let slot = after[..end].parse::<usize>().ok();
        out.push_str(slot.and_then(|i| names.get(i)).map_or("", String::as_str));
        rest = after
            .get(end + GROUP_PLACEHOLDER.len_utf8()..)
            .unwrap_or("");
    }
    out.push_str(rest);
    out
}

/// An output of a node read from a field of the frame values block.
struct HoistedValue {
    field: String,
    storage: WgslType,
    ty: WgslType,
}

/// What decides a group output's value while compiling: the call's path and the handle
/// asked for, and the values of the group's constants and inputs (as bits).
#[derive(PartialEq, Eq, Hash)]
struct GroupOutputCall {
    path: Vec<String>,
    handle: String,
    constants: BTreeMap<String, i64>,
    inputs: Vec<(String, WgslType, Vec<u64>)>,
}

/// What a value the emitter has named is known to be, for a pass that only copies a texture.
#[derive(Clone, Debug, PartialEq)]
enum Copied {
    /// The level 0 texel of the texture bound as this name, at the pixel being drawn, as it is.
    Texture(String),
    /// The group function's parameter of this handle, which a caller may pass such a value in.
    Param(String),
}

struct ShaderState<'s, 'g> {
    graph: CodegenGraph<'g>,
    /// The expressions and variables known to hold a texture's texel as it is, by what is written
    /// for them. Kept apart for each group function body, and left empty in zones, whose names
    /// stand for a value of each iteration.
    copies: FxHashMap<String, Copied>,
    /// Compiles the frame values hoisted out of the shader; the plan evaluates them.
    frame: &'s FrameCompiler<'g>,
    /// The frame values the shader reads, by field name.
    frame_values: FxIndexMap<String, FrameValueUse>,
    helpers: HelperRegistry,
    sources: &'s TextureSources<'g>,
    target_size: TextureSize,
    /// The textures the shader reads, by `TextureSource::id`, in binding order.
    textures: Vec<TextureBinding>,
    /// The buffers the shader reads, by `BufferSource::id`, in binding order.
    buffers: Vec<BufferBinding>,
    /// The samplers the shader uses, by filter and address.
    samplers: Vec<SamplerBinding>,
    /// The simulation the shader computes something of (by `SimulationRef::id`), if any.
    simulation: Option<String>,
    uniform_inputs: FxIndexMap<UniformId, UniformInput>,
    /// What the frame values read depend on, for the sizes of loop items.
    deps: DepsCache,
    /// Every group's generated function (and, for the first one, its output
    /// struct), keyed by definition plus the absent fallback inputs, the
    /// known enum values, the types and the outputs read, so each variant is
    /// emitted once however many instances use it. In emission order.
    group_decls: Vec<GroupDecl>,
    /// The group functions that write nothing, so a `let` calling one can go unread.
    pure_groups: FxHashSet<String>,
    /// The group functions that write, by their placeholder names.
    writing_groups: FxHashSet<String>,
    /// Indices into `group_decls`, by key.
    group_keys: FxHashMap<String, usize>,
    /// Indices into `group_names` of each output struct, by the key of its layout.
    group_structs: FxHashMap<String, usize>,
    /// The group functions and output structs, by placeholder index: see `GroupName`.
    group_names: Vec<GroupName>,
    /// What the plan's shaders decide alike.
    memo: &'s mut PlanMemo<'g>,
    uniform_scopes: FxHashSet<String>,
    /// Whether only the root's group inputs are uniforms (see `ShaderOptions::interface_only`).
    interface_only: bool,
    folding: bool,
    /// Each group output found while compiling: its dry run folds the whole group, and
    /// those of the groups it nests, and every link from the output asks for it.
    group_outputs: RefCell<FxHashMap<GroupOutputCall, Option<Known>>>,
    hoisting: bool,
    uniforms: FxIndexMap<UniformId, UniformValue>,
    error: Option<CodegenError>,
    reads: RefCell<PassReads>,
    /// What it asked the frame compiler, as asked (see `FrameLogItem`).
    frame_log: RefCell<Vec<super::reads::FrameLogItem>>,
    /// The kind of node the root's reachable ones are found from, and their ids.
    root_read: Option<RootReadInput>,
    custom_nodes: Vec<NodePath>,
    dev_nodes: Vec<NodePath>,
    unroll_refused: Vec<UnrollRefusal>,
    custom_refused: Vec<CustomRefusal>,
    /// The module code declaring each name so far, by name: one text per name.
    module_owners: BTreeMap<String, String>,
    /// The workgroup size of the compute zone being generated, if it is one.
    workgroup: Option<[u32; 2]>,
    /// The storage texture the dispatch covers the texels of; `None` when it
    /// covers a size of its own.
    domain: Option<usize>,
    workgroup_arrays: Vec<WorkgroupArray>,
    /// The definitions holding a Workgroup Share, themselves or through groups:
    /// each call of one in a compute zone has its own function and workgroup arrays.
    sharing_groups: FxHashSet<String>,
}

impl ShaderState<'_, '_> {
    /// Whether a document's unlinked values are uniforms: it's in the scopes, and only
    /// the root's interface is uniform when `interface_only` is set.
    fn uniform_body(&self, definition: &str) -> bool {
        !self.interface_only && self.uniform_scopes.contains(definition)
    }

    /// Whether the root's group inputs (its props) are uniforms.
    fn root_interface_uniform(&self) -> bool {
        self.uniform_scopes.contains(ROOT_ID)
    }

    /// A Texture socket's source, recorded as read.
    fn texture_read(
        &self,
        path: &[String],
        node: &str,
        handle: &str,
        input: bool,
    ) -> TextureSource {
        self.texture_read_rc(path, node, handle, input).source()
    }

    fn texture_read_rc(
        &self,
        path: &[String],
        node: &str,
        handle: &str,
        input: bool,
    ) -> Rc<crate::passes::TextureResolution> {
        let source = if input {
            self.sources.input_rc(path, node, handle)
        } else {
            self.sources.output_rc(path, node, handle)
        };
        self.reads.borrow_mut().textures.push(TextureRead {
            path: path.into(),
            node: node.to_owned(),
            handle: handle.to_owned(),
            input,
            source: source.clone(),
        });
        source
    }

    fn fail(&mut self, error: CodegenError) {
        self.error.get_or_insert(error);
    }

    /// Records what the frame compiler answered, for a later plan to ask again.
    fn note_frame(&self, read: super::reads::FrameRead) {
        self.frame_log
            .borrow_mut()
            .push(super::reads::FrameLogItem::One(Rc::new(read)));
    }

    /// What `f` asked the frame compiler, from the first question on.
    fn frame_reads_since(&self, from: usize) -> Rc<[super::reads::FrameLogItem]> {
        self.frame_log.borrow()[from..].into()
    }

    fn frame_reads_now(&self) -> usize {
        self.frame_log.borrow().len()
    }

    /// Records the questions a memoised answer was found by asking.
    fn note_frame_all(&self, reads: &Rc<[super::reads::FrameLogItem]>) {
        self.frame_log
            .borrow_mut()
            .push(super::reads::FrameLogItem::Many(reads.clone()));
    }

    /// The module-scope buffer the socket `input` of `node` reads, declared on
    /// first use, as `label` when the code names it so; `None` when nothing gives it one.
    fn read_buffer(
        &mut self,
        path: &[String],
        node: &str,
        input: &str,
        label: Option<&str>,
    ) -> Option<String> {
        let source = self.sources.buffer_input(path, node, input);
        self.reads.borrow_mut().buffers.push(BufferRead {
            path: path.to_vec(),
            node: node.to_owned(),
            input: input.to_owned(),
            source: source.clone(),
        });
        let source = source?;
        let bound = self.buffers.iter().find(|b| match label {
            Some(label) => b.name == label,
            None => b.source.id() == source.id(),
        });
        if let Some(binding) = bound {
            return Some(binding.name.clone());
        }
        let name = label.map_or_else(|| buffer_name(self.buffers.len()), str::to_owned);
        self.buffers.push(BufferBinding {
            name: name.clone(),
            source,
            access: BufferAccess::Read,
        });
        Some(name)
    }

    /// Notes that `expr` is the texel of `texture` at the pixel, as it is, when `identity` says the
    /// read gives the texel as the texture holds it.
    fn note_copy(&mut self, expr: &str, texture: String, identity: bool) {
        if identity {
            self.copies
                .insert(expr.to_owned(), Copied::Texture(texture));
        }
    }

    /// The module-scope texture reading `source`.
    fn texture_var(&mut self, source: &TextureSource) -> String {
        let id = source.id_str();
        if let Some(binding) = self.textures.iter().find(|t| t.source.id_str() == id) {
            return binding.name.clone();
        }
        let name = format!("runtime_texture_{}", self.textures.len());
        self.textures.push(TextureBinding {
            name: name.clone(),
            source: source.clone(),
            levels: false,
            sampler: None,
        });
        name
    }

    /// The texture variable a sampled read uses: the texture's own binding
    /// until it's sampled with another sampler, then one binding per sampler.
    fn sampled_texture(
        &mut self,
        texture: &str,
        filter: SamplerFilter,
        address: SamplerAddress,
    ) -> String {
        let Some(base) = self.textures.iter().position(|t| t.name == texture) else {
            self.fail(CodegenError::Unsupported(format!(
                "{texture} is sampled before it is bound"
            )));
            return texture.to_owned();
        };
        let pair = Some((filter, address));
        let id = self.textures[base].source.id_str();
        let same = |t: &TextureBinding| t.source.id_str() == id;
        if let Some(binding) = self.textures.iter().find(|t| same(t) && t.sampler == pair) {
            return binding.name.clone();
        }
        if self.textures[base].sampler.is_none() {
            self.textures[base].sampler = pair;
            return texture.to_owned();
        }
        let name = format!("{texture}_{}_{}", filter.id(), address.id());
        let source = self.textures[base].source.clone();
        self.textures.push(TextureBinding {
            name: name.clone(),
            source,
            levels: false,
            sampler: pair,
        });
        name
    }

    /// The u32 expression of a texture's mip level count, which the runtime
    /// writes into the frame block for each texture that is read.
    fn texture_levels(&mut self, texture: &str) -> String {
        match self.textures.iter_mut().find(|t| t.name == texture) {
            Some(binding) => binding.levels = true,
            None => self.fail(CodegenError::Unsupported(format!(
                "{texture} is read for its levels before it is bound"
            ))),
        }
        format!("{FRAME_VAR}.{}", texture_levels_field(texture))
    }

    /// The module-scope sampler filtering and addressing as asked.
    fn sampler_var(&mut self, filter: SamplerFilter, address: SamplerAddress) -> String {
        if let Some(binding) = self
            .samplers
            .iter()
            .find(|s| s.filter == filter && s.address == address)
        {
            return binding.name.clone();
        }
        let name = format!("runtime_sampler_{}_{}", filter.id(), address.id());
        self.samplers.push(SamplerBinding {
            name: name.clone(),
            filter,
            address,
        });
        name
    }

    fn set_uniform(&mut self, id: UniformId, value: UniformValue) {
        self.uniforms.insert(id, value);
    }
}

impl ReadEnv for ShaderState<'_, '_> {
    fn sampler(&mut self, filter: SamplerFilter, address: SamplerAddress) -> String {
        self.sampler_var(filter, address)
    }

    fn define(&mut self, name: &str, source: &str) -> String {
        self.helpers.define(name, source)
    }

    fn levels(&mut self, texture: &str) -> String {
        self.texture_levels(texture)
    }

    fn sampled(&mut self, texture: &str, filter: SamplerFilter, address: SamplerAddress) -> String {
        self.sampled_texture(texture, filter, address)
    }
}

/// How a document's shader computes a simulation zone in it: reading its
/// state (`Opaque`), or computing its initial values (`Start`), its next
/// state (`Step`), or something in it from its previous state (`Inline`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SimulationMode {
    Opaque,
    Start,
    Step,
    Inline,
}

/// The names of the variables a simulation's previous and current state are in.
struct SimulationNames {
    previous: Vec<String>,
    current: Vec<String>,
    next: Vec<String>,
    skip: String,
    /// The iteration of a Repeat Passes zone, read by its passes.
    iteration: String,
}

fn simulation_var_names(zone: &Zone, items: usize) -> SimulationNames {
    let ident = ident_suffix(&zone.id);
    let names = |what: &str| (0..items).map(|k| format!("z_{ident}_{what}{k}")).collect();
    SimulationNames {
        previous: names("p"),
        current: names("c"),
        next: names("next"),
        skip: format!("z_{ident}_skip"),
        iteration: format!("z_{ident}_it"),
    }
}

/// A value drawn as a colour: a vec3f opaque, as the fragment output takes
/// it, a scalar grey, a vec2f in red and green.
pub fn field_color(expr: &str, ty: WgslType) -> String {
    let components = ty.components();
    let float = convert_var(
        expr,
        ty,
        make_type(crate::types::ScalarKind::F32, components),
    );
    match components {
        1 => format!("vec4f(vec3f({float}), 1.0)"),
        2 => format!("vec4f({float}, 0.0, 1.0)"),
        3 => format!("vec4f({float}, 1.0)"),
        _ => float,
    }
}

/// A value of `ty` as a fold holds it, when it has the type's width and is finite.
/// A negative zero written as a constant comes out of the shader as +0 on some
/// GPUs, so such a value is left to the shader, which computes its sign.
fn finite_known(ty: WgslType, computed: Value) -> Option<Known> {
    if computed.len() != ty.components() && computed.len() != 1 {
        return None;
    }
    let value = crate::nodes::cpu::fit(&computed, ty.components());
    value
        .iter()
        .all(|v| v.is_finite() && !(*v == 0.0 && v.is_sign_negative()))
        .then_some((ty, value))
}

struct BodyEmitter<'a> {
    lines: Vec<String>,
    line_map: BTreeMap<String, Range<usize>>,
    doc: &'a GraphDocument,
    /// The instance of the document the body is emitted for.
    instance: Rc<Instance<'a>>,
    /// The needed, valid links.
    edges: Vec<&'a GraphEdge>,
    incoming: FxHashMap<&'a str, Vec<&'a GraphEdge>>,
    /// WGSL variables standing for zone boundary outputs, by node id then handle id.
    zone_vars: FxHashMap<String, FxHashMap<String, String>>,
    /// The links left out of `edges` as they feed inputs no group uses, by
    /// target: what a socket is linked to is still decided by them.
    left_out: FxHashMap<&'a str, Vec<&'a GraphEdge>>,
    /// Every valid link, when some are left out.
    all_links: Option<Vec<&'a GraphEdge>>,
    absent_inputs: &'a BTreeSet<String>,
    constants: &'a BTreeMap<String, i64>,
    uniforms: bool,
    zones: Rc<ZoneAnalysis>,
    /// The reachable nodes, in the order `find_reachable` found them: the order units are emitted in when they're not ordered by links.
    reachable_order: Vec<&'a str>,
    live_items: LiveItems<'a>,
    /// The group nodes the document is computed through, from the root.
    path: &'a [String],
    /// Identifies the call the document is emitted for, so workgroup arrays are per call.
    workgroup_scope: &'a str,
    probe: Option<&'a Probe>,
    /// How each simulation zone is computed, by zone id.
    simulations: FxHashMap<String, SimulationMode>,
    /// The output handles of each node something reads.
    read_handles: FxHashMap<&'a str, BTreeSet<&'a str>>,
    /// The values a simulation target gives, once its zone is emitted.
    simulation_fields: Vec<String>,
    /// What the probed zone's fields hold as they are, noted inside the zone and kept past it.
    exported_copies: Vec<(String, Copied)>,
    /// The frame values read from the frame block rather than computed, by node id.
    hoisted: FxHashMap<String, BTreeMap<String, HoistedValue>>,
    /// The unrolled repeat zones being emitted, outermost first, each with the
    /// iteration its body is at. A node inside them is named per iteration.
    unrolling: Vec<(String, usize)>,
    /// The outputs of folded nodes, by node id then handle id: the variable
    /// each is bound to, and its value. A node emitted again replaces its
    /// entry, so an unrolled body holds the values of its current iteration.
    folded: FxHashMap<String, FxHashMap<String, (String, Known)>>,
    /// The values of unrolled zones' state variables that are known, by variable name.
    known_states: FxHashMap<String, Known>,
    /// Set only in a dry run of a group's outputs (see `group_output_known`): the
    /// values the call gives its inputs, which the emitted group doesn't take as constants.
    group_inputs: BTreeMap<String, Known>,
}

/// A Custom WGSL node whose code isn't emitted, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct CustomRefusal {
    pub node: NodePath,
    pub reason: String,
}

/// A repeat zone the model asks to unroll that compiles as a loop: its count
/// isn't known while compiling (`count` is `None`), or it's over the cap.
#[derive(Clone, Debug, PartialEq)]
pub struct UnrollRefusal {
    pub node: NodePath,
    pub count: Option<i64>,
}

struct ZoneNames {
    index: String,
    count: String,
    state: Vec<String>,
    next: Vec<String>,
}

/// The names of a repeat zone's variables. `suffix` is the enclosing unrolled
/// iterations' suffix (see `BodyEmitter::suffix`), so a loop inside an unrolled
/// body is named apart for each copy.
fn zone_var_names(zone: &Zone, items: usize, suffix: &str) -> ZoneNames {
    let ident = format!("{}{suffix}", ident_suffix(&zone.id));
    ZoneNames {
        index: format!("z_{ident}_i"),
        count: format!("z_{ident}_n"),
        state: (0..items).map(|k| format!("z_{ident}_s{k}")).collect(),
        next: (0..items).map(|k| format!("z_{ident}_next{k}")).collect(),
    }
}

impl<'a> BodyEmitter<'a> {
    fn node(&self, id: &str) -> Option<&'a GraphNode> {
        self.doc.node(id)
    }

    /// Whether `node` is a zone's boundary or inside it.
    fn in_zone(&self, zone_id: &str, node: &str) -> bool {
        self.zones
            .zones
            .get(zone_id)
            .is_some_and(|z| z.input_id == node || z.output_id == node || z.members.contains(node))
    }

    /// Whether `node` is in a compute zone (boundaries included).
    fn in_compute_zone(&self, node: &str) -> bool {
        self.zones
            .node_zone
            .get(node)
            .cloned()
            .and_then(|z| self.zones.zones.get(&z))
            .is_some_and(|z| z.kind == ZoneKind::Compute)
    }

    /// The suffix naming `node` in the unrolled iterations it's emitted in: one
    /// `_u<iteration>` for each unrolled zone around it, outermost first.
    fn suffix(&self, node: &str) -> String {
        self.unrolling
            .iter()
            .filter(|(zone, _)| self.in_zone(zone, node))
            .map(|(_, i)| format!("_u{i}"))
            .collect()
    }

    /// The WGSL variable of a node, unique across the unrolled copies of its body.
    fn var(&self, node: &str) -> String {
        let mut name = var_name(node);
        for (zone, i) in &self.unrolling {
            if self.in_zone(zone, node) {
                use std::fmt::Write;
                let _ = write!(name, "_u{i}");
            }
        }
        name
    }

    /// Names a node's workgroup array: unique across the instances and unrolled copies of its body.
    fn workgroup_array_key(&self, node: &str) -> String {
        format!(
            "{}{}/{}",
            self.workgroup_scope,
            self.path.join("/"),
            self.var(node)
        )
    }

    fn incoming(&self, id: &str) -> &[&'a GraphEdge] {
        self.incoming.get(id).map_or(&[], Vec::as_slice)
    }

    fn enum_document(&self) -> EnumDocument<'_> {
        EnumDocument {
            nodes: self.doc.nodes(),
            edges: EdgeList::Refs(self.all_links.as_deref().unwrap_or(&self.edges)),
            inputs: &self.doc.inputs,
            input_type: None,
        }
    }

    fn constant_of(&self, node: &str, input: &str) -> Option<i64> {
        self.enum_document()
            .constant_at(node, input, self.constants)
    }

    fn zone_item_types(&self, zone: &Zone) -> FxHashMap<String, WgslType> {
        let Some(input) = self.node(&zone.input_id) else {
            return FxHashMap::default();
        };
        let resolved = self.instance.types(input);
        resolved
            .resolved_outputs
            .iter()
            .map(|o| (o.id.clone(), o.ty.value_type()))
            .collect()
    }

    fn link_into(&self, node: &str, input: &str) -> Option<&'a GraphEdge> {
        self.incoming(node)
            .iter()
            .chain(self.left_out.get(node).into_iter().flatten())
            .copied()
            .find(|e| e.target_handle == input)
    }

    fn is_present(&self, node: &str, input: &str) -> bool {
        input_present(self.doc, self.absent_inputs, node, input, |node, input| {
            self.link_into(node, input)
        })
    }

    /// The type an edge's source has, a texture's included.
    fn source_socket_type(&self, _state: &ShaderState, edge: &GraphEdge) -> WgslType {
        self.instance.output_type(&edge.source, &edge.source_handle)
    }

    /// The type of an edge's source as a value; a texture's is its colour's, sampled at the pixel.
    fn source_type(&self, state: &ShaderState, edge: &GraphEdge) -> WgslType {
        self.source_socket_type(state, edge).value_type()
    }

    /// A texture linked to a value: its colour at the pixel, stretched over the target.
    fn sample_at_pixel(&self, state: &mut ShaderState, source: &TextureSource) -> String {
        let texture = state.texture_var(source);
        let format = source.format();
        // Made for this pass' size, proved while compiling: its pixel is read exactly.
        if source.size().is_some_and(|size| {
            same_size(size, &state.target_size) && reads_at_own_size(state, source, size)
        }) {
            let read = texel_as_color(
                &format!("textureLoad({texture}, vec2i({FRAGMENT_VAR}.position), 0)"),
                format,
            );
            state.note_copy(&read, texture, format.scalar() == ScalarKind::F32);
            return read;
        }
        let coords = texture_coordinates(&format!("{FRAGMENT_VAR}.uv"));
        let read = read_texture(state, &texture, format, &coords, ReadOptions::default());
        // Where it filters, a sample of the middle of a texel of the same size is the texel.
        state.note_copy(&read, texture, format.is_filterable());
        read
    }

    /// The iteration index an unrolled repeat zone's body reads at its input node, while it's emitted.
    fn unrolled_iteration(&self, node: &str, handle: &str) -> Option<usize> {
        if handle != ITERATION_HANDLE {
            return None;
        }
        let zone = self.zones.zones.values().find(|z| z.input_id == node)?;
        self.unrolling
            .iter()
            .rev()
            .find(|(id, _)| *id == zone.id)
            .map(|(_, i)| *i)
    }

    /// The value an edge's source holds while compiling, in the source's type,
    /// when `source_expr` gives it as a literal.
    fn known_edge(&self, state: &ShaderState, edge: &GraphEdge) -> Option<Known> {
        let socket = self.source_socket_type(state, edge);
        if socket.is_resource() {
            return None;
        }
        let ty = socket.value_type();
        let source = self.node(&edge.source)?;
        if let Some((_, known)) = self
            .folded
            .get(&edge.source)
            .and_then(|outputs| outputs.get(&edge.source_handle))
        {
            return Some(known.clone());
        }
        if let Some(known) = self
            .zone_vars
            .get(&edge.source)
            .and_then(|vars| vars.get(&edge.source_handle))
            .and_then(|var| self.known_states.get(var))
        {
            return Some(known.clone());
        }
        if source.is(NODE_GROUP) {
            let (group_ty, value) = self.group_output_known(state, source, &edge.source_handle)?;
            return Some((ty, crate::nodes::cpu::convert(&value, group_ty, ty)));
        }
        if source.is(GROUP_INPUT) {
            if let Some(constant) = self.constants.get(&edge.source_handle) {
                let value =
                    crate::nodes::cpu::stored_value(Some(&InputValue::from(*constant as f64)), ty);
                return Some((ty, value));
            }
            if let Some(known) = self.group_inputs.get(&edge.source_handle) {
                return Some(known.clone());
            }
            if self.path.is_empty() && !state.root_interface_uniform() {
                let value =
                    crate::nodes::cpu::stored_value(self.doc.defaults.get(&edge.source_handle), ty);
                return Some((ty, value));
            }
            return None;
        }
        let iteration = self.unrolled_iteration(&edge.source, &edge.source_handle)?;
        (ty == WgslType::I32).then(|| (ty, vec![iteration as f64]))
    }

    /// The value `input_expr` gives a literal input of `node`, as `target`.
    fn known_input(
        &self,
        state: &ShaderState,
        node: &GraphNode,
        input: &str,
        target: WgslType,
        fallback: Option<&InputValue>,
    ) -> Option<Value> {
        if let Some(edge) = self
            .incoming(&node.id)
            .iter()
            .find(|e| e.target_handle == input)
        {
            if node.node_type == "declare"
                && !is_connection_compatible(self.source_type(state, edge), WgslType::F32)
            {
                return None;
            }
            let (ty, value) = self.known_edge(state, edge)?;
            return Some(crate::nodes::cpu::convert(&value, ty, target));
        }
        if self.link_into(&node.id, input).is_some() {
            return None;
        }
        let value = node.data.values.get(input).or(fallback);
        if self.uniforms {
            let descriptor = resolve_descriptor(node, state.graph.project);
            if descriptor
                .input(input)
                .is_none_or(|i| input_control(i, target).is_uniform())
            {
                return None;
            }
        }
        Some(crate::nodes::cpu::stored_value(value, target))
    }

    /// The value of an input of `node` as `ty`, when it's known while compiling.
    fn known_value(
        &self,
        state: &ShaderState,
        node: &GraphNode,
        input: &str,
        ty: WgslType,
    ) -> Option<f64> {
        let fallback = self.instance.descriptor(node).default_value(input).copied();
        self.known_input(state, node, input, ty, fallback.as_ref())?
            .first()
            .copied()
    }

    /// The case a Match, Index Switch or Width Switch picks while compiling,
    /// when its selector is known. Only that case's inputs are then needed.
    fn picked_case(&self, state: &ShaderState, node: &GraphNode) -> Option<String> {
        match node.node_type.as_str() {
            INDEX_SWITCH => {
                let index = self.known_value(state, node, INDEX_SWITCH_INDEX, WgslType::I32)?;
                Some(case_handle(index_switch_case(
                    index_switch_cases(&node.data) as usize,
                    index,
                )))
            }
            MATCH => {
                let selected = self.known_value(state, node, MATCH_SELECTOR, WgslType::U32)?;
                let values: Vec<i64> = self
                    .enum_document()
                    .enum_at(&node.id, MATCH_SELECTOR)?
                    .iter()
                    .map(|v| v.value)
                    .collect();
                if values.is_empty() {
                    return None;
                }
                Some(case_handle(match_case(values.iter().copied(), selected)))
            }
            WIDTH_SWITCH => {
                let ty = self
                    .instance
                    .types(node)
                    .input_types
                    .get(WIDTH_SWITCH_VALUE)
                    .copied()?;
                Some(case_handle(ty.value_type().components() as i64))
            }
            _ => None,
        }
    }

    /// The outputs of a switch whose case is picked while compiling: the picked
    /// case's value, converted to each output's type.
    fn fold_switch(
        &self,
        state: &ShaderState,
        node: &GraphNode,
    ) -> Option<BTreeMap<String, Known>> {
        let case = self.picked_case(state, node)?;
        let types = self.instance.types(node);
        if types.resolved_outputs.is_empty()
            || types.resolved_outputs.iter().any(|o| o.ty.is_resource())
        {
            return None;
        }
        let target = types
            .input_types
            .get(&case)
            .copied()
            .unwrap_or(WgslType::F32)
            .value_type();
        let default = self.instance.descriptor(node).default_value(&case).copied();
        let value = self.known_input(state, node, &case, target, default.as_ref())?;
        let mut folded = BTreeMap::new();
        for output in &types.resolved_outputs {
            let ty = output.ty.value_type();
            let known = finite_known(ty, crate::nodes::cpu::convert(&value, target, ty))?;
            folded.insert(output.id.clone(), known);
        }
        Some(folded)
    }

    /// The value a group's output holds while compiling, from the values its
    /// call gives its inputs. The group's nodes are folded in a dry run that
    /// emits nothing, so a group's constants (a neighbourhood's count, say) are
    /// known in the caller, as the group's own shader code computes them.
    fn group_output_known(
        &self,
        state: &ShaderState,
        group: &GraphNode,
        handle: &str,
    ) -> Option<Known> {
        if !state.folding {
            return None;
        }
        let project = state.graph.project;
        let definition_ref = group.definition_ref()?;
        let definition = project.document(definition_ref)?;
        let inner_path: Vec<String> = self
            .path
            .iter()
            .cloned()
            .chain([group.id.clone()])
            .collect();
        let instance = state.sources.instance(&inner_path)?;
        let resolved = self.instance.types(group);
        let constants = instance.constants.clone();
        let mut group_inputs = BTreeMap::new();
        for input in resolved.resolved_inputs.iter().filter(|i| !i.variadic) {
            let ty = resolved
                .input_types
                .get(&input.id)
                .copied()
                .unwrap_or_else(|| input.default_type())
                .value_type();
            let fallback = self
                .instance
                .descriptor(group)
                .default_value(&input.id)
                .copied();
            if let Some(value) = self.known_input(state, group, &input.id, ty, fallback.as_ref()) {
                group_inputs.insert(input.id.clone(), (ty, value));
            }
        }

        let call = GroupOutputCall {
            path: inner_path.clone(),
            handle: handle.to_owned(),
            constants: constants.clone(),
            inputs: group_inputs
                .iter()
                .map(|(id, (ty, value))| {
                    (id.clone(), *ty, value.iter().map(|v| v.to_bits()).collect())
                })
                .collect(),
        };
        if let Some(known) = state.group_outputs.borrow().get(&call) {
            return known.clone();
        }

        let absent = BTreeSet::new();
        let edges: Vec<&GraphEdge> = definition.edges().iter().collect();
        let mut incoming: FxHashMap<&str, Vec<&GraphEdge>> = FxHashMap::default();
        for &e in &edges {
            incoming.entry(e.target.as_str()).or_default().push(e);
        }
        let nodes = definition.nodes();
        let mut dry = BodyEmitter {
            lines: Vec::new(),
            line_map: BTreeMap::new(),
            doc: definition,
            zones: instance.zones.clone(),
            instance,
            edges,
            incoming,
            zone_vars: FxHashMap::default(),
            left_out: FxHashMap::default(),
            all_links: None,
            absent_inputs: &absent,
            constants: &constants,
            uniforms: state.uniform_body(definition_ref),
            reachable_order: nodes.iter().map(|n| n.id.as_str()).collect(),
            live_items: LiveItems::new(),
            path: &inner_path,
            workgroup_scope: "",
            probe: None,
            simulations: FxHashMap::default(),
            read_handles: FxHashMap::default(),
            simulation_fields: Vec::new(),
            exported_copies: Vec::new(),
            hoisted: FxHashMap::default(),
            unrolling: Vec::new(),
            folded: FxHashMap::default(),
            known_states: FxHashMap::default(),
            group_inputs,
        };
        let mut changed = true;
        while changed {
            changed = false;
            for node in nodes {
                if dry.folded.contains_key(&node.id) {
                    continue;
                }
                if let Some(outputs) = dry.fold(state, node) {
                    let bound: FxHashMap<String, (String, Known)> = outputs
                        .into_iter()
                        .map(|(h, known)| (h, (String::new(), known)))
                        .collect();
                    dry.folded.insert(node.id.clone(), bound);
                    changed = true;
                }
            }
        }
        let known = nodes
            .iter()
            .filter(|n| n.is(GROUP_OUTPUT))
            .find_map(|n| {
                definition
                    .edges_into(&n.id)
                    .find(|e| e.target_handle == handle)
            })
            .and_then(|edge| dry.known_edge(state, edge));
        state.group_outputs.borrow_mut().insert(call, known.clone());
        known
    }

    /// The iteration count of an unrolled repeat zone, when it's known while
    /// compiling, clamped to the zone's maximum.
    fn unroll_count(&self, state: &ShaderState, input: &GraphNode) -> Option<i64> {
        let linked = self
            .incoming(&input.id)
            .iter()
            .find(|e| e.target_handle == ITERATIONS_HANDLE)
            .copied();
        let fixed = match linked {
            Some(edge) => {
                let (ty, value) = self.known_edge(state, edge)?;
                *crate::nodes::cpu::convert(&value, ty, WgslType::I32).first()? as i64
            }
            None => input
                .data
                .values
                .get(ITERATIONS_HANDLE)
                .map_or(i64::from(DEFAULT_ITERATIONS), InputValue::as_i64),
        };
        Some(fixed.clamp(0, i64::from(zone_max_iterations(input))))
    }

    /// The outputs of `node` evaluated while compiling, when all its inputs are
    /// known and its CPU implementation gives finite, non-negative-zero values of the
    /// outputs' types.
    fn fold(&self, state: &ShaderState, node: &GraphNode) -> Option<BTreeMap<String, Known>> {
        if self.probe.is_some_and(|p| p.seed_node() == node.id) {
            return None;
        }
        if node.is(GROUP_INPUT)
            || node.is(GROUP_OUTPUT)
            || node.is(NODE_GROUP)
            || node.is(CUSTOM_WGSL)
            || node.is(CUSTOM_COMPUTE)
        {
            return None;
        }
        if self
            .zones
            .zones
            .values()
            .any(|z| z.input_id == node.id || z.output_id == node.id)
        {
            return None;
        }
        if node.is(INDEX_SWITCH) || node.is(MATCH) || node.is(WIDTH_SWITCH) {
            return self.fold_switch(state, node);
        }
        let descriptor = self.instance.descriptor(node);
        let cpu = descriptor.cpu.clone()?;
        // Params are uniforms in a uniform scope, so they aren't literals there.
        if self.uniforms && !descriptor.params.is_empty() {
            return None;
        }
        let types = self.instance.types(node);
        if types.resolved_outputs.is_empty()
            || types.resolved_outputs.iter().any(|o| o.ty.is_resource())
            || types.input_types.values().any(|t| t.is_resource())
            || types.resolved_inputs.iter().any(|i| i.frame)
        {
            return None;
        }

        let mut values = BTreeMap::new();
        let mut operands = BTreeMap::new();
        for input in &types.resolved_inputs {
            let target = types
                .input_types
                .get(&input.id)
                .copied()
                .unwrap_or_else(|| input.default_type())
                .value_type();
            if input.variadic {
                let mut items = Vec::new();
                for edge in self
                    .incoming(&node.id)
                    .iter()
                    .filter(|e| e.target_handle == input.id)
                {
                    let (ty, value) = self.known_edge(state, edge)?;
                    items.push(crate::nodes::cpu::convert(&value, ty, target));
                }
                operands.insert(input.id.as_str(), items);
            } else {
                let fallback = descriptor.default_value(&input.id).copied();
                let value = self.known_input(state, node, &input.id, target, fallback.as_ref())?;
                values.insert(input.id.as_str(), value);
            }
        }
        let present: Vec<&str> = types
            .resolved_inputs
            .iter()
            .filter(|i| self.is_present(&node.id, &i.id))
            .map(|i| i.id.as_str())
            .collect();

        let params: BTreeMap<String, Vec<f64>> = descriptor
            .params
            .iter()
            .map(|p| (p.key.clone(), p.value.clone()))
            .collect();
        let inputs = KnownInputs {
            values: &values,
            operands: &operands,
            present: &present,
            missing: Cell::new(false),
        };
        let outputs = cpu(&crate::types::CpuCtx {
            inputs: &inputs,
            input_types: &types.input_types,
            output_types: types.output_types(),
            output_type: types.output_type.value_type(),
            resolved_inputs: &types.resolved_inputs,
            data: &node.data,
            params: &params,
        });
        if inputs.missing.get() {
            return None;
        }

        let mut folded = BTreeMap::new();
        for output in &types.resolved_outputs {
            let ty = output.ty.value_type();
            let computed = outputs.get(&output.id)?.clone();
            folded.insert(output.id.clone(), finite_known(ty, computed)?);
        }
        Some(folded)
    }

    fn source_expr(&self, state: &mut ShaderState, edge: &GraphEdge) -> String {
        if self.source_socket_type(state, edge).is_shared() {
            let key = self.workgroup_array_key(&edge.source);
            return state
                .workgroup_arrays
                .iter()
                .find(|a| a.key == key)
                .map_or_else(String::new, |a| a.name.clone());
        }
        if self.source_socket_type(state, edge).is_texture() {
            let source = state.texture_read(self.path, &edge.source, &edge.source_handle, false);
            return self.sample_at_pixel(state, &source);
        }
        let Some(source) = self.node(&edge.source) else {
            return self.var(&edge.source);
        };
        if let Some((var, _)) = self
            .folded
            .get(&edge.source)
            .and_then(|outputs| outputs.get(&edge.source_handle))
        {
            return var.clone();
        }
        if source.is(GROUP_INPUT) {
            let ty = self.source_type(state, edge);
            return match self.constants.get(&edge.source_handle) {
                Some(constant) => {
                    format_wgsl_literal(ty, Some(&InputValue::from(*constant as f64)))
                }
                None if self.path.is_empty() => {
                    self.root_input_expr(state, source, &edge.source_handle, ty)
                }
                None => sanitize_ident(&edge.source_handle),
            };
        }
        if let Some(var) = self
            .zone_vars
            .get(&edge.source)
            .and_then(|m| m.get(&edge.source_handle))
        {
            return var.clone();
        }
        let base = self.var(&edge.source);
        if source.is(NODE_GROUP) {
            return format!("{base}.{}", sanitize_ident(&edge.source_handle));
        }
        if resolve_descriptor(source, state.graph.project)
            .outputs
            .len()
            > 1
        {
            return format!("{base}_{}", ident_suffix(&edge.source_handle));
        }
        base
    }

    fn converted_source(
        &self,
        state: &mut ShaderState,
        edge: &GraphEdge,
        target: WgslType,
    ) -> String {
        let source = self.source_type(state, edge);
        // A buffer is no value: only an element of it converts to one.
        if source.is_buffer() && !target.is_buffer() {
            state.fail(CodegenError::Unsupported(format!(
                "An input takes {}, but its link carries {}",
                target.wgsl_name(),
                source.id()
            )));
            return String::new();
        }
        let expr = self.source_expr(state, edge);
        convert_var(&expr, source, target)
    }

    /// The outputs of a node something reads, the probe's included.
    fn read_outputs(&self, node: &str) -> BTreeSet<&'a str> {
        let mut read = self.read_handles.get(node).cloned().unwrap_or_default();
        if let Some(Probe {
            path,
            kind: ProbeKind::Socket { node: n, handle },
        }) = self.probe
            && path.is_empty()
            && n == node
        {
            read.insert(handle.as_str());
        }
        read
    }

    /// What a Texture socket of a node reads (an input) or gives (an output) here.
    fn texture_source_of(
        &self,
        state: &ShaderState,
        node: &GraphNode,
        resolved: &ResolvedNodeTypes,
        id: &str,
    ) -> TextureSource {
        let is_input = resolved.resolved_inputs.iter().any(|i| i.id == id);
        state.texture_read(self.path, &node.id, id, is_input)
    }

    /// The values of the probe (see `Probe`), from where they're computed.
    fn probe_fields(&self, state: &mut ShaderState) -> Vec<String> {
        let Some(probe) = self.probe else {
            return Vec::new();
        };
        if let Some(inner) = probe.path.first() {
            return (0..probe.types().len())
                .map(|k| format!("{}.{}", var_name(inner), Probe::field(k)))
                .collect();
        }
        match &probe.kind {
            ProbeKind::Simulation { .. } | ProbeKind::Loop { .. } => self.simulation_fields.clone(),
            ProbeKind::Compute {
                zone,
                items,
                buffers,
            } => self.compute_fields(state, zone, items, buffers),
            ProbeKind::Kernel { node, items } => {
                let Some(node) = self.node(node) else {
                    return Vec::new();
                };
                if items.is_empty() {
                    return vec![WgslType::Vec4f.zero()];
                }
                let outputs = compute_items(&node.data);
                items
                    .iter()
                    .filter_map(|item| {
                        let output = outputs.iter().find(|o| o.id == item.item)?;
                        let ty = output.ty.fixed().unwrap_or(WgslType::F32);
                        let value = kernel_output_variable(&self.var(&node.id), &output.label);
                        Some(convert_var(&value, ty, texel_type(item.format)))
                    })
                    .collect()
            }
            ProbeKind::Textures { node, items } => {
                let Some(node) = self.node(node) else {
                    return Vec::new();
                };
                items
                    .iter()
                    .map(|i| {
                        let value = self.input_expr(state, node, &i.item, i.ty, None);
                        // Floats are colours, as any value rendered to a texture is; integers are kept as they are.
                        if i.format.scalar() == crate::types::ScalarKind::F32 {
                            field_color(&value, i.ty)
                        } else {
                            pack_state(&value, i.ty, i.format)
                        }
                    })
                    .collect()
            }
            ProbeKind::Socket { node, handle } => {
                let edge = GraphEdge {
                    id: String::new(),
                    source: node.clone(),
                    source_handle: handle.clone(),
                    target: String::new(),
                    target_handle: String::new(),
                };
                let expr = self.source_expr(state, &edge);
                vec![field_color(&expr, self.source_type(state, &edge))]
            }
        }
    }

    /// A root interface input, read from the root's Group Input node: its
    /// default, as a uniform while the root's inputs are uniforms.
    fn root_input_expr(
        &self,
        state: &mut ShaderState,
        node: &GraphNode,
        handle: &str,
        ty: WgslType,
    ) -> String {
        let value = self.doc.defaults.get(handle);
        if state.root_interface_uniform() {
            let name = state.frame.names().intern(&uniform_name(&node.id, handle));
            let input = UniformInput {
                node: node.id.as_str().into(),
                input: handle.into(),
                ty,
                fallback: None,
            };
            state.uniform_inputs.insert(name, input);
            return Self::uniform_expr(state, name, ty, value);
        }
        format_wgsl_literal(ty, value)
    }

    /// The value fed to `node`'s input `input`, as an expression of type
    /// `target`: the linked source (converted) or the node's stored literal.
    fn input_expr(
        &self,
        state: &mut ShaderState,
        node: &GraphNode,
        input: &str,
        target: WgslType,
        fallback: Option<&InputValue>,
    ) -> String {
        if let Some(edge) = self
            .incoming(&node.id)
            .iter()
            .find(|e| e.target_handle == input)
        {
            // A Declare component takes scalars only, as the connect rule has
            // it: a vector there is an error, not a truncation or a padding.
            let source = self.source_type(state, edge);
            if node.node_type == "declare" && !is_connection_compatible(source, WgslType::F32) {
                state.fail(CodegenError::Unsupported(format!(
                    "Declare's \"{input}\" takes a scalar, but its link carries {}",
                    source.wgsl_name()
                )));
                return String::new();
            }
            return self.converted_source(state, edge, target);
        }
        let value = node.data.values.get(input).or(fallback);
        if self.uniforms {
            let descriptor = resolve_descriptor(node, state.graph.project);
            let uniform = descriptor
                .input(input)
                .is_none_or(|i| input_control(i, target).is_uniform());
            if uniform {
                let name = state.frame.names().intern(&uniform_name(&node.id, input));
                let input = UniformInput {
                    node: node.id.as_str().into(),
                    input: input.into(),
                    ty: target,
                    fallback: fallback.cloned(),
                };
                state.uniform_inputs.insert(name, input);
                return Self::uniform_expr(state, name, target, value);
            }
        }
        format_wgsl_literal(target, value)
    }

    fn param_expr(
        &self,
        state: &mut ShaderState,
        node: &GraphNode,
        key: &str,
        value: &[f64],
    ) -> String {
        debug_assert!(
            resolve_descriptor(node, state.graph.project)
                .params
                .iter()
                .any(|p| p.key == key && p.value == value),
            "{} asks for the param {key:?} {value:?}, which its descriptor doesn't list",
            node.node_type
        );
        let ty = make_type(crate::types::ScalarKind::F32, value.len());
        let stored = param_value(value);
        if self.uniforms {
            let name = state.frame.names().intern(&uniform_name(&node.id, key));
            let input = UniformInput {
                node: node.id.as_str().into(),
                input: key.into(),
                ty,
                fallback: None,
            };
            state.uniform_inputs.insert(name, input);
            return Self::uniform_expr(state, name, ty, Some(&stored));
        }
        format_wgsl_literal(ty, Some(&stored))
    }

    /// Declare a uniform holding `value`, and read it as `target`.
    fn uniform_expr(
        state: &mut ShaderState,
        name: UniformId,
        target: WgslType,
        value: Option<&InputValue>,
    ) -> String {
        state.set_uniform(name, uniform_value(target, value));
        let kind = match target.kind() {
            ScalarKind::Bool => ScalarKind::U32,
            kind => kind,
        };
        let source = make_type(kind, target.components());
        let field = state
            .frame
            .names()
            .with_name(name, |name| format!("{UNIFORMS_VAR}.{name}"));
        convert_var(&field, source, target)
    }

    fn node_path(&self, node_id: &str) -> NodePath {
        NodePath {
            path: self.path.to_vec(),
            node: node_id.to_owned(),
        }
    }

    fn push(&mut self, node_id: &str, statements: Vec<String>, indent: &str) {
        let start = self.lines.len();
        self.lines.extend(statements.into_iter().map(|l| {
            let mut line = String::with_capacity(indent.len() + l.len());
            line.push_str(indent);
            line.push_str(&l);
            line
        }));
        self.line_map
            .insert(node_id.to_owned(), start..self.lines.len());
    }

    fn emit_node(&mut self, state: &mut ShaderState, node: &GraphNode, indent: &str) {
        let project = state.graph.project;
        self.folded.remove(&node.id);
        if let Some(hoisted) = self.hoisted.get(&node.id) {
            let var = self.var(&node.id);
            let multiple = resolve_descriptor(node, project).outputs.len() > 1;
            let lines = hoisted
                .iter()
                .map(|(handle, HoistedValue { field, storage, ty })| {
                    let name = if multiple {
                        format!("{var}_{}", ident_suffix(handle))
                    } else {
                        var.clone()
                    };
                    format!(
                        "let {name} = {};",
                        convert_var(&format!("{FRAME_VALUES_VAR}.{field}"), *storage, *ty)
                    )
                })
                .collect();
            self.push(&node.id, lines, indent);
            return;
        }
        let resolved = self.instance.types(node);
        // A node only textures are read from computes nothing: they're read where they're used.
        let read = self.read_handles.get(node.id.as_str());
        let is_texture = |id: &&str| {
            resolved
                .resolved_outputs
                .iter()
                .find(|o| o.id == *id)
                .is_some_and(|o| o.ty.is_resource())
        };
        let seed = self.probe.is_some_and(|p| p.seed_node() == node.id);
        if !resolved.resolved_outputs.is_empty()
            && read.is_none_or(|r| r.iter().all(is_texture))
            && !seed
        {
            return;
        }
        if node.is(NODE_GROUP) {
            self.emit_group_call(state, node, indent);
            return;
        }
        // Block-rate values are computed by the block tier, and a texture reads them from there.
        if is_block_tier_node(&node.node_type) || is_live_node(&node.node_type) {
            return;
        }
        let carries_array = resolved.input_types.values().any(|t| t.is_array())
            || resolved.resolved_outputs.iter().any(|o| o.ty.is_array());
        if carries_array {
            state.fail(CodegenError::Unsupported(format!(
                "{} takes or makes an array, and shaders don't read arrays yet; an array can only feed another array input",
                self.instance.descriptor(node).label
            )));
            return;
        }
        if state.folding
            && let Some(outputs) = self.fold(state, node)
        {
            // Bound to variables rather than written inline: a literal argument of a
            // built-in is checked when the shader is created, where a variable isn't.
            let var = self.var(&node.id);
            let multiple = resolve_descriptor(node, project).outputs.len() > 1;
            let mut lines = Vec::new();
            let mut bound = FxHashMap::default();
            for (handle, (ty, value)) in outputs {
                let name = if multiple {
                    format!("{var}_{}", ident_suffix(&handle))
                } else {
                    var.clone()
                };
                let literal = format_wgsl_literal(ty, Some(&InputValue::vector(&value)));
                lines.push(format!("let {name} = {literal};"));
                bound.insert(handle, (name, (ty, value)));
            }
            self.folded.insert(node.id.clone(), bound);
            self.push(&node.id, lines, indent);
            return;
        }
        if (node.is(INDEX_SWITCH) || node.is(MATCH))
            && let Some(case) = self.picked_case(state, node)
        {
            let resolved = self.instance.types(node);
            let target = resolved
                .input_types
                .get(&case)
                .copied()
                .unwrap_or(WgslType::F32);
            let default = self.instance.descriptor(node).default_value(&case).copied();
            let value = self.input_expr(state, node, &case, target, default.as_ref());
            let name = self.var(&node.id);
            if let Some(copied) = state.copies.get(&value).cloned() {
                state.copies.insert(name.clone(), copied);
            }
            let line = format!("let {name} = {value};");
            self.push(&node.id, vec![line], indent);
            return;
        }
        let descriptor = self.instance.descriptor(node);
        let var = self.var(&node.id);
        if descriptor.dev {
            state.dev_nodes.push(self.node_path(&node.id));
        }
        if node.is(CUSTOM_WGSL) || node.is(CUSTOM_COMPUTE) {
            state.custom_nodes.push(self.node_path(&node.id));
        }
        let output_vars: BTreeMap<String, String> = resolved
            .resolved_outputs
            .iter()
            .map(|o| {
                let name = if descriptor.outputs.len() > 1 {
                    format!("{var}_{}", ident_suffix(&o.id))
                } else {
                    var.clone()
                };
                (o.id.clone(), name)
            })
            .collect();
        let type_of = |id: &str| -> WgslType {
            resolved
                .input_types
                .get(id)
                .copied()
                .unwrap_or_else(|| {
                    resolved
                        .resolved_inputs
                        .iter()
                        .find(|i| i.id == id)
                        .map_or(WgslType::F32, |i| i.default_type())
                })
                .value_type()
        };
        // Variadic inputs are pre-converted, non-variadic ones are raw; a
        // Texture input gives its texture.
        let mut ctx_inputs: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for input in &resolved.resolved_inputs {
            let edges: Vec<&GraphEdge> = self
                .incoming(&node.id)
                .iter()
                .copied()
                .filter(|e| e.target_handle == input.id)
                .collect();
            let values = if resolved
                .input_types
                .get(&input.id)
                .is_some_and(|t| t.is_buffer())
            {
                // Code reaches a buffer by its binding.
                // A kernel's code names the buffer as it names the socket.
                let label = node.is(CUSTOM_COMPUTE).then(|| {
                    compute_input_sockets(&node.data)
                        .inputs
                        .into_iter()
                        .find(|s| s.id == input.id)
                        .map(|s| s.label)
                });
                state
                    .read_buffer(self.path, &node.id, &input.id, label.flatten().as_deref())
                    .into_iter()
                    .collect()
            } else if resolved
                .input_types
                .get(&input.id)
                .is_some_and(|t| t.is_texture())
            {
                if edges.is_empty() {
                    Vec::new()
                } else {
                    let source = self.texture_source_of(state, node, &resolved, &input.id);
                    vec![state.texture_var(&source)]
                }
            } else if input.variadic {
                edges
                    .iter()
                    .map(|e| self.converted_source(state, e, type_of(&input.id)))
                    .collect()
            } else {
                edges
                    .first()
                    .map(|e| self.source_expr(state, e))
                    .into_iter()
                    .collect()
            };
            ctx_inputs.insert(input.id.clone(), values);
        }
        let ctx_values = ctx_inputs.get("in").cloned().unwrap_or_default();
        let workgroup_uniform = self.zones.uniform_reads.contains(&node.id);
        let workgroup = state.workgroup;
        let domain_storage = state.domain;
        let statements = {
            let mut env = NodeEnv {
                em: self,
                state,
                node,
                descriptor: descriptor.clone(),
                resolved: resolved.clone(),
                variadic: ctx_inputs
                    .iter()
                    .filter(|(id, _)| {
                        resolved
                            .resolved_inputs
                            .iter()
                            .any(|i| &i.id == *id && i.variadic)
                    })
                    .map(|(id, v)| (id.clone(), v.join(", ")))
                    .collect(),
            };
            let mut ctx = crate::types::WgslCtx {
                var_name: var,
                output_vars,
                data: &node.data,
                inputs: ctx_inputs,
                input_types: resolved
                    .input_types
                    .iter()
                    .filter(|(_, t)| !t.is_resource())
                    .map(|(id, t)| (id.clone(), *t))
                    .collect(),
                output_type: resolved.output_type.value_type(),
                resolved_outputs: &resolved.resolved_outputs,
                resolved_inputs: &resolved.resolved_inputs,
                workgroup_uniform,
                workgroup,
                domain_storage,
                env: &mut env,
            };
            (descriptor.wgsl)(&mut ctx)
        };
        // A reroute passes its value on as it is.
        if node.is(REROUTE)
            && let Some(copied) = ctx_values
                .first()
                .and_then(|value| state.copies.get(value))
                .cloned()
        {
            state.copies.insert(self.var(&node.id), copied);
        }
        self.push(&node.id, statements, indent);
    }

    fn emit_group_call(&mut self, state: &mut ShaderState, node: &GraphNode, indent: &str) {
        let Some(definition_ref) = node.definition_ref() else {
            state.fail(CodegenError::Unsupported(format!(
                "group {} has no definition",
                node.id
            )));
            return;
        };
        let project = state.graph.project;
        let descriptor = self.instance.descriptor(node);
        let absent = absent_fallbacks(&descriptor, |input| self.is_present(&node.id, input));
        let resolved = self.instance.types(node);
        // Enum values known here are compiled into the call's function.
        let group_bindings = resolved.bindings.clone().unwrap_or_default();
        let inner_path: Vec<String> = self.path.iter().cloned().chain([node.id.clone()]).collect();
        let constants = match state.sources.instance(&inner_path) {
            Some(instance) => instance.constants.clone(),
            None => group_constants(
                &self.enum_document(),
                node,
                project,
                &group_bindings,
                self.constants,
            ),
        };
        let probe = self
            .probe
            .filter(|p| p.path.first() == Some(&node.id))
            .map(Probe::inner);
        let workgroup_scope = format!("{}{}/", self.workgroup_scope, self.var(&node.id));
        let site = GroupSite {
            path: &inner_path,
            absent_inputs: &absent,
            constants: &constants,
            workgroup_scope: &workgroup_scope,
        };
        let Some(decl) = emit_group_function(
            state,
            definition_ref,
            site,
            &group_bindings,
            Some(&self.read_outputs(&node.id)),
            probe.as_ref(),
        ) else {
            state.fail(CodegenError::Unsupported(format!(
                "group {} refers to a missing definition",
                node.id
            )));
            return;
        };
        // Converted to the function's parameters, which its body was emitted for.
        let mut args = Vec::new();
        let mut arg_of: BTreeMap<&str, String> = BTreeMap::new();
        for input in &descriptor.inputs {
            if let Some(ty) = decl.param_types.get(&input.id) {
                let default = descriptor.default_value(&input.id).copied();
                let arg = self.input_expr(state, node, &input.id, *ty, default.as_ref());
                arg_of.insert(&input.id, arg.clone());
                args.push(arg);
            }
        }
        let var = self.var(&node.id);
        // What the function returns as it is, or of the argument it was given as it is.
        for (field, copied) in &decl.copies {
            let known = match copied {
                Copied::Texture(_) => Some(copied.clone()),
                Copied::Param(handle) => arg_of
                    .get(handle.as_str())
                    .and_then(|arg| state.copies.get(arg))
                    .cloned(),
            };
            if let Some(known) = known {
                state.copies.insert(format!("{var}.{field}"), known);
            }
        }
        let line = format!("let {var} = {}({});", decl.fn_name, args.join(", "));
        self.push(&node.id, vec![line], indent);
    }

    /// The unit (node id, or `zone:` id of a child zone) standing for `node_id` within `scope`.
    /// The unit standing for `node_id` within `scope`.
    fn unit_in<'z>(
        zones: &'z ZoneAnalysis,
        scope: Option<&str>,
        node_id: &'z str,
    ) -> Option<Unit<'z>> {
        let mut zone = zones.node_zone.get(node_id).map(String::as_str);
        if zone == scope {
            return if zones.zone_of_boundary.contains_key(node_id) {
                None
            } else {
                Some(Unit::Node(node_id))
            };
        }
        while let Some(z) = zone {
            let parent = zones.zones.get(z).and_then(|zone| zone.parent.as_deref());
            if parent == scope {
                return Some(Unit::Zone(z));
            }
            zone = parent;
        }
        None
    }

    fn emit_scope(&mut self, state: &mut ShaderState, scope: Option<&str>, indent: &str) {
        let zones = self.zones.clone();
        let mut units: Vec<Unit> = Vec::new();
        let mut seen = FxHashSet::default();
        for &id in &self.reachable_order {
            if let Some(unit) = Self::unit_in(&zones, scope, id)
                && seen.insert(unit)
            {
                units.push(unit);
            }
        }
        // Ties are broken by the order of the units, whatever the order of the links, which a
        // pass's reads don't hold.
        let place: FxHashMap<Unit, usize> =
            units.iter().enumerate().map(|(i, &u)| (u, i)).collect();
        let mut unit_edges: Vec<(usize, usize)> = Vec::new();
        for e in &self.edges {
            if let (Some(s), Some(t)) = (
                Self::unit_in(&zones, scope, &e.source),
                Self::unit_in(&zones, scope, &e.target),
            ) && s != t
                && let (Some(&s), Some(&t)) = (place.get(&s), place.get(&t))
            {
                unit_edges.push((s, t));
            }
        }
        unit_edges.sort_unstable();
        let order = topological_indices(units.len(), &unit_edges);
        if order.len() != units.len() {
            return state.fail(CodegenError::Cycle);
        }
        let order: Vec<Unit> = order.into_iter().map(|i| units[i]).collect();
        for unit in order {
            let unit = match unit {
                Unit::Zone(zone_id) => {
                    let Some(zone) = zones.zones.get(zone_id) else {
                        continue;
                    };
                    // A name in a zone stands for a value of each iteration, so none is kept.
                    let outer = state.copies.clone();
                    match zone.kind {
                        ZoneKind::Repeat => self.emit_zone_loop(state, zone, indent),
                        ZoneKind::Simulation | ZoneKind::Passes => {
                            self.emit_state_zone(state, zone, indent)
                        }
                        ZoneKind::Compute => self.emit_compute_zone(state, zone, indent),
                    }
                    state.copies = outer;
                    state.copies.extend(self.exported_copies.iter().cloned());
                    continue;
                }
                Unit::Node(id) => id,
            };
            let Some(node) = self.node(unit) else {
                continue;
            };
            if node.is(GROUP_INPUT) || node.is(GROUP_OUTPUT) {
                continue;
            }
            // Inside a compute zone the pixel's UV is the invocation's: a sample with none linked would take it.
            if node.is(SAMPLE_TEXTURE)
                && self.in_compute_zone(&node.id)
                && !self.is_present(&node.id, SAMPLE_TEXTURE_UV)
            {
                let name = node.data.label.as_deref().unwrap_or("Sample Texture");
                state.fail(CodegenError::Unsupported(format!(
                    "{name} in a compute zone needs its uv linked"
                )));
            }
            self.emit_node(state, node, indent);
        }
    }

    fn emit_zone_loop(&mut self, state: &mut ShaderState, zone: &Zone, indent: &str) {
        let (Some(input), Some(output)) = (self.node(&zone.input_id), self.node(&zone.output_id))
        else {
            return;
        };
        if input.data.unroll == Some(true) {
            let count = self.unroll_count(state, input);
            match count {
                Some(n) if n <= i64::from(MAX_UNROLL_ITERATIONS) => {
                    self.emit_zone_unrolled(state, zone, n as usize, indent);
                    return;
                }
                _ => state.unroll_refused.push(UnrollRefusal {
                    node: self.node_path(&input.id),
                    count,
                }),
            }
        }
        let all_items: Vec<ZoneItem> = zone_items(Some(output));
        let names = zone_var_names(zone, all_items.len(), &self.suffix(&zone.input_id));
        let live = self
            .live_items
            .get(zone.output_id.as_str())
            .cloned()
            .unwrap_or_default();
        // Variables keep their item's index among all items, live or not.
        let items: Vec<(usize, &ZoneItem)> = all_items
            .iter()
            .enumerate()
            .filter(|(_, i)| live.contains(i.id.as_str()))
            .collect();
        let types = self.zone_item_types(zone);
        let type_of = |item: &ZoneItem| types.get(&item.id).copied().unwrap_or(WgslType::F32);

        let mut vars: FxHashMap<String, String> = FxHashMap::default();
        let mut output_vars: FxHashMap<String, String> = FxHashMap::default();
        for (k, item) in all_items.iter().enumerate() {
            vars.insert(item.id.clone(), names.state[k].clone());
            output_vars.insert(item.id.clone(), names.state[k].clone());
        }
        vars.insert(ITERATION_HANDLE.to_owned(), names.index.clone());
        self.zone_vars.insert(zone.input_id.clone(), vars);
        self.zone_vars.insert(zone.output_id.clone(), output_vars);

        let mut setup: Vec<String> = Vec::new();
        for (k, item) in &items {
            let initial = self.input_expr(state, input, &item.id, type_of(item), None);
            setup.push(format!(
                "var {}: {} = {initial};",
                names.state[*k],
                type_of(item).wgsl_name()
            ));
        }
        let default_iterations = InputValue::from(DEFAULT_ITERATIONS);
        let iterations = self.input_expr(
            state,
            input,
            ITERATIONS_HANDLE,
            WgslType::I32,
            Some(&default_iterations),
        );
        let max = zone_max_iterations(input);
        setup.push(format!(
            "let {} = clamp({iterations}, 0, {max});",
            names.count
        ));
        setup.push(format!(
            "for (var {i}: i32 = 0; {i} < {n}; {i}++) {{",
            i = names.index,
            n = names.count
        ));
        self.push(&zone.input_id, setup, indent);
        self.emit_scope(state, Some(&zone.id), &format!("{indent}  "));
        // Compute every next value before assigning any: a next value may read
        // another item's current value.
        let mut update: Vec<String> = Vec::new();
        for (k, item) in &items {
            let next = self.input_expr(state, output, &item.id, type_of(item), None);
            update.push(format!("  let {} = {next};", names.next[*k]));
        }
        for (k, _) in &items {
            update.push(format!("  {} = {};", names.state[*k], names.next[*k]));
        }
        update.push("}".to_owned());
        self.push(&zone.output_id, update, indent);
    }
}

impl<'a> BodyEmitter<'a> {
    /// Emits a repeat zone of a fixed `count` as that many copies of its body,
    /// in order. Each iteration's state is a `let` named by its index, the
    /// iteration reads as a literal, and every node inside is named for its copy.
    fn emit_zone_unrolled(
        &mut self,
        state: &mut ShaderState,
        zone: &Zone,
        count: usize,
        indent: &str,
    ) {
        let (Some(input), Some(output)) = (self.node(&zone.input_id), self.node(&zone.output_id))
        else {
            return;
        };
        let all_items: Vec<ZoneItem> = zone_items(Some(output));
        let live = self
            .live_items
            .get(zone.output_id.as_str())
            .cloned()
            .unwrap_or_default();
        let items: Vec<(usize, &ZoneItem)> = all_items
            .iter()
            .enumerate()
            .filter(|(_, i)| live.contains(i.id.as_str()))
            .collect();
        let types = self.zone_item_types(zone);
        let type_of = |item: &ZoneItem| types.get(&item.id).copied().unwrap_or(WgslType::F32);
        let ident = format!("{}{}", ident_suffix(&zone.id), self.suffix(&zone.input_id));
        let state_name = |k: usize, i: usize| format!("z_{ident}_s{k}_{i}");

        let mut setup: Vec<String> = Vec::new();
        for (k, item) in &items {
            let initial = self.input_expr(state, input, &item.id, type_of(item), None);
            setup.push(format!("let {} = {initial};", state_name(*k, 0)));
            self.note_known_state(state, input, item, type_of(item), state_name(*k, 0));
        }
        self.push(&zone.input_id, setup, indent);

        for i in 0..count {
            let mut vars: FxHashMap<String, String> = FxHashMap::default();
            for (k, item) in &items {
                vars.insert(item.id.clone(), state_name(*k, i));
            }
            vars.insert(ITERATION_HANDLE.to_owned(), format!("{i}i"));
            self.zone_vars.insert(zone.input_id.clone(), vars);

            self.unrolling.push((zone.id.clone(), i));
            self.emit_scope(state, Some(&zone.id), indent);
            // Every next value is computed before the iteration's `let`s, as the loop's assignments are.
            let mut update: Vec<String> = Vec::new();
            for (k, item) in &items {
                let next = self.input_expr(state, output, &item.id, type_of(item), None);
                update.push(format!("let {} = {next};", state_name(*k, i + 1)));
                self.note_known_state(state, output, item, type_of(item), state_name(*k, i + 1));
            }
            self.unrolling.pop();
            self.push(&zone.output_id, update, indent);
        }

        let finals: FxHashMap<String, String> = items
            .iter()
            .map(|(k, item)| (item.id.clone(), state_name(*k, count)))
            .collect();
        self.zone_vars.insert(zone.output_id.clone(), finals);
    }

    /// Records the value a state variable holds, when its value is known while compiling.
    fn note_known_state(
        &mut self,
        state: &ShaderState,
        node: &GraphNode,
        item: &ZoneItem,
        ty: WgslType,
        var: String,
    ) {
        if let Some(value) = self.known_input(state, node, &item.id, ty, None) {
            self.known_states.insert(var, (ty, value));
        }
    }

    /// A texel of a state item as read in `read`'s moment, at the pixel. A
    /// texel is exact when its texture has the pass' size (see
    /// `reads_at_own_size`); otherwise it's the nearest to the pixel.
    fn load_item(
        &self,
        state: &mut ShaderState,
        reference: &SimulationRef,
        looping: bool,
        item: &StateItem,
        read: StateRead,
    ) -> String {
        let source = if looping {
            // A loop's previous state is its items' current values, and its state after it their final ones.
            let read = match read {
                StateRead::Previous => LoopRead::Current,
                StateRead::Current => LoopRead::Final,
            };
            TextureSource::Loop(loop_source(reference, item, read))
        } else {
            state_source(reference, item, read)
        };
        let exact = reads_at_own_size(state, &source, &item.size);
        let texture = state.texture_var(&source);
        if exact && same_size(&item.size, &state.target_size) {
            return format!("textureLoad({texture}, vec2i({FRAGMENT_VAR}.position), 0)");
        }
        let dimensions = format!("vec2f(textureDimensions({texture}))");
        let coordinates = texture_coordinates(&format!("{FRAGMENT_VAR}.uv"));
        format!(
            "textureLoad({texture}, vec2i(clamp({coordinates} * {dimensions}, vec2f(0.0), {dimensions} - 1.0)), 0)"
        )
    }

    /// Emits a zone keeping its items in textures: a simulation's, or a Repeat
    /// Passes zone's, whose items each iteration's passes read as the previous
    /// iteration drew them. Its state read from those textures, but where the
    /// probe is in it (see `SimulationMode`).
    /// A compute zone's members, when a compute pass probes them: the boundary
    /// gives the invocation's texel and UV, read from the fragment the entry point sets.
    fn emit_compute_zone(&mut self, state: &mut ShaderState, zone: &Zone, indent: &str) {
        if self.simulations.get(&zone.id) != Some(&SimulationMode::Inline) {
            return;
        }
        let ident = ident_suffix(&zone.id);
        let texel = format!("z_{ident}_texel");
        let uv = format!("z_{ident}_uv");
        self.zone_vars.insert(
            zone.input_id.clone(),
            FxHashMap::from_iter([
                (TEXEL_HANDLE.to_owned(), texel.clone()),
                (UV_HANDLE.to_owned(), uv.clone()),
            ]),
        );
        self.push(
            &zone.input_id,
            vec![
                format!("let {texel} = vec2u({FRAGMENT_VAR}.position);"),
                format!("let {uv} = {FRAGMENT_VAR}.uv;"),
            ],
            indent,
        );
        self.emit_scope(state, Some(&zone.id), indent);
    }

    /// The texel values of a compute zone's probed items, in the probe's order.
    fn compute_fields(
        &self,
        state: &mut ShaderState,
        zone_id: &str,
        items: &[ComputeItem],
        buffers: &[ComputeBuffer],
    ) -> Vec<String> {
        let Some(zone) = self.zones.zones.get(zone_id) else {
            return Vec::new();
        };
        let Some(output) = self.node(&zone.output_id) else {
            return Vec::new();
        };
        let resolved = self.instance.types(output);
        let mut fields: Vec<String> = items
            .iter()
            .map(|item| {
                let ty = resolved
                    .input_type(&item.item)
                    .unwrap_or(WgslType::F32)
                    .value_type();
                let value = self.input_expr(state, output, &item.item, ty, None);
                convert_var(&value, ty, texel_type(item.format))
            })
            .collect();
        for buffer in buffers {
            let element = buffer.source.element().ty();
            fields.push(self.input_expr(state, output, &buffer.item, element, None));
            let index = buffer_index_handle(&buffer.item);
            fields.push(self.input_expr(state, output, &index, WgslType::U32, None));
        }
        for item in items.iter().filter(|i| i.scattered) {
            let position = texture_position_handle(&item.item);
            let given = self.is_present(&output.id, &position);
            fields.push(if given {
                self.input_expr(state, output, &position, WgslType::Vec2i, None)
            } else {
                // Its link is refused, so it falls back to the invocation's texel.
                format!("vec2i({FRAGMENT_VAR}.position)")
            });
        }
        fields
    }

    fn emit_state_zone(&mut self, state: &mut ShaderState, zone: &Zone, indent: &str) {
        let (Some(input), Some(output)) = (self.node(&zone.input_id), self.node(&zone.output_id))
        else {
            return;
        };
        let looping = zone.kind == ZoneKind::Passes;
        let found = if looping {
            state.sources.loop_state(self.path, &zone.id)
        } else {
            state.sources.simulation(self.path, &zone.id)
        };
        state.reads.borrow_mut().states.push(KeptStateRead {
            path: self.path.to_vec(),
            zone: zone.id.clone(),
            looping,
            state: found.as_deref().cloned(),
        });
        let Some(simulation) = found else {
            return;
        };
        let reference = simulation.reference.clone();
        let mode = self
            .simulations
            .get(&zone.id)
            .copied()
            .unwrap_or(SimulationMode::Opaque);
        let all_items = zone_items(Some(output));
        let vars = simulation_var_names(zone, all_items.len());
        let index_of = |id: &str| {
            all_items.iter().position(|i| i.id == id).ok_or_else(|| {
                CodegenError::Unsupported(format!(
                    "state item {id} is not an item of zone {}",
                    zone.id
                ))
            })
        };
        // A texture item's values are read where they're used, as a texture.
        let values: Vec<&StateItem> = simulation
            .items
            .iter()
            .filter(|i| !i.ty.is_texture())
            .collect();
        let targeted: Vec<StateItem> = match self.probe {
            Some(Probe {
                kind: ProbeKind::Simulation { items, .. } | ProbeKind::Loop { items, .. },
                ..
            }) => items.clone(),
            _ => Vec::new(),
        };
        let is_targeted = |i: &StateItem| targeted.iter().any(|t| t.texture == i.texture);

        if mode == SimulationMode::Opaque {
            let read = self.read_outputs(&zone.output_id);
            let mut lines = Vec::new();
            for i in values.iter().filter(|i| read.contains(i.item.id.as_str())) {
                let k = match index_of(&i.item.id) {
                    Ok(k) => k,
                    Err(error) => return state.fail(error),
                };
                let load = self.load_item(state, &reference, looping, i, StateRead::Current);
                lines.push(format!(
                    "let {} = {};",
                    vars.current[k],
                    unpack_state(&load, i.value_type(), i.format)
                ));
            }
            self.push(&zone.output_id, lines, indent);
            return;
        }
        if mode == SimulationMode::Start {
            let mut exported = Vec::new();
            self.simulation_fields = targeted
                .iter()
                .map(|i| {
                    let ty = i.value_type();
                    let initial = self.input_expr(state, input, &i.item.id, ty, None);
                    let packed = pack_state(&initial, ty, i.format);
                    if packed == initial
                        && let Some(copied) = state.copies.get(&initial).cloned()
                    {
                        exported.push((packed.clone(), copied));
                    }
                    packed
                })
                .collect();
            self.exported_copies.extend(exported);
            return;
        }

        let read = self.read_outputs(&zone.input_id);
        let step = mode == SimulationMode::Step;
        let mut previous = Vec::new();
        for i in values
            .iter()
            .filter(|i| read.contains(i.item.id.as_str()) || (step && is_targeted(i)))
        {
            let k = match index_of(&i.item.id) {
                Ok(k) => k,
                Err(error) => return state.fail(error),
            };
            let load = self.load_item(state, &reference, looping, i, StateRead::Previous);
            previous.push(format!(
                "let {} = {};",
                vars.previous[k],
                unpack_state(&load, i.value_type(), i.format)
            ));
        }
        if looping && read.contains(ITERATION_HANDLE) {
            // Every pass of an iteration reads the iteration from the frame values.
            let frame_loop = crate::passes::loop_id(self.path, &zone.id);
            let name = frame_value_field(&frame_loop, ITERATION_HANDLE);
            let reference = state.frame.iteration(&frame_loop);
            state.frame_values.insert(
                name.clone(),
                FrameValueUse {
                    name: name.clone(),
                    reference,
                    scalar: UniformScalar::I32,
                    components: 1,
                },
            );
            let value = format!("{FRAME_VALUES_VAR}.{name}");
            previous.push(format!("let {} = {value};", vars.iteration));
        }
        self.push(&zone.input_id, previous, indent);

        self.emit_scope(state, Some(&zone.id), indent);

        if !step {
            return;
        }
        // Skipping keeps the previous frame's state: the nodes in the zone don't change it.
        let mut update = if looping {
            Vec::new()
        } else {
            let skip = self.input_expr(
                state,
                output,
                SKIP_HANDLE,
                WgslType::Bool,
                Some(&InputValue::from(false)),
            );
            vec![format!("let {} = {skip};", vars.skip)]
        };
        let mut fields = Vec::new();
        for i in &targeted {
            let ty = i.value_type();
            let k = match index_of(&i.item.id) {
                Ok(k) => k,
                Err(error) => return state.fail(error),
            };
            let next = &vars.next[k];
            let value = self.input_expr(state, output, &i.item.id, ty, None);
            if looping {
                update.push(format!("let {next} = {value};"));
            } else {
                let kept = if i.ty.is_texture() {
                    self.load_item(state, &reference, looping, i, StateRead::Previous)
                } else {
                    vars.previous[k].clone()
                };
                update.push(format!(
                    "let {next} = select({value}, {kept}, {});",
                    vars.skip
                ));
            }
            let packed = pack_state(next, ty, i.format);
            if looping
                && packed == *next
                && let Some(copied) = state.copies.get(&value).cloned()
            {
                self.exported_copies.push((packed.clone(), copied));
            }
            fields.push(packed);
        }
        self.simulation_fields = fields;
        self.push(&zone.output_id, update, indent);
    }
}

/// Whether a read of `source`, a texture of `size`, gives the texel at the
/// pixel as drawn: a loop item is read as the previous iteration drew it, so
/// only when its size is the same in every iteration.
fn reads_at_own_size(state: &ShaderState, source: &TextureSource, size: &TextureSize) -> bool {
    let TextureSource::Loop(item) = source else {
        return true;
    };
    SizeStability::new(state.sources, state.frame, &state.deps).stable(&item.loop_ref.id(), size)
}

/// What a node's `WgslCtx` asks of the generator.
struct NodeEnv<'a, 'd, 's, 'g> {
    em: &'a mut BodyEmitter<'d>,
    state: &'a mut ShaderState<'s, 'g>,
    node: &'a GraphNode,
    descriptor: Arc<NodeDescriptor>,
    resolved: Rc<ResolvedNodeTypes>,
    /// Variadic inputs' operands, joined.
    variadic: FxHashMap<String, String>,
}

impl CtxEnv for NodeEnv<'_, '_, '_, '_> {
    fn promote_input(&mut self, id: &str) -> String {
        if let Some(joined) = self.variadic.get(id) {
            return joined.clone();
        }
        if self
            .resolved
            .input_types
            .get(id)
            .is_some_and(|t| t.is_texture())
        {
            return CtxEnv::texture(self, id);
        }
        let ty = self
            .resolved
            .input_types
            .get(id)
            .copied()
            .unwrap_or_else(|| {
                self.resolved
                    .resolved_inputs
                    .iter()
                    .find(|i| i.id == id)
                    .map_or(WgslType::F32, |i| i.default_type())
            })
            .value_type();
        let default = self.descriptor.default_value(id).copied();
        self.em
            .input_expr(self.state, self.node, id, ty, default.as_ref())
    }

    fn is_present(&self, id: &str) -> bool {
        self.em.is_present(&self.node.id, id)
    }

    fn helper(&mut self, name: HelperName, ty: WgslType) -> String {
        self.state.helpers.use_helper(name, ty)
    }

    fn constant(&self, id: &str) -> Option<i64> {
        self.em.constant_of(&self.node.id, id)
    }

    fn param(&mut self, key: &str, value: &[f64]) -> String {
        self.em.param_expr(self.state, self.node, key, value)
    }

    fn define_fn(&mut self, name: &str, source: &str) -> String {
        self.state.helpers.define(name, source)
    }

    fn module_scope(&mut self, module: &str, names: &[String]) -> Result<(), String> {
        for name in names {
            if self
                .state
                .module_owners
                .get(name)
                .is_some_and(|owner| owner != module)
            {
                return Err(format!(
                    "its module code declares {name}, which another Custom WGSL node's module code declares too"
                ));
            }
        }
        for name in names {
            self.state
                .module_owners
                .insert(name.clone(), module.to_owned());
        }
        if !module.is_empty() {
            // Keys starting with `!` sort ahead of the functions, so module code is emitted first.
            self.state.helpers.define(&format!("!{module}"), module);
        }
        Ok(())
    }

    fn refuse(&mut self, reason: String) {
        let node = self.em.node_path(&self.node.id);
        self.state
            .custom_refused
            .push(CustomRefusal { node, reason });
    }

    fn texture(&mut self, id: &str) -> String {
        let source = self
            .em
            .texture_source_of(self.state, self.node, &self.resolved, id);
        self.state.texture_var(&source)
    }

    fn texture_format(&self, id: &str) -> TextureFormat {
        self.em
            .texture_source_of(self.state, self.node, &self.resolved, id)
            .format()
    }

    fn texture_levels(&mut self, texture: &str) -> String {
        self.state.texture_levels(texture)
    }

    fn sampled_texture(
        &mut self,
        texture: &str,
        filter: SamplerFilter,
        address: SamplerAddress,
    ) -> String {
        self.state.sampled_texture(texture, filter, address)
    }

    fn asset(&self) -> Option<crate::assets::Asset> {
        let id = self.node.data.asset.as_deref()?;
        self.state
            .graph
            .project
            .assets
            .iter()
            .find(|a| a.id() == id)
            .cloned()
    }

    fn sampler(&mut self, filter: SamplerFilter, address: SamplerAddress) -> String {
        self.state.sampler_var(filter, address)
    }

    fn workgroup_array(&mut self, element: WgslType) -> String {
        let key = self.em.workgroup_array_key(&self.node.id);
        if let Some(found) = self.state.workgroup_arrays.iter().find(|a| a.key == key) {
            return found.name.clone();
        }
        let Some([x, y]) = self.state.workgroup else {
            self.state.fail(CodegenError::Unsupported(
                "Workgroup Share is outside a compute zone".to_owned(),
            ));
            return String::new();
        };
        let name = format!("runtime_shared_{}", self.state.workgroup_arrays.len());
        self.state.workgroup_arrays.push(WorkgroupArray {
            key,
            name: name.clone(),
            element,
            length: x * y,
        });
        name
    }
}

/// Whether a node's input has a value: a link (through reroutes, and not from
/// a group input the call leaves absent) or a stored one that stands for it.
fn input_present<'a>(
    doc: &GraphDocument,
    absent_inputs: &BTreeSet<String>,
    node: &str,
    input: &str,
    link_into: impl Fn(&str, &str) -> Option<&'a GraphEdge>,
) -> bool {
    let mut edge = link_into(node, input);
    // A reroute's value is present where the one it passes on is.
    while let Some(e) = edge {
        if doc.node(&e.source).is_some_and(|n| n.is(REROUTE)) {
            edge = link_into(&e.source, "in");
        } else {
            break;
        }
    }
    let Some(edge) = edge else {
        return false;
    };
    !(doc.node(&edge.source).is_some_and(|n| n.is(GROUP_INPUT))
        && absent_inputs.contains(&edge.source_handle))
}

/// The fallback inputs a group call leaves without a value, which pick the group's own defaults.
fn absent_fallbacks(
    descriptor: &NodeDescriptor,
    is_present: impl Fn(&str) -> bool,
) -> BTreeSet<String> {
    descriptor
        .inputs
        .iter()
        .filter(|i| i.fallback && !is_present(&i.id))
        .map(|i| i.id.clone())
        .collect()
}

/// The group instance a document's body is emitted for: the group nodes it's
/// computed through, and what its inputs have.
#[derive(Clone, Copy)]
struct GroupSite<'a> {
    path: &'a [String],
    absent_inputs: &'a BTreeSet<String>,
    constants: &'a BTreeMap<String, i64>,
    /// The call the group is emitted for, as `BodyEmitter::workgroup_scope`.
    workgroup_scope: &'a str,
}

/// A `GroupSite` with the bindings its document is resolved with.
#[derive(Clone, Copy)]
struct BodyScope<'a> {
    path: &'a [String],
    absent_inputs: &'a BTreeSet<String>,
    constants: &'a BTreeMap<String, i64>,
    workgroup_scope: &'a str,
    /// Whether a group instance's body hoists its frame values (see `hoists_in`).
    hoists: bool,
}

/// What a body reads from the frame values block: the outputs, by node id then
/// handle id, and the block's fields they're in.
#[derive(Default)]
struct Hoisted {
    values: FxHashMap<String, BTreeMap<String, HoistedValue>>,
    uses: Vec<FrameValueUse>,
}

/// The frame values pixel computations read, to be read from the frame block:
/// the outputs of nodes outside Repeat, Simulation and Compute zones that are
/// frame values depending on something the runtime knows (not only literals) and
/// that something computed per pixel reads. A node whose values are all read
/// only by other frame values stays inside the frame program. A group's body is shared by its
/// instances, so only one whose instance `hoists_in` says hoists (`scope.hoists`)
/// hoists its values, their fields named after the path to them.
fn hoist_frame_values<'g>(
    state: &mut ShaderState<'_, 'g>,
    scope: &BodyScope,
    instance: &Rc<Instance<'g>>,
    zones: &ZoneAnalysis,
    edges: &[&GraphEdge],
    reachable: &[&str],
    seeds: &FxHashSet<&str>,
) -> Hoisted {
    let path = scope.path;
    let mut hoisted = Hoisted::default();
    if !state.hoisting || (!path.is_empty() && !scope.hoists) {
        return hoisted;
    }
    let frame = state.frame;
    let mut read: FxHashMap<&str, BTreeSet<&str>> = FxHashMap::default();
    for e in edges {
        read.entry(&e.source).or_default().insert(&e.source_handle);
    }
    // The nodes computed on the CPU, whatever reads them.
    let mut on_cpu: Vec<&GraphNode> = Vec::new();
    for node in reachable.iter().filter_map(|id| instance.doc.node(id)) {
        let Some(handles) = read.get(node.id.as_str()) else {
            continue;
        };
        let zone = zones.node_zone.get(&node.id).map(String::as_str);
        if seeds.contains(node.id.as_str()) || zones.refuses_frame_values(zone) {
            continue;
        }
        // A Block to Frame has no CPU function: its value is read from the block analysis.
        if instance.descriptor(node).cpu.is_none()
            && !node.is(BLOCK_TO_FRAME)
            && !is_live_node(&node.node_type)
        {
            continue;
        }
        let all_frame = handles
            .iter()
            .all(|h| frame.analysis.is_frame_value_in(instance, &node.id, h));
        state.note_frame(super::reads::FrameRead::AllFrame {
            path: instance.shared_path.clone(),
            node: state.memo.names.get(&node.id),
            handles: handles.iter().map(|h| state.memo.names.get(h)).collect(),
            answer: all_frame,
        });
        if all_frame {
            on_cpu.push(node);
        }
    }
    let cpu_ids: FxHashSet<&str> = on_cpu.iter().map(|n| n.id.as_str()).collect();
    let feeds_off_cpu: FxHashSet<&str> = edges
        .iter()
        .filter(|e| !cpu_ids.contains(e.target.as_str()))
        .map(|e| e.source.as_str())
        .collect();
    for node in on_cpu {
        if !feeds_off_cpu.contains(node.id.as_str()) {
            continue;
        }
        let types = instance.types(node);
        let handles = &read[node.id.as_str()];
        let mut values = BTreeMap::new();
        let mut uses = Vec::new();
        for handle in handles {
            let hoisted = frame.hoist_in(instance, &node.id, handle);
            state.note_frame(super::reads::FrameRead::Hoist {
                path: instance.shared_path.clone(),
                node: state.memo.names.get(&node.id),
                handle: state.memo.names.get(handle),
                answer: hoisted.clone(),
            });
            let Some(reference) = hoisted else {
                break;
            };
            let Some(output) = types.resolved_outputs.iter().find(|o| o.id == *handle) else {
                break;
            };
            if output.ty.is_resource() {
                break;
            }
            let ty = output.ty;
            let (scalar, kind) = match ty.kind() {
                ScalarKind::F32 => (UniformScalar::F32, ScalarKind::F32),
                ScalarKind::I32 => (UniformScalar::I32, ScalarKind::I32),
                ScalarKind::U32 | ScalarKind::Bool => (UniformScalar::U32, ScalarKind::U32),
            };
            let name = frame_value_field(&path_id(path, &node.id), handle);
            values.insert(
                (*handle).to_owned(),
                HoistedValue {
                    field: name.clone(),
                    storage: make_type(kind, ty.components()),
                    ty,
                },
            );
            uses.push(FrameValueUse {
                name,
                reference,
                scalar,
                components: ty.components() as u32,
            });
        }
        // All of a node's values are hoisted or none, as what feeds it is dropped.
        if values.len() != handles.len() {
            continue;
        }
        hoisted.values.insert(node.id.clone(), values);
        hoisted.uses.extend(uses);
    }
    hoisted
}

/// The links of an instance codegen may follow whatever a pass computes:
/// valid, available, not into Texture inputs (textures are read where
/// they're used, and values are rendered to them by passes of their own), not
/// refused by a group node, and not into the cases a Match or Width Switch
/// doesn't pick. In document order.
fn base_edges<'g>(
    state: &ShaderState<'_, 'g>,
    instance: &Rc<Instance<'g>>,
    constants: &BTreeMap<String, i64>,
) -> (Vec<&'g GraphEdge>, Refusals) {
    let doc = instance.doc;
    let refusals: RefCell<Vec<(Rc<str>, Rc<super::reads::FrameRead>)>> = RefCell::default();
    let into_texture = |e: &GraphEdge| {
        doc.node(&e.target).is_some_and(|n| {
            instance
                .types(n)
                .input_type(&e.target_handle)
                .is_some_and(WgslType::is_resource)
        })
    };
    let valid: Vec<&'g GraphEdge> = instance
        .edges()
        .iter()
        .copied()
        .filter(|e| {
            let refusable = doc
                .node(&e.target)
                .is_some_and(|n| n.is(NODE_GROUP) || n.is(CUSTOM_COMPUTE))
                || enters_compute_zone(&instance.zones, e);
            if into_texture(e) {
                return false;
            }
            if !refusable {
                return true;
            }
            let refused = state.frame.analysis.is_refused_in(instance, e);
            refusals.borrow_mut().push((
                state.memo.names.get(&e.target),
                Rc::new(super::reads::FrameRead::Refused {
                    path: instance.shared_path.clone(),
                    edge: state.memo.names.get(&e.id),
                    answer: refused,
                }),
            ));
            !refused
        })
        .collect();
    let input_type = |node: &str, input: &str| {
        let ty = instance.types(doc.node(node)?).input_type(input)?;
        (!ty.is_resource()).then_some(ty)
    };
    let enum_doc = EnumDocument {
        nodes: doc.nodes(),
        edges: EdgeList::Refs(&valid),
        inputs: &doc.inputs,
        input_type: Some(&input_type),
    };
    let edges = enum_doc.live_edges(valid.iter().copied(), constants);
    (edges, refusals.into_inner().into())
}

/// The links of an instance asked whether the frame compiler refuses them, by target, each
/// with the question and its answer.
type Refusals = Rc<[(Rc<str>, Rc<super::reads::FrameRead>)]>;

/// What computing the `seed_type` nodes of a document and the probe's takes.
struct ScopeNeeds<'a> {
    zones: Rc<ZoneAnalysis>,
    simulations: FxHashMap<String, SimulationMode>,
    /// The simulation zone something of which is computed here, if one is.
    computed_simulation: Option<String>,
    needed: Needed<'a>,
    /// The valid links the needed ones are of.
    used: Vec<&'a GraphEdge>,
    hoisted: Hoisted,
}

fn scope_needs<'a, 'g: 'a>(
    state: &mut ShaderState<'_, 'g>,
    doc: &'a GraphDocument,
    instance: &Rc<Instance<'g>>,
    seed_type: &str,
    scope: &BodyScope<'a>,
    seed_handles: Option<&BTreeSet<String>>,
    probe: Option<&'a Probe>,
) -> ScopeNeeds<'a> {
    let BodyScope { constants, .. } = *scope;
    let zones = instance.zones.clone();

    // The node the probe is computed at, here: the group node it goes through,
    // or the socket's node, or the boundary node whose inputs a simulation
    // target computes.
    let probe_node: Option<&'a str> = probe.and_then(|p| {
        if let Some(inner) = p.path.first() {
            return Some(inner.as_str());
        }
        match &p.kind {
            ProbeKind::Simulation {
                zone,
                stage: SimulationStage::Start,
                ..
            }
            | ProbeKind::Loop {
                zone,
                stage: SimulationStage::Start,
                ..
            } => Some(zone.as_str()),
            ProbeKind::Simulation { zone, .. }
            | ProbeKind::Loop { zone, .. }
            | ProbeKind::Compute { zone, .. } => doc
                .node(zones.zones.get(zone)?.output_id.as_str())
                .map(|n| n.id.as_str()),
            ProbeKind::Socket { node, .. }
            | ProbeKind::Textures { node, .. }
            | ProbeKind::Kernel { node, .. } => Some(node.as_str()),
        }
    });
    let mut simulations: FxHashMap<String, SimulationMode> = FxHashMap::default();
    let mut computed_simulation = None;
    for zone in zones
        .zones
        .values()
        .filter(|z| keeps_textures(Some(z.kind)) || z.kind == ZoneKind::Compute)
    {
        if zone.kind == ZoneKind::Compute {
            let mode = match probe {
                Some(Probe {
                    path,
                    kind: ProbeKind::Compute { zone: z, .. },
                }) if path.is_empty() && *z == zone.id => SimulationMode::Inline,
                _ => SimulationMode::Opaque,
            };
            simulations.insert(zone.id.clone(), mode);
            continue;
        }
        let mode = match probe {
            Some(Probe {
                path,
                kind:
                    ProbeKind::Simulation { zone: z, stage, .. }
                    | ProbeKind::Loop { zone: z, stage, .. },
            }) if path.is_empty() && *z == zone.id => match stage {
                SimulationStage::Start => SimulationMode::Start,
                SimulationStage::Step => SimulationMode::Step,
            },
            _ if probe_node.is_some_and(|n| zone.members.contains(n) || n == zone.input_id) => {
                SimulationMode::Inline
            }
            _ => SimulationMode::Opaque,
        };
        simulations.insert(zone.id.clone(), mode);
        if mode != SimulationMode::Opaque && zone.kind == ZoneKind::Simulation {
            computed_simulation = Some(zone.id.clone());
        }
    }
    // The boundary inputs the probe computes.
    let probe_items: FxHashSet<String> = match probe {
        Some(Probe {
            path,
            kind: ProbeKind::Simulation { items, .. } | ProbeKind::Loop { items, .. },
        }) if path.is_empty() => items.iter().map(|i| i.item.id.clone()).collect(),
        Some(Probe {
            path,
            kind: ProbeKind::Compute { items, buffers, .. },
        }) if path.is_empty() => items
            .iter()
            .flat_map(|i| [i.item.clone(), texture_position_handle(&i.item)])
            .chain(
                buffers
                    .iter()
                    .flat_map(|b| [b.item.clone(), buffer_index_handle(&b.item)]),
            )
            .collect(),
        _ => FxHashSet::default(),
    };
    // The zone each boundary node is of, by node index.
    let boundary_zone: FxHashMap<usize, &Zone> = zones
        .zone_of_boundary
        .iter()
        .filter_map(|(node, zone)| Some((doc.node_index(node)?, zones.zones.get(zone)?)))
        .collect();
    // Whether a link into a state zone's boundary node is computed here.
    let into_simulation = |e: &GraphEdge, target: Option<usize>| -> bool {
        let zone = target.and_then(|t| boundary_zone.get(&t).copied());
        let mode = zone.and_then(|z| simulations.get(&z.id));
        let (Some(zone), Some(mode)) = (zone, mode) else {
            return true;
        };
        // A compute zone's members are computed for its probe; its output is read as textures elsewhere.
        if zone.kind == ZoneKind::Compute {
            return *mode == SimulationMode::Inline
                && (e.target != zone.output_id || probe_items.contains(e.target_handle.as_str()));
        }
        // A loop's count and sizes are frame values, which no pixel computes.
        if zone.kind == ZoneKind::Passes
            && ((e.target == zone.input_id && e.target_handle == ITERATIONS_HANDLE)
                || (e.target == zone.output_id
                    && doc.node(&zone.output_id).is_some_and(|out| {
                        item_size_input_ids(&zone_items(Some(out))).contains(&e.target_handle)
                    })))
        {
            return false;
        }
        if e.target == zone.input_id {
            return *mode == SimulationMode::Start;
        }
        *mode == SimulationMode::Step
            && (e.target_handle == SKIP_HANDLE || probe_items.contains(e.target_handle.as_str()))
    };
    // A Render Texture's values are computed by the pass drawing them, and only its items'.
    let into_render_texture = |e: &GraphEdge, target: Option<&GraphNode>| {
        if !target.is_some_and(|n| n.is(RENDER_TEXTURE)) {
            return false;
        }
        !matches!(probe, Some(Probe { path, kind: ProbeKind::Textures { node, items } })
            if path.is_empty() && *node == e.target && items.iter().any(|i| i.item == e.target_handle))
    };
    let known = state.memo.base_edges.entry(instance.id).or_default();
    let memoised = known
        .iter()
        .find(|(with, ..)| with == constants)
        .map(|(_, found, refusals)| (found.clone(), refusals.clone()));
    let (base, refusals) = match memoised {
        Some(found) => found,
        None => {
            let (found, refusals) = base_edges(state, instance, constants);
            let found: Rc<[&'g GraphEdge]> = found.into();
            let known = state.memo.base_edges.entry(instance.id).or_default();
            known.push((constants.clone(), found.clone(), refusals.clone()));
            (found, refusals)
        }
    };
    let used: Vec<&'a GraphEdge> = base
        .iter()
        .copied()
        .filter(|e| {
            let target = instance.ends_of(e).1;
            let node = match target {
                Some(t) => doc.nodes().get(t),
                None => doc.node(&e.target),
            };
            !into_render_texture(e, node)
                && into_simulation(e, target.or_else(|| doc.node_index(&e.target)))
                && seed_handles.is_none_or(|handles| {
                    !node.is_some_and(|n| n.is(seed_type)) || handles.contains(&e.target_handle)
                })
        })
        .collect();
    let seeds: FxHashSet<&str> = probe_node.into_iter().collect();
    let viewed: LiveItems<'a> = match probe {
        Some(Probe {
            path,
            kind: ProbeKind::Socket { node, handle },
        }) if path.is_empty()
            && doc
                .node(node)
                .is_some_and(|n| n.is(REPEAT_OUTPUT) || n.is(NODE_GROUP)) =>
        {
            BTreeMap::from([(node.as_str(), BTreeSet::from([handle.as_str()]))])
        }
        _ => LiveItems::new(),
    };
    let computes = |input: &GraphNode| {
        !matches!(
            simulations.get(&input.id),
            Some(SimulationMode::Opaque | SimulationMode::Start)
        )
    };
    // What every link says of the sockets, whether or not its value is needed.
    let links = DocumentLinks {
        doc,
        instance,
        edges: &used,
        scope,
        probe,
        incoming: OnceCell::new(),
    };
    let mut live_inputs =
        |node: &GraphNode, read: &BTreeSet<&str>| links.live_inputs(state, node, read);
    let mut needed = needed_edges(
        instance,
        &used,
        seed_type,
        &seeds,
        &viewed,
        &computes,
        &mut live_inputs,
    );
    // A link into a node nothing reads, or into a zone's boundary, was refused or not
    // whatever the shader holds; the groups it is called through keep every answer.
    if !refusals.is_empty() {
        let reached: FxHashSet<&str> = needed.reachable_order.iter().copied().collect();
        for (target, read) in refusals.iter() {
            if !scope.path.is_empty()
                || zones.zone_of_boundary.contains_key(&**target)
                || reached.contains(&**target)
            {
                state
                    .frame_log
                    .borrow_mut()
                    .push(super::reads::FrameLogItem::One(read.clone()));
            }
        }
    }
    let hoisted = hoist_frame_values(
        state,
        scope,
        instance,
        &zones,
        &needed.edges,
        &needed.reachable_order,
        &seeds,
    );
    // What only a hoisted value read is no longer needed.
    if !hoisted.values.is_empty() {
        let kept: Vec<&'a GraphEdge> = used
            .iter()
            .copied()
            .filter(|e| !hoisted.values.contains_key(&e.target))
            .collect();
        let mut live_inputs =
            |node: &GraphNode, read: &BTreeSet<&str>| links.live_inputs(state, node, read);
        needed = needed_edges(
            instance,
            &kept,
            seed_type,
            &seeds,
            &viewed,
            &computes,
            &mut live_inputs,
        );
    }
    ScopeNeeds {
        zones,
        simulations,
        computed_simulation,
        needed,
        used,
        hoisted,
    }
}

/// A document's links while what's needed of it is found.
struct DocumentLinks<'s, 'a, 'g> {
    doc: &'a GraphDocument,
    instance: &'s Rc<Instance<'g>>,
    edges: &'s [&'a GraphEdge],
    scope: &'s BodyScope<'a>,
    probe: Option<&'a Probe>,
    /// `edges` by target, made for the first group node.
    incoming: OnceCell<FxHashMap<&'a str, Vec<&'a GraphEdge>>>,
}

impl<'a, 'g: 'a> DocumentLinks<'_, 'a, 'g> {
    fn link_into(&self, node: &str, input: &str) -> Option<&'a GraphEdge> {
        let incoming = self.incoming.get_or_init(|| {
            let mut incoming: FxHashMap<&'a str, Vec<&'a GraphEdge>> = FxHashMap::default();
            for &e in self.edges {
                incoming.entry(e.target.as_str()).or_default().push(e);
            }
            incoming
        });
        incoming
            .get(node)?
            .iter()
            .find(|e| e.target_handle == input)
            .copied()
    }

    /// The inputs the body of a group node's call reads to give its outputs
    /// `read` and what the probe computes in it. `None` where it isn't looked
    /// into, or has no definition, which is refused where it's emitted.
    fn live_inputs(
        &self,
        state: &mut ShaderState<'_, 'g>,
        node: &GraphNode,
        read: &BTreeSet<&str>,
    ) -> Option<Rc<FxHashSet<String>>> {
        let definition_ref = node.definition_ref()?;
        let project = state.graph.project;
        let definition = project.document(definition_ref)?;
        let path: Vec<String> = self
            .scope
            .path
            .iter()
            .cloned()
            .chain([node.id.clone()])
            .collect();
        let child = state.sources.instance(&path)?;
        let descriptor = self.instance.descriptor(node);
        let absent = absent_fallbacks(&descriptor, |input| {
            input_present(
                self.doc,
                self.scope.absent_inputs,
                &node.id,
                input,
                |node, input| self.link_into(node, input),
            )
        });
        let bindings = self
            .instance
            .types(node)
            .bindings
            .clone()
            .unwrap_or_default();
        let constants = child.constants.clone();
        let probe = self
            .probe
            .filter(|p| p.path.first() == Some(&node.id))
            .map(Probe::inner);
        // Looking into a group costs about what emitting it does. A call with no
        // probe in it, nothing decided and every output read leaves nothing out.
        if probe.is_none()
            && constants.is_empty()
            && definition
                .outputs
                .iter()
                .all(|o| read.contains(o.id.as_str()))
        {
            return None;
        }
        let hoists = probe.is_none() && hoists_in(state, definition_ref, &path);
        let key = LiveInputsCall {
            definition: definition_ref.to_owned(),
            bindings: bindings.clone(),
            textures: texture_fingerprint(state, definition_ref, &path),
            hoisting: hoists.then(|| child.id),
            constants: constants.clone(),
            absent: absent.clone(),
            read: read.iter().map(|h| (*h).to_owned()).collect(),
            probe: probe.as_ref().map_or_else(String::new, Probe::key),
        };
        if let Some((live, asked)) = state.memo.live_inputs.get(&key).cloned() {
            state.note_frame_all(&asked);
            return Some(live);
        }
        let asked_from = state.frame_reads_now();
        let scope = BodyScope {
            path: &path,
            absent_inputs: &absent,
            constants: &constants,
            workgroup_scope: "",
            hoists,
        };
        let needs = scope_needs(
            state,
            definition,
            &child,
            GROUP_OUTPUT,
            &scope,
            Some(&key.read),
            probe.as_ref(),
        );
        let live: Rc<FxHashSet<String>> = Rc::new(
            group_inputs_read(definition, &needs.needed.edges, probe.as_ref())
                .into_iter()
                .map(str::to_owned)
                .collect(),
        );
        let asked = state.frame_reads_since(asked_from);
        state.memo.live_inputs.insert(key, (live.clone(), asked));
        Some(live)
    }
}

/// The group inputs a body's links and its probe read.
fn group_inputs_read<'e>(
    definition: &GraphDocument,
    edges: &[&'e GraphEdge],
    probe: Option<&'e Probe>,
) -> FxHashSet<&'e str> {
    let is_input = |id: &str| definition.node(id).is_some_and(|n| n.is(GROUP_INPUT));
    let probed = match probe {
        Some(Probe {
            path,
            kind: ProbeKind::Socket { node, handle },
        }) if path.is_empty() && is_input(node) => Some(handle.as_str()),
        _ => None,
    };
    edges
        .iter()
        .filter(|e| is_input(&e.source))
        .map(|e| e.source_handle.as_str())
        .chain(probed)
        .collect()
}

/// Emit the nodes of a document needed to compute the `seed_type` nodes
/// and the probe's.
///
/// Nodes are grouped by scope: the document's top level, then each zone.
/// Within a scope, nodes and child zones are emitted in dependency order; a
/// child repeat zone becomes a `for` loop whose body is its own scope. Loop
/// invariants live in the enclosing scope, so they are computed once before
/// the loop. A simulation zone is computed by passes of its own, its state
/// read from the textures keeping it, but where the probe is in it (see
/// `SimulationMode`). Invalid links, and links to sockets the nodes don't
/// have with the instance's bindings, are ignored (inputs fall back to their stored values).
fn emit_document_body<'a, 'g: 'a>(
    state: &mut ShaderState<'_, 'g>,
    doc: &'a GraphDocument,
    seed_type: &str,
    scope: &BodyScope<'a>,
    uniforms: bool,
    seed_handles: Option<&BTreeSet<String>>,
    probe: Option<&'a Probe>,
) -> Option<BodyEmitter<'a>> {
    let BodyScope {
        path,
        absent_inputs,
        constants,
        workgroup_scope,
        ..
    } = *scope;
    let instance = state.sources.instance(path)?;
    let ScopeNeeds {
        zones,
        simulations,
        computed_simulation,
        needed,
        used,
        hoisted,
    } = scope_needs(state, doc, &instance, seed_type, scope, seed_handles, probe);
    if path.is_empty() {
        // The nodes the code is made from: those reaching what it computes, the boundaries of
        // the zones that keep textures, and the reroutes a left-out link may end at.
        let mut nodes: FxHashSet<String> = needed
            .reachable_order
            .iter()
            .map(|id| (*id).to_owned())
            .collect();
        for zone in zones
            .zones
            .values()
            .filter(|z| keeps_textures(Some(z.kind)))
        {
            nodes.insert(zone.input_id.clone());
            nodes.insert(zone.output_id.clone());
        }
        if needed.pruned {
            let reroutes = used
                .iter()
                .filter(|e| doc.node(&e.target).is_some_and(|n| n.is(REROUTE)));
            nodes.extend(reroutes.map(|e| e.target.clone()));
        }
        let hoisted_ids: FxHashSet<String> = hoisted.values.keys().cloned().collect();
        // The outputs of the groups the code reads: by the links it follows, and all of them
        // where it goes through the group or views its sockets.
        let probed = probe.map(Probe::seed_node);
        let mut group_reads: FxHashMap<String, Vec<String>> = FxHashMap::default();
        for e in &needed.edges {
            if nodes.contains(e.source.as_str())
                && probed != Some(e.source.as_str())
                && !needed.live_items.contains_key(e.source.as_str())
                && doc
                    .node(&e.source)
                    .is_some_and(|n| n.definition_ref().is_some())
            {
                let handles = group_reads.entry(e.source.clone()).or_default();
                if !handles.contains(&e.source_handle) {
                    handles.push(e.source_handle.clone());
                }
            }
        }
        for handles in group_reads.values_mut() {
            handles.sort_unstable();
        }
        state.root_read = Some((
            seed_type.to_owned(),
            nodes.into_iter().collect(),
            hoisted_ids,
            group_reads,
        ));
    }
    if let Some(zone) = computed_simulation {
        state.simulation = Some(
            SimulationRef {
                path: path.to_vec(),
                zone,
            }
            .id(),
        );
    }
    for value in hoisted.uses {
        state.frame_values.insert(value.name.clone(), value);
    }
    let mut left_out: FxHashMap<&'a str, Vec<&'a GraphEdge>> = FxHashMap::default();
    if needed.pruned {
        let kept: FxHashSet<&str> = needed.edges.iter().map(|e| e.id.as_str()).collect();
        for &e in used.iter().filter(|e| !kept.contains(e.id.as_str())) {
            left_out.entry(e.target.as_str()).or_default().push(e);
        }
    }
    let all_links = needed.pruned.then_some(used);
    let mut incoming: FxHashMap<&'a str, Vec<&'a GraphEdge>> = FxHashMap::default();
    let mut read_handles: FxHashMap<&'a str, BTreeSet<&'a str>> = FxHashMap::default();
    for &e in &needed.edges {
        incoming.entry(e.target.as_str()).or_default().push(e);
        read_handles
            .entry(e.source.as_str())
            .or_default()
            .insert(e.source_handle.as_str());
    }
    let mut emitter = BodyEmitter {
        lines: Vec::new(),
        line_map: BTreeMap::new(),
        doc,
        instance,
        edges: needed.edges,
        incoming,
        zone_vars: FxHashMap::default(),
        left_out,
        all_links,
        absent_inputs,
        constants,
        uniforms,
        zones,
        reachable_order: needed.reachable_order,
        live_items: needed.live_items,
        path,
        workgroup_scope,
        probe,
        simulations,
        read_handles,
        simulation_fields: Vec::new(),
        exported_copies: Vec::new(),
        hoisted: hoisted.values,
        unrolling: Vec::new(),
        folded: FxHashMap::default(),
        known_states: FxHashMap::default(),
        group_inputs: BTreeMap::new(),
    };
    let kept: Vec<Zone> = emitter
        .zones
        .zones
        .values()
        .filter(|z| keeps_textures(Some(z.kind)))
        .cloned()
        .collect();
    for zone in kept {
        let items = zone_items(emitter.node(&zone.output_id));
        let names = simulation_var_names(&zone, items.len());
        let mut previous: FxHashMap<String, String> = items
            .iter()
            .map(|i| i.id.clone())
            .zip(names.previous.iter().cloned())
            .collect();
        if zone.kind == ZoneKind::Passes {
            previous.insert(ITERATION_HANDLE.to_owned(), names.iteration.clone());
        } else {
            previous.insert(
                DELTA_TIME_HANDLE.to_owned(),
                format!("{FRAME_VAR}.{SIMULATION_DELTA_FIELD}"),
            );
        }
        emitter.zone_vars.insert(zone.input_id.clone(), previous);
        emitter.zone_vars.insert(
            zone.output_id.clone(),
            items.into_iter().map(|i| i.id).zip(names.current).collect(),
        );
    }
    emitter.emit_scope(state, None, "  ");
    Some(emitter)
}

/// Node types reading or giving textures or buffers of their own: a simulation's keep its state.
const TEXTURE_NODE_TYPES: [&str; 11] = [
    READ_BUFFER,
    BUFFER_LENGTH,
    crate::nodes::IMAGE,
    crate::nodes::VIDEO,
    crate::nodes::WEBCAM,
    SAMPLE_TEXTURE,
    TEXTURE_SIZE,
    SIMULATION_INPUT,
    SIMULATION_OUTPUT,
    PASS_REPEAT_INPUT,
    PASS_REPEAT_OUTPUT,
];

/// Whether a definition reads textures or buffers: itself, through its sockets or the groups it nests.
fn reads_textures(state: &mut ShaderState, definition_ref: &str) -> bool {
    if let Some(known) = state.memo.reads_textures.get(definition_ref) {
        return *known;
    }
    // A group nesting itself reads none through itself.
    state
        .memo
        .reads_textures
        .insert(definition_ref.to_owned(), false);
    let Some(def) = state.graph.project.document(definition_ref) else {
        return false;
    };
    let texture = |h: &GroupHandleDef| {
        h.ty.fixed()
            .is_some_and(|t| t.is_texture() || t.is_buffer())
    };
    let reads = def.inputs.iter().any(texture)
        || def.outputs.iter().any(texture)
        || def.nodes().iter().any(|n| {
            TEXTURE_NODE_TYPES.contains(&n.node_type.as_str())
                || n.is(RENDER_TEXTURE)
                || n.is(CUSTOM_COMPUTE)
                || n.definition_ref().is_some_and(|r| reads_textures(state, r))
        });
    state
        .memo
        .reads_textures
        .insert(definition_ref.to_owned(), reads);
    reads
}

/// What the textures and buffers read by a group instance at `path` are (its
/// own nodes' and those of the groups it nests): its variants reading others
/// are other functions. Empty for a group reading none.
fn texture_fingerprint(state: &mut ShaderState, definition_ref: &str, path: &[String]) -> Rc<str> {
    if !reads_textures(state, definition_ref) {
        return Rc::from("");
    }
    match state.sources.instance(path) {
        Some(instance) => instance_fingerprint(state, definition_ref, &instance),
        None => Rc::from(""),
    }
}

fn instance_fingerprint<'g>(
    state: &mut ShaderState<'_, 'g>,
    definition_ref: &str,
    instance: &Rc<Instance<'g>>,
) -> Rc<str> {
    if let Some((known, reads, buffers)) = state.memo.fingerprints.get(&instance.id) {
        let mut all = state.reads.borrow_mut();
        all.fingerprints.push(reads.clone());
        all.buffers.extend_from_slice(buffers);
        return known.clone();
    }
    let reads_from = {
        let reads = state.reads.borrow();
        (
            reads.textures.len(),
            reads.fingerprints.len(),
            reads.buffers.len(),
        )
    };
    let Some(def) = state.graph.project.document(definition_ref) else {
        return Rc::from("");
    };
    let path = &instance.path;
    let mut parts: Vec<String> = Vec::new();
    for node in def.nodes() {
        // Each instance keeps a state of its own.
        if node.is(SIMULATION_INPUT) {
            parts.push(format!(
                "sim:{}",
                SimulationRef {
                    path: path.clone(),
                    zone: node.id.clone()
                }
                .id()
            ));
        }
        if node.is(PASS_REPEAT_INPUT) {
            parts.push(format!(
                "loop:{}",
                SimulationRef {
                    path: path.clone(),
                    zone: node.id.clone()
                }
                .id()
            ));
        }
        if let Some(nested) = node.definition_ref()
            && reads_textures(state, nested)
            && let Some(child) = state.sources.child(instance, &node.id)
        {
            let nested = instance_fingerprint(state, nested, &child);
            if !nested.is_empty() {
                parts.push(format!("{}({nested})", node.id));
            }
        }
        let types = instance.types(node);
        for (id, ty) in &types.input_types {
            if ty.is_buffer() {
                let source = state.sources.buffer_input(path, &node.id, id);
                parts.push(format!(
                    "{}.{id}={}",
                    node.id,
                    source.as_ref().map_or("", BufferSource::id)
                ));
                state.reads.borrow_mut().buffers.push(BufferRead {
                    path: path.clone(),
                    node: node.id.clone(),
                    input: id.clone(),
                    source,
                });
            }
            if ty.is_texture() {
                parts.push(format!(
                    "{}.{id}={}",
                    node.id,
                    state
                        .texture_read_rc(path, &node.id, id, true)
                        .source_ref()
                        .id_str()
                ));
            }
        }
        for output in &types.resolved_outputs {
            if output.ty.is_texture() {
                parts.push(format!(
                    "{}:{}={}",
                    node.id,
                    output.id,
                    state
                        .texture_read_rc(path, &node.id, &output.id, false)
                        .source_ref()
                        .id_str()
                ));
            }
        }
    }
    let fingerprint: Rc<str> = Rc::from(parts.join(","));
    // What nested groups' fingerprints read is this one's too.
    let reads: Rc<[TextureRead]> = {
        let mut all = state.reads.borrow_mut();
        let nested: Vec<Rc<[TextureRead]>> = all.fingerprints.drain(reads_from.1..).collect();
        let own: Vec<TextureRead> = all.textures.drain(reads_from.0..).collect();
        own.into_iter()
            .chain(nested.iter().flat_map(|f| f.iter().cloned()))
            .collect()
    };
    state.reads.borrow_mut().fingerprints.push(reads.clone());
    let buffers: Rc<[BufferRead]> = state.reads.borrow().buffers[reads_from.2..].into();
    state
        .memo
        .fingerprints
        .insert(instance.id, (fingerprint.clone(), reads, buffers));
    fingerprint
}

/// What decides the inputs a group call reads: what its function would be
/// emitted for, with the instance itself where its values are compiled in.
#[derive(PartialEq, Eq, Hash)]
struct LiveInputsCall {
    definition: String,
    bindings: TypeBindings,
    textures: Rc<str>,
    hoisting: Option<u32>,
    constants: BTreeMap<String, i64>,
    absent: BTreeSet<String>,
    read: BTreeSet<String>,
    probe: String,
}

/// The inputs a group call reads, with the questions of the frame compiler finding them asked.
type LiveInputsFound = (Rc<FxHashSet<String>>, Rc<[super::reads::FrameLogItem]>);

type ConstantEdges<'g> = (BTreeMap<String, i64>, Rc<[&'g GraphEdge]>, Refusals);

/// Whether an instance hoists, what deciding asked the frame compiler, and the path it asked for.
type SharedHoist = (bool, Rc<[super::reads::FrameLogItem]>, Rc<[String]>);

/// What a plan's shaders decide alike, kept from one to the next: the frame
/// values of its group instances (whether a definition holds a frame source,
/// and whether an instance hoists), the links each instance's bodies may
/// follow, and which groups read textures.
#[derive(Default)]
pub struct PlanMemo<'g> {
    sources: FxHashMap<String, bool>,
    /// Whether instances hoist that are given the same inputs, by what they are given.
    instances: FxHashMap<String, SharedHoist>,
    /// Whether each instance hoists, by `Instance::id`.
    hoists: FxHashMap<u32, (bool, Rc<[super::reads::FrameLogItem]>)>,
    /// See `base_edges`, by `Instance::id`, then for each set of constants.
    base_edges: FxHashMap<u32, Vec<ConstantEdges<'g>>>,
    /// See `DocumentLinks::live_inputs`.
    live_inputs: FxHashMap<LiveInputsCall, LiveInputsFound>,
    reads_textures: FxHashMap<String, bool>,
    /// See `texture_fingerprint`, by `Instance::id`.
    fingerprints: FxHashMap<u32, Fingerprint>,
    /// What each definition and the ones it nests are at.
    pub(super) defs: super::reads::DefStamps,
    /// What asking again the questions of kept passes found, for the passes after.
    pub(super) asked: super::reads::AskedMemo<'g>,
    /// The names the plan's records share.
    pub(super) names: super::reads::Names,
}

/// What a pass's code was made from in the root: the kind of node the reachable ones are found
/// from, their ids, those whose values come from the frame block, and the outputs of the group
/// nodes among them that were read (a node left out reads them all).
type RootReadInput = (
    String,
    Vec<String>,
    FxHashSet<String>,
    FxHashMap<String, Vec<String>>,
);

/// Node types whose outputs vary with the frame whatever their inputs.
pub(super) const FRAME_SOURCE_TYPES: [&str; 6] = [
    BUFFER_LENGTH,
    "time",
    "delta",
    "resolution",
    TEXTURE_SIZE,
    PASS_REPEAT_INPUT,
];

fn path_id(path: &[String], id: &str) -> String {
    path.iter()
        .map(String::as_str)
        .chain([id])
        .collect::<Vec<_>>()
        .join("__")
}

/// Whether an instance's group node is in a zone, or inside a group node that is.
fn enclosed_by_zone<'g>(state: &ShaderState<'_, 'g>, instance: &Instance<'g>) -> bool {
    let mut parent = instance.parent;
    while let Some((id, node)) = parent {
        let outer = state.sources.get(id);
        let zone = outer
            .zones
            .node_zone
            .get(&outer.doc.nodes()[node as usize].id)
            .map(String::as_str);
        if outer.zones.refuses_frame_values(zone) {
            return true;
        }
        parent = outer.parent;
    }
    false
}

/// Whether a definition holds one of `FRAME_SOURCE_TYPES`, itself or nested.
fn holds_frame_source(state: &mut ShaderState, definition_ref: &str) -> bool {
    if let Some(&known) = state.memo.sources.get(definition_ref) {
        return known;
    }
    state.memo.sources.insert(definition_ref.to_owned(), false);
    let project = state.graph.project;
    let holds = project.document(definition_ref).is_some_and(|definition| {
        definition.nodes().iter().any(|n| {
            FRAME_SOURCE_TYPES.contains(&n.node_type.as_str())
                || n.definition_ref()
                    .is_some_and(|nested| holds_frame_source(state, nested))
        })
    });
    state.memo.sources.insert(definition_ref.to_owned(), holds);
    holds
}

/// Whether the group instance at `path` (of `definition_ref`), or one it nests,
/// has a frame value a per-pixel computation reads. Decided before its body is
/// emitted, as it decides which function the instance shares: one that hoists
/// names its fields after the path, so it is the instance's alone. Instances in a
/// Repeat, Simulation or Compute zone hoist nothing
/// (`ZoneAnalysis::refuses_frame_values`): their values vary with the loop or the
/// pixel. Conservative: it may say yes for a value nothing ends up reading from the block.
///
/// Instances given the same kinds of inputs, dynamic or not, share the answer. What it was
/// decided from is recorded for each of them: the inputs that vary and what they are given.
fn hoists_in(state: &mut ShaderState, definition_ref: &str, path: &[String]) -> bool {
    if !state.hoisting {
        return false;
    }
    match state.sources.instance(path) {
        Some(instance) => instance_hoists(state, definition_ref, &instance),
        None => false,
    }
}

fn instance_hoists<'g>(
    state: &mut ShaderState<'_, 'g>,
    definition_ref: &str,
    instance: &Rc<Instance<'g>>,
) -> bool {
    if let Some((known, asked)) = state.memo.hoists.get(&instance.id).cloned() {
        state.note_frame_all(&asked);
        return known;
    }
    // Read as not hoisting while decided, so a cycle through nested instances ends.
    state.memo.hoists.insert(instance.id, (false, Rc::from([])));
    let from = state.frame_reads_now();
    let found = hoists_in_decided(state, definition_ref, instance);
    let asked = state.frame_reads_since(from);
    state.memo.hoists.insert(instance.id, (found, asked));
    found
}

fn hoists_in_decided<'g>(
    state: &mut ShaderState<'_, 'g>,
    definition_ref: &str,
    instance: &Rc<Instance<'g>>,
) -> bool {
    let project = state.graph.project;
    let frame = state.frame;
    let Some(definition) = project.document(definition_ref) else {
        return false;
    };
    if enclosed_by_zone(state, instance) {
        return false;
    }
    state.note_frame(super::reads::FrameRead::Scan {
        path: instance.shared_path.clone(),
        digest: super::reads::scan_digest(instance),
    });
    let caller = state.sources.parent(instance);
    let varying: Vec<String> = match (&caller, instance.parent) {
        (Some(caller), Some((_, node))) => definition
            .inputs
            .iter()
            .filter(|h| {
                let answer = frame.input_may_vary_in(caller, node as usize, &h.id);
                state.note_frame(super::reads::FrameRead::MayVary {
                    path: caller.shared_path.clone(),
                    node: state.memo.names.get(&caller.doc.nodes()[node as usize].id),
                    input: state.memo.names.get(&h.id),
                    answer,
                });
                answer
            })
            .map(|h| h.id.clone())
            .collect(),
        _ => Vec::new(),
    };
    let sourced = holds_frame_source(state, definition_ref);
    state.note_frame(super::reads::FrameRead::Sources {
        path: instance.shared_path.clone(),
        definition: state.memo.names.get(definition_ref),
        answer: sourced,
    });
    if varying.is_empty() && !sourced {
        return false;
    }
    // Whether a value computed from an input is dynamic depends on what the input is given, so
    // that is part of what instances share an answer by.
    let mut given: Vec<Option<bool>> = Vec::new();
    if let (Some(caller), Some((_, node))) = (&caller, instance.parent) {
        for input in &varying {
            let (origin, dynamic) = frame.input_dynamic_in(caller, node as usize, input);
            if let Some((source, handle)) = origin {
                state.note_frame(super::reads::FrameRead::Dynamic {
                    path: caller.shared_path.clone(),
                    node: state.memo.names.get(&source),
                    handle: state.memo.names.get(&handle),
                    answer: dynamic,
                });
            }
            given.push(dynamic);
        }
    }
    let key = format!(
        "{definition_ref}|{varying:?}|{given:?}|{sourced}|{:?}|{:?}",
        instance.constants, instance.bindings
    );
    // What deciding asked is recorded for each instance, as asked of its own path: the content of
    // the nodes it looked at is behind those questions.
    if let Some((known, asked, origin)) = state.memo.instances.get(&key).cloned() {
        if *origin == *instance.shared_path {
            state.note_frame_all(&asked);
        } else {
            let own = super::reads::retarget_log(&asked, &origin, &instance.shared_path);
            state.note_frame_all(&own);
        }
        return known;
    }
    let from = state.frame_reads_now();
    let found = hoists_own(state, definition, instance);
    let asked = state.frame_reads_since(from);
    state
        .memo
        .instances
        .insert(key, (found, asked, instance.shared_path.clone()));
    found
}

/// Whether a definition's own nodes, or those of the groups it nests at
/// `instance`, give a frame value that a per-pixel computation reads.
fn hoists_own<'g>(
    state: &mut ShaderState<'_, 'g>,
    definition: &GraphDocument,
    instance: &Rc<Instance<'g>>,
) -> bool {
    let frame = state.frame;
    let mut outgoing: FxHashMap<&str, Vec<&GraphEdge>> = FxHashMap::default();
    for e in definition.edges() {
        outgoing.entry(e.source.as_str()).or_default().push(e);
    }
    definition.nodes().iter().any(|node| {
        let zone = instance.zones.node_zone.get(&node.id).map(String::as_str);
        if instance.zones.refuses_frame_values(zone) {
            return false;
        }
        if let Some(nested) = node.definition_ref() {
            return match state.sources.child(instance, &node.id) {
                Some(child) => instance_hoists(state, nested, &child),
                None => false,
            };
        }
        if instance.descriptor(node).cpu.is_none() {
            return false;
        }
        let edges = outgoing
            .get(node.id.as_str())
            .map_or(&[][..], Vec::as_slice);
        let mut handles: Vec<&str> = Vec::new();
        for e in edges {
            if !handles.contains(&e.source_handle.as_str()) {
                handles.push(&e.source_handle);
            }
        }
        handles.into_iter().any(|handle| {
            if !reads_per_pixel(definition, instance, edges, handle) {
                return false;
            }
            let path = instance.shared_path.clone();
            let is_frame = frame.analysis.is_frame_value_in(instance, &node.id, handle);
            state.note_frame(super::reads::FrameRead::IsFrame {
                path: path.clone(),
                node: state.memo.names.get(&node.id),
                handle: state.memo.names.get(handle),
                answer: is_frame,
            });
            if !is_frame {
                return false;
            }
            let dynamic = frame
                .compile_in(instance, &node.id, handle)
                .map(|value| value.dynamic);
            state.note_frame(super::reads::FrameRead::Dynamic {
                path,
                node: state.memo.names.get(&node.id),
                handle: state.memo.names.get(handle),
                answer: dynamic,
            });
            dynamic == Some(true)
        })
    })
}

/// Whether what a node's output feeds is computed per pixel: sizes and textures aren't.
fn reads_per_pixel(
    definition: &GraphDocument,
    instance: &Instance<'_>,
    from: &[&GraphEdge],
    handle: &str,
) -> bool {
    from.iter().filter(|e| e.source_handle == handle).any(|e| {
        let Some(target) = definition.node(&e.target) else {
            return false;
        };
        if target.is(RENDER_TEXTURE) {
            return false;
        }
        instance
            .descriptor(target)
            .inputs
            .iter()
            .find(|i| i.id == e.target_handle)
            .is_none_or(|input| !input.frame && !input.types.iter().all(|t| t.is_resource()))
    })
}

/// Generate one group's `struct` + `fn` (recursively for nested groups).
fn emit_group_function(
    state: &mut ShaderState,
    definition_ref: &str,
    site: GroupSite,
    given: &TypeBindings,
    // The outputs the caller reads; all of them when `None`.
    read_outputs: Option<&BTreeSet<&str>>,
    probe: Option<&Probe>,
) -> Option<GroupDecl> {
    let GroupSite {
        path,
        absent_inputs,
        constants,
        workgroup_scope,
    } = site;
    let project = state.graph.project;
    let definition = project.document(definition_ref)?;
    let variables = &definition.type_variables;
    let bindings = complete_bindings(variables, given);

    // One function per combination of absent fallback inputs, enum values,
    // variables' types and outputs read, so each only contains what it uses.
    let absent_indices: Vec<usize> = definition
        .inputs
        .iter()
        .enumerate()
        .filter(|(_, h)| absent_inputs.contains(&h.id))
        .map(|(i, _)| i)
        .collect();
    let enum_values: Vec<String> = definition
        .inputs
        .iter()
        .enumerate()
        .filter_map(|(i, h)| constants.get(&h.id).map(|v| format!("{i}_{v}")))
        .chain(constants.iter().filter_map(|(key, value)| {
            varying_handle(key).map(|handle| format!("{handle}_varies_{value}"))
        }))
        .collect();
    let type_suffix: String = variables
        .iter()
        .map(|v| {
            bindings
                .get(&v.id)
                .copied()
                .unwrap_or(WgslType::F32)
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("_");
    let unread_indices: Vec<usize> = definition
        .outputs
        .iter()
        .enumerate()
        .filter(|(_, h)| read_outputs.is_some_and(|r| !r.contains(h.id.as_str())))
        .map(|(i, _)| i)
        .collect();
    let join = |list: &[usize]| {
        list.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("|")
    };
    let textures = texture_fingerprint(state, definition_ref, path);
    let hoists = probe.is_none() && hoists_in(state, definition_ref, path);
    let instanced = state.sharing_groups.contains(definition_ref);
    let key = format!(
        "{definition_ref}|{}|e|{}|t|{type_suffix}|u|{}|x|{textures}|h|{}|v|{}|w|{}",
        join(&absent_indices),
        enum_values.join("|"),
        join(&unread_indices),
        if hoists {
            path.join("/")
        } else {
            String::new()
        },
        probe.map_or_else(String::new, Probe::key),
        if instanced { workgroup_scope } else { "" }
    );
    if let Some(&existing) = state.group_keys.get(&key) {
        return Some(state.group_decls[existing].clone());
    }

    let ident = sanitize_ident(definition_ref);
    let read_handles: BTreeSet<String> = definition
        .outputs
        .iter()
        .enumerate()
        .filter(|(i, _)| !unread_indices.contains(i))
        .map(|(_, h)| h.id.clone())
        .collect();
    let group_uniforms = state.uniform_body(definition_ref);
    let scope = BodyScope {
        path,
        absent_inputs,
        constants,
        workgroup_scope,
        hoists,
    };
    let outer_copies = std::mem::take(&mut state.copies);
    for input in &definition.inputs {
        state
            .copies
            .insert(sanitize_ident(&input.id), Copied::Param(input.id.clone()));
    }
    let body = emit_document_body(
        state,
        definition,
        GROUP_OUTPUT,
        &scope,
        group_uniforms,
        Some(&read_handles),
        probe,
    );
    let Some(mut body) = body else {
        state.copies = outer_copies;
        return None;
    };

    // Struct fields follow the handle types; whatever feeds them is converted
    // on the way in, exactly like any other typed input.
    let output_types = |node: Option<&GraphNode>| {
        node.map(|n| {
            state
                .graph
                .resolver
                .resolve(project, n, &bindings)
                .input_types
                .clone()
        })
        .unwrap_or_default()
    };
    // Textures are no WGSL values: they're read where they're used, never passed.
    let outputs: Vec<(&GroupHandleDef, WgslType)> = definition
        .outputs
        .iter()
        .map(|h| {
            let ty = bound_type(&h.ty, variables, &bindings)
                .or_else(|| {
                    output_types(definition.output_node_of(&h.id))
                        .get(&h.id)
                        .copied()
                })
                .unwrap_or(WgslType::F32);
            (h, ty)
        })
        .filter(|(_, ty)| !ty.is_resource())
        .collect();
    let inputs: Vec<(&GroupHandleDef, WgslType)> = definition
        .inputs
        .iter()
        .map(|h| {
            (
                h,
                bound_type(&h.ty, variables, &bindings).unwrap_or(WgslType::F32),
            )
        })
        .filter(|(_, ty)| !ty.is_resource())
        .collect();
    // An input the body doesn't read is no parameter: callers don't compute it.
    let read_inputs = group_inputs_read(definition, &body.edges, probe);
    let inputs: Vec<(&GroupHandleDef, WgslType)> = inputs
        .into_iter()
        .filter(|(h, _)| read_inputs.contains(h.id.as_str()))
        .collect();
    // Outputs the caller doesn't read keep their struct field, zeroed.
    let mut field_values = Vec::new();
    for (handle, ty) in &outputs {
        let node = definition.output_node_of(&handle.id);
        field_values.push(match node {
            Some(node) if read_handles.contains(&handle.id) => {
                body.input_expr(state, node, &handle.id, *ty, None)
            }
            _ => ty.zero(),
        });
    }
    field_values.extend(body.probe_fields(state));
    let field_names: Vec<String> = outputs
        .iter()
        .map(|(h, _)| sanitize_ident(&h.id))
        .chain(
            probe
                .map(|p| (0..p.types().len()).map(Probe::field).collect::<Vec<_>>())
                .unwrap_or_default(),
        )
        .collect();
    let copied_fields: BTreeMap<String, Copied> = field_names
        .into_iter()
        .zip(&field_values)
        .filter_map(|(name, value)| Some((name, state.copies.get(value)?.clone())))
        .collect();
    state.copies = outer_copies;
    let param_names: Vec<String> = inputs.iter().map(|(h, _)| sanitize_ident(&h.id)).collect();
    let param_refs: Vec<&str> = param_names.iter().map(String::as_str).collect();
    simplify_body(
        &mut body.lines,
        &mut body.line_map,
        &mut field_values,
        &param_refs,
        &|name| state.pure_groups.contains(name),
    );
    // An input the emitted code never names isn't read: its link feeds a value
    // the frame computes, say. Its parameter and the caller's argument go. A
    // name found inside a longer one only keeps the parameter.
    let inputs: Vec<(&GroupHandleDef, WgslType)> = inputs
        .into_iter()
        .filter(|(h, _)| {
            let name = sanitize_ident(&h.id);
            body.lines
                .iter()
                .chain(&field_values)
                .any(|text| text.contains(name.as_str()))
        })
        .collect();
    let mut struct_fields: Vec<String> = outputs
        .iter()
        .map(|(h, ty)| format!("  {}: {},", sanitize_ident(&h.id), ty.wgsl_name()))
        .collect();
    if let Some(probe) = probe {
        struct_fields.extend(
            probe
                .types()
                .iter()
                .enumerate()
                .map(|(k, t)| format!("  {}: {},", Probe::field(k), t.wgsl_name())),
        );
    }
    let params: Vec<String> = inputs
        .iter()
        .map(|(h, ty)| format!("{}: {}", sanitize_ident(&h.id), ty.wgsl_name()))
        .collect();
    // The specialisations of a definition with the same types share one output struct.
    let struct_key = format!(
        "{definition_ref}|{type_suffix}|{}",
        if probe.is_some() { "v" } else { "" }
    );
    let first_of_definition = !state.group_structs.contains_key(&struct_key);
    if first_of_definition {
        let slot = state.group_names.len();
        state.group_names.push(GroupName {
            base: format!("GroupOutputs_{ident}"),
            family: format!("struct {definition_ref}"),
        });
        state.group_structs.insert(struct_key.clone(), slot);
    }
    let struct_name = group_placeholder(state.group_structs[&struct_key]);
    let fn_slot = state.group_names.len();
    state.group_names.push(GroupName {
        base: format!("group_{ident}"),
        family: format!("function {definition_ref}"),
    });
    let fn_name = group_placeholder(fn_slot);
    let mut decl: Vec<String> = Vec::new();
    if first_of_definition {
        decl.push(format!(
            "struct {struct_name} {{\n{}\n}}",
            struct_fields.join("\n")
        ));
        decl.push(String::new());
    }
    decl.push(format!(
        "fn {fn_name}({}) -> {struct_name} {{",
        params.join(", ")
    ));
    decl.extend(body.lines.iter().cloned());
    decl.push(format!(
        "  return {struct_name}({});",
        field_values.join(", ")
    ));
    decl.push("}".to_owned());
    let entry = GroupDecl {
        decl: decl.join("\n"),
        fn_name,
        param_types: inputs.iter().map(|(h, t)| (h.id.clone(), *t)).collect(),
        copies: copied_fields,
    };
    if writes(&entry.decl, &|name| state.writing_groups.contains(name)) {
        state.writing_groups.insert(entry.fn_name.clone());
    } else {
        state.pure_groups.insert(entry.fn_name.clone());
    }
    state.group_keys.insert(key, state.group_decls.len());
    state.group_decls.push(entry.clone());
    Some(entry)
}

/// Which group declarations the code reaches from `roots`: through a function's
/// name, or the struct its text names. A struct is declared with the first
/// function of its definition, so that declaration is reached with the struct.
fn reached_groups(decls: &[GroupDecl], roots: Vec<&str>) -> Vec<bool> {
    let mut owner: FxHashMap<&str, usize> = FxHashMap::default();
    for (i, group) in decls.iter().enumerate() {
        owner.insert(group.fn_name.as_str(), i);
        if group.decl.starts_with("struct ")
            && let Some(name) = placeholders(&group.decl).first()
        {
            owner.insert(name, i);
        }
    }
    let mut reached = vec![false; decls.len()];
    let mut queue: Vec<&str> = roots.into_iter().flat_map(placeholders).collect();
    while let Some(name) = queue.pop() {
        let Some(&i) = owner.get(name) else {
            continue;
        };
        if !reached[i] {
            reached[i] = true;
            queue.extend(placeholders(&decls[i].decl));
        }
    }
    reached
}

/// Emit the WGSL fragment shader source drawing `target`: a colour for a
/// socket, or, for the texels of a simulation's items or a Render Texture's,
/// a `RuntimeTargets` struct of them (`ShaderSource::targets` their types).
/// The fragment output by default. The shaders of one graph state share its
/// `sources`; `target_size` is the size of what they draw into. With a
/// `frame` compiler, the root document's frame values are hoisted out of the
/// pixel computation, read from a block the runtime writes (`FrameValueUse`)
/// from the values of the compiler's program; without it, computed per pixel.
pub fn generate_shader_with<'g>(
    graph: CodegenGraph<'g>,
    options: &ShaderOptions,
    sources: &TextureSources<'g>,
    target: Option<&ShaderTarget>,
    target_size: &TextureSize,
    frame: &FrameCompiler<'g>,
    memo: &mut PlanMemo<'g>,
) -> Result<ShaderSource, CodegenError> {
    let mut state = ShaderState {
        graph,
        copies: FxHashMap::default(),
        frame,
        frame_values: FxIndexMap::default(),
        helpers: HelperRegistry::default(),
        sources,
        target_size: target_size.clone(),
        textures: Vec::new(),
        buffers: Vec::new(),
        samplers: Vec::new(),
        simulation: None,
        uniform_inputs: FxIndexMap::default(),
        deps: DepsCache::default(),
        group_decls: Vec::new(),
        pure_groups: FxHashSet::default(),
        writing_groups: FxHashSet::default(),
        group_keys: FxHashMap::default(),
        group_structs: FxHashMap::default(),
        group_names: Vec::new(),
        memo,
        uniform_scopes: options.uniform_scopes.iter().cloned().collect(),
        interface_only: options.interface_only,
        folding: !options.no_folding,
        group_outputs: RefCell::default(),
        hoisting: !options.no_hoisting,
        uniforms: FxIndexMap::default(),
        error: None,
        reads: RefCell::default(),
        frame_log: RefCell::default(),
        root_read: None,
        custom_nodes: Vec::new(),
        dev_nodes: Vec::new(),
        unroll_refused: Vec::new(),
        custom_refused: Vec::new(),
        module_owners: BTreeMap::new(),
        workgroup: match target {
            Some(ShaderTarget::ComputeZone(zone)) => Some(zone.workgroup_size),
            _ => None,
        },
        domain: match target {
            Some(ShaderTarget::ComputeZone(zone)) => match zone.domain {
                DispatchDomain::Item(index) => Some(index),
                DispatchDomain::Size(_) => None,
            },
            _ => Some(0),
        },
        workgroup_arrays: Vec::new(),
        sharing_groups: match target {
            Some(ShaderTarget::ComputeZone(_)) => zone_options(graph.project).sharing.clone(),
            _ => FxHashSet::default(),
        },
    };
    let probe = match target {
        Some(target) => Some(Probe::of(target).ok_or_else(|| {
            CodegenError::Unsupported("a compute target has no fragment to generate".to_owned())
        })?),
        None => None,
    };
    let root = graph.project.root();
    let root_uniforms = state.uniform_body(ROOT_ID);
    let no_inputs = BTreeSet::new();
    // Enum and compiled inputs of the root are compiled in, as a group's are.
    let root_constants: BTreeMap<String, i64> = root
        .inputs
        .iter()
        .filter(|h| h.variants.is_some() || h.compiled == Some(true))
        .map(|h| {
            let value = root.defaults.get(&h.id).map_or(0, InputValue::as_i64);
            (h.id.clone(), value)
        })
        .collect();
    let root_scope = BodyScope {
        path: &[],
        absent_inputs: &no_inputs,
        constants: &root_constants,
        workgroup_scope: "",
        hoists: false,
    };
    let mut body = emit_document_body(
        &mut state,
        root,
        if target.is_some() { "" } else { FRAG_OUTPUT },
        &root_scope,
        root_uniforms,
        None,
        probe.as_ref(),
    )
    .ok_or_else(|| CodegenError::Unsupported("the root document has no instance".to_owned()))?;
    if let Some(error) = state.error.take() {
        return Err(error);
    }
    let output = root.nodes().iter().find(|n| n.is(FRAG_OUTPUT));
    let targets = probe
        .as_ref()
        .filter(|p| !matches!(p.kind, ProbeKind::Socket { .. }))
        .map(Probe::types);
    let fields = probe.as_ref().map(|_| body.probe_fields(&mut state));
    let copies_texture = targets.as_deref() == Some(&[WgslType::Vec4f][..])
        && fields.as_deref().is_some_and(
            |f| matches!(f, [only] if matches!(state.copies.get(only), Some(Copied::Texture(_)))),
        )
        && state.textures.len() == 1
        && state.buffers.is_empty()
        && state.simulation.is_none();
    let result = if targets.is_some() {
        Some(format!(
            "{}({})",
            super::program::TARGETS_STRUCT,
            fields.unwrap_or_default().join(", ")
        ))
    } else if let Some(fields) = fields {
        fields.into_iter().next()
    } else {
        output
            .filter(|n| body.line_map.contains_key(&n.id))
            .map(|n| var_name(&n.id))
    };
    let mut tails = [result.clone().unwrap_or_default()];
    simplify_body(
        &mut body.lines,
        &mut body.line_map,
        &mut tails,
        &["uv"],
        &|name| state.pure_groups.contains(name),
    );
    let [tail] = tails;
    let result = result.map(|_| tail);

    let mut preamble: Vec<String> = Vec::new();
    for array in &state.workgroup_arrays {
        preamble.push(format!(
            "var<workgroup> {}: array<{}, {}>;",
            array.name,
            array.element.wgsl_name(),
            array.length
        ));
    }
    if !state.workgroup_arrays.is_empty() {
        preamble.push(String::new());
    }
    // Every group's struct + fn, emitted once each, before frag() itself. One that the
    // simplified code no longer reaches is left out.
    let roots: Vec<&str> = body
        .lines
        .iter()
        .map(String::as_str)
        .chain(result.as_deref())
        .collect();
    let reached = reached_groups(&state.group_decls, roots);
    for (group, _) in state.group_decls.iter().zip(&reached).filter(|(_, r)| **r) {
        preamble.push(group.decl.clone());
        preamble.push(String::new());
    }
    // A helper only the dropped code called is left out too.
    let mut code: String = reached
        .iter()
        .zip(&state.group_decls)
        .filter(|(r, _)| **r)
        .map(|(_, g)| g.decl.as_str())
        .chain(body.lines.iter().map(String::as_str))
        .chain(result.as_deref())
        .collect::<Vec<_>>()
        .join("\n");
    let mut pending = state.helpers.emit();
    let mut helpers: Vec<String> = Vec::new();
    loop {
        let before = pending.len();
        // A helper's text can declare several functions; any one called keeps all of them.
        // Text declaring no function (module-scope declarations) is always kept.
        let (called, rest): (Vec<String>, Vec<String>) = pending.into_iter().partition(|h| {
            let mut functions = h
                .lines()
                .filter_map(|l| l.strip_prefix("fn ")?.split('(').next())
                .peekable();
            functions.peek().is_none() || functions.any(|name| code.contains(&format!("{name}(")))
        });
        for h in &called {
            code.push('\n');
            code.push_str(h);
        }
        helpers.extend(called);
        pending = rest;
        if pending.len() == before {
            break;
        }
    }
    if !helpers.is_empty() {
        preamble.push("// ---------- Common libraries ----------".to_owned());
        preamble.push(String::new());
        for f in helpers {
            preamble.push(f);
            preamble.push(String::new());
        }
    }
    preamble.push("// ---------- User code ----------".to_owned());
    preamble.push(String::new());
    let returns = if targets.is_some() {
        super::program::TARGETS_STRUCT
    } else {
        "vec4f"
    };
    preamble.push(format!("fn frag(uv: vec2f) -> {returns} {{"));
    // Offset the line map so line numbers correspond to the final shader string.
    let offset: usize = preamble.iter().map(|l| l.matches('\n').count() + 1).sum();
    // The line each body line starts at, by index, so a range's lines are found in constant time.
    let mut body_starts = Vec::with_capacity(body.lines.len() + 1);
    let mut body_end = 0;
    body_starts.push(body_end);
    for line in &body.lines {
        body_end += line.matches('\n').count() + 1;
        body_starts.push(body_end);
    }
    let line_at = |index: usize| body_starts.get(index).copied().unwrap_or(body_end);
    let line_map = body
        .line_map
        .iter()
        .map(|(id, r)| {
            let (start, end) = (line_at(r.start), line_at(r.end));
            (id.clone(), offset + start..offset + end)
        })
        .collect();
    let mut lines = preamble;
    lines.extend(body.lines);
    lines.push(match result {
        Some(value) => format!("  return {value};"),
        None => format!("  return {};", WgslType::Vec4f.zero()),
    });
    lines.push("}".to_owned());
    // Names carry no newline, so the line offsets above hold after the replacement.
    let names = resolve_group_names(&state.group_names);
    let fragment = replace_group_names(&lines.join("\n"), &names);
    let mut reads = std::mem::take(&mut *state.reads.borrow_mut());
    reads.frame = super::reads::flatten_log(&state.frame_log.borrow());
    if let Some((seed_type, ids, hoisted, group_reads)) = state.root_read.take()
        && let Some(instance) = sources.instance(&[])
    {
        let removed = super::reads::Removed::new(
            state.uniform_inputs.values().map(|u| (&*u.node, &*u.input)),
        );
        let env = super::reads::StampEnv {
            project: graph.project,
            defs: &state.memo.defs,
            sources,
            frame: state.frame,
            removed: &removed,
            names: &state.memo.names,
        };
        reads.root = Some(super::reads::RootRead::of(
            &env,
            &instance,
            &seed_type,
            &ids,
            &hoisted,
            &group_reads,
        ));
    }
    Ok(ShaderSource {
        fragment,
        uniforms: state.uniforms.into_iter().collect(),
        line_map,
        textures: state.textures,
        buffers: state.buffers,
        samplers: state.samplers,
        targets,
        simulation: state.simulation,
        frame_values: state.frame_values.into_values().collect(),
        copies_texture,
        uniform_inputs: state.uniform_inputs.into_iter().collect(),
        reads,
        custom_nodes: state.custom_nodes,
        dev_nodes: state.dev_nodes,
        unroll_refused: state.unroll_refused,
        custom_refused: state.custom_refused,
        workgroup_memory: state
            .workgroup_arrays
            .iter()
            .map(|a| a.length * workgroup_stride(a.element))
            .sum(),
    })
}
