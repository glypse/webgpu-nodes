use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use super::ids::IdSource;
use super::revisions::ChangeTracker;
use super::settings::ProjectSettings;
use crate::types::{GroupHandleDef, InputValue, NodeData, TypeVariable};

/// Key of the root document inside `definitions`.
pub const ROOT_ID: &str = "__root__";

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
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
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Viewport {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

/// How a color widget edits one color mode: the space it works in and the
/// group inputs that hold its components.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColorWidgetMode {
    pub space: String,
    pub components: [String; 3],
}

/// A widget drawn on the nodes of a library group, driven by the group's
/// inputs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum GroupWidget {
    /// A color picker: `mode` is the input choosing among `modes`.
    Color {
        mode: String,
        modes: BTreeMap<String, ColorWidgetMode>,
    },
}

/// Which side of a group's interface: its inputs, or its outputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupSide {
    Input,
    Output,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphEdge {
    pub id: String,
    pub source: String,
    pub target: String,
    pub source_handle: String,
    pub target_handle: String,
}

/// A link to make, before it has an id.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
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
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphDocument {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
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
    /// Set on library groups only; never saved.
    #[serde(skip)]
    pub widget: Option<GroupWidget>,
    #[serde(skip)]
    pub(crate) index: DocIndex,
}

/// Positions of a document's nodes and edges, by id and by endpoint. Valid
/// while the lengths of `nodes` and `edges` are the ones indexed; every
/// lookup also checks what it finds, so a stale entry can't answer for another node.
#[derive(Clone, Debug, Default)]
pub(crate) struct DocIndex {
    nodes_len: usize,
    edges_len: usize,
    nodes: HashMap<String, usize>,
    edges: HashMap<String, usize>,
    by_source: HashMap<String, Vec<usize>>,
    by_target: HashMap<String, Vec<usize>>,
}

/// Derived from the document's content, so it never makes two documents differ.
impl PartialEq for DocIndex {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl GraphDocument {
    /// Rebuilds the lookup tables. Called by `GraphProject::reindex`, after any
    /// change to `nodes` or `edges`.
    pub(crate) fn reindex(&mut self) {
        let mut index = DocIndex {
            nodes_len: self.nodes.len(),
            edges_len: self.edges.len(),
            nodes: HashMap::with_capacity(self.nodes.len()),
            edges: HashMap::with_capacity(self.edges.len()),
            by_source: HashMap::new(),
            by_target: HashMap::new(),
        };
        for (at, node) in self.nodes.iter().enumerate() {
            index.nodes.insert(node.id.clone(), at);
        }
        for (at, edge) in self.edges.iter().enumerate() {
            index.edges.insert(edge.id.clone(), at);
            index.by_source.entry(edge.source.clone()).or_default().push(at);
            index.by_target.entry(edge.target.clone()).or_default().push(at);
        }
        self.index = index;
    }

    fn index_is_current(&self) -> bool {
        self.index.nodes_len == self.nodes.len() && self.index.edges_len == self.edges.len()
    }

    fn node_position(&self, id: &str) -> Option<usize> {
        let indexed = |at: usize| self.nodes.get(at).is_some_and(|n| n.id == id).then_some(at);
        if self.index_is_current() {
            return match self.index.nodes.get(id) {
                Some(&at) => indexed(at).or_else(|| self.nodes.iter().position(|n| n.id == id)),
                None => None,
            };
        }
        self.nodes.iter().position(|n| n.id == id)
    }

    pub fn node(&self, id: &str) -> Option<&GraphNode> {
        self.node_position(id).and_then(|at| self.nodes.get(at))
    }

    pub fn node_mut(&mut self, id: &str) -> Option<&mut GraphNode> {
        let at = self.node_position(id)?;
        self.nodes.get_mut(at)
    }

    pub fn has_node(&self, id: &str) -> bool {
        self.node(id).is_some()
    }

    pub fn edge(&self, id: &str) -> Option<&GraphEdge> {
        if self.index_is_current() {
            if let Some(&at) = self.index.edges.get(id) {
                return self.edges.get(at).filter(|e| e.id == id);
            }
            return None;
        }
        self.edges.iter().find(|e| e.id == id)
    }

    pub fn edges_into<'a>(&'a self, node: &'a str) -> impl Iterator<Item = &'a GraphEdge> + 'a {
        self.edges_at(node, true)
    }

