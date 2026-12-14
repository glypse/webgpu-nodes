//! Building projects tersely from nodes and links, and reading the shaders they generate.

use std::collections::BTreeMap;

use crate::codegen::ShaderOptions;
use crate::graph::{
    FRAG_OUTPUT, GraphDocument, GraphEdge, GraphModel, GraphNode, GraphProject, GroupRef, Point,
    ROOT_ID,
};
use crate::testing::validate_wgsl;
use crate::types::{InputValue, NodeData, WgslType};

/// A node at the origin.
pub fn node(id: &str, node_type: &str) -> GraphNode {
    GraphNode::new(id, node_type, Point::default())
}

pub fn with_data(mut n: GraphNode, data: NodeData) -> GraphNode {
    n.data = data;
    n
}

/// A node holding `values` for its inputs.
pub fn with_values(n: GraphNode, values: &[(&str, InputValue)]) -> GraphNode {
    with_data(
        n,
        NodeData {
            values: values.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect(),
            ..Default::default()
        },
    )
}

/// A node of `definition_ref`'s group.
pub fn instance(id: &str, definition_ref: &str, data: NodeData) -> GraphNode {
    GraphNode {
        group: Some(GroupRef {
            definition_ref: definition_ref.to_owned(),
            locked: false,
        }),
        ..with_data(node(id, "node-group"), data)
    }
}

/// A Declare of `ty` holding `values`.
pub fn declare(id: &str, ty: WgslType, values: &[(&str, f64)]) -> GraphNode {
    let mut data = NodeData::default();
    data.types.insert("declare".to_owned(), ty);
    data.values = values
        .iter()
        .map(|(k, v)| ((*k).to_owned(), InputValue::from(*v)))
        .collect();
    with_data(node(id, "declare"), data)
}

pub fn types(entries: &[(&str, WgslType)]) -> BTreeMap<String, WgslType> {
    entries.iter().map(|(k, t)| ((*k).to_owned(), *t)).collect()
}

pub fn values(entries: &[(&str, f64)]) -> BTreeMap<String, InputValue> {
    entries
        .iter()
        .map(|(k, v)| ((*k).to_owned(), InputValue::from(*v)))
        .collect()
}

/// `(source, source handle, target, target handle)`.
pub type Link = (&'static str, &'static str, &'static str, &'static str);

pub fn edge(link: Link) -> GraphEdge {
    let (source, source_handle, target, target_handle) = link;
    edge_between(source, source_handle, target, target_handle)
}

pub fn edge_between(
    source: &str,
    source_handle: &str,
    target: &str,
    target_handle: &str,
) -> GraphEdge {
    GraphEdge {
        id: format!("{source}.{source_handle}->{target}.{target_handle}"),
        source: source.to_owned(),
        target: target.to_owned(),
        source_handle: source_handle.to_owned(),
        target_handle: target_handle.to_owned(),
    }
}

pub fn edges(links: &[Link]) -> Vec<GraphEdge> {
    links.iter().copied().map(edge).collect()
}

/// A one-document project with `nodes` and `links`, plus a fragment output with id "out".
pub fn root_project(nodes: Vec<GraphNode>, links: &[Link]) -> GraphProject {
    root_project_with(nodes, edges(links))
}

pub fn root_project_with(nodes: Vec<GraphNode>, edges: Vec<GraphEdge>) -> GraphProject {
    let root = GraphDocument::from_parts(
        std::iter::once(node("out", FRAG_OUTPUT))
            .chain(nodes)
            .collect(),
        edges,
    );
    GraphProject::from_definitions(crate::graph::DefinitionMap::from_iter([(
        ROOT_ID.to_owned(),
        root,
    )]))
}

pub fn model_for(nodes: Vec<GraphNode>, links: &[Link]) -> GraphModel {
    GraphModel::new(root_project(nodes, links))
}

/// The shader of the root document with every value compiled in.
pub fn shader(model: &GraphModel) -> String {
    model
        .generate_with(&ShaderOptions::default())
        .expect("generates")
        .program
        .code
}

/// The shader with nothing folded, so a node whose inputs are literals is written as itself.
pub fn unfolded_shader(model: &GraphModel) -> String {
    model
        .generate_with(&ShaderOptions {
            no_folding: true,
            no_hoisting: false,
            ..ShaderOptions::default()
        })
        .expect("generates")
        .program
        .code
}

/// The shader, which must be valid WGSL.
pub fn valid_shader(model: &GraphModel) -> String {
    let code = shader(model);
    validate_wgsl(&code);
    code
}
