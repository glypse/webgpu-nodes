//! Revisions of nodes, edges and documents, found by comparing each reindex
//! with the one before. They let a front end be sent what changed since a
//! revision, and tell the type resolver which nodes an edit can retype.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io;

use serde::Serialize;

use super::{GraphDocument, GraphEdge, GraphNode, GraphProject, GroupRef, Viewport};
use crate::types::{GroupHandleDef, InputValue, NodeData, TypeVariable};

/// What changed in one document since a revision.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocumentPatch {
    /// Nodes added or changed, whole.
    pub upserted_nodes: Vec<GraphNode>,
    pub removed_node_ids: Vec<String>,
    pub upserted_edges: Vec<GraphEdge>,
    pub removed_edge_ids: Vec<String>,
    /// The document's revision the patch brings a copy to.
    pub revision: u64,
}

/// The nodes whose types the changes since the last take may have changed.
/// `clear` is set when a change reaches every document, such as the settings,
/// the assets, or a definition's interface that instances of it resolve through.
#[derive(Clone, Debug, Default)]
pub(crate) struct TypeChanges {
    pub clear: bool,
    pub ids: BTreeSet<String>,
}

/// What the last reindex saw. Derived from the project's content, so a copy
/// of a project carries it along and it never makes two projects differ.
#[derive(Clone, Debug, Default)]
pub(crate) struct ChangeTracker {
    settings: u64,
    assets: u64,
    docs: BTreeMap<String, DocRecord>,
    pending: TypeChanges,
}

impl PartialEq for ChangeTracker {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

#[derive(Clone, Debug, Default)]
struct DocRecord {
    revision: u64,
    meta: u64,
    type_meta: u64,
    nodes: HashMap<String, NodeRecord>,
    edges: HashMap<String, EdgeRecord>,
    removed_nodes: Vec<(u64, String)>,
    removed_edges: Vec<(u64, String)>,
}

#[derive(Clone, Debug)]
struct NodeRecord {
    revision: u64,
    /// Everything about the node, its position included.
    hash: u64,
    /// Everything but the position: what types depend on.
    content: u64,
}

#[derive(Clone, Debug)]
struct EdgeRecord {
    revision: u64,
    hash: u64,
    target: String,
}

struct HashWriter<'a>(&'a mut DefaultHasher);

impl io::Write for HashWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A hash of a value's JSON, streamed so nothing is allocated. Serialising these
/// types can't fail, and a failure would only make a change look unchanged-or-not.
fn hash_of<T: Serialize + ?Sized>(value: &T) -> u64 {
    let mut hasher = DefaultHasher::new();
    let _ = serde_json::to_writer(HashWriter(&mut hasher), value);
    hasher.finish()
}

#[derive(Serialize)]
struct NodeContent<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    node_type: &'a str,
    data: &'a NodeData,
    group: &'a Option<GroupRef>,
    frame: &'a Option<String>,
}

/// The content hash and the full hash of a node.
fn node_hashes(node: &GraphNode) -> (u64, u64) {
    let content = hash_of(&NodeContent {
        id: &node.id,
        node_type: &node.node_type,
        data: &node.data,
        group: &node.group,
        frame: &node.frame,
    });
    let mut hasher = DefaultHasher::new();
    content.hash(&mut hasher);
    node.position.x.to_bits().hash(&mut hasher);
    node.position.y.to_bits().hash(&mut hasher);
    (content, hasher.finish())
}

#[derive(Serialize)]
struct DocMeta<'a> {
    label: &'a Option<String>,
    locked: bool,
    viewport: &'a Option<Viewport>,
}

/// The metadata a node's types resolve through, as well as the node's own.
#[derive(Serialize)]
struct TypeMeta<'a> {
    type_variables: &'a [TypeVariable],
    inputs: &'a [GroupHandleDef],
    outputs: &'a [GroupHandleDef],
    defaults: &'a BTreeMap<String, InputValue>,
}

