use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use indexmap::IndexMap;
use std::cell::RefCell;
use std::rc::Rc;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};

use super::ids::IdSource;
use super::revisions::ChangeTracker;
use super::settings::ProjectSettings;
use crate::library::{self, LibraryEntry, SharedFacts};
use crate::types::{GroupHandleDef, InputValue, NodeData, TypeVariable};

/// Key of the root document inside `definitions`.
pub const ROOT_ID: &str = "__root__";

#[derive(
    ts_rs::TS, Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[ts(optional_fields)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// A document's camera: pan offset and zoom.
#[derive(
    ts_rs::TS, Clone, Copy, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[ts(optional_fields)]
pub struct Viewport {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

/// How a color widget edits one color mode: the space it works in and the
/// group inputs that hold its components.
#[derive(ts_rs::TS, Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[ts(optional_fields)]
pub struct ColorWidgetMode {
    pub space: String,
    pub components: [String; 3],
}

/// A widget drawn on the nodes of a library group, driven by the group's
/// inputs.
#[derive(ts_rs::TS, Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum GroupWidget {
    /// A color picker: `mode` is the input choosing among `modes`.
    Color {
        mode: String,
        modes: BTreeMap<String, ColorWidgetMode>,
    },
}

/// Which side of a group's interface: its inputs, or its outputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum GroupSide {
    Input,
    Output,
}

#[derive(ts_rs::TS, Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[ts(optional_fields)]
#[serde(rename_all = "camelCase")]
pub struct GroupRef {
    /// The key in `definitions` of the subgraph the group node runs.
    pub definition_ref: String,
    /// Whether the subgraph is read-only from this node.
    pub locked: bool,
}

pub const GROUP_INPUT: &str = "group-input";
pub const GROUP_OUTPUT: &str = "group-output";
pub const NODE_GROUP: &str = "node-group";
pub const FRAG_OUTPUT: &str = "frag-output";
pub const REROUTE: &str = "reroute";

#[derive(ts_rs::TS, Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[ts(optional_fields)]
pub struct GraphNode {
    pub id: String,
    #[serde(rename = "type")]
    pub node_type: String,
    pub data: NodeData,
    pub position: Point,
    /// Present on group nodes only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<GroupRef>,
    /// The frame node of the same document this node is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
}

impl GraphNode {
    pub fn new(id: impl Into<String>, node_type: impl Into<String>, position: Point) -> Self {
        Self {
            id: id.into(),
            node_type: node_type.into(),
            data: NodeData::default(),
            position,
            group: None,
            frame: None,
        }
    }

    pub fn is(&self, node_type: &str) -> bool {
        self.node_type == node_type
    }

    pub fn definition_ref(&self) -> Option<&str> {
        self.group.as_ref().map(|g| g.definition_ref.as_str())
    }

    /// The side of its group's interface a boundary node shows, if it's one.
    pub fn side(&self) -> Option<GroupSide> {
        match self.node_type.as_str() {
            GROUP_INPUT => Some(GroupSide::Input),
            GROUP_OUTPUT => Some(GroupSide::Output),
            _ => None,
        }
    }

    pub fn deletable(&self) -> bool {
        self.node_type != FRAG_OUTPUT
    }
}

/// A link from an output handle to an input handle of the same document.
#[derive(
    ts_rs::TS, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema,
)]
#[ts(optional_fields)]
#[serde(rename_all = "camelCase")]
pub struct GraphEdge {
    pub id: String,
    pub source: String,
    pub target: String,
    pub source_handle: String,
    pub target_handle: String,
}

/// A link to make, before it has an id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub source: String,
    pub source_handle: String,
    pub target: String,
    pub target_handle: String,
}

impl Connection {
    pub fn new(
        source: impl Into<String>,
        source_handle: impl Into<String>,
        target: impl Into<String>,
        target_handle: impl Into<String>,
    ) -> Self {
        Self {
            source: source.into(),
            source_handle: source_handle.into(),
            target: target.into(),
            target_handle: target_handle.into(),
        }
    }

    pub fn into_edge(self, id: impl Into<String>) -> GraphEdge {
        GraphEdge {
            id: id.into(),
            source: self.source,
            target: self.target,
            source_handle: self.source_handle,
            target_handle: self.target_handle,
        }
    }
}

impl From<&GraphEdge> for Connection {
    fn from(e: &GraphEdge) -> Self {
        Connection::new(&e.source, &e.source_handle, &e.target, &e.target_handle)
    }
}

/// One level of the project: the root graph, or a group's definition.
///
/// Nodes and edges are changed only through the methods below, which keep the
/// lookups current and record what changed for the project's revisions and
/// type invalidation. The metadata fields are readable; their writes go through
/// `edit_meta`, which records the change.
#[derive(ts_rs::TS, Clone, Debug, PartialEq, Serialize)]
#[ts(optional_fields)]
#[serde(rename_all = "camelCase")]
pub struct GraphDocument {
    nodes: Vec<GraphNode>,
    edges: Vec<GraphEdge>,
    /// Shared display label of all instances of this group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<Viewport>,
    /// Types the group's sockets share, each group node deciding which.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub type_variables: Vec<TypeVariable>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<GroupHandleDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<GroupHandleDef>,
    /// What a group's inputs hold on group nodes until edited, by input id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, InputValue>,
    /// The menu category a group imported from a groups bundle was listed under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Set on library groups only; never saved.
    #[serde(skip)]
    pub widget: Option<GroupWidget>,
    #[serde(skip)]
    index: Derived<DocIndex>,
    #[serde(skip)]
    changes: Derived<ChangeSet>,
}

/// A project's documents by definition key, in the project's order. Looked up on every
/// resolution, so hashed with the same fast hasher as the rest of the model.
///
/// The standard library's documents are shared between projects as `Arc`s. Taking a
/// mutable reference to one copies it first (`Arc::make_mut`), so a pass over every
/// document through `values_mut` or `iter_mut` copies all the shared ones: passes
/// that touch only some documents look for those first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DefinitionMap(IndexMap<String, Arc<GraphDocument>, rustc_hash::FxBuildHasher>);

