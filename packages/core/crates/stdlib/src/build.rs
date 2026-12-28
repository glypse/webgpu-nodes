//! The library's groups, built from their sources, and the generators' groups
//! described in Rust.

use std::sync::Arc;

use shader_graph::graph::group_text::handle_key;
use shader_graph::graph::{GroupEntry, Point};
use shader_graph::library;

use crate::builder::{ErrorKind, Finished, GroupBuilder, GroupSpec, ResolvedGroup};

/// A library group: its bare id (the file's name) and its entry, as group text built it.
#[derive(Clone, Debug)]
pub struct BuiltGroup {
    pub id: String,
    pub entry: GroupEntry,
}

impl BuiltGroup {
    /// Its nodes start at the origin: where they sit is the layout's business.
    pub fn new(mut entry: GroupEntry) -> Self {
        let id = entry.id.split('@').next().unwrap_or(&entry.id).to_owned();
        let nodes: Vec<String> = entry
            .definition
            .nodes()
            .iter()
            .map(|n| n.id.clone())
            .collect();
        let definition = Arc::make_mut(&mut entry.definition);
        for node in &nodes {
            definition.set_position(node, Point::new(0.0, 0.0));
        }
        Self { id, entry }
    }

    /// What group nodes reference: the id and version.
    pub fn reference(&self) -> &str {
        &self.entry.id
    }

    /// Input keys and the handle ids they have.
    pub fn inputs(&self) -> Vec<(String, String)> {
        handles(&self.entry.definition.inputs)
    }

    /// Output keys and the handle ids they have.
    pub fn outputs(&self) -> Vec<(String, String)> {
        handles(&self.entry.definition.outputs)
    }

    /// The version of its definition, as the library derives it from the file.
    pub fn version(&self) -> String {
        library::version_of(&crate::json::definition_value(self))
    }
}

fn handles(handles: &[shader_graph::types::GroupHandleDef]) -> Vec<(String, String)> {
    handles
        .iter()
        .map(|h| (handle_key(h), h.id.clone()))
        .collect()
}

/// A group described in Rust, with the groups it calls resolved by `resolve`.
pub fn describe(
    spec: &GroupSpec,
    resolve: &dyn Fn(&str) -> Result<ResolvedGroup, ErrorKind>,
) -> Result<Finished, Vec<ErrorKind>> {
    let g = GroupBuilder::new(spec.id, &resolve);
    (spec.build)(&g);
    g.finish(spec.inputs, spec.outputs)
}

/// The resolver for groups the library holds: what a generator calls.
pub fn library_group(id: &str) -> Result<ResolvedGroup, ErrorKind> {
    let entry = library::entries()
        .iter()
        .find(|e| e.id == id)
        .ok_or_else(|| ErrorKind::NoGroup(id.to_owned()))?;
    Ok(ResolvedGroup {
        reference: entry.reference.clone(),
        inputs: handles(&entry.definition().inputs),
        outputs: handles(&entry.definition().outputs),
    })
}
