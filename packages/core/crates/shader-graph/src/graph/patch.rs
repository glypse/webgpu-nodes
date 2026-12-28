//! What one command changed, as the editor's mirror of the model needs it:
//! the changed documents' nodes and links (whole, in the saved format), the
//! documents added or removed, and the project-level state that changed.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;
use ts_rs::TS;

use super::{
    DocumentPatch, GraphDocument, GraphEdge, GraphModel, GraphNode, HistoryCounts, ProjectSettings,
    Viewport,
};
use crate::assets::Asset;
use crate::types::{GroupHandleDef, InputValue, TypeVariable};

/// A document's metadata, the part of it that isn't its nodes and links.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[ts(optional_fields)]
#[serde(rename_all = "camelCase")]
pub struct DocumentMetaWire {
    pub label: Option<String>,
    pub locked: bool,
    pub viewport: Option<Viewport>,
    pub type_variables: Vec<TypeVariable>,
    pub inputs: Vec<GroupHandleDef>,
    pub outputs: Vec<GroupHandleDef>,
    pub defaults: BTreeMap<String, InputValue>,
}

fn meta_of(doc: &GraphDocument) -> DocumentMetaWire {
    DocumentMetaWire {
        label: doc.label.clone(),
        locked: doc.locked,
        viewport: doc.viewport,
        type_variables: doc.type_variables.clone(),
        inputs: doc.inputs.clone(),
        outputs: doc.outputs.clone(),
        defaults: doc.defaults.clone(),
    }
}

/// The state a patch is measured against: taken before a command runs.
#[derive(Clone, Debug)]
pub struct PatchBase {
    /// Each document in the project's order, with its revision, metadata revision and camera
    /// (which changes without a revision).
    docs: Vec<DocBase>,
    structure: u64,
    content: u64,
    analysis: u64,
    settings: ProjectSettings,
    assets: Vec<Asset>,
    screen: Option<Value>,
    selected: Vec<String>,
    path: Vec<String>,
    active_area: Option<String>,
    history: HistoryCounts,
}

#[derive(Clone, Debug)]
struct DocBase {
    key: String,
    revision: u64,
    meta: ((u64, u64), Option<Viewport>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelPatch {
    /// Documents that existed before and changed, by definition key.
    pub documents: BTreeMap<String, DocumentPatch>,
    /// Documents whose metadata changed, by definition key.
    pub meta: BTreeMap<String, DocumentMetaWire>,
    /// Documents that didn't exist before, whole.
    pub added: BTreeMap<String, GraphDocument>,
    /// Library documents that didn't exist before, by key: each is the library's own, which the
    /// front end already has.
    pub added_library: Vec<String>,
    pub removed: Vec<String>,
    pub settings: Option<ProjectSettings>,
    pub assets: Option<Vec<Asset>>,
    pub screen: Option<Value>,
    pub selection: Option<Vec<String>>,
    pub path: Option<Vec<String>>,
    /// The graph area commands act on, when that changed; `None` inside is no area.
    pub active_area: Option<Option<String>>,
    pub history: Option<HistoryCounts>,
    /// `GraphProject::structure_revision`, when it moved on.
    pub structure: Option<u64>,
    /// `GraphProject::content_revision`, when it moved on.
    pub content: Option<u64>,
    /// `GraphProject::analysis_revision`, when it moved on.
    pub analysis: Option<u64>,
}

/// A command's answer with what it changed: the `{ result, patch }` that
/// `GraphModel::apply` returns.
#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    pub result: Value,
    pub patch: ModelPatch,
}

impl Applied {
    /// The JSON the bindings hand to the editor.
    pub fn to_json(&self) -> Result<Value, serde_json::Error> {
        serde_json::to_value(AppliedWire {
            result: &self.result,
            patch: ModelPatchWire::from(&self.patch),
        })
    }

    /// `to_json`, written straight to text.
    pub fn to_json_text(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(&AppliedWire {
            result: &self.result,
            patch: ModelPatchWire::from(&self.patch),
        })
    }
}

impl ModelPatch {
    /// The patch in its wire form, as the editor's mirror reads it.
    pub fn to_json(&self) -> Result<Value, serde_json::Error> {
        serde_json::to_value(ModelPatchWire::from(self))
    }
}

/// `{ result, patch }`, the answer of `apply`.
#[derive(Serialize, TS)]
#[ts(optional_fields)]
#[serde(rename_all = "camelCase")]
pub struct AppliedWire<'a> {
    #[ts(type = "unknown")]
    pub result: &'a Value,
    pub patch: ModelPatchWire,
}