impl DefinitionMap {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }

    pub(crate) fn index_of(&self, key: &str) -> Option<usize> {
        self.0.get_index_of(key)
    }

    pub fn get(&self, key: &str) -> Option<&GraphDocument> {
        self.0.get(key).map(|doc| &**doc)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut GraphDocument> {
        self.0.get_mut(key).map(Arc::make_mut)
    }

    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.0.keys()
    }

    pub fn values(&self) -> impl Iterator<Item = &GraphDocument> {
        self.0.values().map(|doc| &**doc)
    }

    pub fn iter(&self) -> DefinitionIter<'_> {
        DefinitionIter(self.0.iter())
    }

    /// Each document as it can be held elsewhere without copying it.
    pub fn iter_shared(&self) -> impl Iterator<Item = (&String, &Arc<GraphDocument>)> {
        self.0.iter()
    }

    /// Each document, with what's known of the ones shared with the library.
    pub(crate) fn iter_with_facts(
        &self,
    ) -> impl Iterator<
        Item = (
            &String,
            &GraphDocument,
            Option<&'static crate::library::SharedFacts>,
        ),
    > {
        self.0
            .iter()
            .map(|(key, doc)| (key, &**doc, crate::library::shared_facts(key, doc)))
    }

    /// Whether `key`'s document is still the standard library's own.
    pub fn is_librarys(&self, key: &str) -> bool {
        self.0
            .get(key)
            .is_some_and(|doc| crate::library::shared_facts(key, doc).is_some())
    }

    /// What holds of `key`'s document while it is still the standard library's own.
    pub(crate) fn facts_of(&self, key: &str) -> Option<&'static crate::library::SharedFacts> {
        let (key, doc) = self.0.get_key_value(key)?;
        crate::library::shared_facts(key, doc)
    }

    pub(crate) fn facts_at(&self, at: usize) -> Option<&'static crate::library::SharedFacts> {
        let (key, doc) = self.0.get_index(at)?;
        crate::library::shared_facts(key, doc)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut GraphDocument> {
        self.0.values_mut().map(Arc::make_mut)
    }

    /// The documents that aren't the standard library's own, mutably: a pass over them copies
    /// no shared library document.
    pub fn own_values_mut(&mut self) -> impl Iterator<Item = &mut GraphDocument> {
        self.0
            .iter_mut()
            .filter(|(key, doc)| crate::library::shared_facts(key, doc).is_none())
            .map(|(_, doc)| Arc::make_mut(doc))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&String, &mut GraphDocument)> {
        self.0
            .iter_mut()
            .map(|(key, doc)| (key, Arc::make_mut(doc)))
    }

    pub fn insert(&mut self, key: String, doc: GraphDocument) {
        self.insert_shared(key, Arc::new(doc));
    }

    pub fn shift_remove(&mut self, key: &str) {
        self.0.shift_remove(key);
    }

    /// Adds a document held elsewhere too, as it is: it's not copied until changed.
    pub fn insert_shared(&mut self, key: String, mut doc: Arc<GraphDocument>) {
        // One that takes another's place is read whole by the next sync, as a new one always is.
        if self.0.contains_key(&key) {
            Arc::make_mut(&mut doc).mark_whole();
        }
        self.0.insert(key, doc);
    }

    #[cfg(test)]
    pub(crate) fn shared(&self, key: &str) -> Option<&Arc<GraphDocument>> {
        self.0.get(key)
    }

    pub(crate) fn get_index(&self, at: usize) -> Option<(&String, &GraphDocument)> {
        self.0.get_index(at).map(|(key, doc)| (key, &**doc))
    }

    /// The document at `at`'s changes since they were last taken. A shared document has
    /// none, so it's copied only when it has some.
    pub(crate) fn take_changes_at(&mut self, at: usize) -> ChangeSet {
        match self.0.get_index(at) {
            Some((_, doc)) if doc.has_changes() => {}
            _ => return ChangeSet::default(),
        }
        self.0
            .get_index_mut(at)
            .map(|(_, doc)| Arc::make_mut(doc).take_changes())
            .unwrap_or_default()
    }

    /// The document at `key`, created empty if there is none.
    pub(crate) fn get_or_default_mut(&mut self, key: &str) -> &mut GraphDocument {
        let at = match self.0.get_index_of(key) {
            Some(at) => at,
            None => {
                self.0
                    .insert(key.to_owned(), Arc::new(GraphDocument::default()));
                self.0.len() - 1
            }
        };
        Arc::make_mut(&mut self.0[at])
    }

    /// Makes the next sync read every document that takes another's place whole. One that is
    /// still the same shared document as in `previous` has a record of its content, and one
    /// `previous` lacks has no record, so it's read whole anyway: marking either would copy it.
    pub(crate) fn mark_whole_unless_shared_with(&mut self, previous: &DefinitionMap) {
        for (key, doc) in self.0.iter_mut() {
            if previous
                .0
                .get(key)
                .is_some_and(|old| !Arc::ptr_eq(old, doc))
            {
                Arc::make_mut(doc).mark_whole();
            }
        }
    }

    pub(crate) fn into_shared(self) -> impl Iterator<Item = (String, Arc<GraphDocument>)> {
        self.0.into_iter()
    }
}

/// A project's documents in its order, as `DefinitionMap::iter` yields them.
pub struct DefinitionIter<'a>(indexmap::map::Iter<'a, String, Arc<GraphDocument>>);

impl<'a> Iterator for DefinitionIter<'a> {
    type Item = (&'a String, &'a GraphDocument);

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(|(key, doc)| (key, &**doc))
    }
}

impl<'a> IntoIterator for &'a DefinitionMap {
    type Item = (&'a String, &'a GraphDocument);
    type IntoIter = DefinitionIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<Q: ?Sized + std::hash::Hash + indexmap::Equivalent<String>> std::ops::Index<&Q>
    for DefinitionMap
{
    type Output = GraphDocument;

    fn index(&self, key: &Q) -> &GraphDocument {
        &self.0[key]
    }
}

impl FromIterator<(String, GraphDocument)> for DefinitionMap {
    fn from_iter<I: IntoIterator<Item = (String, GraphDocument)>>(iter: I) -> Self {
        Self(
            iter.into_iter()
                .map(|(key, doc)| (key, Arc::new(doc)))
                .collect(),
        )
    }
}

impl FromIterator<(String, Arc<GraphDocument>)> for DefinitionMap {
    fn from_iter<I: IntoIterator<Item = (String, Arc<GraphDocument>)>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl Serialize for DefinitionMap {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.iter())
    }
}

impl<'de> Deserialize<'de> for DefinitionMap {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        IndexMap::<String, GraphDocument, rustc_hash::FxBuildHasher>::deserialize(deserializer)
            .map(Self::from_iter)
    }
}

impl JsonSchema for DefinitionMap {
    /// The map is written out where it's used, as the saved format has it.
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        <IndexMap<String, GraphDocument, rustc_hash::FxBuildHasher>>::schema_name()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        <IndexMap<String, GraphDocument, rustc_hash::FxBuildHasher>>::json_schema(generator)
    }
}

