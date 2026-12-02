//! Identities of what gets compiled. A plan's key says whether its compiled
//! programs can be reused; a shader hash says whether a project's shader
//! changed. Both skip what doesn't contribute, so most edits keep them.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde_json::{Value, json};

use super::generate::find_reachable;
use super::literals::{UniformValue, param_value, uniform_input_key, uniform_value};
use super::plan::{RenderPlan, ResourceDecl, plan_passes};
use super::program::ProgramTexture;
use crate::assets::Asset;
use crate::graph::{FRAG_OUTPUT, GraphDocument, GraphEdge, GraphNode, GraphProject};
use crate::nodes::resolve_descriptor;
use crate::passes::TextureSource;

/// The definitions whose values a user can edit: every unlocked one, the root
/// included. Making them all uniform scopes keeps the shader independent of
/// which documents are being looked at, so navigating never recompiles it.
pub fn editable_scopes(project: &GraphProject) -> Vec<String> {
    project
        .definitions
        .iter()
        .filter(|(_, doc)| !doc.locked)
        .map(|(key, _)| key.clone())
        .collect()
}

/// The shader's identity: the nodes and links of the root that reach the
/// fragment output, the group definitions those nest (recursively), and the
/// assets, whose metadata may be compiled in. Disconnected nodes and unused
/// definitions don't count. Neither do the values of the uniform inputs in
/// `ignored` (keys of `uniform_input_key`): those are uniforms, see `plan_uniforms`.
pub fn reachable_shader_hash(
    project: &GraphProject,
    assets: &[Asset],
    ignored: &HashSet<String>,
) -> String {
    let root = project.root();
    let everything = |_: &GraphNode| true;
    let reachable = find_reachable(
        &root.nodes(),
        &root.edges(),
        FRAG_OUTPUT,
        &HashSet::new(),
        &everything,
    );

    let mut definitions: Vec<&str> = Vec::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut queue: Vec<&GraphNode> = root
        .nodes()
        .iter()
        .filter(|n| reachable.contains(&n.id))
        .collect();
    while let Some(node) = queue.pop() {
        let Some(reference) = node.definition_ref() else {
            continue;
        };
        if !seen.insert(reference) {
            continue;
        }
        definitions.push(reference);
        if let Some(doc) = project.document(reference) {
            queue.extend(doc.nodes().iter());
        }
    }

    let mut parts = vec![serde_json::to_string(assets).unwrap_or_default()];
    let root_nodes: Vec<&GraphNode> = root
        .nodes()
        .iter()
        .filter(|n| reachable.contains(&n.id))
        .collect();
    let root_edges: Vec<&GraphEdge> = root
        .edges()
        .iter()
        .filter(|e| reachable.contains(&e.source) && reachable.contains(&e.target))
        .collect();
    parts.push(hash_doc(None, &root_nodes, &root_edges, ignored));
    for reference in definitions {
        let Some(doc) = project.document(reference) else {
            continue;
        };
        parts.push(reference.to_owned());
        parts.push(hash_doc(
            Some(doc),
            &doc.nodes().iter().collect::<Vec<_>>(),
            &doc.edges().iter().collect::<Vec<_>>(),
            ignored,
        ));
    }
    parts.join("\n")
}

/// The serialised interface, nodes and links of a document, without node
/// labels, and without the values `ignored` names. Its group handles and
/// defaults are the definition's, when it has one.
fn hash_doc(
    definition: Option<&GraphDocument>,
    nodes: &[&GraphNode],
    edges: &[&GraphEdge],
    ignored: &HashSet<String>,
) -> String {
    let nodes: Vec<Value> = nodes
        .iter()
        .map(|node| {
            let mut data = node.data.clone();
            data.label = None;
            data.values
                .retain(|key, _| !ignored.contains(&uniform_input_key(&node.id, key)));
            json!({
                "id": node.id,
                "type": node.node_type,
                "data": data,
                "group": node.definition_ref(),
            })
        })
        .collect();
    let edges: Vec<Value> = edges
        .iter()
        .map(|e| json!([e.source, e.source_handle, e.target, e.target_handle]))
        .collect();
    let (inputs, outputs, defaults) = match definition {
        Some(doc) => (
            serde_json::to_value(&doc.inputs).unwrap_or_default(),
            serde_json::to_value(&doc.outputs).unwrap_or_default(),
            serde_json::to_value(&doc.defaults).unwrap_or_default(),
        ),
        None => (Value::Null, Value::Null, Value::Null),
    };
    json!({
        "inputs": inputs,
        "outputs": outputs,
        "defaults": defaults,
        "nodes": nodes,
        "edges": edges,
    })
    .to_string()
}

