//! Revisions of nodes, edges and documents, and the type invalidations the
//! edits since the last sync can cause. Each document records its own changes
//! as they're made; `GraphProject::reindex` takes them, so nothing is compared.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use super::document::ROOT_ID;
use super::{GraphDocument, GraphEdge, GraphNode, GraphProject};
use crate::nodes::color_ramp::{COLOR_RAMP, RAMP_SPACE};
use crate::nodes::dynamic::INDEX_SWITCH_INDEX;
use crate::passes::is_size_input;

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
/// the assets, or a definition appearing or going.
#[derive(Clone, Debug, Default)]
pub(crate) struct TypeChanges {
    pub clear: bool,
    pub ids: BTreeSet<String>,
}

/// What the last sync saw, by definition key.
#[derive(Clone, Debug, Default)]
pub(crate) struct ChangeTracker {
    pub(crate) docs: BTreeMap<String, DocRecord>,
    pub(crate) pending: TypeChanges,
    /// How many document records have been made: each one's `born` is its own.
    created: u64,
    /// Moves on with every change that can change types, zones or links: any
    /// but to nodes' positions, input values and curves.
    pub(crate) structure: u64,
    /// Moves on with every change but to nodes' positions.
    pub(crate) content: u64,
    /// Moves on with every change that can change what the pass, frame value and hidden input
    /// analyses answer: the structure's, and a stored value one of them reads.
    pub(crate) analysis: u64,
    /// What each move of `analysis` touched in the root, the last few of them.
    analysis_log: Vec<(u64, Option<Touched>)>,
}

/// The nodes and links of the root an edit touched, by id: what it added, changed, removed or
/// moved the ends of, and the nodes whose stored value it changed.
#[derive(Clone, Debug, Default)]
pub(crate) struct Touched {
    pub(crate) nodes: Vec<String>,
    pub(crate) edges: Vec<String>,
}

/// The moves of the analysis revision remembered, most recent last.
const ANALYSIS_LOG: usize = 32;

impl ChangeTracker {
    /// Records what the move of the analysis revision just made touched in the root, `None` when
    /// it reached further.
    fn log_analysis(&mut self, touched: Option<Touched>) {
        self.analysis_log.push((self.analysis, touched));
        if self.analysis_log.len() > ANALYSIS_LOG {
            self.analysis_log.remove(0);
        }
    }

    /// Forgets which nodes and links were removed: `changes_since` then
    /// reports removals only from here on.
    pub(crate) fn forget_removals(&mut self) {
        for record in self.docs.values_mut() {
            record.removed_nodes.clear();
            record.removed_edges.clear();
        }
    }

    /// The removed nodes and links remembered, over every document.
    pub(crate) fn tombstones(&self) -> (usize, usize) {
        self.docs.values().fold((0, 0), |(nodes, edges), record| {
            (
                nodes + record.removed_nodes.len(),
                edges + record.removed_edges.len(),
            )
        })
    }
}

/// Derived from the project's content, so it never makes two projects differ.
impl PartialEq for ChangeTracker {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct DocRecord {
    pub(crate) revision: u64,
    /// Distinguishes a document removed and added again, whose revisions start over.
    pub(crate) born: u64,
    /// The revision the metadata, but the camera, last changed at.
    pub(crate) meta: u64,
    /// Shared between projects while the document is the library's.
    pub(crate) nodes: Arc<FxHashMap<String, u64>>,
    pub(crate) edges: Arc<FxHashMap<String, u64>>,
    /// Removed nodes and links, by the revision that removed them. An id that
    /// is back in the document is dropped from here.
    removed_nodes: BTreeMap<String, u64>,
    removed_edges: BTreeMap<String, u64>,
    /// The nodes and links each of the last revisions wrote, so `changes_since` reads only those.
    /// Complete for the revisions after `log_floor`.
    log: Vec<LoggedChange>,
    log_floor: u64,
}

/// The places in a document of what was written after a revision.
pub(crate) struct Written {
    pub(crate) nodes: Vec<usize>,
    pub(crate) edges: Vec<usize>,
    /// Whether anything went since: the places of what stayed may have moved.
    pub(crate) removed: bool,
}

/// The ids of the nodes and links a revision of a document recorded, present then.
#[derive(Clone, Debug)]
struct LoggedChange {
    revision: u64,
    nodes: Vec<String>,
    edges: Vec<String>,
    /// Whether a node or a link went, which moves the places of the ones after it.
    removed: bool,
}

/// The revisions of a document whose changes are remembered.
const DOC_LOG: usize = 64;

impl DocRecord {
    /// Forgets the log: the whole document was recorded at `revision`.
    fn restart_log(&mut self, revision: u64) {
        self.log.clear();
        self.log_floor = revision;
    }