/// The fields a document is read from. Its index is built from them on the way in.
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct DocumentFields {
    nodes: Vec<GraphNode>,
    edges: Vec<GraphEdge>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    locked: bool,
    #[serde(default)]
    viewport: Option<Viewport>,
    #[serde(default)]
    type_variables: Vec<TypeVariable>,
    #[serde(default)]
    inputs: Vec<GroupHandleDef>,
    #[serde(default)]
    outputs: Vec<GroupHandleDef>,
    #[serde(default)]
    defaults: BTreeMap<String, InputValue>,
    #[serde(default)]
    category: Option<String>,
}

impl From<DocumentFields> for GraphDocument {
    fn from(f: DocumentFields) -> Self {
        let mut doc = Self::from_parts(f.nodes, f.edges);
        doc.label = f.label;
        doc.locked = f.locked;
        doc.viewport = f.viewport;
        doc.type_variables = f.type_variables;
        doc.inputs = f.inputs;
        doc.outputs = f.outputs;
        doc.defaults = f.defaults;
        doc.category = f.category;
        doc
    }
}

impl JsonSchema for GraphDocument {
    fn schema_name() -> Cow<'static, str> {
        "GraphDocument".into()
    }

    /// The saved form is the one `Deserialize` reads through.
    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        DocumentFields::json_schema(generator)
    }
}

impl<'de> Deserialize<'de> for GraphDocument {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        DocumentFields::deserialize(deserializer).map(Self::from)
    }
}

/// Derived state a document keeps beside its content: a copy or a comparison
/// ignores it, so documents with equal content are equal.
#[derive(Clone, Debug, Default)]
struct Derived<T>(T);

impl<T> PartialEq for Derived<T> {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl<T> std::ops::Deref for Derived<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> std::ops::DerefMut for Derived<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

/// Positions of a document's nodes and edges, by id, and the edges by endpoint.
#[derive(Clone, Debug, Default)]
struct DocIndex {
    nodes: FxHashMap<String, usize>,
    edges: FxHashMap<String, usize>,
    /// Ids of the edges into a node, and out of it.
    incoming: FxHashMap<String, Vec<String>>,
    outgoing: FxHashMap<String, Vec<String>>,
}

/// What changed in a document since its changes were last taken.
///
/// `all` marks a document that was built or read whole: the project treats
/// every one of its nodes as new, since it can't tell what it replaced.
#[derive(Clone, Debug, Default)]
pub(crate) struct ChangeSet {
    pub(crate) all: bool,
    /// Nodes added or changed, whether their position or their content.
    pub(crate) nodes: BTreeSet<String>,
    pub(crate) removed_nodes: BTreeSet<String>,
    pub(crate) edges: BTreeSet<String>,
    pub(crate) removed_edges: BTreeSet<String>,
    /// Nodes whose types an edit can change: the ones with changed content,
    /// and the ends of links added, removed or moved.
    pub(crate) retype: BTreeSet<String>,
    /// The metadata changed, which the definition's nodes and instances resolve through.
    pub(crate) meta: bool,
    /// Something besides nodes' positions, input values and curves changed:
    /// what types, zones and links are derived from.
    pub(crate) structure: bool,
    /// Something besides nodes' positions changed.
    pub(crate) content: bool,
    /// The nodes and inputs whose stored value changed, by id.
    pub(crate) inputs: BTreeSet<(String, String)>,
    /// An input got a stored value where it had none, or lost the one it had.
    pub(crate) presence: bool,
}

impl ChangeSet {
    pub(crate) fn is_empty(&self) -> bool {
        !self.all
            && self.nodes.is_empty()
            && self.removed_nodes.is_empty()
            && self.edges.is_empty()
            && self.removed_edges.is_empty()
            && self.retype.is_empty()
            && !self.meta
    }

    fn structural(&mut self) {
        self.structure = true;
        self.content = true;
    }
}

/// The metadata of a document, for `GraphDocument::edit_meta`.
pub struct DocumentMeta<'a> {
    pub label: &'a mut Option<String>,
    pub locked: &'a mut bool,
    pub type_variables: &'a mut Vec<TypeVariable>,
    pub inputs: &'a mut Vec<GroupHandleDef>,
    pub outputs: &'a mut Vec<GroupHandleDef>,
    pub defaults: &'a mut BTreeMap<String, InputValue>,
}

/// Whether two nodes differ in anything but their position.
fn same_content(a: &GraphNode, b: &GraphNode) -> bool {
    a.node_type == b.node_type && a.data == b.data && a.group == b.group && a.frame == b.frame
}

/// Records what an edit changed of a node, `before` being the node as it was.
fn record_node_change(changes: &mut ChangeSet, mut before: GraphNode, after: &mut GraphNode) {
    let values = std::mem::take(&mut after.data.values);
    let curve = after.data.curve.take();
    let values_before = std::mem::take(&mut before.data.values);
    let curve_before = before.data.curve.take();
    before.position = after.position;
    let structural = before != *after;
    after.data.values = values;
    after.data.curve = curve;
    if structural {
        changes.structural();
    } else if values_before != after.data.values || curve_before != after.data.curve {
        changes.content = true;
    }
    for input in values_before.keys().chain(after.data.values.keys()) {
        if values_before.get(input) != after.data.values.get(input) {
            changes.inputs.insert((after.id.clone(), input.clone()));
            changes.presence |=
                values_before.contains_key(input) != after.data.values.contains_key(input);
        }
    }
}

impl Default for GraphDocument {
    /// A new document is read whole by the project, which is what `changes.all` says.
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            edges: Vec::new(),
            label: None,
            locked: false,
            viewport: None,
            type_variables: Vec::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            defaults: BTreeMap::new(),
            category: None,
            widget: None,
            index: Derived::default(),
            changes: Derived(ChangeSet {
                all: true,
                ..ChangeSet::default()
            }),
        }
    }
}

impl GraphDocument {
    /// A document holding these nodes and edges, in this order.
    pub fn from_parts(nodes: Vec<GraphNode>, edges: Vec<GraphEdge>) -> Self {
        let mut doc = Self {
            nodes,
            edges,
            ..Self::default()
        };
        doc.rebuild_index();
        doc
    }

    /// The document without its nodes, links and viewport.
    pub(crate) fn metadata(&self) -> GraphDocument {
        GraphDocument {
            label: self.label.clone(),
            locked: self.locked,
            type_variables: self.type_variables.clone(),
            inputs: self.inputs.clone(),
            outputs: self.outputs.clone(),
            defaults: self.defaults.clone(),
            category: self.category.clone(),
            widget: self.widget.clone(),
            ..GraphDocument::default()
        }
    }

