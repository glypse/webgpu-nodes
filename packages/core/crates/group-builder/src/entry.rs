//! A finished group's menu entry and its checks: what an import takes, and the
//! diagnostics an instance of it reports in a project.

use std::collections::HashSet;
use std::sync::Arc;

use shader_graph::graph::query_results::DiagnosticWire;
use shader_graph::graph::{
    GraphModel, GraphProject, GroupEntry, GroupWidget, GroupsFile, IdSource, Point, parse_groups,
};
use shader_graph::library;

use crate::Finished;

/// A group's menu entry: what the add menu and search list it under.
#[derive(Clone, Debug, Default)]
pub struct Menu {
    pub aliases: Vec<String>,
    pub section: Vec<String>,
    pub search_section: Option<String>,
}

/// The entry an import of a finished group takes: its definition (locked, with
/// the label and widget), the version the definition derives, and the menu.
/// Fails when the definition doesn't survive the file format.
pub fn entry_of(
    id: &str,
    label: &str,
    category: &str,
    menu: &Menu,
    widget: Option<GroupWidget>,
    finished: Finished,
) -> Result<GroupEntry, String> {
    let Finished {
        document,
        dependencies,
        ..
    } = finished;
    let mut definition = document;
    definition.label = Some(label.to_owned());
    definition.locked = true;
    definition.widget = widget.clone();
    let version =
        library::version_of(&serde_json::to_value(&definition).map_err(|e| e.to_string())?);
    let entry = GroupEntry {
        id: library::make_ref(id, &version),
        label: label.to_owned(),
        aliases: menu.aliases.clone(),
        category: category.to_owned(),
        section: menu.section.clone(),
        search_section: menu.search_section.clone(),
        dependencies,
        definition: definition.into_shared(),
        widget,
    };
    let file = GroupsFile {
        groups: vec![entry.clone()],
        assets: Vec::new(),
    };
    let text = serde_json::to_string(&file).map_err(|e| e.to_string())?;
    parse_groups(&text).map_err(|e| e.to_string())?;
    Ok(entry)
}

/// The diagnostics the core reports for an entry placed in a project, except
/// those of its instance (an input it leaves unlinked is its user's to decide).
pub fn check_entry(entry: &GroupEntry) -> Result<Vec<DiagnosticWire>, String> {
    check_entry_with(entry, &[])
}

/// `check_entry`, with the groups it calls that aren't in the library: `deps`.
pub fn check_entry_with(
    entry: &GroupEntry,
    deps: &[GroupEntry],
) -> Result<Vec<DiagnosticWire>, String> {
    let mut project = GraphProject::default();
    let mut replaced: Vec<&str> = Vec::new();
    let mut held = vec![entry];
    // Only the deps it reaches: the others can't change what it reports.
    while let Some(group) = held.pop() {
        if project.definitions.contains_key(&group.id) {
            continue;
        }
        project
            .definitions
            .insert_shared(group.id.clone(), Arc::clone(&group.definition));
        replaced.push(group.id.split('@').next().unwrap_or(&group.id));
        let calls: HashSet<&str> = group.definition.group_refs().collect();
        held.extend(deps.iter().filter(|dep| calls.contains(dep.id.as_str())));
    }
    let mut model = GraphModel::with_ids_replacing(project, IdSource::sequential(), &replaced);
    let Some(instance) = model.add_group_instance(&entry.id, Point::default()) else {
        return Err("the group can't be placed in a project".to_owned());
    };
    // Problems in the deps are their own, reported when they're built.
    let own_nodes: HashSet<&str> = entry
        .definition
        .nodes()
        .iter()
        .map(|n| n.id.as_str())
        .collect();
    let own_edges: HashSet<&str> = entry
        .definition
        .edges()
        .iter()
        .map(|e| e.id.as_str())
        .collect();
    Ok(model
        .diagnostics(&[], None)
        .into_iter()
        .filter(|found| found.node_id.as_deref() != Some(instance.as_str()))
        .filter(|found| {
            found
                .node_id
                .as_deref()
                .is_none_or(|n| own_nodes.contains(n))
                && found
                    .edge_id
                    .as_deref()
                    .is_none_or(|e| own_edges.contains(e))
        })
        .collect())
}
