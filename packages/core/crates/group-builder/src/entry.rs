//! A finished group's menu entry and its checks: what an import takes, and the
//! diagnostics an instance of it reports in a project.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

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
    // The file holds the definition normalised, so its version is the hash of that.
    shader_graph::graph::normalise_document(&mut definition);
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

/// Whether checks hold the whole library and report every document's problems, as the
/// editor's model does. Off, a check holds what the entry reaches and reports its own
/// problems only; the two answer the same, which the tests compare.
static WHOLE_LIBRARY_CHECKS: AtomicBool = AtomicBool::new(false);

/// Chooses how `check_entry_with` builds its model, for the test that compares the two: see
/// `WHOLE_LIBRARY_CHECKS`.
#[doc(hidden)]
pub fn set_whole_library_checks(whole: bool) {
    WHOLE_LIBRARY_CHECKS.store(whole, Ordering::Relaxed);
}

/// The diagnostics the core reports for an entry placed in a project, except
/// those of its instance (an input it leaves unlinked is its user's to decide).
pub fn check_entry(entry: &GroupEntry) -> Result<Vec<DiagnosticWire>, String> {
    check_entry_with(entry, &[], &[])
}

/// `check_entry`, with the groups it calls that aren't in the library, `deps`, and the
/// project's assets, which the nodes of the entry may read.
pub fn check_entry_with(
    entry: &GroupEntry,
    deps: &[GroupEntry],
    assets: &[shader_graph::assets::Asset],
) -> Result<Vec<DiagnosticWire>, String> {
    let mut project = GraphProject::default();
    project.assets = assets.to_vec();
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
    let whole = WHOLE_LIBRARY_CHECKS.load(Ordering::Relaxed);
    let mut model = if whole {
        GraphModel::with_ids_replacing(project, IdSource::sequential(), &replaced)
    } else {
        GraphModel::with_ids_replacing_reached(project, IdSource::sequential(), &replaced)
    };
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
    let found = if whole {
        model.diagnostics(&[], None)
    } else {
        model.diagnostics_of_document(&entry.id)
    };
    Ok(found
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