    /// This document's metadata with `nodes` and `edges`.
    pub(crate) fn with_content(
        &self,
        nodes: Vec<GraphNode>,
        edges: Vec<GraphEdge>,
    ) -> GraphDocument {
        let mut doc = self.metadata();
        doc.nodes = nodes;
        doc.edges = edges;
        doc.rebuild_index();
        doc
    }

    fn rebuild_index(&mut self) {
        let mut index = DocIndex::default();
        for (at, node) in self.nodes.iter().enumerate() {
            index.nodes.insert(node.id.clone(), at);
        }
        for (at, edge) in self.edges.iter().enumerate() {
            index.edges.insert(edge.id.clone(), at);
            index
                .incoming
                .entry(edge.target.clone())
                .or_default()
                .push(edge.id.clone());
            index
                .outgoing
                .entry(edge.source.clone())
                .or_default()
                .push(edge.id.clone());
        }
        self.index = Derived(index);
    }

    pub fn nodes(&self) -> &[GraphNode] {
        &self.nodes
    }

    pub fn edges(&self) -> &[GraphEdge] {
        &self.edges
    }

    pub fn node(&self, id: &str) -> Option<&GraphNode> {
        let at = *self.index.nodes.get(id)?;
        self.nodes.get(at)
    }

    /// The position of the node with this id in `nodes()`.
    pub fn node_index(&self, id: &str) -> Option<usize> {
        self.index.nodes.get(id).copied()
    }

    /// The position in `nodes()` of a node borrowed from it, found from its
    /// address so a hot lookup hashes nothing; `None` for a node of another document.
    pub fn index_of(&self, node: &GraphNode) -> Option<usize> {
        let size = std::mem::size_of::<GraphNode>();
        let base = self.nodes.as_ptr() as usize;
        let offset = (std::ptr::from_ref(node) as usize).checked_sub(base)?;
        let at = offset / size;
        (offset % size == 0 && at < self.nodes.len()).then_some(at)
    }

    /// The position in `edges()` of a link borrowed from it, found from its address so
    /// nothing is hashed; `None` for a link of another document.
    pub fn edge_index_of(&self, edge: &GraphEdge) -> Option<usize> {
        let size = std::mem::size_of::<GraphEdge>();
        let base = self.edges.as_ptr() as usize;
        let offset = (std::ptr::from_ref(edge) as usize).checked_sub(base)?;
        let at = offset / size;
        (offset % size == 0 && at < self.edges.len()).then_some(at)
    }

    /// The position of the link with this id in `edges()`.
    pub fn edge_position(&self, id: &str) -> Option<usize> {
        self.index.edges.get(id).copied()
    }

    pub fn has_node(&self, id: &str) -> bool {
        self.index.nodes.contains_key(id)
    }

    pub fn edge(&self, id: &str) -> Option<&GraphEdge> {
        let at = *self.index.edges.get(id)?;
        self.edges.get(at)
    }

