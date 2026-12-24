//! The normalising pass on load: fills in the defaults of every node a file
//! saved without them.

use super::{GraphDocument, GraphProject};
use crate::nodes::{is_known_node_type, resolve_descriptor};

/// Fill each node's data with its type's defaults, under the values it saved.
/// Group nodes keep their data: their definitions own it. The library's own documents are
/// normalised already (`stdlib` writes them so), and are left shared.
pub fn normalise_project(project: &mut GraphProject) {
    let blank = GraphProject::default();
    for doc in project.definitions.own_values_mut() {
        normalise_with(doc, &blank);
    }
}

/// `normalise_project` for one document, which library entries are normalised
/// with as they're loaded.
pub fn normalise_document(doc: &mut GraphDocument) {
    normalise_with(doc, &GraphProject::default());
}

/// Descriptors of plain nodes don't depend on the rest of the project, so a blank
/// project stands in for it.
fn normalise_with(doc: &mut GraphDocument, blank: &GraphProject) {
    for node in doc.nodes_mut_unrecorded() {
        if node.group.is_some() || !is_known_node_type(&node.node_type) {
            continue;
        }
        let defaults = &resolve_descriptor(node, blank).default_data;
        node.data = node.data.with_defaults(defaults);
    }
}