    pub fn edges_from<'a>(&'a self, node: &'a str) -> impl Iterator<Item = &'a GraphEdge> + 'a {
        self.edges_at(node, false)
    }

    fn edges_at<'a>(
        &'a self,
        node: &'a str,
        incoming: bool,
    ) -> std::vec::IntoIter<&'a GraphEdge> {
        let endpoint = |e: &'a GraphEdge| -> &'a str {
            if incoming { &e.target } else { &e.source }
        };
        if !self.index_is_current() {
            return self
                .edges
                .iter()
                .filter(|e| endpoint(e) == node)
                .collect::<Vec<_>>()
                .into_iter();
        }
        let table = if incoming {
            &self.index.by_target
        } else {
            &self.index.by_source
        };
        table
            .get(node)
            .map(|positions| {
                positions
                    .iter()
                    .filter_map(|&at| self.edges.get(at))
                    .filter(|e| endpoint(e) == node)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
            .into_iter()
    }

    pub fn interface(&self, side: GroupSide) -> &[GroupHandleDef] {
        match side {
            GroupSide::Input => &self.inputs,
            GroupSide::Output => &self.outputs,
        }
    }

    pub fn interface_mut(&mut self, side: GroupSide) -> &mut Vec<GroupHandleDef> {
        match side {
            GroupSide::Input => &mut self.inputs,
            GroupSide::Output => &mut self.outputs,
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

fn serialize_user_definitions<S: serde::Serializer>(
    definitions: &BTreeMap<String, GraphDocument>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_map(
        definitions
            .iter()
            .filter(|(key, _)| key.as_str() == ROOT_ID || !crate::library::is_library_ref(key)),
    )
}

/// The whole project: the root in `definitions[ROOT_ID]`, groups beside it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GraphProject {
    /// Library groups are registered here too but never serialised: the app
    /// ships its own.
    #[serde(serialize_with = "serialize_user_definitions")]
    pub definitions: BTreeMap<String, GraphDocument>,
    /// How the project renders.
    #[serde(default)]
    pub settings: ProjectSettings,
    /// The editor panels it was saved with. Opaque here: the screen layout is
    /// the editor's to read and write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<serde_json::Value>,
    /// The files the project uses; only their metadata is here.
    #[serde(default)]
    pub assets: Vec<crate::assets::Asset>,
    #[serde(skip)]
    index: HashMap<String, String>,
    #[serde(skip)]
    fallbacks: FallbackCache,
    /// Revisions and pending type invalidations, as of the last `reindex`.
    #[serde(skip)]
    pub(crate) tracker: ChangeTracker,
}

/// The fallback input handles of each group definition, remembered until the next `reindex`.
/// It is derived data: copies start empty and it never makes two projects differ.
#[derive(Default)]
struct FallbackCache(Mutex<HashMap<String, Arc<BTreeSet<String>>>>);

impl Clone for FallbackCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for FallbackCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for FallbackCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FallbackCache")
    }
}

impl Default for GraphProject {
    /// An empty root holding only the fragment output.
    fn default() -> Self {
        let root = GraphDocument {
            nodes: vec![GraphNode::new(
                IdSource::Random.next_id(),
                FRAG_OUTPUT,
                Point::new(400.0, 0.0),
            )],
            ..Default::default()
        };
        let mut project = Self {
            definitions: BTreeMap::from([(ROOT_ID.to_owned(), root)]),
            settings: ProjectSettings::default(),
            layout: None,
            assets: Vec::new(),
            index: HashMap::new(),
            fallbacks: FallbackCache::default(),
            tracker: ChangeTracker::default(),
        };
        project.reindex();
        project
    }
}

impl GraphProject {
    pub fn from_definitions(definitions: BTreeMap<String, GraphDocument>) -> Self {
        let mut project = Self {
            definitions,
            settings: ProjectSettings::default(),
            layout: None,
            assets: Vec::new(),
            index: HashMap::new(),
            fallbacks: FallbackCache::default(),
            tracker: ChangeTracker::default(),
        };
        project.reindex();
        project
    }

    /// Rebuild the lookups and the revisions; call after nodes, edges or
    /// documents were changed through the public fields.
    pub fn reindex(&mut self) {
        self.fallbacks
            .0
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.index = self
            .definitions
            .iter()
            .flat_map(|(key, doc)| doc.nodes.iter().map(move |n| (n.id.clone(), key.clone())))
            .collect();
        for doc in self.definitions.values_mut() {
            doc.reindex();
        }
        self.track_changes();
    }

    pub(crate) fn cached_fallbacks(&self, reference: &str) -> Option<Arc<BTreeSet<String>>> {
        self.fallbacks
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(reference)
            .cloned()
    }

    pub(crate) fn remember_fallbacks(&self, reference: &str, handles: Arc<BTreeSet<String>>) {
        self.fallbacks
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(reference.to_owned(), handles);
    }

    /// A project without a root is reported by `project_issues`; reading one
    /// gives an empty root rather than panicking.
    pub fn root(&self) -> &GraphDocument {
        static EMPTY: OnceLock<GraphDocument> = OnceLock::new();
        self.definitions
            .get(ROOT_ID)
            .unwrap_or_else(|| EMPTY.get_or_init(GraphDocument::default))
    }

    pub fn root_mut(&mut self) -> &mut GraphDocument {
        self.definitions.entry(ROOT_ID.to_owned()).or_default()
    }

    pub fn document(&self, key: &str) -> Option<&GraphDocument> {
        self.definitions.get(key)
    }

    /// The key of the document holding a node, anywhere in the project.
    pub fn definition_ref_of(&self, node_id: &str) -> Option<&str> {
        self.index.get(node_id).map(String::as_str)
    }

    /// The document holding a node, anywhere in the project.
    pub fn document_of(&self, node_id: &str) -> Option<&GraphDocument> {
        self.definitions.get(self.definition_ref_of(node_id)?)
    }

    /// Look up a node by id across every document.
    pub fn resolve_node(&self, node_id: &str) -> Option<&GraphNode> {
        self.document_of(node_id)?.node(node_id)
    }
}