    /// The places in `doc` of the nodes and of the links written after `since`, or `None` when
    /// the log doesn't reach back that far.
    pub(crate) fn written_since(&self, doc: &GraphDocument, since: u64) -> Option<Written> {
        if since < self.log_floor {
            return None;
        }
        let mut nodes = Vec::new();
        let mut edges = Vec::new();
        let mut removed = false;
        for logged in self.log.iter().filter(|l| l.revision > since) {
            removed |= logged.removed;
            nodes.extend(logged.nodes.iter().filter_map(|id| doc.node_index(id)));
            edges.extend(logged.edges.iter().filter_map(|id| doc.edge_position(id)));
        }
        Some(Written {
            nodes,
            edges,
            removed,
        })
    }

    fn remember(&mut self, change: LoggedChange) {
        self.log.push(change);
        if self.log.len() > DOC_LOG {
            self.log_floor = self.log.remove(0).revision;
        }
    }
}

/// The revisions of a document's nodes and links.
#[derive(Debug)]
pub(crate) struct NodeRevisions {
    nodes: Arc<FxHashMap<String, u64>>,
    edges: Arc<FxHashMap<String, u64>>,
}

/// What the first sync of a project holding `doc` records.
pub(crate) fn first_revisions(doc: &GraphDocument) -> NodeRevisions {
    let first = |id: &String| (id.clone(), 1);
    NodeRevisions {
        nodes: Arc::new(doc.nodes().iter().map(|n| first(&n.id)).collect()),
        edges: Arc::new(doc.edges().iter().map(|e| first(&e.id)).collect()),
    }
}

impl GraphProject {
    /// Takes the recorded changes of every document into the revisions and the
    /// pending type invalidations.
    pub(crate) fn sync(&mut self) {
        self.sync_documents(None);
    }

    /// `sync` for the changes of the document `key` alone, which must be the only
    /// one that changed and still be there: it skips what the other documents cost.
    pub(crate) fn sync_one(&mut self, key: &str) {
        self.sync_documents(Some(key));
    }