/// The source's kind as plans name it.
fn source_kind(source: &TextureSource) -> &'static str {
    match source {
        TextureSource::Media { .. } => "media",
        TextureSource::Render { .. } => "render",
        TextureSource::State { .. } => "state",
        TextureSource::Loop(_) => "loop",
        TextureSource::Empty => "empty",
    }
}

fn resource_format(resource: Option<&ResourceDecl>) -> &'static str {
    match resource {
        Some(ResourceDecl::Transient { format, .. }) => format.id(),
        Some(ResourceDecl::State { format, .. } | ResourceDecl::Loop { format, .. }) => format.id(),
        _ => "",
    }
}

/// What a plan's compiled pipelines and bind group layouts are made from: two
/// plans with the same key share them, taking the other's sizes, uniforms,
/// iteration counts and frame values by an update. Pass ids are in it, in the
/// order the passes run, because a plan's programs are matched to the passes
/// of its updates by it.
pub fn plan_key(plan: &RenderPlan) -> String {
    let resources: BTreeMap<&str, &ResourceDecl> =
        plan.resources.iter().map(|r| (r.id(), r)).collect();
    let passes: Vec<Value> = plan_passes(&plan.passes)
        .into_iter()
        .map(|pass| {
            let program = &pass.program;
            json!([
                pass.id,
                program.code,
                program.vertex_entry,
                program.fragment_entry,
                [program.frame.binding, program.frame.size],
                [program.uniforms.binding, program.uniforms.size],
                [program.frame_values.binding, program.frame_values.size],
                pass.writes
                    .iter()
                    .map(|w| json!([w, resource_format(resources.get(w.as_str()).copied())]))
                    .collect::<Vec<_>>(),
                pass.reads,
                program.textures.iter().map(texture_key).collect::<Vec<_>>(),
                program
                    .samplers
                    .iter()
                    .map(|s| json!([s.binding, s.filter.id(), s.address.id()]))
                    .collect::<Vec<_>>(),
            ])
        })
        .collect();
    let mut resource_keys: Vec<Value> = plan
        .resources
        .iter()
        .map(|r| {
            let mips = matches!(r, ResourceDecl::Transient { mips: true, .. });
            json!([r.id(), resource_kind(r), resource_format(Some(r)), mips])
        })
        .collect();
    resource_keys.sort_by(|a, b| a[0].as_str().cmp(&b[0].as_str()));
    json!([passes, resource_keys]).to_string()
}

fn texture_key(texture: &ProgramTexture) -> Value {
    json!([
        texture.binding,
        format!("{:?}", texture.sample_type),
        source_kind(&texture.source),
        texture.source.id(),
    ])
}

fn resource_kind(resource: &ResourceDecl) -> &'static str {
    match resource {
        ResourceDecl::Transient { .. } => "transient",
        ResourceDecl::Media { .. } => "media",
        ResourceDecl::State { .. } => "state",
        ResourceDecl::Loop { .. } => "loop",
        ResourceDecl::Empty { .. } => "empty",
    }
}

/// The uniforms of `plan` with the values its uniform inputs have in
/// `project` now: editing one of them changes only these.
pub fn plan_uniforms(plan: &RenderPlan, project: &GraphProject) -> Vec<(String, UniformValue)> {
    let mut uniforms = plan.uniforms.clone();
    for (name, input) in &plan.uniform_inputs {
        // A param's value is its descriptor's, which the node's data gives now.
        let node = project.resolve_node(&input.node);
        let param = node.and_then(|node| {
            let descriptor = resolve_descriptor(node, project);
            descriptor
                .params
                .iter()
                .find(|p| p.key == input.input)
                .map(|p| param_value(&p.value))
        });
        let stored = param.as_ref().or_else(|| {
            node.and_then(|node| node.data.values.get(&input.input))
                .or(input.fallback.as_ref())
        });
        let value = uniform_value(input.ty, stored);
        match uniforms.iter_mut().find(|(n, _)| n == name) {
            Some(entry) => entry.1 = value,
            None => uniforms.push((name.clone(), value)),
        }
    }
    uniforms
}

/// The inputs whose values can change without the plan, by `uniform_input_key`.
pub fn plan_uniform_inputs(plan: &RenderPlan) -> BTreeSet<String> {
    plan.uniform_inputs
        .iter()
        .map(|(_, input)| uniform_input_key(&input.node, &input.input))
        .collect()
}
