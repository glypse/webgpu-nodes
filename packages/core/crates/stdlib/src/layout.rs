//! Placing the nodes of built groups with the graph crate's layout.

use std::sync::Arc;

use std::collections::BTreeMap;

use shader_graph::graph::{GraphDocument, GraphModel, GraphProject, Point, ROOT_ID};
use shader_graph::layout::LayoutOptions;
use thiserror::Error;

use crate::build::BuiltGroup;

#[derive(Debug, Error)]
pub enum LayoutError {
    #[error("laying out {group}: {source}")]
    Engine {
        group: String,
        source: shader_graph::layout::LayoutError,
    },
    #[error("laying out {0} changed its nodes")]
    Changed(String),
    #[error("the layout is missing {0}")]
    Missing(String),
}

/// The key a built group has in the projects made here, as a group of the user's.
pub fn alias(group: &BuiltGroup) -> String {
    format!("build-{}", group.id)
}

/// A project holding `groups` as groups of the user's, and `root` as its
/// root document (a fragment output alone by default). The groups they call
/// are the library's own unless among them.
pub fn project_of(groups: &[BuiltGroup], root: Option<GraphDocument>) -> GraphProject {
    let aliases: BTreeMap<&str, String> =
        groups.iter().map(|g| (g.reference(), alias(g))).collect();
    let mut project = GraphProject::default();
    if let Some(root) = root {
        project.definitions.insert(ROOT_ID.to_owned(), root);
    }
    for group in groups {
        let mut definition = GraphDocument::clone(&group.entry.definition);
        definition.label = Some(group.entry.label.to_owned());
        definition.edit_all_nodes(|node| {
            if let Some(group_ref) = &mut node.group
                && let Some(alias) = aliases.get(group_ref.definition_ref.as_str())
            {
                group_ref.definition_ref.clone_from(alias);
            }
        });
        project.definitions.insert(alias(group), definition);
    }
    project.reindex();
    project
}

fn take_positions(group: &mut BuiltGroup, laid_out: &GraphDocument) -> Result<(), LayoutError> {
    if laid_out.nodes().len() != group.entry.definition.nodes().len() {
        return Err(LayoutError::Changed(group.id.to_owned()));
    }
    let positions: BTreeMap<&str, Point> = laid_out
        .nodes()
        .iter()
        .map(|n| (n.id.as_str(), n.position))
        .collect();
    let mut moves = Vec::with_capacity(group.entry.definition.nodes().len());
    for node in group.entry.definition.nodes() {
        let p = positions
            .get(node.id.as_str())
            .ok_or_else(|| LayoutError::Changed(group.id.to_owned()))?;
        moves.push((node.id.clone(), Point::new(p.x.round(), p.y.round())));
    }
    let definition = Arc::make_mut(&mut group.entry.definition);
    for (id, at) in &moves {
        definition.set_position(id, *at);
    }
    Ok(())
}

/// Lay out the groups named in `ids`, with the graph crate's estimated node sizes.
pub fn layout_headless(groups: &mut [BuiltGroup], ids: &[&str]) -> Result<(), LayoutError> {
    let mut model = GraphModel::new(project_of(groups, None));
    for group in groups.iter_mut().filter(|g| ids.contains(&g.id.as_str())) {
        let key = alias(group);
        model
            .layout_document(&key, None, &LayoutOptions::default())
            .map_err(|source| LayoutError::Engine {
                group: group.id.to_owned(),
                source,
            })?;
        let laid_out = model
            .project()
            .document(&key)
            .ok_or_else(|| LayoutError::Missing(key.clone()))?
            .clone();
        take_positions(group, &laid_out)?;
    }
    Ok(())
}