    pub fn edges_into<'a>(&'a self, node: &'a str) -> impl Iterator<Item = &'a GraphEdge> + 'a {
        self.index
            .incoming
            .get(node)
            .into_iter()
            .flatten()
            .filter_map(|id| self.edge(id))
    }

    pub fn edges_from<'a>(&'a self, node: &'a str) -> impl Iterator<Item = &'a GraphEdge> + 'a {
        self.index
            .outgoing
            .get(node)
            .into_iter()
            .flatten()
            .filter_map(|id| self.edge(id))
    }

    /// Adds a node at the end of the document. Its id must not be in use.
    pub fn add_node(&mut self, node: GraphNode) {
        debug_assert!(!self.has_node(&node.id), "node ids are unique");
        let id = node.id.clone();
        self.index.nodes.insert(id.clone(), self.nodes.len());
        self.nodes.push(node);
        self.changes.nodes.insert(id.clone());
        self.changes.retype.insert(id);
        self.changes.structural();
    }

    /// Removes the nodes with these ids. Their links are the caller's to remove.
    pub fn remove_nodes<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) {
        let gone: FxHashSet<&str> = ids.into_iter().filter(|id| self.has_node(id)).collect();
        if gone.is_empty() {
            return;
        }
        let first = self
            .nodes
            .iter()
            .position(|n| gone.contains(n.id.as_str()))
            .unwrap_or(0);
        let changes = &mut self.changes;
        changes.structural();
        self.nodes.retain(|n| {
            let keep = !gone.contains(n.id.as_str());
            if !keep {
                changes.removed_nodes.insert(n.id.clone());
                changes.nodes.remove(&n.id);
                changes.retype.insert(n.id.clone());
            }
            keep
        });
        for id in &gone {
            self.index.nodes.remove(*id);
        }
        self.reposition_nodes(first);
    }

    fn reposition_nodes(&mut self, from: usize) {
        for at in from..self.nodes.len() {
            if let Some(slot) = self.index.nodes.get_mut(&self.nodes[at].id) {
                *slot = at;
            }
        }
    }

    /// Keeps the nodes `keep` accepts, in order, removing the others.
    pub fn retain_nodes(&mut self, mut keep: impl FnMut(&GraphNode) -> bool) {
        let gone: Vec<String> = self
            .nodes
            .iter()
            .filter(|n| !keep(n))
            .map(|n| n.id.clone())
            .collect();
        self.remove_nodes(gone.iter().map(String::as_str));
    }

    /// Keeps the links `keep` accepts, in order, removing the others.
    pub fn retain_edges(&mut self, mut keep: impl FnMut(&GraphEdge) -> bool) {
        let gone: Vec<String> = self
            .edges
            .iter()
            .filter(|e| !keep(e))
            .map(|e| e.id.clone())
            .collect();
        self.remove_edges(gone.iter().map(String::as_str));
    }

    pub fn add_nodes(&mut self, nodes: impl IntoIterator<Item = GraphNode>) {
        for node in nodes {
            self.add_node(node);
        }
    }

    pub fn add_edges(&mut self, edges: impl IntoIterator<Item = GraphEdge>) {
        for edge in edges {
            self.add_edge(edge);
        }
    }

    /// Edits the node `id` through `f`, recording a content change. Returns
    /// `None` when there's no such node.
    pub fn edit_node<R>(&mut self, id: &str, f: impl FnOnce(&mut GraphNode) -> R) -> Option<R> {
        let at = *self.index.nodes.get(id)?;
        let node = self.nodes.get_mut(at)?;
        let before = node.clone();
        let result = f(node);
        debug_assert_eq!(node.id, id, "an edit keeps the node's id");
        record_node_change(&mut self.changes, before, node);
        self.changes.nodes.insert(id.to_owned());
        self.changes.retype.insert(id.to_owned());
        Some(result)
    }

    /// The nodes, for changing before the document joins a project. A document
    /// that's not in one yet is read whole when it's added, so these changes
    /// need no record. Changing ids or edges through this would break the lookups.
    pub(crate) fn nodes_mut_unrecorded(&mut self) -> &mut [GraphNode] {
        &mut self.nodes
    }

    /// Edits every node through `f`, recording a content change for each.
    pub fn edit_all_nodes(&mut self, mut f: impl FnMut(&mut GraphNode)) {
        self.changes.structural();
        for node in &mut self.nodes {
            f(node);
            self.changes.nodes.insert(node.id.clone());
            self.changes.retype.insert(node.id.clone());
        }
    }

    /// Edits the nodes `select` accepts through `f`, recording a content change for each.
    pub fn edit_nodes_where(
        &mut self,
        select: impl Fn(&GraphNode) -> bool,
        mut f: impl FnMut(&mut GraphNode),
    ) {
        let ids: Vec<String> = self
            .nodes
            .iter()
            .filter(|n| select(n))
            .map(|n| n.id.clone())
            .collect();
        for id in ids {
            self.edit_node(&id, &mut f);
        }
    }

    /// Moves the node `id`, recording a geometry-only change: nothing a type
    /// depends on. Returns false when there's no such node.
    pub fn set_position(&mut self, id: &str, at: Point) -> bool {
        let Some(&index) = self.index.nodes.get(id) else {
            return false;
        };
        let Some(node) = self.nodes.get_mut(index) else {
            return false;
        };
        if node.position != at {
            node.position = at;
            self.changes.nodes.insert(id.to_owned());
        }
        true
    }

    /// Adds a link at the end of the document. Its id must not be in use.
    pub fn add_edge(&mut self, edge: GraphEdge) {
        debug_assert!(self.edge(&edge.id).is_none(), "edge ids are unique");
        self.index.edges.insert(edge.id.clone(), self.edges.len());
        self.index
            .incoming
            .entry(edge.target.clone())
            .or_default()
            .push(edge.id.clone());
        self.index
            .outgoing
            .entry(edge.source.clone())
            .or_default()
            .push(edge.id.clone());
        // A node's types read the links into it, never the links out of it.
        self.changes.retype.insert(edge.target.clone());
        self.changes.edges.insert(edge.id.clone());
        self.changes.structural();
        self.edges.push(edge);
    }

    /// Removes the links with these ids.
    pub fn remove_edges<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) {
        let gone: FxHashSet<&str> = ids
            .into_iter()
            .filter(|id| self.edge(id).is_some())
            .collect();
        if gone.is_empty() {
            return;
        }
        let first = self
            .edges
            .iter()
            .position(|e| gone.contains(e.id.as_str()))
            .unwrap_or(0);
        let changes = &mut self.changes;
        changes.structural();
        let index = &mut self.index;
        self.edges.retain(|e| {
            if !gone.contains(e.id.as_str()) {
                return true;
            }
            changes.removed_edges.insert(e.id.clone());
            changes.edges.remove(&e.id);
            changes.retype.insert(e.source.clone());
            changes.retype.insert(e.target.clone());
            index.edges.remove(&e.id);
            unlink(&mut index.incoming, &e.target, &e.id);
            unlink(&mut index.outgoing, &e.source, &e.id);
            false
        });
        for at in first..self.edges.len() {
            if let Some(slot) = self.index.edges.get_mut(&self.edges[at].id) {
                *slot = at;
            }
        }
    }

    /// Edits the link `id` through `f`, recording a change to it and to both its
    /// ends. Returns `None` when there's no such link.
    pub fn edit_edge<R>(&mut self, id: &str, f: impl FnOnce(&mut GraphEdge) -> R) -> Option<R> {
        let at = *self.index.edges.get(id)?;
        let edge = self.edges.get_mut(at)?;
        let before = (edge.source.clone(), edge.target.clone());
        let result = f(edge);
        debug_assert_eq!(edge.id, id, "an edit keeps the link's id");
        let after = (edge.source.clone(), edge.target.clone());
        if before != after {
            unlink(&mut self.index.incoming, &before.1, id);
            unlink(&mut self.index.outgoing, &before.0, id);
            self.index
                .incoming
                .entry(after.1.clone())
                .or_default()
                .push(id.to_owned());
            self.index
                .outgoing
                .entry(after.0.clone())
                .or_default()
                .push(id.to_owned());
        }
        for end in [before.0, before.1, after.0, after.1] {
            self.changes.retype.insert(end);
        }
        self.changes.edges.insert(id.to_owned());
        self.changes.structural();
        Some(result)
    }

    /// Edits the handles of one side of the interface through `f`, recording a metadata change.
    pub fn edit_interface<R>(
        &mut self,
        side: GroupSide,
        f: impl FnOnce(&mut Vec<GroupHandleDef>) -> R,
    ) -> R {
        self.edit_meta(|meta| {
            f(match side {
                GroupSide::Input => meta.inputs,
                GroupSide::Output => meta.outputs,
            })
        })
    }

    /// Edits the metadata through `f`, recording a metadata change.
    pub fn edit_meta<R>(&mut self, f: impl FnOnce(DocumentMeta<'_>) -> R) -> R {
        let result = f(DocumentMeta {
            label: &mut self.label,
            locked: &mut self.locked,
            type_variables: &mut self.type_variables,
            inputs: &mut self.inputs,
            outputs: &mut self.outputs,
            defaults: &mut self.defaults,
        });
        self.changes.meta = true;
        self.changes.structural();
        result
    }

    /// Replaces the nodes, links and metadata with `next`'s, recording only what
    /// differs. The camera and the library widget stay as they are.
    pub(crate) fn replace_content(&mut self, next: GraphDocument) {
        let GraphDocument {
            nodes,
            edges,
            label,
            locked,
            type_variables,
            inputs,
            outputs,
            defaults,
            category,
            ..
        } = next;
        let changes = &mut self.changes;

        let before: FxHashMap<&str, &GraphNode> =
            self.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let after: FxHashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        for node in &nodes {
            match before.get(node.id.as_str()) {
                Some(old) if old == &node => {}
                Some(old) => {
                    changes.nodes.insert(node.id.clone());
                    if !same_content(old, node) {
                        changes.retype.insert(node.id.clone());
                        let mut node = node.clone();
                        record_node_change(changes, (*old).clone(), &mut node);
                    }
                }
                None => {
                    changes.nodes.insert(node.id.clone());
                    changes.retype.insert(node.id.clone());
                    changes.structural();
                }
            }
        }
        for node in &self.nodes {
            if !after.contains(node.id.as_str()) {
                changes.structural();
                changes.removed_nodes.insert(node.id.clone());
                changes.retype.insert(node.id.clone());
            }
        }

        let before: FxHashMap<&str, &GraphEdge> =
            self.edges.iter().map(|e| (e.id.as_str(), e)).collect();
        let after: FxHashSet<&str> = edges.iter().map(|e| e.id.as_str()).collect();
        for edge in &edges {
            match before.get(edge.id.as_str()) {
                Some(old) if *old == edge => {}
                Some(old) => {
                    changes.structural();
                    changes.edges.insert(edge.id.clone());
                    for end in [&old.source, &old.target, &edge.source, &edge.target] {
                        changes.retype.insert(end.clone());
                    }
                }
                None => {
                    changes.structural();
                    changes.edges.insert(edge.id.clone());
                    changes.retype.insert(edge.source.clone());
                    changes.retype.insert(edge.target.clone());
                }
            }
        }
        for edge in &self.edges {
            if !after.contains(edge.id.as_str()) {
                changes.structural();
                changes.removed_edges.insert(edge.id.clone());
                changes.retype.insert(edge.source.clone());
                changes.retype.insert(edge.target.clone());
            }
        }

        if self.label != label
            || self.locked != locked
            || self.type_variables != type_variables
            || self.inputs != inputs
            || self.outputs != outputs
            || self.defaults != defaults
            || self.category != category
        {
            changes.meta = true;
            changes.structural();
        }
        self.label = label;
        self.locked = locked;
        self.type_variables = type_variables;
        self.inputs = inputs;
        self.outputs = outputs;
        self.defaults = defaults;
        self.category = category;
        self.nodes = nodes;
        self.edges = edges;
        self.rebuild_index();
    }

    /// The finished document, for any number of projects to share: without the changes that
    /// made it, which each project would copy it to take.
    pub fn into_shared(mut self) -> Arc<Self> {
        self.take_changes();
        Arc::new(self)
    }

    /// Whether what changed since the last sync can change which documents its group nodes
    /// refer to: anything but nodes' positions, input values and curves.
    pub(crate) fn changed_structure(&self) -> bool {
        self.changes.all || self.changes.structure
    }

    pub(crate) fn has_changes(&self) -> bool {
        !self.changes.is_empty()
    }

    /// Hands over what changed since the last call.
    pub(crate) fn take_changes(&mut self) -> ChangeSet {
        std::mem::take(&mut *self.changes)
    }

    /// Makes the next sync read the document whole, as it does a new one: for
    /// a document that replaces another's content.
    pub(crate) fn mark_whole(&mut self) {
        self.changes.all = true;
    }

    pub fn interface(&self, side: GroupSide) -> &[GroupHandleDef] {
        match side {
            GroupSide::Input => &self.inputs,
            GroupSide::Output => &self.outputs,
        }
    }

    /// Definitions referenced by the group nodes of the document.
    pub fn group_refs(&self) -> impl Iterator<Item = &str> {
        self.nodes.iter().filter_map(GraphNode::definition_ref)
    }

    /// The Group Output node a group output is linked on, else the first one.
    pub fn output_node_of(&self, handle: &str) -> Option<&GraphNode> {
        let outputs = || self.nodes.iter().filter(|n| n.is(GROUP_OUTPUT));
        outputs()
            .find(|n| self.edges_into(&n.id).any(|e| e.target_handle == handle))
            .or_else(|| outputs().next())
    }
}