/// A document's changes: its nodes and links whole, the ids removed, and its
/// metadata when that changed.
#[derive(Serialize, TS)]
#[ts(optional_fields)]
#[serde(rename_all = "camelCase")]
pub struct DocumentPatchWire {
    pub nodes: Vec<GraphNode>,
    pub removed_node_ids: Vec<String>,
    pub edges: Vec<GraphEdge>,
    pub removed_edge_ids: Vec<String>,
    #[ts(type = "number")]
    pub revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<DocumentMetaWire>,
}

#[derive(Serialize, TS)]
#[ts(optional_fields)]
#[serde(rename_all = "camelCase")]
pub struct HistoryWire {
    pub undo: usize,
    pub redo: usize,
}

/// What a command changed. Absent parts didn't change.
#[derive(Serialize, TS)]
#[ts(optional_fields)]
#[serde(rename_all = "camelCase")]
pub struct ModelPatchWire {
    pub documents: BTreeMap<String, DocumentPatchWire>,
    pub added: BTreeMap<String, GraphDocument>,
    pub added_library: Vec<String>,
    pub removed: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<ProjectSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assets: Option<Vec<Asset>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(type = "unknown")]
    pub screen: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_area: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history: Option<HistoryWire>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub structure: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub content: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub analysis: Option<u64>,
}

impl From<&ModelPatch> for ModelPatchWire {
    fn from(patch: &ModelPatch) -> Self {
        Self {
            documents: patch
                .documents
                .iter()
                .map(|(key, doc)| {
                    (
                        key.clone(),
                        DocumentPatchWire {
                            nodes: doc.upserted_nodes.clone(),
                            removed_node_ids: doc.removed_node_ids.clone(),
                            edges: doc.upserted_edges.clone(),
                            removed_edge_ids: doc.removed_edge_ids.clone(),
                            revision: doc.revision,
                            meta: patch.meta.get(key).cloned(),
                        },
                    )
                })
                .collect(),
            added: patch.added.clone(),
            added_library: patch.added_library.clone(),
            removed: patch.removed.clone(),
            settings: patch.settings,
            assets: patch.assets.clone(),
            screen: patch.screen.clone(),
            selection: patch.selection.clone(),
            path: patch.path.clone(),
            active_area: patch.active_area.clone(),
            history: patch.history.map(|h| HistoryWire {
                undo: h.undo,
                redo: h.redo,
            }),
            structure: patch.structure,
            content: patch.content,
            analysis: patch.analysis,
        }
    }
}

impl GraphModel {
    /// The state a command's patch is measured from.
    pub fn patch_base(&self) -> PatchBase {
        PatchBase {
            docs: self
                .project
                .definitions
                .iter()
                .map(|(key, doc)| DocBase {
                    key: key.clone(),
                    revision: self.revision(key),
                    meta: (self.project.meta_revision(key), doc.viewport),
                })
                .collect(),
            structure: self.project.structure_revision(),
            content: self.project.content_revision(),
            analysis: self.project.analysis_revision(),
            settings: self.project.settings,
            assets: self.project.assets.clone(),
            screen: self.project.layout.clone(),
            selected: self.selected.clone(),
            path: self.path.clone(),
            active_area: self.active_area_id().map(str::to_owned),
            history: self.history_counts(),
        }
    }

