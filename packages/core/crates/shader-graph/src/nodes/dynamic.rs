//! Node types whose sockets depend on the node or its document: Match,
//! Index Switch, Custom WGSL, group nodes and their boundaries.

use rustc_hash::FxHashSet;
use std::collections::BTreeSet;
use std::sync::Arc;

use crate::enums::{
    CASES_FAMILY, MATCH, MATCH_SELECTOR, WIDTH_SWITCH, WIDTH_SWITCH_VALUE, case_handle, case_value,
    widths,
};
use crate::graph::{
    GROUP_INPUT, GROUP_OUTPUT, GraphDocument, GraphEdge, GraphNode, GraphProject, MAX_CASES,
    NODE_GROUP, REROUTE,
};
use crate::types::{
    EnumVariant, GroupHandleDef, HandleType, InputControl, InputValue, NodeCategory, NodeData,
    NodeDescriptor, NodeInputDef, NodeOutputDef, NodeWidget, SOCKET_TYPES, TypeFamily,
    TypeVariable, WgslType, bound_type, enum_value,
};
use crate::zones::{ZoneKind, paired_input, paired_output_id, zone_kind_of};

pub const INDEX_SWITCH: &str = "index-switch";
pub const INDEX_SWITCH_INDEX: &str = "index";
pub const DEFAULT_CASES: u32 = 2;

fn result_output() -> Vec<NodeOutputDef> {
    vec![NodeOutputDef::new("result", "result", WgslType::F32)]
}

/// The variant values of a Match or Index Switch's case inputs, in order. CPU
/// evaluators read them here rather than from the descriptor they were built
/// with, as a frame program read back from JSON gets the registry's.
fn cases_of(inputs: &[NodeInputDef]) -> Vec<i64> {
    inputs.iter().filter_map(|i| case_value(&i.id)).collect()
}

/// The variant values of a Match or Index Switch's case inputs, in order.
pub fn case_values(inputs: &[NodeInputDef]) -> Vec<i64> {
    cases_of(inputs)
}

/// The case a Match's selector picks, of the variant values `cases`: as the
/// enum reads a stored value, an unknown one picks the first case.
pub fn match_case(cases: &[i64], selected: f64) -> i64 {
    let value = InputValue::from(selected).as_i64();
    cases
        .iter()
        .find(|v| **v == value)
        .or_else(|| cases.first())
        .copied()
        .unwrap_or(0)
}

/// The case an Index Switch of `count` cases picks for `index`: the nearest
/// when it's out of range.
pub fn index_switch_case(count: usize, index: f64) -> i64 {
    let count = count.max(1);
    index.max(0.0).min((count - 1) as f64) as i64
}

/// A count of cases a node can have, the nearest to `count`.
pub fn clamp_cases(count: i64) -> u32 {
    count.clamp(1, i64::from(MAX_CASES)) as u32
}