/// Drops `edge` from the list of the `node` it's filed under.
fn unlink(table: &mut FxHashMap<String, Vec<String>>, node: &str, edge: &str) {
    if let Some(ids) = table.get_mut(node) {
        ids.retain(|id| id != edge);
        if ids.is_empty() {
            table.remove(node);
        }
    }
}

fn serialize_user_definitions<S: serde::Serializer>(
    definitions: &DefinitionMap,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_map(
        definitions
            .iter()
            .filter(|(key, _)| key.as_str() == ROOT_ID || !crate::library::is_library_ref(key)),
    )
}

/// The whole project: the root in `definitions[ROOT_ID]`, groups beside it.
#[derive(ts_rs::TS, Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[ts(optional_fields)]
pub struct GraphProject {
    /// Library groups are registered here too but never serialised: the app
    /// ships its own.
    #[serde(serialize_with = "serialize_user_definitions")]
    #[ts(as = "std::collections::BTreeMap<String, GraphDocument>")]
    pub definitions: DefinitionMap,
    /// How the project renders. Change it through `set_settings`.
    #[serde(default)]
    pub settings: ProjectSettings,
    /// The editor panels it was saved with. Opaque here: the screen layout is
    /// the editor's to read and write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "unknown")]
    pub layout: Option<serde_json::Value>,
    /// The files the project uses; only their metadata is here. Change it
    /// through `set_assets` or `edit_assets`.
    #[serde(default)]
    pub assets: Vec<crate::assets::Asset>,
    /// Which definition each node is in, by node id, but for the nodes of documents shared with
    /// the library: `definition_ref_of` finds those too.
    #[serde(skip)]
    pub(crate) index: FxHashMap<String, String>,
    #[serde(skip)]
    pub(crate) handles: GroupHandleCache,
    /// Revisions and pending type invalidations, as of the last `reindex`.
    #[serde(skip)]
    pub(crate) tracker: ChangeTracker,
    /// The serialised identity of each node and link, while its record holds.
    #[serde(skip)]
    pub(crate) identities: crate::codegen::IdentityMemo,
    /// Whether the project holds only the library documents its own documents reach, so a
    /// library group it doesn't hold is read from the library (`library_entry_unheld`).
    /// Set by `library::register_reached_replacing` and kept off where groups are left out.
    #[serde(skip)]
    pub(crate) reaches_library: bool,
}

/// The values a group's enum and compiled inputs take, by handle id, that its frame inputs depend on.
pub(crate) type FrameKey = Vec<(String, i64)>;

/// A group definition and the values its frame inputs were found for.
pub(crate) type GroupKey = (String, FrameKey);