    /// What changed since `base`.
    pub fn patch_from(&self, base: &PatchBase) -> ModelPatch {
        let mut patch = ModelPatch::default();
        // Documents keep their places mostly, so the one at the same place is tried first.
        let mut in_place = base.docs.len() == self.project.definitions.len();
        for (at, (key, doc)) in self.project.definitions.iter().enumerate() {
            let known = match base.docs.get(at) {
                Some(known) if known.key == *key => Some(known),
                _ => {
                    in_place = false;
                    base.docs.iter().find(|known| known.key == *key)
                }
            };
            match known {
                None if self.project.definitions.is_librarys(key) => {
                    patch.added_library.push(key.clone());
                }
                None => {
                    patch.added.insert(key.clone(), doc.clone());
                }
                Some(known) => {
                    let since = known.revision;
                    let meta_changed =
                        known.meta != (self.project.meta_revision(key), doc.viewport);
                    if meta_changed {
                        patch.meta.insert(key.clone(), meta_of(doc));
                    }
                    if meta_changed || self.revision(key) != since {
                        patch
                            .documents
                            .insert(key.clone(), self.changes_since(key, since));
                    }
                }
            }
        }
        if !in_place {
            patch.removed = base
                .docs
                .iter()
                .filter(|known| !self.project.definitions.contains_key(&known.key))
                .map(|known| known.key.clone())
                .collect();
            patch.removed.sort();
        }
        if self.project.settings != base.settings {
            patch.settings = Some(self.project.settings);
        }
        if self.project.assets != base.assets {
            patch.assets = Some(self.project.assets.clone());
        }
        if self.project.layout != base.screen {
            patch.screen = self.project.layout.clone();
        }
        if self.selected != base.selected {
            patch.selection = Some(self.selected.clone());
        }
        if self.path != base.path {
            patch.path = Some(self.path.clone());
        }
        let active_area = self.active_area_id().map(str::to_owned);
        if active_area != base.active_area {
            patch.active_area = Some(active_area);
        }
        let history = self.history_counts();
        if history != base.history {
            patch.history = Some(history);
        }
        if self.project.structure_revision() != base.structure {
            patch.structure = Some(self.project.structure_revision());
        }
        if self.project.content_revision() != base.content {
            patch.content = Some(self.project.content_revision());
        }
        if self.project.analysis_revision() != base.analysis {
            patch.analysis = Some(self.project.analysis_revision());
        }
        patch
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::graph::{Command, GraphProject, IdSource};

    fn model() -> GraphModel {
        GraphModel::with_ids(GraphProject::default(), IdSource::sequential())
    }

    fn apply(model: &mut GraphModel, command: Value) -> Applied {
        let command: Command = serde_json::from_value(command).expect("a command");
        model.apply(&command).expect("the command applies")
    }

    fn add(model: &mut GraphModel, node_type: &str) -> String {
        let applied = apply(
            model,
            json!({ "kind": "addNode", "args": { "nodeType": node_type, "position": { "x": 0, "y": 0 } } }),
        );
        applied.result.as_str().expect("an id").to_owned()
    }

    #[test]
    fn adding_a_node_upserts_it_whole_in_the_saved_format() {
        let mut model = model();
        add(&mut model, "add");
        let applied = apply(
            &mut model,
            json!({ "kind": "addNode", "args": { "nodeType": "mul", "position": { "x": 5, "y": 6 } } }),
        );
        let root = &applied.patch.documents[ROOT_KEY];
        assert_eq!(root.upserted_nodes.len(), 1);
        assert_eq!(root.upserted_nodes[0].node_type, "mul");
        assert!(root.removed_node_ids.is_empty());
        assert_eq!(root.revision, model.revision(ROOT_KEY));
        assert!(applied.patch.added.is_empty());
        assert_eq!(
            applied.patch.history,
            Some(HistoryCounts { undo: 2, redo: 0 })
        );
    }

    #[test]
    fn moving_reports_only_the_moved_nodes() {
        let mut model = model();
        let a = add(&mut model, "add");
        add(&mut model, "mul");
        let applied = apply(
            &mut model,
            json!({ "kind": "moveNodes", "args": { "from": { a.clone(): { "x": 0, "y": 0 } }, "offset": { "x": 9, "y": 9 } } }),
        );
        let root = &applied.patch.documents[ROOT_KEY];
        let moved: Vec<&str> = root.upserted_nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(moved, vec![a.as_str()]);
        assert_eq!(
            root.upserted_nodes[0].position,
            crate::graph::Point { x: 9.0, y: 9.0 }
        );
    }

    #[test]
    fn deleting_reports_removed_ids_and_their_links() {
        let mut model = model();
        let a = add(&mut model, "add");
        let b = add(&mut model, "mul");
        apply(
            &mut model,
            json!({ "kind": "connect", "args": { "connection": { "source": a, "sourceHandle": "out", "target": b, "targetHandle": "a" } } }),
        );
        let applied = apply(
            &mut model,
            json!({ "kind": "deleteNodes", "args": { "nodeIds": [a.clone()] } }),
        );
        let root = &applied.patch.documents[ROOT_KEY];
        assert_eq!(root.removed_node_ids, vec![a]);
        assert_eq!(root.removed_edge_ids.len(), 1);
        assert!(root.upserted_nodes.is_empty());
    }

    #[test]
    fn settings_assets_and_selection_are_reported_only_when_they_change() {
        let mut model = model();
        add(&mut model, "add");
        let quiet = apply(
            &mut model,
            json!({ "kind": "selectNodes", "args": { "nodeIds": [] } }),
        );
        assert_eq!(quiet.patch.selection, None);
        let selected = apply(
            &mut model,
            json!({ "kind": "selectNodes", "args": { "nodeIds": ["x"] } }),
        );
        assert_eq!(selected.patch.selection, Some(vec!["x".to_owned()]));
        assert_eq!(selected.patch.settings, None);
        assert_eq!(selected.patch.assets, None);
        let mut settings = model.project().settings;
        settings.timing.fps = 24.0;
        let changed = apply(
            &mut model,
            json!({ "kind": "updateSettings", "args": { "settings": settings } }),
        );
        assert_eq!(changed.patch.settings, Some(model.project().settings));
    }

    #[test]
    fn a_group_is_an_added_document_and_its_removal_a_removed_one() {
        let mut model = model();
        let a = add(&mut model, "add");
        let applied = apply(
            &mut model,
            json!({ "kind": "groupSelection", "args": { "selected": [a] } }),
        );
        assert!(!applied.patch.added.is_empty());
        assert!(applied.patch.removed.is_empty());
        let key = applied
            .patch
            .added
            .keys()
            .next()
            .cloned()
            .expect("a definition");
        let undone = apply(&mut model, json!({ "kind": "undo" }));
        assert_eq!(undone.patch.removed, vec![key]);
    }

    #[test]
    fn a_command_that_changes_nothing_has_an_empty_patch() {
        let mut model = model();
        let applied = apply(
            &mut model,
            json!({ "kind": "selectNodes", "args": { "nodeIds": [] } }),
        );
        assert_eq!(applied.patch, ModelPatch::default());
    }

    #[test]
    fn the_wire_form_carries_result_and_patch() {
        let mut model = model();
        let applied = apply(
            &mut model,
            json!({ "kind": "addNode", "args": { "nodeType": "add", "position": { "x": 0, "y": 0 } } }),
        );
        let wire = applied.to_json().expect("serialises");
        assert!(wire["result"].is_string());
        assert_eq!(
            wire["patch"]["documents"][ROOT_KEY]["nodes"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );
        assert_eq!(wire["patch"]["history"], json!({ "undo": 1, "redo": 0 }));
        assert!(wire["patch"].get("settings").is_none());
    }

    /// A project built apart, with its own ids, as a file saved elsewhere.
    fn other_project() -> (String, String) {
        let mut other = GraphModel::new(GraphProject::default());
        let a = add(&mut other, "add");
        let b = add(&mut other, "mul");
        let edge = apply(
            &mut other,
            json!({ "kind": "connect", "args": { "connection": { "source": a.clone(), "sourceHandle": "out", "target": b.clone(), "targetHandle": "a" } } }),
        );
        assert_eq!(edge.result, json!(true));
        let edge_id = other.root().edges()[0].id.clone();
        (other.project().to_json(), edge_id)
    }

    #[test]
    fn removals_after_a_load_over_an_open_project_are_reported() {
        let mut model = model();
        let a = add(&mut model, "add");
        let b = add(&mut model, "mul");
        apply(
            &mut model,
            json!({ "kind": "connect", "args": { "connection": { "source": a.clone(), "sourceHandle": "out", "target": b.clone(), "targetHandle": "a" } } }),
        );
        let (file, file_edge) = other_project();
        apply(
            &mut model,
            json!({ "kind": "loadFromString", "args": { "text": file } }),
        );
        let node = model
            .root()
            .nodes()
            .iter()
            .find(|n| n.deletable())
            .expect("a deletable node")
            .id
            .clone();

        let removed_edge = apply(
            &mut model,
            json!({ "kind": "deleteNodes", "args": { "nodeIds": [], "edgeIds": [file_edge.clone()] } }),
        );
        let root = &removed_edge.patch.documents[ROOT_KEY];
        assert_eq!(root.removed_edge_ids, vec![file_edge]);
        assert!(model.root().edges().is_empty());

        let removed_node = apply(
            &mut model,
            json!({ "kind": "deleteNodes", "args": { "nodeIds": [node.clone()] } }),
        );
        assert_eq!(
            removed_node.patch.documents[ROOT_KEY].removed_node_ids,
            vec![node]
        );
    }

    #[test]
    fn a_load_over_an_open_project_reports_new_links_as_upserted() {
        let mut model = model();
        add(&mut model, "add");
        let (file, _) = other_project();
        apply(
            &mut model,
            json!({ "kind": "loadFromString", "args": { "text": file } }),
        );
        let a = add(&mut model, "add");
        let b = add(&mut model, "mul");
        let added = apply(
            &mut model,
            json!({ "kind": "connect", "args": { "connection": { "source": a, "sourceHandle": "out", "target": b, "targetHandle": "a" } } }),
        );
        let root = &added.patch.documents[ROOT_KEY];
        assert_eq!(root.upserted_edges.len(), 1);
        assert_eq!(root.revision, model.revision(ROOT_KEY));
    }

    const ROOT_KEY: &str = crate::graph::ROOT_ID;
}