/// Pick a value by an enum's variant, one input per variant: the cases follow
/// the enum linked to it, so none can be missing or left over (as Rust's
/// `match`). When the enum's value is known while compiling, only the picked
/// case is computed.
pub fn build_match_descriptor(variants: &[EnumVariant]) -> NodeDescriptor {
    let cases: Vec<(String, i64)> = variants
        .iter()
        .map(|v| (case_handle(v.value), v.value))
        .collect();
    let mut inputs = vec![NodeInputDef::new(MATCH_SELECTOR, "enum", &[WgslType::U32])];
    inputs.extend(variants.iter().map(|v| {
        NodeInputDef::new(case_handle(v.value), v.label.clone(), &SOCKET_TYPES).family(CASES_FAMILY)
    }));
    let mut d = NodeDescriptor::new(MATCH, "Match", NodeCategory::Logic)
        .aliases(&[
            "Menu Switch",
            "Switch Case",
            "Case",
            "Enum Switch",
            "Index Switch",
        ])
        .inputs(inputs)
        .outputs(result_output())
        .cpu(|ctx| {
            let selected = ctx.input(MATCH_SELECTOR).first().copied().unwrap_or(0.0);
            let value = match_case(&cases_of(ctx.resolved_inputs), selected);
            super::cpu::result(ctx.input(&case_handle(value)))
        })
        .wgsl(move |ctx| {
            let Some(((first, _), rest)) = cases.split_first() else {
                let zero = crate::types::convert_var("0.0", WgslType::F32, ctx.output_type);
                return vec![format!("let {} = {zero};", ctx.var_name)];
            };
            if let Some(value) = ctx.constant(MATCH_SELECTOR) {
                let picked = cases
                    .iter()
                    .find(|(_, v)| *v == value)
                    .map_or(first, |(id, _)| id);
                let e = ctx.promote_input(picked);
                return vec![format!("let {} = {e};", ctx.var_name)];
            }
            let selector = ctx.promote_input(MATCH_SELECTOR);
            // Unknown values get the first case.
            let mut chosen = ctx.promote_input(first);
            for (id, value) in rest {
                let case = ctx.promote_input(id);
                chosen = format!("select({chosen}, {case}, {selector} == {value}u)");
            }
            vec![format!("let {} = {chosen};", ctx.var_name)]
        });
    d.primary_input = variants.first().map(|v| case_handle(v.value));
    // Without cases nothing infers its type: it's picked, under the key the
    // cases' type is forced with once an enum is linked.
    if variants.is_empty() {
        d.type_family = Some(TypeFamily {
            key: CASES_FAMILY.to_owned(),
            types: WgslType::ALL.to_vec(),
        });
    }
    d
}

/// Pick a case by how many components a value's type has, known while
/// compiling: only that case is computed, and the result has its type, so
/// cases may differ in type.
pub fn width_switch_node() -> NodeDescriptor {
    let mut inputs = vec![NodeInputDef::new(
        WIDTH_SWITCH_VALUE,
        "value",
        &WgslType::ALL,
    )];
    inputs.extend(widths().iter().map(|w| {
        NodeInputDef::new(case_handle(w.value), w.label.clone(), &WgslType::ALL)
            .family(case_handle(w.value))
    }));
    NodeDescriptor::new(WIDTH_SWITCH, "Width Switch", NodeCategory::Logic)
        .aliases(&[
            "Type Switch",
            "Dimension Switch",
            "Switch by Width",
            "Component Count Switch",
        ])
        .inputs(inputs)
        .outputs(result_output())
        .output_type(|ty, types| {
            types
                .get(&case_handle(ty.components() as i64))
                .copied()
                .unwrap_or(WgslType::F32)
        })
        .cpu(|ctx| {
            let case = case_handle(ctx.input_type(WIDTH_SWITCH_VALUE).components() as i64);
            super::cpu::result(ctx.input(&case))
        })
        .wgsl(|ctx| {
            let case = case_handle(ctx.input_type(WIDTH_SWITCH_VALUE).components() as i64);
            let e = ctx.promote_input(&case);
            vec![format!("let {} = {e};", ctx.var_name)]
        })
}

pub fn index_switch_cases(data: &NodeData) -> u32 {
    clamp_cases(i64::from(data.cases.unwrap_or(DEFAULT_CASES)))
}