    fn sync_documents(&mut self, only: Option<&str>) {
        let Self {
            definitions,
            index,
            tracker,
            handles,
            ..
        } = self;
        let mut structure = tracker.pending.clear;
        // What the root's changes touched, unless one reaches further than the root's nodes and links.
        let mut touched = (!tracker.pending.clear).then(Touched::default);
        let mut content = false;
        // The nodes and inputs whose stored value changed, by the key of their document.
        let mut edited: Vec<(String, BTreeSet<(String, String)>)> = Vec::new();
        // Whether an input is given a value at all decides what it reads: a Sample Texture
        // without a stored UV samples at the pixel's.
        let mut presence = false;
        // A group's handles and descriptor depend on its definition and those it nests, never on the root.
        let mut definition_change = false;

        let gone: Vec<String> = if only.is_some() {
            Vec::new()
        } else {
            tracker
                .docs
                .keys()
                .filter(|key| !definitions.contains_key(key))
                .cloned()
                .collect()
        };
        for key in gone {
            if let Some(record) = tracker.docs.remove(&key) {
                for id in record.nodes.keys() {
                    unindex(index, id, &key);
                }
            }
            tracker.pending.clear = true;
            structure = true;
            definition_change = true;
            touched = None;
        }

        let mut meta_keys: Vec<String> = Vec::new();
        let documents = match only.and_then(|key| definitions.index_of(key)) {
            Some(at) => at..at + 1,
            None => 0..definitions.len(),
        };
        for at in documents {
            let changes = definitions.take_changes_at(at);
            let Some((key, doc)) = definitions.get_index(at) else {
                continue;
            };
            let is_new = !tracker.docs.contains_key(key);
            if is_new {
                tracker.created += 1;
                let born = tracker.created;
                tracker.docs.insert(
                    key.clone(),
                    DocRecord {
                        born,
                        ..DocRecord::default()
                    },
                );
            }
            if changes.is_empty() && !is_new {
                continue;
            }
            structure |= is_new || changes.all || changes.structure;
            content |= changes.content;
            presence |= changes.presence;
            if !changes.inputs.is_empty() {
                edited.push((key.clone(), changes.inputs.clone()));
            }
            if is_new || changes.all || changes.meta || key != ROOT_ID {
                touched = None;
            } else if let Some(touched) = &mut touched {
                touched.nodes.extend(
                    changes
                        .nodes
                        .iter()
                        .chain(&changes.removed_nodes)
                        .chain(&changes.retype)
                        .cloned(),
                );
                touched
                    .nodes
                    .extend(changes.inputs.iter().map(|(node, _)| node.clone()));
                touched
                    .edges
                    .extend(changes.edges.iter().chain(&changes.removed_edges).cloned());
            }
            definition_change |= key != ROOT_ID;
            let Some(record) = tracker.docs.get_mut(key) else {
                continue;
            };
            let rev = record.revision + 1;
            if is_new || changes.all || changes.meta {
                record.meta = rev;
            }
            if is_new || changes.all {
                tracker.pending.clear = true;
                match definitions.facts_at(at).filter(|_| is_new) {
                    Some(facts) => {
                        record.nodes = Arc::clone(&facts.revisions.nodes);
                        record.edges = Arc::clone(&facts.revisions.edges);
                        record.restart_log(rev);
                    }
                    None => read_whole(record, doc, key, index, rev),
                }
            } else {
                apply(
                    record,
                    doc,
                    key,
                    index,
                    &changes,
                    rev,
                    &mut tracker.pending.ids,
                );
                if changes.meta {
                    meta_keys.push(key.clone());
                }
            }
            record.revision = rev;
        }

        // A definition's metadata reaches its own nodes and every instance of it.
        for key in &meta_keys {
            if let Some(doc) = definitions.get(key) {
                tracker
                    .pending
                    .ids
                    .extend(doc.nodes().iter().map(|n| n.id.clone()));
            }
            for doc in definitions.values() {
                tracker.pending.ids.extend(
                    doc.nodes()
                        .iter()
                        .filter(|n| n.definition_ref() == Some(key.as_str()))
                        .map(|n| n.id.clone()),
                );
            }
        }

        if structure {
            tracker.structure += 1;
            tracker.content += 1;
            tracker.analysis += 1;
            tracker.log_analysis(touched.take());
        } else if content {
            tracker.content += 1;
        }

        if definition_change {
            handles.fallbacks.get_mut().clear();
            handles.frames.get_mut().clear();
            handles.eager_frames.get_mut().clear();
            handles.falling.get_mut().clear();
            handles.group_descriptors.get_mut().clear();
            handles.pickers.get_mut().clear();
        }
        if !structure
            && (presence
                || edited
                    .iter()
                    .any(|(key, inputs)| self.analyses_read(key, inputs)))
        {
            self.tracker.analysis += 1;
            self.tracker.log_analysis(touched.take());
        }
    }

    /// Whether an answer of the pass, frame value and hidden input analyses can depend on a
    /// stored value of `inputs`, nodes' inputs in the document `key`. What decides is where
    /// the analyses read stored values: the values of a group's enum and compiled inputs,
    /// the Color Ramp's space, an Index Switch's index, and the sizes of textures and buffers.
    fn analyses_read(&self, key: &str, inputs: &BTreeSet<(String, String)>) -> bool {
        let Some(doc) = self.definitions.get(key) else {
            return true;
        };
        inputs.iter().any(|(node, input)| {
            let Some(node) = doc.node(node) else {
                return true;
            };
            let handle_decides = node
                .definition_ref()
                .and_then(|reference| self.document(reference))
                .is_some_and(|definition| {
                    definition.inputs.iter().any(|handle| {
                        handle.id == *input
                            && (handle.variants.is_some()
                                || handle.variants_by.is_some()
                                || handle.compiled == Some(true))
                    })
                });
            if handle_decides {
                return true;
            }
            (node.is(COLOR_RAMP) && input == RAMP_SPACE)
                || input == INDEX_SWITCH_INDEX
                || is_size_input(input)
        })
    }

    /// Takes the type invalidations pending since the last call.
    pub(crate) fn take_type_changes(&mut self) -> TypeChanges {
        std::mem::take(&mut self.tracker.pending)
    }

    /// Moves on with every change that can change types, zones or links: any
    /// but to nodes' positions, input values and curves.
    pub fn structure_revision(&self) -> u64 {
        self.tracker.structure
    }

    /// Moves on with every change but to nodes' positions.
    pub fn content_revision(&self) -> u64 {
        self.tracker.content
    }

    /// Moves on with every change that can change what the pass, frame value and hidden
    /// input analyses answer: the structure's, and a stored value one of them reads.
    pub fn analysis_revision(&self) -> u64 {
        self.tracker.analysis
    }