/// Each group definition's fallback and frame input handles, remembered until the next sync with changes.
/// It is derived data: copies start empty and it never makes two projects differ.
#[derive(Default)]
pub(crate) struct GroupHandleCache {
    pub(crate) fallbacks: RefCell<FxHashMap<String, Rc<BTreeSet<String>>>>,
    pub(crate) frames: RefCell<FxHashMap<GroupKey, Rc<BTreeSet<String>>>>,
    /// `frames`, with enums left on the variants that fall back.
    pub(crate) eager_frames: RefCell<FxHashMap<GroupKey, Rc<BTreeSet<String>>>>,
    /// Whether a definition, by address, can fall back: see `can_fall_back`.
    pub(crate) falling: RefCell<FxHashMap<usize, bool>>,
    pub(crate) group_descriptors:
        RefCell<FxHashMap<(String, FrameKey), Arc<crate::types::NodeDescriptor>>>,
    /// The group inputs that can pick a Match case, by definition address.
    pub(crate) pickers: RefCell<FxHashMap<usize, Rc<FxHashSet<String>>>>,
    /// Each document's zone analysis, by the document's address, with the
    /// fingerprint of what it was analysed from: it holds while that matches. Also the
    /// document's `born`, revision and a digest of the zone options it was found with, when the
    /// document's key was known: it holds without the fingerprint while those are the same.
    pub(crate) zones: RefCell<FxHashMap<usize, ZoneEntry>>,
    pub(crate) outside_compute: RefCell<FxHashMap<String, OutsideCompute>>,
    /// `zone_options`, with the structure revision it was found at.
    pub(crate) zone_options: RefCell<Option<(u64, Rc<crate::zones::ZoneOptions>)>>,
    /// `zone_options_with_library`, with the structure revision it was found at.
    pub(crate) zone_options_with_library: RefCell<Option<(u64, Rc<crate::zones::ZoneOptions>)>>,
    /// A digest of `zone_options`, with the structure revision it was found at.
    pub(crate) zone_options_digest: RefCell<Option<(u64, u128)>>,
}

/// A document's zone analysis as `Handles::zones` keeps it: the fingerprint, the analysis, the
/// stamp, and the analysis revision the entry was found or last shown to hold at.
pub(crate) type ZoneEntry = (
    u128,
    Rc<crate::zones::ZoneAnalysis>,
    Option<(u64, u64, u128)>,
    u64,
);

/// The places of a document's nodes that need a compute zone, or nest a group, and are in
/// none, with the `doc_stamp` of the document they were found in.
pub(crate) type OutsideCompute = ((u64, u64), Rc<Vec<usize>>);

impl Clone for GroupHandleCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for GroupHandleCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for GroupHandleCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GroupHandleCache")
    }
}

fn cached_handles(
    map: &RefCell<FxHashMap<String, Rc<BTreeSet<String>>>>,
    reference: &str,
) -> Option<Rc<BTreeSet<String>>> {
    map.borrow().get(reference).cloned()
}

fn remember_handles(
    map: &RefCell<FxHashMap<String, Rc<BTreeSet<String>>>>,
    reference: &str,
    handles: Rc<BTreeSet<String>>,
) {
    map.borrow_mut().insert(reference.to_owned(), handles);
}

impl Default for GraphProject {
    /// An empty root holding only the fragment output.
    fn default() -> Self {
        let root = GraphDocument::from_parts(
            vec![GraphNode::new(
                IdSource::Random.next_id(),
                FRAG_OUTPUT,
                Point::new(400.0, 0.0),
            )],
            Vec::new(),
        );
        Self::from_definitions(DefinitionMap::from_iter([(ROOT_ID.to_owned(), root)]))
    }
}

impl GraphProject {
    pub fn from_definitions(definitions: DefinitionMap) -> Self {
        let mut project = Self {
            definitions,
            reaches_library: false,
            settings: ProjectSettings::default(),
            layout: None,
            assets: Vec::new(),
            index: FxHashMap::default(),
            handles: GroupHandleCache::default(),
            tracker: ChangeTracker::default(),
            identities: crate::codegen::IdentityMemo::default(),
        };
        project.reindex();
        project
    }

    /// Brings the lookups, revisions and pending type invalidations up to date
    /// with the documents' recorded changes. Called by the model after every edit.
    pub fn reindex(&mut self) {
        self.sync();
    }

    /// `reindex` after changes to the document `key` alone, which skips the cost of
    /// looking through the others.
    pub(crate) fn reindex_one(&mut self, key: &str) {
        self.sync_one(key);
    }

    /// Whether the edits since the last sync can change which library documents the project
    /// must hold: a document came or went, or one changed beyond nodes' positions, input
    /// values and curves. Nothing else changes which documents its group nodes refer to.
    pub(crate) fn library_may_change(&self) -> bool {
        self.definitions.len() != self.tracker.docs.len()
            || self
                .definitions
                .values()
                .any(GraphDocument::changed_structure)
    }

    /// The nodes, by document, whose refs the edits since the last sync can have changed, when
    /// that is all they changed; `None` when a document came or went or was read whole.
    pub(crate) fn nodes_edited_since_sync(&self) -> Option<Vec<(String, Vec<String>)>> {
        if self.definitions.len() != self.tracker.docs.len() {
            return None;
        }
        let mut edited = Vec::new();
        for (key, doc) in &self.definitions {
            if doc.changes.all {
                return None;
            }
            if doc.changed_structure() {
                let ids = doc.changes.nodes.iter().chain(&doc.changes.retype);
                edited.push((key.clone(), ids.cloned().collect()));
            }
        }
        Some(edited)
    }

    pub fn set_settings(&mut self, settings: ProjectSettings) {
        self.settings = settings;
        self.tracker.pending.clear = true;
    }

    pub fn set_assets(&mut self, assets: Vec<crate::assets::Asset>) {
        self.assets = assets;
        self.tracker.pending.clear = true;
    }

    /// Edits the assets through `f`; every type may depend on them, so all are forgotten.
    pub fn edit_assets<R>(&mut self, f: impl FnOnce(&mut Vec<crate::assets::Asset>) -> R) -> R {
        self.tracker.pending.clear = true;
        f(&mut self.assets)
    }

    pub(crate) fn cached_fallbacks(&self, reference: &str) -> Option<Rc<BTreeSet<String>>> {
        cached_handles(&self.handles.fallbacks, reference)
    }

    pub(crate) fn remember_fallbacks(&self, reference: &str, handles: Rc<BTreeSet<String>>) {
        remember_handles(&self.handles.fallbacks, reference, handles);
    }

    /// The descriptor of a group, for the values `key` gives its enum inputs.
    pub(crate) fn cached_group_descriptor(
        &self,
        reference: &str,
        key: &FrameKey,
    ) -> Option<Arc<crate::types::NodeDescriptor>> {
        self.handles
            .group_descriptors
            .borrow()
            .get(&(reference.to_owned(), key.clone()))
            .cloned()
    }