/// Pick one of its cases by a runtime index. An index out of range takes the
/// nearest case.
pub fn build_index_switch_descriptor(data: &NodeData) -> NodeDescriptor {
    let count = index_switch_cases(data);
    let cases: Vec<String> = (0..count).map(|i| case_handle(i64::from(i))).collect();
    let mut inputs = vec![NodeInputDef::new(
        INDEX_SWITCH_INDEX,
        "index",
        &[WgslType::I32],
    )];
    inputs.extend(cases.iter().enumerate().map(|(i, id)| {
        NodeInputDef::new(id.clone(), i.to_string(), &SOCKET_TYPES).family(CASES_FAMILY)
    }));
    let defaults = NodeData {
        cases: Some(DEFAULT_CASES),
        ..Default::default()
    };
    let mut d = NodeDescriptor::new(INDEX_SWITCH, "Index Switch", NodeCategory::Logic)
        .aliases(&["Table", "Lookup Table", "Array", "Select by Index", "Pick"])
        .inputs(inputs)
        .outputs(result_output())
        .defaults(defaults)
        .cpu(|ctx| {
            let index = ctx
                .input(INDEX_SWITCH_INDEX)
                .first()
                .copied()
                .unwrap_or(0.0);
            let picked = index_switch_case(cases_of(ctx.resolved_inputs).len(), index);
            super::cpu::result(ctx.input(&case_handle(picked)))
        })
        .wgsl(move |ctx| {
            let index = ctx.promote_input(INDEX_SWITCH_INDEX);
            if count == 1 {
                let e = ctx.promote_input(&cases[0]);
                return vec![format!("let {} = {e};", ctx.var_name)];
            }
            // A `var`: every WGSL compiler indexes those at runtime, not all do `let` arrays.
            let table = format!("{}_cases", ctx.var_name);
            let ty = ctx.output_type.wgsl_name();
            let values: Vec<String> = cases.iter().map(|id| ctx.promote_input(id)).collect();
            vec![
                format!("var {table} = array<{ty}, {count}>({});", values.join(", ")),
                format!(
                    "let {} = {table}[clamp({index}, 0, {})];",
                    ctx.var_name,
                    count - 1
                ),
            ]
        });
    d.primary_input = Some(case_handle(0));
    d.widget = Some(NodeWidget::Cases);
    d
}

// ── Groups ───────────────────────────────────────────────────────────────────

/// The types a socket accepts and the family it's in: a variable's sockets
/// share one, an inferred output has its own.
fn socket_types(
    handle: &GroupHandleDef,
    variables: &[TypeVariable],
) -> (Vec<WgslType>, Option<String>) {
    match &handle.ty {
        HandleType::Fixed(t) => (vec![*t], None),
        HandleType::Inferred { .. } => (
            SOCKET_TYPES.to_vec(),
            Some(format!("inferred:{}", handle.id)),
        ),
        HandleType::Variable { variable } => {
            let types = variables
                .iter()
                .find(|v| &v.id == variable)
                .map_or_else(|| vec![WgslType::F32], |v| v.types.clone());
            (types, Some(variable.clone()))
        }
    }
}

fn default_type(handle: &GroupHandleDef, variables: &[TypeVariable]) -> WgslType {
    bound_type(&handle.ty, variables, &Default::default()).unwrap_or(WgslType::F32)
}

pub fn build_group_input_descriptor(
    handles: &[GroupHandleDef],
    variables: &[TypeVariable],
) -> NodeDescriptor {
    NodeDescriptor::new("group-input", "Group Input", NodeCategory::Input)
        .hidden()
        .static_outputs()
        .outputs(
            handles
                .iter()
                .map(|h| {
                    NodeOutputDef::new(h.id.clone(), h.label.clone(), default_type(h, variables))
                })
                .collect(),
        )
}

pub fn build_group_output_descriptor(
    handles: &[GroupHandleDef],
    variables: &[TypeVariable],
) -> NodeDescriptor {
    NodeDescriptor::new("group-output", "Group Output", NodeCategory::Misc)
        .hidden()
        .inputs(
            handles
                .iter()
                .map(|h| {
                    let (types, family) = socket_types(h, variables);
                    let mut input = NodeInputDef::new(h.id.clone(), h.label.clone(), &types);
                    input.family = family;
                    input
                })
                .collect(),
        )
}

/// The input a group input handle gives group nodes.
pub fn group_input_def(handle: &GroupHandleDef, variables: &[TypeVariable]) -> NodeInputDef {
    let compiled = handle.compiled == Some(true);
    let control = if let Some(variants) = &handle.variants {
        Some(if handle.ty == HandleType::Fixed(WgslType::Bool) {
            InputControl::Toggle { compiled: true }
        } else {
            InputControl::Enum {
                variants: variants.clone(),
            }
        })
    } else if handle.display == Some(crate::types::ColorDisplay::Swatch) {
        Some(InputControl::Color)
    } else if handle.display == Some(crate::types::ColorDisplay::Wheel) {
        Some(InputControl::Wheel)
    } else if handle.min.is_some() || handle.max.is_some() {
        Some(InputControl::Number {
            min: handle.min,
            max: handle.max,
            soft_min: None,
            soft_max: None,
            compiled,
        })
    } else if compiled {
        Some(InputControl::Number {
            min: None,
            max: None,
            soft_min: None,
            soft_max: None,
            compiled: true,
        })
    } else {
        None
    };
    let (types, family) = socket_types(handle, variables);
    let mut input = NodeInputDef::new(handle.id.clone(), handle.label.clone(), &types);
    input.family = family;
    input.control = control;
    input
}