    /// The revision a document's metadata, but its camera, last changed at,
    /// after the document's `born`, which tells it from earlier ones of its key.
    pub fn meta_revision(&self, definition: &str) -> (u64, u64) {
        self.tracker
            .docs
            .get(definition)
            .map_or((0, 0), |record| (record.born, record.meta))
    }

    /// A document's `born` and revision, which tell whether it changed since they were read.
    pub(crate) fn doc_stamp(&self, definition: &str) -> Option<(u64, u64)> {
        self.tracker
            .docs
            .get(definition)
            .map(|record| (record.born, record.revision))
    }

    /// What the moves of the analysis revision after `since` touched in the root: nothing else
    /// changed what the pass, frame value and hidden input analyses answer for it. `None` when
    /// one reached further than the root's nodes and links (a definition, the settings, the
    /// assets), or is no longer remembered.
    pub(crate) fn analysis_touched_since(&self, since: u64) -> Option<Touched> {
        let log = &self.tracker.analysis_log;
        let first = log.iter().position(|(rev, _)| *rev > since)?;
        if log[first].0 != since + 1 || log.last()?.0 != self.tracker.analysis {
            return None;
        }
        let mut all = Touched::default();
        for (_, touched) in &log[first..] {
            let touched = touched.as_ref()?;
            all.nodes.extend(touched.nodes.iter().cloned());
            all.edges.extend(touched.edges.iter().cloned());
        }
        all.nodes.sort_unstable();
        all.nodes.dedup();
        all.edges.sort_unstable();
        all.edges.dedup();
        Some(all)
    }

    /// The nodes the moves of the analysis revision after `since` touched, when they touched
    /// nothing but nodes of the root with no links, and no link: what such an edit changes
    /// of an answer is that of those nodes alone. `None` when it touched more, or reached
    /// further (see `analysis_touched_since`).
    pub(crate) fn unlinked_nodes_touched_since(&self, since: u64) -> Option<Vec<String>> {
        let touched = self.analysis_touched_since(since)?;
        let root = self.root();
        let linked = touched
            .nodes
            .iter()
            .any(|id| root.edges_into(id).next().is_some() || root.edges_from(id).next().is_some());
        (touched.edges.is_empty() && !linked).then_some(touched.nodes)
    }

    /// The revision a node of a document last changed at.
    pub(crate) fn node_changed_at(&self, definition: &str, node: &str) -> Option<u64> {
        self.tracker.docs.get(definition)?.nodes.get(node).copied()
    }

