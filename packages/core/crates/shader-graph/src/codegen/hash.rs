//! Identities of what gets compiled. A plan's key says whether its compiled
//! programs can be reused; a shader hash says whether a project's shader
//! changed. Both skip what doesn't contribute, so most edits keep them.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io;

use indexmap::IndexMap;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Serialize;
use serde_json::{Value, json};
use xxhash_rust::xxh3::Xxh3;

use super::generate::find_reachable;
use super::literals::{UniformValue, param_value, uniform_input_key, uniform_value};
use super::plan::{RenderPlan, ResourceDecl, plan_passes};
use super::program::ProgramTexture;
use crate::assets::Asset;
use crate::graph::{FRAG_OUTPUT, GraphDocument, GraphEdge, GraphNode, GraphProject};
use crate::nodes::resolve_descriptor;
use crate::passes::TextureSource;
use crate::types::NodeData;

/// The definitions whose values a user can edit: every unlocked one, the root
/// included. Making them all uniform scopes keeps the shader independent of
/// which documents are being looked at, so navigating never recompiles it.
pub fn editable_scopes(project: &GraphProject) -> Vec<String> {
    let mut keys: Vec<String> = project
        .definitions
        .iter()
        .filter(|(_, doc)| !doc.locked)
        .map(|(key, _)| key.clone())
        .collect();
    keys.sort();
    keys
}

/// The shader's identity: the nodes and links of the root that reach the
/// fragment output, the group definitions those nest (recursively), and the
/// assets, whose metadata may be compiled in. Disconnected nodes and unused
/// definitions don't count. Neither do the values of the uniform inputs in
/// `ignored` (keys of `uniform_input_key`): those are uniforms, see `plan_uniforms`.
///
/// The identity is a 128-bit digest of the canonical serialisation, written
/// straight into the hasher rather than built as text, so it's only ever
/// compared for equality. Node ids must not contain `|`, as `ignored` keys
/// split on the first one.
pub fn reachable_shader_hash(
    project: &GraphProject,
    assets: &[Asset],
    ignored: &FxHashSet<String>,
) -> String {
    let ignored = IgnoredValues::new(ignored);
    let root = project.root();
    let reachable: FxHashSet<String> = find_reachable(
        root.nodes(),
        root.edges(),
        FRAG_OUTPUT,
        &FxHashSet::default(),
        &|_: &GraphNode| true,
    )
    .into_iter()
    .collect();

    let mut definitions: Vec<&str> = Vec::new();
    let mut seen: FxHashSet<&str> = FxHashSet::default();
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

    let mut identity = Identity::default();
    serde_json::to_writer(&mut identity, assets).expect("assets serialise");
    identity.separate();
    let root_nodes = root.nodes().iter().filter(|n| reachable.contains(&n.id));
    let root_edges = root
        .edges()
        .iter()
        .filter(|e| reachable.contains(&e.source) && reachable.contains(&e.target));
    hash_doc(&mut identity, None, root_nodes, root_edges, &ignored);
    for reference in definitions {
        let Some(doc) = project.document(reference) else {
            continue;
        };
        identity.write_str(reference);
        identity.separate();
        hash_doc(
            &mut identity,
            Some(doc),
            doc.nodes().iter(),
            doc.edges().iter(),
            &ignored,
        );
    }
    identity.finish()
}

/// The ignored uniform inputs, by node id then input id.
struct IgnoredValues<'a> {
    by_node: FxHashMap<&'a str, FxHashSet<&'a str>>,
}

impl<'a> IgnoredValues<'a> {
    fn new(ignored: &'a FxHashSet<String>) -> Self {
        let mut by_node: FxHashMap<&str, FxHashSet<&str>> = FxHashMap::default();
        for key in ignored {
            if let Some((node, input)) = key.split_once('|') {
                by_node.entry(node).or_default().insert(input);
            }
        }
        Self { by_node }
    }

    fn values_of(&self, node: &str) -> Option<&FxHashSet<&'a str>> {
        self.by_node.get(node)
    }
}

/// The canonical serialisation's 128-bit digest, computed as it's written.
#[derive(Default)]
struct Identity(Xxh3);

impl Identity {
    fn write_str(&mut self, text: &str) {
        self.0.update(text.as_bytes());
    }

    fn separate(&mut self) {
        self.write_str("\u{1f}");
    }

    fn finish(self) -> String {
        format!("{:032x}", self.0.digest128())
    }
}

impl io::Write for Identity {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A node as the shader identity sees it: without its label, and without the
/// values `ignored` names.
#[derive(Serialize)]
struct NodeIdentity<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    node_type: &'a str,
    group: Option<&'a str>,
    data: Cow<'a, NodeData>,
}

/// A link as the shader identity sees it.
#[derive(Serialize)]
struct EdgeIdentity<'a>(&'a str, &'a str, &'a str, &'a str);

/// The serialised interface, nodes and links of a document, without node
/// labels, and without the values `ignored` names. Its group handles and
/// defaults are the definition's, when it has one.
fn hash_doc<'n, 'e>(
    identity: &mut Identity,
    definition: Option<&GraphDocument>,
    nodes: impl Iterator<Item = &'n GraphNode>,
    edges: impl Iterator<Item = &'e GraphEdge>,
    ignored: &IgnoredValues<'_>,
) {
    if let Some(doc) = definition {
        serde_json::to_writer(
            &mut *identity,
            &(&doc.inputs, &doc.outputs, &doc.defaults),
        )
        .expect("interface serialises");
    }
    identity.separate();
    for node in nodes {
        let values_ignored = ignored.values_of(&node.id);
        let data = match values_ignored {
            Some(names) if node.data.values.keys().any(|k| names.contains(k.as_str())) => {
                let mut data = node.data.clone();
                data.label = None;
                data.values.retain(|key, _| !names.contains(key.as_str()));
                Cow::Owned(data)
            }
            _ if node.data.label.is_some() => {
                let mut data = node.data.clone();
                data.label = None;
                Cow::Owned(data)
            }
            _ => Cow::Borrowed(&node.data),
        };
        serde_json::to_writer(
            &mut *identity,
            &NodeIdentity {
                id: &node.id,
                node_type: &node.node_type,
                group: node.definition_ref(),
                data,
            },
        )
        .expect("node serialises");
        identity.separate();
    }
    identity.separate();
    for e in edges {
        serde_json::to_writer(
            &mut *identity,
            &EdgeIdentity(&e.source, &e.source_handle, &e.target, &e.target_handle),
        )
        .expect("edge serialises");
        identity.separate();
    }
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
    let mut uniforms: IndexMap<String, UniformValue> = plan.uniforms.iter().cloned().collect();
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
        uniforms.insert(name.clone(), value);
    }
    uniforms.into_iter().collect()
}

/// The inputs whose values can change without the plan, by `uniform_input_key`.
pub fn plan_uniform_inputs(plan: &RenderPlan) -> BTreeSet<String> {
    plan.uniform_inputs
        .iter()
        .map(|(_, input)| uniform_input_key(&input.node, &input.input))
        .collect()
}