/// Group-input handles of a definition whose value goes straight (through
/// reroutes at most) into a Fallback node, or into a fallback input of a
/// nested group: unlinked on a group node, they fall back to the group's own
/// default instead of showing an editor.
pub fn fallback_handle_ids(
    definition: &GraphDocument,
    project: &GraphProject,
    visiting: &mut Vec<*const GraphDocument>,
) -> BTreeSet<String> {
    visiting.push(definition);
    let input_nodes: BTreeSet<&str> = definition
        .nodes()
        .iter()
        .filter(|n| n.is(GROUP_INPUT))
        .map(|n| n.id.as_str())
        .collect();
    fn is_fallback(
        definition: &GraphDocument,
        project: &GraphProject,
        visiting: &mut Vec<*const GraphDocument>,
        target: &str,
        handle: &str,
        depth: usize,
    ) -> bool {
        let Some(node) = definition.node(target) else {
            return false;
        };
        if node.is(super::FALLBACK) {
            return handle == super::FALLBACK_VALUE;
        }
        if node.is(super::SAMPLE_TEXTURE) {
            return handle == super::SAMPLE_TEXTURE_UV;
        }
        if node.is(REROUTE) && depth < 64 {
            return definition.edges_from(target).any(|e| {
                is_fallback(
                    definition,
                    project,
                    visiting,
                    &e.target,
                    &e.target_handle,
                    depth + 1,
                )
            });
        }
        let Some((reference, inner)) = node
            .definition_ref()
            .and_then(|r| project.document(r).map(|d| (r, d)))
        else {
            return false;
        };
        if let Some(known) = project.cached_fallbacks(reference) {
            return known.contains(handle);
        }
        if visiting.contains(&std::ptr::from_ref(inner)) {
            return false;
        }
        let nested = fallback_handle_ids(inner, project, visiting);
        let found = nested.contains(handle);
        project.remember_fallbacks(reference, Arc::new(nested));
        found
    }
    let mut result = BTreeSet::new();
    for e in definition.edges() {
        if input_nodes.contains(e.source.as_str())
            && is_fallback(
                definition,
                project,
                visiting,
                &e.target,
                &e.target_handle,
                0,
            )
        {
            result.insert(e.source_handle.clone());
        }
    }
    visiting.pop();
    result
}

/// Group-input handles of a definition whose value reaches, inside, an input
/// that needs a frame value (`NodeInputDef::frame`): through reroutes, nodes
/// computed on the CPU, repeat zones and nested groups. Reaching is
/// structural, so a handle only a Match that doesn't pick it reads is still
/// one. Nested definitions are followed by recursion bounded by the nesting
/// depth; within a definition the walk is explicit.
pub fn frame_handle_ids(
    definition: &GraphDocument,
    project: &GraphProject,
    visiting: &mut Vec<*const GraphDocument>,
) -> BTreeSet<String> {
    let here = std::ptr::from_ref(definition);
    if visiting.contains(&here) {
        return BTreeSet::new();
    }
    visiting.push(here);
    let mut reach = FrameReach {
        definition,
        project,
        visiting,
        texture_handles: definition
            .inputs
            .iter()
            .filter(|h| h.ty.fixed().is_some_and(WgslType::is_texture))
            .map(|h| h.id.clone())
            .collect(),
        ids: BTreeSet::new(),
        seen: FxHashSet::default(),
        pending: Vec::new(),
    };
    for node in definition.nodes() {
        if node.is(GROUP_INPUT) || node.is(GROUP_OUTPUT) || node.is(REROUTE) {
            continue;
        }
        if node.is(NODE_GROUP) {
            let Some(inner) = reach.nested(node) else {
                continue;
            };
            if reach.visiting.contains(&std::ptr::from_ref(inner)) {
                continue;
            }
            let reference = node.definition_ref().unwrap_or_default();
            let handles = match project.cached_frame_handles(reference) {
                Some(known) => known,
                None => {
                    let found = Arc::new(frame_handle_ids(inner, project, reach.visiting));
                    project.remember_frame_handles(reference, found.clone());
                    found
                }
            };
            reach.feed(&node.id, |target| handles.contains(target));
            continue;
        }
        let descriptor = super::resolve_descriptor(node, project);
        let frame: FxHashSet<String> = descriptor
            .inputs
            .iter()
            .filter(|i| i.frame)
            .map(|i| i.id.clone())
            .collect();
        if !frame.is_empty() {
            reach.feed(&node.id, |target| frame.contains(target));
        }
    }
    reach.run();
    let ids = reach.ids;
    visiting.pop();
    ids
}