    /// The revision a link of a document last changed at.
    pub(crate) fn edge_changed_at(&self, definition: &str, edge: &str) -> Option<u64> {
        self.tracker.docs.get(definition)?.edges.get(edge).copied()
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
    /// Removals are known back to the last `GraphModel::apply`, whose patch
    /// reported them.
    pub fn changes_since(&self, definition: &str, since: u64) -> DocumentPatch {
        let (Some(doc), Some(record)) = (
            self.definitions.get(definition),
            self.tracker.docs.get(definition),
        ) else {
            return DocumentPatch::default();
        };
        let scan = || -> (Vec<GraphNode>, Vec<GraphEdge>) {
            let nodes = doc
                .nodes()
                .iter()
                .filter(|n| record.nodes.get(&n.id).is_some_and(|rev| *rev > since))
                .cloned()
                .collect();
            let edges = doc
                .edges()
                .iter()
                .filter(|e| record.edges.get(&e.id).is_some_and(|rev| *rev > since))
                .cloned()
                .collect();
            (nodes, edges)
        };
        let logged = || -> (Vec<GraphNode>, Vec<GraphEdge>) {
            // Only what the remembered revisions after `since` wrote, in the document's order.
            let mut nodes: Vec<(usize, &GraphNode)> = Vec::new();
            let mut edges: Vec<(usize, &GraphEdge)> = Vec::new();
            for logged in record.log.iter().filter(|l| l.revision > since) {
                for id in &logged.nodes {
                    if let Some(at) = doc.node_index(id) {
                        nodes.push((at, &doc.nodes()[at]));
                    }
                }
                for id in &logged.edges {
                    if let Some(at) = doc.edge_position(id) {
                        edges.push((at, &doc.edges()[at]));
                    }
                }
            }
            nodes.sort_unstable_by_key(|(at, _)| *at);
            nodes.dedup_by_key(|(at, _)| *at);
            edges.sort_unstable_by_key(|(at, _)| *at);
            edges.dedup_by_key(|(at, _)| *at);
            (
                nodes.into_iter().map(|(_, n)| n.clone()).collect(),
                edges.into_iter().map(|(_, e)| e.clone()).collect(),
            )
        };
        let (upserted_nodes, upserted_edges) = if since >= record.log_floor {
            let found = logged();
            debug_assert!(
                format!("{found:?}") == format!("{:?}", scan()),
                "the log of {definition} lost a change"
            );
            found
        } else {
            scan()
        };
        let removed_node_ids = record
            .removed_nodes
            .iter()
            .filter(|(id, rev)| **rev > since && !doc.has_node(id))
            .map(|(id, _)| id.clone())
            .collect();
        let removed_edge_ids = record
            .removed_edges
            .iter()
            .filter(|(id, rev)| **rev > since && doc.edge(id).is_none())
            .map(|(id, _)| id.clone())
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

/// Forgets where a node was, unless a document synced since has taken it: a node moved
/// between documents is removed from one and added to the other in either order.
fn unindex(index: &mut FxHashMap<String, String>, id: &str, key: &str) {
    if index.get(id).is_some_and(|holder| holder == key) {
        index.remove(id);
    }
}

/// Records every node and link of a document that was built or read whole,
/// and the removal of anything it no longer holds.
fn read_whole(
    record: &mut DocRecord,
    doc: &GraphDocument,
    key: &str,
    index: &mut FxHashMap<String, String>,
    rev: u64,
) {
    record.restart_log(rev);
    let nodes: FxHashSet<&str> = doc.nodes().iter().map(|n| n.id.as_str()).collect();
    let gone: Vec<String> = record
        .nodes
        .keys()
        .filter(|id| !nodes.contains(id.as_str()))
        .cloned()
        .collect();
    for id in gone {
        Arc::make_mut(&mut record.nodes).remove(&id);
        unindex(index, &id, key);
        record.removed_nodes.insert(id, rev);
    }
    let known = Arc::make_mut(&mut record.nodes);
    for node in doc.nodes() {
        known.insert(node.id.clone(), rev);
        record.removed_nodes.remove(&node.id);
        index.insert(node.id.clone(), key.to_owned());
    }

    let edges: FxHashSet<&str> = doc.edges().iter().map(|e| e.id.as_str()).collect();
    let gone: Vec<String> = record
        .edges
        .keys()
        .filter(|id| !edges.contains(id.as_str()))
        .cloned()
        .collect();
    for id in gone {
        Arc::make_mut(&mut record.edges).remove(&id);
        record.removed_edges.insert(id, rev);
    }
    let known = Arc::make_mut(&mut record.edges);
    for edge in doc.edges() {
        known.insert(edge.id.clone(), rev);
        record.removed_edges.remove(&edge.id);
    }
}

/// Records one document's changes since its last sync, and the nodes whose
/// types they can change.
fn apply(
    record: &mut DocRecord,
    doc: &GraphDocument,
    key: &str,
    index: &mut FxHashMap<String, String>,
    changes: &super::document::ChangeSet,
    rev: u64,
    retype: &mut BTreeSet<String>,
) {
    let mut logged = LoggedChange {
        revision: rev,
        nodes: Vec::new(),
        edges: Vec::new(),
        removed: false,
    };
    for id in &changes.nodes {
        if doc.has_node(id) {
            logged.nodes.push(id.clone());
            Arc::make_mut(&mut record.nodes).insert(id.clone(), rev);
            record.removed_nodes.remove(id);
            index.insert(id.clone(), key.to_owned());
        }
    }
    for id in &changes.removed_nodes {
        if !doc.has_node(id) {
            if Arc::make_mut(&mut record.nodes).remove(id).is_some() {
                record.removed_nodes.insert(id.clone(), rev);
                logged.removed = true;
            }
            unindex(index, id, key);
            retype.insert(id.clone());
        }
    }
    for id in &changes.edges {
        if doc.edge(id).is_some() {
            logged.edges.push(id.clone());
            Arc::make_mut(&mut record.edges).insert(id.clone(), rev);
            record.removed_edges.remove(id);
        }
    }
    for id in &changes.removed_edges {
        if doc.edge(id).is_none() && Arc::make_mut(&mut record.edges).remove(id).is_some() {
            record.removed_edges.insert(id.clone(), rev);
            logged.removed = true;
        }
    }
    record.remember(logged);
    retype.extend(changes.retype.iter().cloned());
}