    pub(crate) fn remember_group_descriptor(
        &self,
        reference: &str,
        key: &FrameKey,
        descriptor: Arc<crate::types::NodeDescriptor>,
    ) {
        self.handles
            .group_descriptors
            .borrow_mut()
            .insert((reference.to_owned(), key.clone()), descriptor);
    }

    /// The group inputs of a definition that can pick a Match case, if known.
    pub(crate) fn cached_pickers(
        &self,
        definition: &GraphDocument,
    ) -> Option<Rc<FxHashSet<String>>> {
        self.handles
            .pickers
            .borrow()
            .get(&(std::ptr::from_ref(definition) as usize))
            .cloned()
    }

    pub(crate) fn remember_pickers(
        &self,
        definition: &GraphDocument,
        pickers: Rc<FxHashSet<String>>,
    ) {
        self.handles
            .pickers
            .borrow_mut()
            .insert(std::ptr::from_ref(definition) as usize, pickers);
    }

    /// The frame input handles of a group, for the values `key` gives its enum inputs; with
    /// `fall` false, those it wants with its enums left on the variants that fall back.
    pub(crate) fn cached_frame_handles(
        &self,
        reference: &str,
        key: &FrameKey,
        fall: bool,
    ) -> Option<Rc<BTreeSet<String>>> {
        let map = if fall {
            &self.handles.frames
        } else {
            &self.handles.eager_frames
        };
        map.borrow()
            .get(&(reference.to_owned(), key.clone()))
            .cloned()
    }

    pub(crate) fn remember_frame_handles(
        &self,
        reference: &str,
        key: &FrameKey,
        fall: bool,
        handles: Rc<BTreeSet<String>>,
    ) {
        let map = if fall {
            &self.handles.frames
        } else {
            &self.handles.eager_frames
        };
        map.borrow_mut()
            .insert((reference.to_owned(), key.clone()), handles);
    }

    pub(crate) fn cached_falling(&self, definition: &GraphDocument) -> Option<bool> {
        self.handles
            .falling
            .borrow()
            .get(&(std::ptr::from_ref(definition) as usize))
            .copied()
    }

    pub(crate) fn remember_falling(&self, definition: &GraphDocument, falling: bool) {
        self.handles
            .falling
            .borrow_mut()
            .insert(std::ptr::from_ref(definition) as usize, falling);
    }

    /// A project without a root is reported by `project_issues`; reading one
    /// gives an empty root rather than panicking.
    pub fn root(&self) -> &GraphDocument {
        thread_local! {
            static EMPTY: &'static GraphDocument = Box::leak(Box::default());
        }
        self.definitions
            .get(ROOT_ID)
            .unwrap_or_else(|| EMPTY.with(|empty| *empty))
    }

    pub fn root_mut(&mut self) -> &mut GraphDocument {
        self.definitions.get_or_default_mut(ROOT_ID)
    }

    pub fn document(&self, key: &str) -> Option<&GraphDocument> {
        self.definitions.get(key).or_else(|| {
            self.library_entry_unheld(key)
                .map(|entry| &**entry.definition())
        })
    }

    /// The library entry for `key` when the project reads it from the library rather than
    /// holding it: a current or stored library ref the project doesn't hold, in a project that
    /// `reaches_library`. Its document is the library's own, which nothing here changes.
    pub(crate) fn library_entry_unheld(&self, key: &str) -> Option<&'static LibraryEntry> {
        if !self.reaches_library || self.definitions.contains_key(key) {
            return None;
        }
        library::entry_for_ref(key)
    }

    /// What holds of `key`'s document: the library's facts when the project holds that document
    /// as the library's own, or reads it from the library unheld.
    pub(crate) fn facts_of_key(&self, key: &str) -> Option<&'static SharedFacts> {
        if let Some(facts) = self.definitions.facts_of(key) {
            return Some(facts);
        }
        let entry = self.library_entry_unheld(key)?;
        library::shared_facts(&entry.reference, entry.definition())
    }

    /// Whether `key` and every group it calls, at any depth, are the standard library's own
    /// documents, held or read from the library: what follows from them then holds in every project.
    pub(crate) fn calls_only_the_library(&self, key: &str) -> bool {
        let mut seen: FxHashSet<&str> = FxHashSet::default();
        let mut pending = vec![key];
        while let Some(key) = pending.pop() {
            if !seen.insert(key) {
                continue;
            }
            match self.document(key) {
                Some(doc) if self.facts_of_key(key).is_some() => pending.extend(doc.group_refs()),
                _ => return false,
            }
        }
        true
    }

    /// Each document the project's rules read, with what's known of it: the documents it holds,
    /// and, in a project that `reaches_library`, the library's documents it doesn't hold, so the
    /// answers are the whole library's. Those documents are shared and never change.
    pub(crate) fn documents_with_library(
        &self,
    ) -> impl Iterator<Item = (&String, &GraphDocument, Option<&'static SharedFacts>)> {
        let unheld = library::entries()
            .iter()
            .filter(|_| self.reaches_library)
            .filter(|entry| !self.definitions.contains_key(&entry.reference))
            .map(|entry| {
                (
                    &entry.reference,
                    &**entry.definition(),
                    library::shared_facts(&entry.reference, entry.definition()),
                )
            });
        self.definitions.iter_with_facts().chain(unheld)
    }

    /// Holds the library's document for `key` when the project reads it unheld, so an edit
    /// that places an instance of it sees it as held.
    pub(crate) fn hold_library_entry(&mut self, key: &str) {
        if let Some(entry) = self.library_entry_unheld(key) {
            self.definitions
                .insert_shared(key.to_owned(), Arc::clone(entry.definition()));
        }
    }

    /// The key of the document holding a node, anywhere in the project.
    pub fn definition_ref_of(&self, node_id: &str) -> Option<&str> {
        if let Some(key) = self.index.get(node_id) {
            return Some(key);
        }
        crate::library::reference_of_node(node_id)
            .filter(|key| self.document(key).is_some_and(|doc| doc.has_node(node_id)))
    }

    /// The document holding a node, anywhere in the project.
    pub fn document_of(&self, node_id: &str) -> Option<&GraphDocument> {
        self.document(self.definition_ref_of(node_id)?)
    }

    /// Look up a node by id across every document.
    pub fn resolve_node(&self, node_id: &str) -> Option<&GraphNode> {
        self.document_of(node_id)?.node(node_id)
    }
}
