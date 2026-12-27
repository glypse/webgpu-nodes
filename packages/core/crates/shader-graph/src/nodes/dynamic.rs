//! Node types whose sockets depend on the node or its document: Match,
//! Index Switch, Custom WGSL, group nodes and their boundaries.

use rustc_hash::FxHashSet;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use crate::enums::{
    CASES_FAMILY, EnumDocument, MATCH, MATCH_SELECTOR, WIDTH_SWITCH, WIDTH_SWITCH_VALUE,
    case_handle, case_value, fallen_constants, group_constants, has_fallback_variants, widths,
};
use crate::graph::FrameKey;
use crate::graph::{
    GROUP_INPUT, GROUP_OUTPUT, GraphDocument, GraphEdge, GraphNode, GraphProject, MAX_CASES,
    NODE_GROUP, REROUTE,
};
use crate::types::{
    EnumVariant, GroupHandleDef, HandleType, InputControl, InputValue, NodeCategory, NodeData,
    NodeDescriptor, NodeInputDef, NodeOutputDef, NodeWidget, SOCKET_TYPES, TypeBindings,
    TypeFamily, TypeVariable, WgslType, bound_type, enum_value,
};
use crate::zones::{
    COMPUTE_OUTPUT, ZoneKind, paired_input, paired_output_id, texture_position_handle, zone_items,
    zone_kind_of,
};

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