impl DocRecord {
    /// Compares a document with the record, updating it and adding what
    /// changed to `pending`. A document's revision moves on when anything in it does.
    fn track(&mut self, doc: &GraphDocument, pending: &mut TypeChanges) {
        let next = self.revision + 1;
        let mut changed = false;

        let meta = hash_of(&DocMeta {
            label: &doc.label,
            locked: doc.locked,
            viewport: &doc.viewport,
        });
        let type_meta = hash_of(&TypeMeta {
            type_variables: &doc.type_variables,
            inputs: &doc.inputs,
            outputs: &doc.outputs,
            defaults: &doc.defaults,
        });
        if type_meta != self.type_meta {
            pending.clear = true;
        }
        if meta != self.meta || type_meta != self.type_meta {
            changed = true;
        }
        self.meta = meta;
        self.type_meta = type_meta;

        let mut present: HashSet<&str> = HashSet::with_capacity(doc.nodes.len());
        for node in &doc.nodes {
            present.insert(node.id.as_str());
            let (content, hash) = node_hashes(node);
            match self.nodes.get_mut(&node.id) {
                Some(record) if record.hash == hash => {}
                Some(record) => {
                    if record.content != content {
                        pending.ids.insert(node.id.clone());
                    }
                    record.hash = hash;
                    record.content = content;
                    record.revision = next;
                    changed = true;
                }
                None => {
                    self.nodes.insert(
                        node.id.clone(),
                        NodeRecord {
                            revision: next,
                            hash,
                            content,
                        },
                    );
                    pending.ids.insert(node.id.clone());
                    changed = true;
                }
            }
        }
        let gone: Vec<String> = self
            .nodes
            .keys()
            .filter(|id| !present.contains(id.as_str()))
            .cloned()
            .collect();
        for id in gone {
            self.nodes.remove(&id);
            self.removed_nodes.push((next, id));
            changed = true;
        }

        let mut present: HashSet<&str> = HashSet::with_capacity(doc.edges.len());
        for edge in &doc.edges {
            present.insert(edge.id.as_str());
            let hash = hash_of(edge);
            match self.edges.get_mut(&edge.id) {
                Some(record) if record.hash == hash => {}
                Some(record) => {
                    pending.ids.insert(record.target.clone());
                    pending.ids.insert(edge.target.clone());
                    record.hash = hash;
                    record.target.clone_from(&edge.target);
                    record.revision = next;
                    changed = true;
                }
                None => {
                    self.edges.insert(
                        edge.id.clone(),
                        EdgeRecord {
                            revision: next,
                            hash,
                            target: edge.target.clone(),
                        },
                    );
                    pending.ids.insert(edge.target.clone());
                    changed = true;
                }
            }
        }
        let gone: Vec<String> = self
            .edges
            .keys()
            .filter(|id| !present.contains(id.as_str()))
            .cloned()
            .collect();
        for id in gone {
            if let Some(record) = self.edges.remove(&id) {
                pending.ids.insert(record.target);
            }
            self.removed_edges.push((next, id));
            changed = true;
        }

        if changed {
            self.revision = next;
        }
    }
}

impl GraphProject {
    /// Brings the revisions up to date with the content, and records which
    /// nodes' types the changes can alter.
    pub(crate) fn track_changes(&mut self) {
        let tracker = &mut self.tracker;
        let settings = hash_of(&self.settings);
        let assets = hash_of(&self.assets);
        if tracker.settings != settings || tracker.assets != assets {
            tracker.pending.clear = true;
        }
        tracker.settings = settings;
        tracker.assets = assets;

        let before = tracker.docs.len();
        tracker
            .docs
            .retain(|key, _| self.definitions.contains_key(key));
        if tracker.docs.len() != before {
            tracker.pending.clear = true;
        }
        for (key, doc) in &self.definitions {
            if !tracker.docs.contains_key(key) {
                tracker.docs.insert(key.clone(), DocRecord::default());
            }
            if let Some(record) = tracker.docs.get_mut(key) {
                record.track(doc, &mut tracker.pending);
            }
        }
    }

    /// Takes the type invalidations pending since the last call.
    pub(crate) fn take_type_changes(&mut self) -> TypeChanges {
        std::mem::take(&mut self.tracker.pending)
    }

    /// The revision of a document: it moves on with every change to the document.
    pub fn revision(&self, definition: &str) -> u64 {
        self.tracker
            .docs
            .get(definition)
            .map_or(0, |record| record.revision)
    }

    /// What changed in a document after `since`, a revision it had before.
    /// Removed ids are those gone now; a node removed and added back is upserted.
    pub fn changes_since(&self, definition: &str, since: u64) -> DocumentPatch {
        let (Some(doc), Some(record)) = (
            self.definitions.get(definition),
            self.tracker.docs.get(definition),
        ) else {
            return DocumentPatch::default();
        };
        let upserted_nodes = doc
            .nodes
            .iter()
            .filter(|n| record.nodes.get(&n.id).is_some_and(|r| r.revision > since))
            .cloned()
            .collect();
        let upserted_edges = doc
            .edges
            .iter()
            .filter(|e| record.edges.get(&e.id).is_some_and(|r| r.revision > since))
            .cloned()
            .collect();
        let removed_node_ids = record
            .removed_nodes
            .iter()
            .filter(|(rev, id)| *rev > since && doc.node(id).is_none())
            .map(|(_, id)| id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let removed_edge_ids = record
            .removed_edges
            .iter()
            .filter(|(rev, id)| *rev > since && doc.edge(id).is_none())
            .map(|(_, id)| id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        DocumentPatch {
            upserted_nodes,
            removed_node_ids,
            upserted_edges,
            removed_edge_ids,
            revision: record.revision,
        }
    }
}