struct FrameReach<'a, 'v> {
    definition: &'a GraphDocument,
    project: &'a GraphProject,
    visiting: &'v mut Vec<*const GraphDocument>,
    texture_handles: FxHashSet<String>,
    ids: BTreeSet<String>,
    seen: FxHashSet<(String, String)>,
    /// Output handles (node id, handle) whose reach is yet to be followed.
    pending: Vec<(String, String)>,
}

impl<'a> FrameReach<'a, '_> {
    fn nested(&self, node: &GraphNode) -> Option<&'a GraphDocument> {
        self.project.document(node.definition_ref()?)
    }

    /// Queues the outputs feeding `node`'s inputs that `accepts`.
    fn feed(&mut self, node: &str, accepts: impl Fn(&str) -> bool) {
        for edge in self.definition.edges_into(node) {
            if accepts(&edge.target_handle) {
                self.pending
                    .push((edge.source.clone(), edge.source_handle.clone()));
            }
        }
    }

    fn run(&mut self) {
        while let Some((node_id, handle)) = self.pending.pop() {
            if !self.seen.insert((node_id.clone(), handle.clone())) {
                continue;
            }
            self.reach_output(&node_id, &handle);
        }
    }

    /// Marks what gives output `handle` of `node_id` as reaching a frame input.
    fn reach_output(&mut self, node_id: &str, handle: &str) {
        let definition = self.definition;
        let Some(node) = definition.node(node_id) else {
            return;
        };
        if node.is(GROUP_INPUT) {
            if !self.texture_handles.contains(handle) {
                self.ids.insert(handle.to_owned());
            }
            return;
        }
        if node.is(REROUTE) {
            self.feed(node_id, |_| true);
            return;
        }
        if node.is(NODE_GROUP) {
            let Some(inner) = self.nested(node) else {
                return;
            };
            if self.visiting.contains(&std::ptr::from_ref(inner)) {
                return;
            }
            let inputs = reaching_inputs(inner, handle);
            self.feed(node_id, |target| inputs.contains(target));
            return;
        }
        match zone_kind_of(&node.node_type) {
            Some(ZoneKind::Repeat) => {
                let output = paired_output_id(node).unwrap_or(node_id);
                let input = paired_input(&definition.nodes(), output).map(|n| n.id.clone());
                for id in input.iter().map(String::as_str).chain([output]) {
                    self.feed(id, |_| true);
                }
            }
            Some(_) => {}
            None => {
                let descriptor = super::resolve_descriptor(node, self.project);
                if descriptor.cpu.is_none() {
                    return;
                }
                let textures: FxHashSet<String> = descriptor
                    .inputs
                    .iter()
                    .filter(|i| i.types.iter().all(|t| t.is_texture()))
                    .map(|i| i.id.clone())
                    .collect();
                self.feed(node_id, |target| !textures.contains(target));
            }
        }
    }
}