pub use frame_ir::{index_switch_case, match_case};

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
            let value = match_case(cases_of(ctx.resolved_inputs).into_iter(), selected);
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
        HandleType::Inferred => (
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
        if node.is(COMPUTE_OUTPUT) {
            let items = zone_items(Some(node));
            return items
                .iter()
                .any(|i| handle == texture_position_handle(&i.id));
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
        project.remember_fallbacks(reference, Rc::new(nested));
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

/// The values a group's enum and compiled inputs take, by handle id, of the
/// ones of `definition` that its frame inputs depend on: a group's frame
/// inputs are keyed by them.
pub fn frame_key(
    definition: &GraphDocument,
    project: &GraphProject,
    constants: &BTreeMap<String, i64>,
) -> FrameKey {
    let picking = selecting_inputs(definition, project);
    constants
        .iter()
        .filter(|(id, _)| picking.contains(id.as_str()))
        .map(|(id, value)| (id.clone(), *value))
        .collect()
}

/// The group inputs of `definition` whose value can pick a Match case: those a
/// Match selector reads, directly or through the input of a nested group that
/// picks one. Other values, compiled numbers say, never change which nodes a
/// group uses. Remembered in the project until the definitions change.
pub fn selecting_inputs(
    definition: &GraphDocument,
    project: &GraphProject,
) -> Rc<FxHashSet<String>> {
    selecting_within(definition, project, &mut Vec::new())
}

fn selecting_within(
    definition: &GraphDocument,
    project: &GraphProject,
    visiting: &mut Vec<*const GraphDocument>,
) -> Rc<FxHashSet<String>> {
    if let Some(known) = project.cached_pickers(definition) {
        return known;
    }
    let here = std::ptr::from_ref(definition);
    if visiting.contains(&here) {
        return Rc::default();
    }
    visiting.push(here);
    let mut found = FxHashSet::default();
    for node in definition.nodes() {
        if node.is(MATCH) {
            found.extend(group_input_feeding(definition, &node.id, MATCH_SELECTOR));
        } else if node.is(NODE_GROUP) {
            let Some(inner) = node.definition_ref().and_then(|r| project.document(r)) else {
                continue;
            };
            for input in selecting_within(inner, project, visiting).iter() {
                found.extend(group_input_feeding(definition, &node.id, input));
            }
        }
    }
    visiting.pop();
    let found = Rc::new(found);
    project.remember_pickers(definition, found.clone());
    found
}

/// The group input that feeds an input of a node, through reroutes.
fn group_input_feeding(definition: &GraphDocument, node: &str, input: &str) -> Option<String> {
    let edge = definition
        .edges_into(node)
        .find(|e| e.target_handle == input)?;
    let source = definition.node(&edge.source)?;
    if source.is(GROUP_INPUT) {
        Some(edge.source_handle.clone())
    } else if source.is(REROUTE) {
        group_input_feeding(definition, &edge.source, "in")
    } else {
        None
    }
}

/// The descriptor of a group node for the values `constants` give its inputs,
/// cached in the project by the values that pick its frame inputs. Instances of
/// one document share the project's cache, so nothing here is per document.
pub fn group_descriptor(
    node: &GraphNode,
    project: &GraphProject,
    constants: &BTreeMap<String, i64>,
) -> Arc<NodeDescriptor> {
    let Some(reference) = node.definition_ref() else {
        return Arc::new(build_group_descriptor(node, project, constants));
    };
    let Some(definition) = project.document(reference) else {
        return Arc::new(build_group_descriptor(node, project, constants));
    };
    let key = frame_key(definition, project, constants);
    if let Some(known) = project.cached_group_descriptor(reference, &key) {
        return known;
    }
    let built = Arc::new(build_group_descriptor(node, project, constants));
    project.remember_group_descriptor(reference, &key, built.clone());
    built
}

/// Whether a group input's value is known while compiling: an enum, or a compiled input.
pub fn takes_constant(handle: &GroupHandleDef) -> bool {
    handle.variants.is_some() || handle.compiled == Some(true)
}

/// The values a group node sets while compiling in its own document, as its
/// own settings and its definition's defaults give them. A value linked in
/// from the group input of its parent is unknown here, so every case of a
/// Match it selects stays in.
pub fn node_constants(node: &GraphNode, project: &GraphProject) -> BTreeMap<String, i64> {
    let Some(parent) = project.document_of(&node.id) else {
        return BTreeMap::new();
    };
    group_constants(
        &EnumDocument::of(parent),
        node,
        project,
        &TypeBindings::new(),
        &BTreeMap::new(),
    )
}

/// Group-input handles of a definition whose value reaches, inside, an input
/// that needs a frame value (`NodeInputDef::frame`): through reroutes, nodes
/// computed on the CPU, repeat zones and nested groups. The nodes only a case
/// a Match doesn't pick reads don't count, for the values in `constants` (a
/// Match whose selector isn't known keeps every case, and so does a Width
/// Switch: its case depends on types). Nested
/// definitions take the values their group nodes give them, and are followed
/// by recursion bounded by the nesting depth.
///
/// An enum on a variant that falls back (`EnumVariant::falls_back_to`) counts as the
/// fallback, here and in the groups nested in it: what only the variant needs per frame is
/// preferred, not required, and a value varying per pixel is no error there.
pub fn frame_handle_ids(
    definition: &GraphDocument,
    project: &GraphProject,
    constants: &BTreeMap<String, i64>,
    visiting: &mut Vec<*const GraphDocument>,
) -> BTreeSet<String> {
    reach_ids(definition, project, constants, visiting, true)
}

/// `frame_handle_ids`; with `fall` false, enums stay on the variants that fall back: every
/// input a variant would like per frame counts, the preferred ones too.
fn reach_ids(
    definition: &GraphDocument,
    project: &GraphProject,
    constants: &BTreeMap<String, i64>,
    visiting: &mut Vec<*const GraphDocument>,
    fall: bool,
) -> BTreeSet<String> {
    let here = std::ptr::from_ref(definition);
    if visiting.contains(&here) {
        return BTreeSet::new();
    }
    visiting.push(here);
    let enums = EnumDocument::of(definition);
    let constants = &if fall {
        fallen_constants(&definition.inputs, constants)
    } else {
        constants.clone()
    };
    let unpicked = unpicked_nodes(definition, project, &enums, constants);
    let mut reach = FrameReach {
        definition,
        project,
        visiting,
        fall,
        enums,
        constants: constants.clone(),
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
        if unpicked.contains(&node.id)
            || node.is(GROUP_INPUT)
            || node.is(GROUP_OUTPUT)
            || node.is(REROUTE)
        {
            continue;
        }
        if node.is(NODE_GROUP) {
            let Some(inner) = reach.nested(node) else {
                continue;
            };
            if reach.visiting.contains(&std::ptr::from_ref(inner)) {
                continue;
            }
            let inner_constants = reach.nested_constants(node);
            let reference = node.definition_ref().unwrap_or_default();
            let handles = frame_handles_of(
                reference,
                inner,
                &inner_constants,
                project,
                reach.visiting,
                fall,
            );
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

/// The nodes of `definition` that its outputs use when every Match case is
/// kept, and not once the `constants` pick their cases: a link into one is
/// never computed, so it doesn't count.
pub fn unpicked_nodes(
    definition: &GraphDocument,
    project: &GraphProject,
    enums: &EnumDocument<'_>,
    constants: &BTreeMap<String, i64>,
) -> FxHashSet<String> {
    if !definition
        .nodes()
        .iter()
        .any(|n| n.is(MATCH) || n.is(WIDTH_SWITCH))
    {
        return FxHashSet::default();
    }
    let all = used_nodes(definition, project, enums, &BTreeMap::new());
    let picked = used_nodes(definition, project, enums, constants);
    all.into_iter().filter(|id| !picked.contains(id)).collect()
}

/// The nodes of `definition` that its outputs use, for the values in
/// `constants`. A node is used by what it reads through its live links, and a
/// nested group only through the inputs that reach the output it's read for.
fn used_nodes(
    definition: &GraphDocument,
    project: &GraphProject,
    enums: &EnumDocument<'_>,
    constants: &BTreeMap<String, i64>,
) -> FxHashSet<String> {
    let mut used = FxHashSet::default();
    let mut seen: FxHashSet<(String, String)> = FxHashSet::default();
    let mut walk: Vec<(String, String)> = Vec::new();
    for node in definition.nodes().iter().filter(|n| n.is(GROUP_OUTPUT)) {
        for edge in enums.live_edges(definition.edges_into(&node.id), constants) {
            walk.push((edge.source.clone(), edge.source_handle.clone()));
        }
    }
    while let Some((id, handle)) = walk.pop() {
        if !seen.insert((id.clone(), handle.clone())) {
            continue;
        }
        used.insert(id.clone());
        let Some(node) = definition.node(&id) else {
            continue;
        };
        if node.is(GROUP_INPUT) {
            continue;
        }
        if node.is(NODE_GROUP) {
            let Some(inner) = project.document(node.definition_ref().unwrap_or_default()) else {
                continue;
            };
            let inner_constants =
                group_constants(enums, node, project, &TypeBindings::new(), constants);
            let inputs = reaching_inputs(inner, &handle, &inner_constants);
            for edge in definition.edges_into(&id) {
                if inputs.contains(&edge.target_handle) {
                    walk.push((edge.source.clone(), edge.source_handle.clone()));
                }
            }
            continue;
        }
        // A zone's input node feeds its output, so both are read together.
        let mut ids = vec![id.as_str()];
        if zone_kind_of(&node.node_type).is_some() {
            let output = paired_output_id(node).unwrap_or(&id);
            ids = paired_input(definition.nodes(), output)
                .map(|n| n.id.as_str())
                .into_iter()
                .chain([output])
                .collect();
        }
        for node_id in ids {
            for edge in enums.live_edges(definition.edges_into(node_id), constants) {
                walk.push((edge.source.clone(), edge.source_handle.clone()));
            }
        }
    }
    used
}

struct FrameReach<'a, 'v> {
    definition: &'a GraphDocument,
    project: &'a GraphProject,
    visiting: &'v mut Vec<*const GraphDocument>,
    /// Whether enums count as their fallbacks (see `frame_handle_ids`).
    fall: bool,
    /// The definition's enum documents, for the cases its Matches pick.
    enums: EnumDocument<'a>,
    /// The values the definition's enum and compiled inputs take.
    constants: BTreeMap<String, i64>,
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

    /// The values a nested group node of the definition sets while compiling.
    fn nested_constants(&self, node: &GraphNode) -> BTreeMap<String, i64> {
        let constants = group_constants(
            &self.enums,
            node,
            self.project,
            &TypeBindings::new(),
            &self.constants,
        );
        match self.nested(node) {
            Some(inner) if self.fall => fallen_constants(&inner.inputs, &constants),
            _ => constants,
        }
    }

    /// Queues the outputs feeding `node`'s inputs that `accepts`, through the links it reads.
    fn feed(&mut self, node: &str, accepts: impl Fn(&str) -> bool) {
        let picked: Vec<(String, String)> = self
            .enums
            .live_edges(self.definition.edges_into(node), &self.constants)
            .into_iter()
            .filter(|edge| accepts(&edge.target_handle))
            .map(|edge| (edge.source.clone(), edge.source_handle.clone()))
            .collect();
        self.pending.extend(picked);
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
            let inner_constants = self.nested_constants(node);
            let inputs = reaching_inputs(inner, handle, &inner_constants);
            self.feed(node_id, |target| inputs.contains(target));
            return;
        }
        match zone_kind_of(&node.node_type) {
            Some(ZoneKind::Repeat) => {
                let output = paired_output_id(node).unwrap_or(node_id);
                let input = paired_input(definition.nodes(), output).map(|n| n.id.clone());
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
                    .filter(|i| i.types.iter().all(|t| t.is_resource()))
                    .map(|i| i.id.clone())
                    .collect();
                self.feed(node_id, |target| !textures.contains(target));
            }
        }
    }
}

/// The group inputs of `inner` that reach its group output `handle`, whatever
/// the nodes between, for the values in `constants` (see `frame_handle_ids`).
fn reaching_inputs(
    inner: &GraphDocument,
    handle: &str,
    constants: &BTreeMap<String, i64>,
) -> FxHashSet<String> {
    let enums = EnumDocument::of(inner);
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
        for edge in enums.live_edges(inner.edges_into(id), constants) {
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
) -> Rc<BTreeSet<String>> {
    if let Some(known) = project.cached_fallbacks(reference) {
        return known;
    }
    let handles = Rc::new(fallback_handle_ids(definition, project, &mut Vec::new()));
    project.remember_fallbacks(reference, handles.clone());
    handles
}

/// A group definition's frame input handles for the values in `constants`,
/// worked out once per project state and set of values that matter to them.
/// `fall`: see `reach_ids`.
fn frame_handles_of(
    reference: &str,
    definition: &GraphDocument,
    constants: &BTreeMap<String, i64>,
    project: &GraphProject,
    visiting: &mut Vec<*const GraphDocument>,
    fall: bool,
) -> Rc<BTreeSet<String>> {
    let key = frame_key(definition, project, constants);
    if let Some(known) = project.cached_frame_handles(reference, &key, fall) {
        return known;
    }
    let handles = Rc::new(reach_ids(definition, project, constants, visiting, fall));
    project.remember_frame_handles(reference, &key, fall, handles.clone());
    handles
}

/// The group inputs a group's instance with `constants` wants a value of that's the same for the
/// whole frame, with its enums as they are (`fall` false) or on their fallbacks.
pub fn frame_inputs(
    reference: &str,
    definition: &GraphDocument,
    constants: &BTreeMap<String, i64>,
    project: &GraphProject,
    fall: bool,
) -> Rc<BTreeSet<String>> {
    frame_handles_of(
        reference,
        definition,
        constants,
        project,
        &mut Vec::new(),
        fall,
    )
}

/// Whether instances of the definition can act as something else when a value varies per
/// pixel: it or a group nested in it has an enum with a variant that falls back. Remembered in
/// the project until the definitions change.
pub fn can_fall_back(definition: &GraphDocument, project: &GraphProject) -> bool {
    can_fall_back_within(definition, project, &mut Vec::new())
}

fn can_fall_back_within(
    definition: &GraphDocument,
    project: &GraphProject,
    visiting: &mut Vec<*const GraphDocument>,
) -> bool {
    if let Some(known) = project.cached_falling(definition) {
        return known;
    }
    let here = std::ptr::from_ref(definition);
    if visiting.contains(&here) {
        return false;
    }
    visiting.push(here);
    let found = has_fallback_variants(&definition.inputs)
        || definition.nodes().iter().any(|node| {
            node.is(NODE_GROUP)
                && node
                    .definition_ref()
                    .and_then(|r| project.document(r))
                    .is_some_and(|inner| can_fall_back_within(inner, project, visiting))
        });
    visiting.pop();
    project.remember_falling(definition, found);
    found
}

/// The descriptor of a group node whose enum inputs take the values in `constants`.
pub fn build_group_descriptor(
    node: &GraphNode,
    project: &GraphProject,
    constants: &BTreeMap<String, i64>,
) -> NodeDescriptor {
    group_descriptor_of(node, project, Some(constants))
}

/// A group node's descriptor as the types read it: the sockets and their types, without
/// which inputs fall back or want a frame value, which take an analysis of the whole
/// definition and the groups nested in it.
pub fn build_group_types_descriptor(node: &GraphNode, project: &GraphProject) -> NodeDescriptor {
    group_descriptor_of(node, project, None)
}

/// `constants` `None` leaves the analyses of the definition out.
fn group_descriptor_of(
    node: &GraphNode,
    project: &GraphProject,
    constants: Option<&BTreeMap<String, i64>>,
) -> NodeDescriptor {
    let definition_ref = node.definition_ref();
    let Some((reference, definition)) =
        definition_ref.and_then(|r| project.document(r).map(|d| (r, d)))
    else {
        return NodeDescriptor::new("node-group", "Missing group", NodeCategory::Misc)
            .static_outputs();
    };
    let (fallbacks, frames) = match constants {
        Some(constants) => (
            fallback_handles_of(reference, definition, project),
            frame_inputs(reference, definition, constants, project, true),
        ),
        None => (Rc::default(), Rc::default()),
    };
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