/// The group inputs of `inner` that reach its group output `handle`, whatever the nodes between.
fn reaching_inputs(inner: &GraphDocument, handle: &str) -> FxHashSet<String> {
    let mut found = FxHashSet::default();
    let mut done: FxHashSet<&str> = FxHashSet::default();
    let mut walk: Vec<&str> = Vec::new();
    for node in inner.nodes().iter().filter(|n| n.is(GROUP_OUTPUT)) {
        for edge in inner.edges_into(&node.id) {
            if edge.target_handle == handle {
                visit_source(inner, edge, &mut walk, &mut found);
            }
        }
    }
    while let Some(id) = walk.pop() {
        if !done.insert(id) {
            continue;
        }
        for edge in inner.edges_into(id) {
            visit_source(inner, edge, &mut walk, &mut found);
        }
    }
    found
}

/// Records an edge's source as a group input it reaches, or queues it to walk through.
fn visit_source<'e>(
    inner: &GraphDocument,
    edge: &'e GraphEdge,
    walk: &mut Vec<&'e str>,
    found: &mut FxHashSet<String>,
) {
    if inner.node(&edge.source).is_some_and(|n| n.is(GROUP_INPUT)) {
        found.insert(edge.source_handle.clone());
    } else {
        walk.push(edge.source.as_str());
    }
}

/// `fallback_handle_ids` of the definition `reference`, which every resolution of a group node
/// asks for, so it is worked out once per project state.
fn fallback_handles_of(
    reference: &str,
    definition: &GraphDocument,
    project: &GraphProject,
) -> Arc<BTreeSet<String>> {
    if let Some(known) = project.cached_fallbacks(reference) {
        return known;
    }
    let handles = Arc::new(fallback_handle_ids(definition, project, &mut Vec::new()));
    project.remember_fallbacks(reference, handles.clone());
    handles
}

/// A group definition's frame input handles, worked out once per project state.
fn frame_handles_of(
    reference: &str,
    definition: &GraphDocument,
    project: &GraphProject,
) -> Arc<BTreeSet<String>> {
    if let Some(known) = project.cached_frame_handles(reference) {
        return known;
    }
    let handles = Arc::new(frame_handle_ids(definition, project, &mut Vec::new()));
    project.remember_frame_handles(reference, handles.clone());
    handles
}

pub fn build_group_descriptor(node: &GraphNode, project: &GraphProject) -> NodeDescriptor {
    let definition_ref = node.definition_ref();
    let Some((reference, definition)) =
        definition_ref.and_then(|r| project.document(r).map(|d| (r, d)))
    else {
        return NodeDescriptor::new("node-group", "Missing group", NodeCategory::Misc)
            .static_outputs();
    };
    let fallbacks = fallback_handles_of(reference, definition, project);
    let frames = frame_handles_of(reference, definition, project);
    // The group's defaults are what instances hold until they're edited.
    let mut data = NodeData::default();
    for h in &definition.inputs {
        let stored = definition.defaults.get(&h.id);
        let value: Option<InputValue> = match &h.variants {
            Some(variants) => enum_value(stored, variants).map(|v| InputValue::from(v as f64)),
            None => stored.copied(),
        };
        if let Some(value) = value {
            data.values.insert(h.id.clone(), value);
        }
    }
    let mut descriptor = NodeDescriptor::new(
        "node-group",
        definition.label.as_deref().unwrap_or(reference),
        NodeCategory::Misc,
    )
    .static_outputs()
    .inputs(
        definition
            .inputs
            .iter()
            .map(|h| {
                let mut input = group_input_def(h, &definition.type_variables);
                input.fallback = fallbacks.contains(&h.id);
                input.frame = frames.contains(&h.id);
                input
            })
            .collect(),
    )
    .outputs(
        definition
            .outputs
            .iter()
            .map(|h| {
                NodeOutputDef::new(
                    h.id.clone(),
                    h.label.clone(),
                    default_type(h, &definition.type_variables),
                )
            })
            .collect(),
    )
    .defaults(data);
    descriptor.widget = definition.widget.clone().map(NodeWidget::Color);
    descriptor
}
