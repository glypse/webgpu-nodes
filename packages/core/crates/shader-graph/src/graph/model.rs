//! `GraphModel`: a project plus the editing state around it (the group being
//! viewed, the selection, undo history) and every rule edits keep.

use base64::Engine as _;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use indexmap::IndexMap;

use serde_json::{Value, json};

use super::DocumentPatch;
use super::history::History;
use super::ids::IdSource;
use super::settings::ProjectSettings;
use super::static_data::default_screen;
use super::{
    Connection, GROUP_INPUT, GROUP_OUTPUT, GraphDocument, GraphEdge, GraphNode, GraphProject,
    GroupWidget, LAYOUT_FRAME, NODE_GROUP, Point, REROUTE, ROOT_ID, estimate_frame_header,
    frame_note,
};
use crate::assets::Asset;
use crate::codegen::{CodegenError, Program, ShaderOptions, generate_program};
use crate::color::color_mode_conversion;
use crate::curve::CurvePoint;
use crate::enums::{EnumDocument, MATCH, MATCH_SELECTOR, group_constants, hidden_inputs_of};
use crate::layout::{
    DEFAULT_WIDTH, ElkGraph, InputRow, LayoutEngine, LayoutError, LayoutGraph, LayoutInput,
    LayoutOptions, LayoutPlacement, Mint, NodeGeometry, NodeRows, ROW, RerouteBranches,
    SOCKET_BUTTON, compute_layout, editor_height, estimate_node_geometry, finish_layout,
    layout_positions, reroute_branches,
};
use crate::library::is_library_ref;
use crate::nodes::{
    COLOR_RAMP, CUSTOM_WGSL, color_ramp_hidden_inputs, default_data_for_type, registered,
    render_texture_items, resolve_descriptor,
};
use crate::types::{
    InputValue, NodeData, NodeDescriptor, NodeInputDef, NodeOutputDef, NodeWidget,
    ResolvedNodeTypes, TypeBindings, TypeResolver, WgslType, input_control, input_family_key,
    is_connection_compatible,
};
use crate::zones::{
    COMPUTE_OUTPUT, NEW_ITEM_HANDLE, ZoneAnalysis, analyze_zones_checked, cached_zone_analysis,
    cached_zone_analysis_of, inferred_item_family, is_zone_input, is_zone_node_type,
    is_zone_output, would_create_cycle, zone_options,
};

/// What the editor offers for a node's type picker.
#[derive(Clone, Debug, PartialEq)]
pub struct TypeChoice {
    pub types: Vec<WgslType>,
    /// Whether links can infer the type (then `inferred` says which).
    pub inferable: bool,
    pub forced: Option<WgslType>,
    pub inferred: WgslType,
}

/// Nodes and the links among them, copied to paste elsewhere.
#[derive(
    Clone, Debug, Default, PartialEq, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema,
)]
pub struct NodeClipboard {
    /// The definition the nodes were copied from.
    #[serde(default)]
    pub from: String,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

/// The content an undo step restores: the user's documents, and the project's
/// settings and assets. A document is shared with the steps that don't change
/// it, and a node or link with the steps that don't change it, so a step costs
/// a copy of what its edit changed and a pointer for each other node and link
/// of the documents it changed.
#[derive(Clone, Debug, Default)]
pub struct ProjectSnapshot {
    /// In the project's order, so an undone deletion goes back where it was.
    docs: IndexMap<String, Rc<DocSnapshot>>,
    settings: ProjectSettings,
    assets: Vec<Asset>,
}

#[derive(Debug)]
struct DocSnapshot {
    /// The document without its content.
    meta: GraphDocument,
    nodes: Vec<Rc<GraphNode>>,
    edges: Vec<Rc<GraphEdge>>,
}

impl PartialEq for DocSnapshot {
    fn eq(&self, other: &Self) -> bool {
        fn same<T: PartialEq>(a: &[Rc<T>], b: &[Rc<T>]) -> bool {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| Rc::ptr_eq(a, b) || **a == **b)
        }
        self.meta == other.meta
            && same(&self.nodes, &other.nodes)
            && same(&self.edges, &other.edges)
    }
}

impl DocSnapshot {
    /// A copy of `doc`, sharing the nodes and links that `record` says are
    /// unchanged since `previous`, taken at the revision paired with it.
    fn of(
        doc: &GraphDocument,
        previous: Option<(u64, &DocSnapshot)>,
        record: Option<&super::revisions::DocRecord>,
    ) -> Self {
        let reuse = previous.zip(record);
        let written = reuse.and_then(|((at, _), r)| r.written_since(doc, at));
        let (nodes_written, edges_written) = match &written {
            Some(w) => (
                Some(Written {
                    places: &w.nodes,
                    removed: w.removed,
                }),
                Some(Written {
                    places: &w.edges,
                    removed: w.removed,
                }),
            ),
            None => (None, None),
        };
        Self {
            meta: doc.metadata(),
            nodes: shared(
                doc.nodes(),
                |n| &n.id,
                reuse.map(|((at, prev), r)| (at, &prev.nodes[..], &*r.nodes)),
                nodes_written,
            ),
            edges: shared(
                doc.edges(),
                |e| &e.id,
                reuse.map(|((at, prev), r)| (at, &prev.edges[..], &*r.edges)),
                edges_written,
            ),
        }
    }

    fn document(&self) -> GraphDocument {
        self.meta.with_content(
            self.nodes.iter().map(|n| GraphNode::clone(n)).collect(),
            self.edges.iter().map(|e| GraphEdge::clone(e)).collect(),
        )
    }
}

/// A snapshot's revision, its nodes or links, and each one's revision now, by id.
type Previous<'a, T> = (u64, &'a [Rc<T>], &'a rustc_hash::FxHashMap<String, u64>);

/// The places in a list of what was written since a snapshot, and whether anything was removed.
struct Written<'a> {
    places: &'a [usize],
    removed: bool,
}

/// `items` behind pointers, each the one of `previous` when its revision is
/// no later than `previous`'s. Items mostly keep their places, so the one at
/// the same place is tried before looking up the id.
///
/// `written`, when the places of `items` written since `previous` are known, spares looking
/// up each item's revision: an item at another place that holds the same id is `previous`'s.
fn shared<T: Clone + std::fmt::Debug>(
    items: &[T],
    id: impl Fn(&T) -> &String,
    previous: Option<Previous<'_, T>>,
    written: Option<Written<'_>>,
) -> Vec<Rc<T>> {
    let Some((at, before, revisions)) = previous else {
        return items.iter().map(|item| Rc::new(item.clone())).collect();
    };
    if let Some(written) = &written
        && !written.removed
        && let Some(kept) = append_to(before, items, written.places, &id)
    {
        return kept;
    }
    let dirty = written.map(|written| {
        let mut dirty = vec![false; items.len()];
        for &place in written.places {
            dirty[place] = true;
        }
        dirty
    });
    let mut by_id: Option<rustc_hash::FxHashMap<&String, &Rc<T>>> = None;
    items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let key = id(item);
            if let (Some(dirty), Some(old)) = (&dirty, before.get(i))
                && !dirty[i]
                && id(old) == key
            {
                debug_assert!(
                    format!("{old:?}") == format!("{item:?}"),
                    "a snapshot kept an item that changed"
                );
                return Rc::clone(old);
            }
            if revisions.get(key).is_some_and(|rev| *rev <= at) {
                let found = match before.get(i) {
                    Some(old) if id(old) == key => Some(old),
                    _ => by_id
                        .get_or_insert_with(|| before.iter().map(|old| (id(old), old)).collect())
                        .get(key)
                        .copied(),
                };
                if let Some(old) = found {
                    return Rc::clone(old);
                }
            }
            Rc::new(item.clone())
        })
        .collect()
}

/// `before` with the items at `places` made again from `items` and the ones after its end
/// added, when that is all `items` differs by: nothing was removed, so the places of the rest
/// are what they were. `None` when the places don't say that.
fn append_to<T: Clone>(
    before: &[Rc<T>],
    items: &[T],
    places: &[usize],
    id: &impl Fn(&T) -> &String,
) -> Option<Vec<Rc<T>>> {
    let appended = items.len().checked_sub(before.len())?;
    let mut added = vec![false; appended];
    for &place in places {
        match place.checked_sub(before.len()) {
            Some(extra) => *added.get_mut(extra)? = true,
            None if id(&items[place]) != id(&before[place]) => return None,
            None => {}
        }
    }
    if added.contains(&false) {
        return None;
    }
    let mut kept = Vec::with_capacity(items.len());
    kept.extend_from_slice(before);
    for &place in places.iter().filter(|place| **place < before.len()) {
        kept[place] = Rc::new(items[place].clone());
    }
    kept.extend(
        items[before.len()..]
            .iter()
            .map(|item| Rc::new(item.clone())),
    );
    debug_assert!(
        kept.iter()
            .zip(items)
            .all(|(kept, item)| id(kept) == id(item)),
        "a snapshot's items are not the document's, in order"
    );
    Some(kept)
}

impl PartialEq for ProjectSnapshot {
    fn eq(&self, other: &Self) -> bool {
        self.settings == other.settings
            && self.assets == other.assets
            && self.docs.len() == other.docs.len()
            && self
                .docs
                .iter()
                .zip(&other.docs)
                .all(|((ka, a), (kb, b))| ka == kb && (Rc::ptr_eq(a, b) || **a == **b))
    }
}

/// See `GraphModel::cache_sizes`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheSizes {
    pub resolved_types: usize,
    pub identities: usize,
    pub zone_analyses: usize,
    pub group_handles: usize,
    pub group_descriptors: usize,
    pub removed_nodes: usize,
    pub removed_edges: usize,
    pub index: usize,
    pub history: usize,
    pub snapshot_docs: usize,
    /// The frame program steps of the render plans kept.
    pub plan_steps: usize,
}

#[derive(Clone)]
pub struct GraphModel {
    pub(crate) project: GraphProject,
    pub(crate) resolver: TypeResolver,
    pub(crate) path: Vec<String>,
    /// The graph area commands act on, by id in the screen.
    pub(crate) active_area: Option<String>,
    pub(crate) selected: Vec<String>,
    history: History<ProjectSnapshot>,
    /// The documents as of their last copy, by revision: a snapshot reuses a
    /// copy while its document's revision holds.
    /// A document's record is told apart by its `born`, as its revisions
    /// start again when it's removed and added back.
    snapshot_docs: BTreeMap<String, ((u64, u64), Rc<DocSnapshot>)>,
    pub(crate) ids: Rc<IdSource>,
    /// Nesting depth of `batched` calls; history steps wait for the outermost.
    batch_depth: u32,
    /// Between `begin_gesture` and `end_gesture`: edits fold into one step.
    explicit_gesture: bool,
    /// A gesture changed the project since the history last recorded it; the
    /// snapshot is taken once, when the gesture ends or something else needs it.
    gesture_pending: bool,
    saved: ProjectSnapshot,
    /// The last render plan, reused by queries while nothing it reads changes.
    pub(crate) plans: super::queries::PlanCache,
    /// The link analyses last given out, to answer with what changed since.
    pub(crate) links: super::link_analysis::LinkStore,
    /// The answers an edit seldom changes, kept (see `kept_answers`).
    pub(crate) kept: super::kept_answers::KeptAnswers,
    /// The groups whose library versions stay out of the project, by id.
    replaced: Vec<String>,
    /// Whether the project holds the whole library, or only what its documents reach.
    whole_library: bool,
}

impl Default for GraphModel {
    fn default() -> Self {
        Self::new(GraphProject::default())
    }
}

/// Gives `project` its library documents: all of them when `whole`, else those it reaches.
fn register_library(
    project: &mut GraphProject,
    replaced: &[&str],
    whole: bool,
    edited: Option<&[(String, Vec<String>)]>,
) {
    if whole {
        crate::library::register_replacing_for(project, replaced, edited);
    } else {
        crate::library::register_reached_replacing_for(project, replaced, edited);
    }
}

/// Whether a node of the type can be added alone. Either half of a zone can: the output
/// first, then the input, whose data names it.
pub(crate) fn is_addable(node_type: &str) -> bool {
    registered(node_type).is_some() || is_zone_input(node_type) || is_zone_output(node_type)
}

impl GraphModel {
    /// A model whose new ids are random UUIDs.
    pub fn new(project: GraphProject) -> Self {
        Self::with_ids(project, IdSource::Random)
    }

    pub fn with_ids(project: GraphProject, ids: IdSource) -> Self {
        Self::with_ids_replacing(project, ids, &[])
    }

    /// `with_ids`, for a project holding groups in place of their library
    /// versions: the library's versions of the groups `replaced` names are left
    /// out, see `library::register_replacing`.
    pub fn with_ids_replacing(project: GraphProject, ids: IdSource, replaced: &[&str]) -> Self {
        Self::build(project, ids, replaced, true)
    }

    /// `with_ids_replacing` with nothing replaced, holding only the library documents the
    /// project's own documents reach through group refs (see
    /// `library::register_reached_replacing`), so a project costs what it reaches rather than
    /// the whole library. The model's edits keep that set.
    pub fn with_ids_replacing_reached(
        project: GraphProject,
        ids: IdSource,
        replaced: &[&str],
    ) -> Self {
        Self::build(project, ids, replaced, false)
    }

    fn build(mut project: GraphProject, ids: IdSource, replaced: &[&str], whole: bool) -> Self {
        register_library(&mut project, replaced, whole, None);
        project.layout.get_or_insert_with(default_screen);
        project.reindex();
        project.take_type_changes();
        let mut model = Self {
            project,
            resolver: TypeResolver::new(),
            path: Vec::new(),
            active_area: None,
            selected: Vec::new(),
            history: History::default(),
            snapshot_docs: BTreeMap::new(),
            ids: Rc::new(ids),
            batch_depth: 0,
            explicit_gesture: false,
            gesture_pending: false,
            saved: ProjectSnapshot::default(),
            plans: super::queries::PlanCache::default(),
            links: super::link_analysis::LinkStore::default(),
            kept: super::kept_answers::KeptAnswers::default(),
            replaced: replaced.iter().map(|id| (*id).to_owned()).collect(),
            whole_library: whole,
        };
        let snapshot = model.snapshot();
        model.history.reset(snapshot.clone());
        model.saved = snapshot;
        model.warm_root_types();
        model
    }

    /// Replaces the root document and forgets the types resolved so far, keeping the
    /// rest of the project: for type questions asked while a document is built, where
    /// a model per question would register the library again each time.
    pub fn replace_root_for_types(&mut self, document: GraphDocument) {
        // Only the root's nodes can change type: a definition's types depend on
        // the bindings its instances pass, which are keyed in the cache, not on the root.
        let old_root = self.project.root().nodes().iter().map(|n| n.id.as_str());
        let new_root = document.nodes().iter().map(|n| n.id.as_str());
        let forgotten: Vec<String> = old_root.chain(new_root).map(str::to_owned).collect();
        self.project
            .definitions
            .insert(ROOT_ID.to_owned(), document);
        self.project.reindex();
        self.project.take_type_changes();
        self.resolver
            .forget_nodes(forgotten.iter().map(String::as_str));
    }

    /// Edits the root document through `f` and forgets only the types the edit can
    /// change: what `f` touched and what reads it. For type questions asked while a
    /// document is built, which add to the root a node or a link at a time. Nothing
    /// is recorded for undo.
    pub fn edit_root_for_types(&mut self, f: impl FnOnce(&mut GraphDocument)) {
        if let Some(root) = self.project.definitions.get_mut(ROOT_ID) {
            f(root);
        }
        self.project.reindex_one(ROOT_ID);
        self.settle_types(true);
    }

    /// Resolves the root's node types once at load, as the editor's type cache
    /// is built at load, so the first analysis of the root doesn't pay for them.
    fn warm_root_types(&self) {
        let bindings = TypeBindings::new();
        for node in self.project.root().nodes() {
            self.resolver.resolve(&self.project, node, &bindings);
        }
    }

    // ── State ────────────────────────────────────────────────────────────────

    /// A fresh id for something the model creates.
    pub(crate) fn next_id(&self) -> String {
        self.ids.next_id()
    }

    pub fn project(&self) -> &GraphProject {
        &self.project
    }

    pub fn root(&self) -> &GraphDocument {
        self.project.root()
    }

    pub fn resolver(&self) -> &TypeResolver {
        &self.resolver
    }

    /// How many entries each of the model's caches and records holds, for
    /// tests that check a long session keeps them bounded.
    pub fn cache_sizes(&self) -> CacheSizes {
        let handles = &self.project.handles;
        let (removed_nodes, removed_edges) = self.project.tracker.tombstones();
        CacheSizes {
            resolved_types: self.resolver.len(),
            identities: self.project.identities.len(),
            zone_analyses: handles.zones.borrow().len(),
            group_handles: handles.fallbacks.borrow().len()
                + handles.frames.borrow().len()
                + handles.eager_frames.borrow().len(),
            group_descriptors: handles.group_descriptors.borrow().len(),
            removed_nodes,
            removed_edges,
            index: self.project.index.len(),
            history: self.history.counts().undo + self.history.counts().redo,
            snapshot_docs: self.snapshot_docs.len(),
            plan_steps: self.plans.steps(),
        }
    }

    fn replaced_refs(&self) -> Vec<&str> {
        self.replaced.iter().map(String::as_str).collect()
    }

    /// Replace the whole project, forgetting history and selection.
    pub fn set_project(&mut self, mut project: GraphProject) {
        register_library(
            &mut project,
            &self.replaced_refs(),
            self.whole_library,
            None,
        );
        project.layout.get_or_insert_with(default_screen);
        // The revisions carry over, so they keep moving on past the old project's and
        // nothing cached against them is mistaken for the new content. The new documents
        // are read whole against the old records, which records the old nodes and links
        // the new content lacks as removed. `from_json` has already taken the changes its
        // own reindex made, so they're marked again here.
        project.tracker = std::mem::take(&mut self.project.tracker);
        project
            .definitions
            .mark_whole_unless_shared_with(&self.project.definitions);
        project.reindex();
        project.take_type_changes();
        self.project = project;
        self.snapshot_docs.clear();
        self.path.clear();
        self.active_area = None;
        self.fit_screen();
        self.selected.clear();
        self.resolver.clear();
        self.explicit_gesture = false;
        self.gesture_pending = false;
        let snapshot = self.snapshot();
        self.history.reset(snapshot.clone());
        self.saved = snapshot;
    }

    /// The revision of a document: it moves on with every change to it.
    pub fn revision(&self, definition: &str) -> u64 {
        self.project.revision(definition)
    }

    /// What changed in a document since `since`, a revision it had before.
    pub fn changes_since(&self, definition: &str, since: u64) -> DocumentPatch {
        self.project.changes_since(definition, since)
    }

    pub fn selected_node_ids(&self) -> &[String] {
        &self.selected
    }

    pub fn set_selected_node_ids(&mut self, ids: Vec<String>) {
        self.selected = ids;
    }

    /// The project's content as an undo step holds it. Documents whose revision
    /// is unchanged reuse their copy.
    fn snapshot(&mut self) -> ProjectSnapshot {
        let mut docs = IndexMap::new();
        for (key, doc) in &self.project.definitions {
            if key != ROOT_ID && crate::library::is_library_ref(key) {
                continue;
            }
            let record = self.project.tracker.docs.get(key);
            let born = record.map_or(0, |r| r.born);
            let revision = self.project.revision(key);
            let copy = match self.snapshot_docs.get(key) {
                Some((at, copy)) if *at == (born, revision) => Rc::clone(copy),
                previous => {
                    let previous = previous
                        .filter(|((was_born, _), _)| *was_born == born)
                        .map(|((_, at), copy)| (*at, &**copy));
                    let copy = Rc::new(DocSnapshot::of(doc, previous, record));
                    self.snapshot_docs
                        .insert(key.clone(), ((born, revision), Rc::clone(&copy)));
                    copy
                }
            };
            docs.insert(key.clone(), copy);
        }
        self.snapshot_docs.retain(|key, _| docs.contains_key(key));
        ProjectSnapshot {
            docs,
            settings: self.project.settings,
            assets: self.project.assets.clone(),
        }
    }

    /// `snapshot` without the cache, for reads that take no `&mut`.
    fn snapshot_now(&self) -> ProjectSnapshot {
        let docs = self
            .project
            .definitions
            .iter()
            .filter(|(key, _)| *key == ROOT_ID || !crate::library::is_library_ref(key))
            .map(|(key, doc)| (key.clone(), Rc::new(DocSnapshot::of(doc, None, None))))
            .collect();
        ProjectSnapshot {
            docs,
            settings: self.project.settings,
            assets: self.project.assets.clone(),
        }
    }

    /// Edit the project through `f`: indexes are rebuilt, types forgotten and
    /// the result recorded as an undo step.
    pub fn edit<R>(&mut self, f: impl FnOnce(&mut GraphProject) -> R) -> R {
        self.settle();
        let result = f(&mut self.project);
        self.changed();
        result
    }

    /// Call after changing the project: takes its recorded changes into the
    /// revisions and the type invalidations, and records an undo step.
    pub(crate) fn changed(&mut self) {
        self.changed_with(true);
    }

    /// `changed`, where `retype` false keeps the node types as they are: a
    /// plain value edit, which doesn't change them.
    fn changed_with(&mut self, retype: bool) {
        let replaced: Vec<&str> = self.replaced.iter().map(String::as_str).collect();
        if self.project.library_may_change() {
            let edited = self
                .replaced
                .is_empty()
                .then(|| self.project.nodes_edited_since_sync())
                .flatten();
            register_library(
                &mut self.project,
                &replaced,
                self.whole_library,
                edited.as_deref(),
            );
        }
        self.project.reindex();
        self.settle_types(retype);
        let valid = self.valid_path(&self.path);
        if valid != self.path {
            self.commit_path(valid);
        }
        if self.batch_depth == 0 {
            if self.explicit_gesture {
                self.gesture_pending = true;
                return;
            }
            let snapshot = self.snapshot();
            // A pending gesture whose end wasn't signalled absorbs this edit rather
            // than leaving its own last step unrecorded.
            if std::mem::take(&mut self.gesture_pending) {
                self.history.replace_current(snapshot);
            } else {
                self.history.record(snapshot);
            }
        }
    }

    /// Forgets the types the changes since the last settle can alter.
    pub(crate) fn settle_types(&mut self, retype: bool) {
        let changes = self.project.take_type_changes();
        if changes.clear {
            self.resolver.clear();
        } else if retype && !changes.ids.is_empty() {
            let ids: Vec<&str> = changes.ids.iter().map(String::as_str).collect();
            self.resolver.invalidate(&self.project, &ids);
        }
    }

    /// Runs `f`, whose edits make one undo step together.
    pub fn batched<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.settle();
        self.batch_depth += 1;
        let result = f(self);
        self.batch_depth -= 1;
        if self.batch_depth == 0 {
            self.changed();
        }
        result
    }

    /// Like `edit`, but a gesture's steps (`first` false) only mark the gesture
    /// pending; `end_gesture` (or any later edit, undo, redo or saved marker)
    /// records them as the step the gesture began with.
    pub fn edit_gesture(&mut self, first: bool, f: impl FnOnce(&mut GraphProject)) {
        if first {
            self.settle();
        }
        f(&mut self.project);
        if first || self.explicit_gesture {
            self.changed();
            return;
        }
        self.project.reindex();
        self.settle_types(true);
        self.gesture_pending = true;
    }

    /// Starts a gesture: the edits until `end_gesture` make one undo step.
    pub fn begin_gesture(&mut self) {
        self.end_gesture();
        self.explicit_gesture = true;
    }

    /// Ends a gesture (begun by `begin_gesture`, or by `edit_gesture`) and
    /// records its steps as one. A no-op when nothing is pending.
    pub fn end_gesture(&mut self) {
        if std::mem::take(&mut self.explicit_gesture) {
            if std::mem::take(&mut self.gesture_pending) {
                let snapshot = self.snapshot();
                self.history.record(snapshot);
            }
        } else if std::mem::take(&mut self.gesture_pending) {
            let snapshot = self.snapshot();
            self.history.replace_current(snapshot);
        }
    }

    /// Closes an open gesture from a plain edit, unless it was begun explicitly:
    /// that one is ended by `end_gesture` alone.
    fn settle(&mut self) {
        if !self.explicit_gesture {
            self.end_gesture();
        }
    }

    // ── Screen ───────────────────────────────────────────────────────────────

    /// The panels, kept as the editor saved them. Each graph area's path is the
    /// navigation of the area; the active one's is `path`.
    pub fn set_screen(&mut self, screen: Value) {
        self.project.layout = Some(screen);
        self.fit_screen();
    }

    /// Replaces one area's editor state, keeping the rest of the screen.
    pub fn set_area_editor(&mut self, id: &str, editor: Value) {
        let Some(mut layout) = self.project.layout.clone() else {
            return;
        };
        if let Some(area) = layout
            .get_mut("areas")
            .and_then(Value::as_array_mut)
            .and_then(|areas| areas.iter_mut().find(|a| area_id(a) == Some(id)))
            && let Some(object) = area.as_object_mut()
        {
            object.insert("editor".to_owned(), editor);
        }
        self.set_screen(layout);
    }

    /// Makes a graph area the one commands act on, and takes its path as the
    /// navigation. An id the screen has no graph area for is ignored; `None`
    /// leaves the choice to the first graph area. Not an edit: no history step.
    pub fn set_active_area(&mut self, id: Option<&str>) {
        if id.is_some_and(|id| self.graph_area_index(id).is_none()) {
            return;
        }
        self.active_area = id.map(str::to_owned);
        let path = self
            .active_area_index()
            .and_then(|index| self.areas().get(index))
            .map(graph_path)
            .unwrap_or_default();
        self.path = self.valid_path(&path);
    }

    /// The id of the graph area commands act on: the active one, else the first the screen has.
    pub fn active_area_id(&self) -> Option<&str> {
        let index = self.active_area_index()?;
        self.areas().get(index).and_then(area_id)
    }

    /// Sets the path a graph area views. Stored as given, as the editor's
    /// screen does; the active area's navigation follows it, cut back to what exists.
    pub fn set_area_path(&mut self, id: &str, path: Vec<String>) {
        let Some(index) = self.graph_area_index(id) else {
            return;
        };
        if let Some(area) = self.area_mut(index) {
            set_path_field(area, &path);
        }
        if self.active_area_index() == Some(index) {
            self.path = self.valid_path(&path);
        }
    }

    /// Makes `path` the active area's navigation, storing it there when there is a graph area.
    fn commit_path(&mut self, path: Vec<String>) {
        self.path = path;
        let path = self.path.clone();
        if let Some(index) = self.active_area_index()
            && let Some(area) = self.area_mut(index)
        {
            set_path_field(area, &path);
        }
    }

    /// Cuts the graph areas' paths back to what exists, and the active area
    /// to a graph area the screen has, then takes the active path from it.
    fn fit_screen(&mut self) {
        if let Some(mut layout) = self.project.layout.take() {
            if let Some(areas) = layout.get_mut("areas").and_then(Value::as_array_mut) {
                for area in areas.iter_mut().filter(|a| is_graph_area(a)) {
                    let path = graph_path(area);
                    let valid = self.valid_path(&path);
                    if valid.len() != path.len() {
                        set_path_field(area, &valid);
                    }
                }
            }
            self.project.layout = Some(layout);
        }
        let ids = self.graph_area_ids();
        if !self.active_area.as_ref().is_some_and(|id| ids.contains(id)) {
            self.active_area = ids.first().cloned();
        }
        if let Some(index) = self.active_area_index()
            && let Some(area) = self.project.layout.as_ref().and_then(|l| area_at(l, index))
        {
            let path = graph_path(area);
            self.path = path;
        }
    }

    fn graph_area_ids(&self) -> Vec<String> {
        self.areas()
            .iter()
            .filter(|a| is_graph_area(a))
            .filter_map(|a| area_id(a).map(str::to_owned))
            .collect()
    }

    fn areas(&self) -> &[Value] {
        self.project
            .layout
            .as_ref()
            .and_then(|l| l.get("areas"))
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }

    fn graph_area_index(&self, id: &str) -> Option<usize> {
        self.areas()
            .iter()
            .position(|a| is_graph_area(a) && area_id(a) == Some(id))
    }

    /// The position in the screen of the area commands act on: the active
    /// one while the screen has it, else the first graph area.
    fn active_area_index(&self) -> Option<usize> {
        let areas = self.areas();
        self.active_area
            .as_deref()
            .and_then(|id| self.graph_area_index(id))
            .or_else(|| areas.iter().position(is_graph_area))
    }

    fn area_mut(&mut self, index: usize) -> Option<&mut Value> {
        self.project
            .layout
            .as_mut()?
            .get_mut("areas")?
            .as_array_mut()?
            .get_mut(index)
    }

    // ── History ──────────────────────────────────────────────────────────────

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    /// How many steps undo and redo have.
    pub fn history_counts(&self) -> super::HistoryCounts {
        self.history.counts()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    pub fn undo(&mut self) -> bool {
        self.end_gesture();
        match self.history.undo() {
            Some(snapshot) => {
                self.restore(&snapshot);
                self.plans.returned_to(&self.project, self.assets());
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self) -> bool {
        self.end_gesture();
        match self.history.redo() {
            Some(snapshot) => {
                self.restore(&snapshot);
                self.plans.returned_to(&self.project, self.assets());
                true
            }
            None => false,
        }
    }

    /// Makes the project's content `snapshot`'s. Only the documents that differ
    /// are changed, so the ones that didn't keep their revisions.
    fn restore(&mut self, snapshot: &ProjectSnapshot) {
        let defs = &mut self.project.definitions;
        let stale: Vec<String> = defs
            .keys()
            .filter(|key| *key != ROOT_ID && !crate::library::is_library_ref(key))
            .filter(|key| !snapshot.docs.contains_key(*key))
            .cloned()
            .collect();
        for key in stale {
            defs.shift_remove(&key);
        }
        for (key, copy) in &snapshot.docs {
            let mut next = copy.document();
            let live = defs.get(key);
            next.viewport = live.and_then(|doc| doc.viewport);
            match defs.get_mut(key) {
                Some(doc) if *doc != next => doc.replace_content(next),
                Some(_) => {}
                None => {
                    defs.insert(key.clone(), next);
                }
            }
        }
        if self.project.settings != snapshot.settings {
            self.project.set_settings(snapshot.settings);
        }
        if self.project.assets != snapshot.assets {
            self.project.set_assets(snapshot.assets.clone());
        }
        self.project.reindex();
        self.settle_types(true);
        let valid = self.valid_path(&self.path);
        self.commit_path(valid);
        let alive: FxHashSet<&str> = self
            .project
            .definitions
            .values()
            .flat_map(|d| d.nodes().iter().map(|n| n.id.as_str()))
            .collect();
        self.selected.retain(|id| alive.contains(id.as_str()));
    }

    /// Whether the project differs from how it was last marked saved.
    pub fn has_unsaved_changes(&self) -> bool {
        // A gesture in progress counts as a change: snapshotting it here would bring back the
        // per-step serialisation that ending gestures avoids, and this is asked often.
        if self.gesture_pending {
            return true;
        }
        // The history holds the project's snapshot as of its last change, so no new one is needed
        // except in the middle of a batch, whose edits aren't recorded yet.
        match self.history.current() {
            Some(current) if self.batch_depth == 0 => current != &self.saved,
            _ => self.snapshot_now() != self.saved,
        }
    }

    pub fn mark_saved(&mut self) {
        self.saved = self.saved_marker();
    }

    /// The project's current content, to mark as saved later with `mark_saved_as`.
    pub fn saved_marker(&mut self) -> ProjectSnapshot {
        self.end_gesture();
        match self.history.current() {
            Some(current) if self.batch_depth == 0 => current.clone(),
            _ => self.snapshot(),
        }
    }

    pub fn mark_saved_as(&mut self, marker: ProjectSnapshot) {
        self.saved = marker;
    }

    // ── Navigation ───────────────────────────────────────────────────────────

    /// The breadcrumb of group node ids from the root to the viewed document.
    pub fn path(&self) -> &[String] {
        &self.path
    }

    /// The longest start of `path` that still walks through group nodes.
    pub fn valid_path(&self, path: &[String]) -> Vec<String> {
        let mut doc = self.project.root();
        let mut valid = Vec::new();
        for id in path {
            let Some(next) = doc
                .node(id)
                .and_then(GraphNode::definition_ref)
                .and_then(|r| self.project.document(r))
            else {
                break;
            };
            valid.push(id.clone());
            doc = next;
        }
        valid
    }

    pub fn set_path(&mut self, path: Vec<String>) {
        let valid = self.valid_path(&path);
        self.commit_path(valid);
    }

    /// Enter a group node of the viewed document.
    pub fn enter_group(&mut self, group_node_id: &str) {
        let mut path = self.path.clone();
        path.push(group_node_id.to_owned());
        self.set_path(path);
    }

    pub fn exit_group(&mut self) {
        let mut path = self.path.clone();
        path.pop();
        self.commit_path(path);
    }

    /// Jump to a depth in the breadcrumb.
    pub fn jump_to_path(&mut self, path: Vec<String>) {
        self.set_path(path);
    }

    /// The key in `definitions` of the document `path` leads to; the root when it leads nowhere.
    pub fn definition_ref_at(&self, path: &[String]) -> String {
        let mut key = ROOT_ID.to_owned();
        for id in path {
            let next = self
                .project
                .document(&key)
                .and_then(|d| d.node(id))
                .and_then(GraphNode::definition_ref);
            match next {
                Some(r) => key = r.to_owned(),
                None => break,
            }
        }
        key
    }

    /// The shortest group path from the root to the document `definition_ref`, or `None`
    /// when no group node reaches it.
    pub fn path_to_definition(&self, definition_ref: &str) -> Option<Vec<String>> {
        let mut queue = VecDeque::from([(ROOT_ID.to_owned(), Vec::new())]);
        let mut visited = FxHashSet::default();
        while let Some((key, path)) = queue.pop_front() {
            if key == definition_ref {
                return Some(path);
            }
            if !visited.insert(key.clone()) {
                continue;
            }
            let Some(doc) = self.project.document(&key) else {
                continue;
            };
            for node in doc.nodes() {
                if let Some(next) = node.definition_ref() {
                    let mut next_path = path.clone();
                    next_path.push(node.id.clone());
                    queue.push_back((next.to_owned(), next_path));
                }
            }
        }
        None
    }

    pub fn document_at(&self, path: &[String]) -> &GraphDocument {
        self.project
            .document(&self.definition_ref_at(path))
            .unwrap_or_else(|| self.project.root())
    }

    pub fn active_document(&self) -> &GraphDocument {
        self.document_at(&self.path)
    }

    pub fn active_definition_ref(&self) -> String {
        self.definition_ref_at(&self.path)
    }

    /// Whether the subgraph `path` leads to (or any of its ancestors) is locked.
    pub fn is_locked_at(&self, path: &[String]) -> bool {
        let mut doc = self.project.root();
        for id in path {
            let Some(node) = doc.node(id) else {
                return false;
            };
            if node.group.as_ref().is_some_and(|g| g.locked) {
                return true;
            }
            match node.definition_ref().and_then(|r| self.project.document(r)) {
                Some(next) if next.locked => return true,
                Some(next) => doc = next,
                None => return false,
            }
        }
        false
    }

    pub fn is_locked(&self) -> bool {
        self.is_locked_at(&self.path)
    }

    /// The label of each segment of a breadcrumb path.
    pub fn path_labels(&self, path: &[String]) -> Vec<(String, String, bool)> {
        let mut doc = self.project.root();
        let mut labels = Vec::new();
        for id in path {
            let Some(node) = doc.node(id) else { break };
            labels.push((
                id.clone(),
                self.group_label(node),
                node.group.as_ref().is_some_and(|g| g.locked),
            ));
            match node.definition_ref().and_then(|r| self.project.document(r)) {
                Some(next) => doc = next,
                None => break,
            }
        }
        labels
    }

    fn group_label(&self, node: &GraphNode) -> String {
        node.data
            .label
            .clone()
            .unwrap_or_else(|| resolve_descriptor(node, &self.project).label.clone())
    }

    pub fn node(&self, id: &str) -> Option<&GraphNode> {
        self.project.resolve_node(id)
    }

    pub fn resolve_descriptor(&self, node: &GraphNode) -> Arc<NodeDescriptor> {
        resolve_descriptor(node, &self.project)
    }

    // ── Types ────────────────────────────────────────────────────────────────

    /// The variables' types a document is viewed with from `path`: those of
    /// the group node each level was entered through.
    pub fn view_bindings(&self, doc_ref: &str, path: &[String]) -> TypeBindings {
        let mut key = ROOT_ID.to_owned();
        let mut bindings = TypeBindings::new();
        if key == doc_ref {
            return bindings;
        }
        for id in path {
            let Some(node) = self.project.document(&key).and_then(|d| d.node(id)) else {
                break;
            };
            let Some(next) = node.definition_ref() else {
                break;
            };
            let resolved = self.resolver.resolve(&self.project, node, &bindings);
            bindings = resolved.bindings.clone().unwrap_or_default();
            key = next.to_owned();
            if key == doc_ref {
                return bindings;
            }
        }
        TypeBindings::new()
    }

    /// A node's resolved types as seen from `path` (the active one by default).
    pub fn types_of(
        &self,
        node_id: &str,
        path: Option<&[String]>,
    ) -> Option<Rc<ResolvedNodeTypes>> {
        let node = self.node(node_id)?;
        let doc_ref = self.project.definition_ref_of(node_id)?;
        let bindings = self.view_bindings(doc_ref, path.unwrap_or(&self.path));
        Some(self.resolver.resolve(&self.project, node, &bindings))
    }

    pub fn resolve_input_type(&self, node_id: &str, input: &str) -> WgslType {
        self.resolve_input_type_at(node_id, input, &self.path)
    }

    /// The types below are as the node is seen from `path`, the document it sits in.
    pub fn resolve_input_type_at(&self, node_id: &str, input: &str, path: &[String]) -> WgslType {
        self.types_of(node_id, Some(path))
            .and_then(|t| t.input_type(input))
            .unwrap_or(WgslType::F32)
    }

    pub fn resolve_node_output_type(&self, node_id: &str) -> WgslType {
        self.resolve_node_output_type_at(node_id, &self.path)
    }

    pub fn resolve_node_output_type_at(&self, node_id: &str, path: &[String]) -> WgslType {
        self.types_of(node_id, Some(path))
            .map_or(WgslType::F32, |t| t.output_type)
    }

    pub fn resolve_output_handle_type(&self, node_id: &str, handle: &str) -> WgslType {
        self.resolve_output_handle_type_at(node_id, handle, &self.path)
    }

    pub fn resolve_output_handle_type_at(
        &self,
        node_id: &str,
        handle: &str,
        path: &[String],
    ) -> WgslType {
        self.types_of(node_id, Some(path))
            .map_or(WgslType::F32, |t| t.output_handle_type(handle))
    }

    pub fn resolve_node_inputs(&self, node_id: &str) -> Vec<NodeInputDef> {
        self.resolve_node_inputs_at(node_id, &self.path)
    }

    pub fn resolve_node_inputs_at(&self, node_id: &str, path: &[String]) -> Vec<NodeInputDef> {
        self.types_of(node_id, Some(path))
            .map(|t| t.resolved_inputs.clone())
            .unwrap_or_default()
    }

    pub fn resolve_node_outputs(&self, node_id: &str) -> Vec<NodeOutputDef> {
        self.resolve_node_outputs_at(node_id, &self.path)
    }

    pub fn resolve_node_outputs_at(&self, node_id: &str, path: &[String]) -> Vec<NodeOutputDef> {
        self.types_of(node_id, Some(path))
            .map(|t| t.resolved_outputs.clone())
            .unwrap_or_default()
    }

    /// The type an input would get from its links alone, ignoring the type the
    /// user forced on the node.
    pub fn resolve_inferred_input_type(&self, node_id: &str, input: &str) -> WgslType {
        self.resolve_inferred_input_type_at(node_id, input, &self.path)
    }

    pub fn resolve_inferred_input_type_at(
        &self,
        node_id: &str,
        input: &str,
        path: &[String],
    ) -> WgslType {
        let Some(node) = self.node(node_id) else {
            return WgslType::F32;
        };
        let Some(doc_ref) = self.project.definition_ref_of(node_id) else {
            return WgslType::F32;
        };
        let bindings = self.view_bindings(doc_ref, path);
        let mut data = node.data.clone();
        data.types.clear();
        self.resolver
            .resolve_with(&self.project, node, &data, &bindings)
            .input_type(input)
            .unwrap_or(WgslType::F32)
    }

    /// The links of `doc_ref` to sockets their nodes don't have as seen from
    /// the active path: kept, but ignored and not drawn.
    pub fn unavailable_links(&self, doc_ref: &str, path: &[String]) -> FxHashSet<String> {
        let Some(doc) = self.project.document(doc_ref) else {
            return FxHashSet::default();
        };
        crate::types::unavailable_edges(doc.edges(), |id| self.types_of(id, Some(path)))
            .into_iter()
            .collect()
    }

    /// Zone membership / invalid links of a document, derived from its links. It is found again
    /// only when what it reads changes, and codegen and the texture analysis share it.
    pub fn zone_analysis(&self, doc: &GraphDocument) -> Rc<ZoneAnalysis> {
        let options = zone_options(&self.project);
        // A document of the project is told from the same one by its revision, and the root's
        // from the edits since that left it as it was, with no fingerprint of it made.
        let key = std::iter::once(ROOT_ID)
            .chain(self.project.definitions.keys().map(String::as_str))
            .find(|key| {
                self.project
                    .definitions
                    .get(key)
                    .is_some_and(|d| std::ptr::eq(d, doc))
            });
        match key {
            Some(key) => cached_zone_analysis_of(&self.resolver, &self.project, doc, key, &options),
            None => cached_zone_analysis(&self.resolver, &self.project, doc, &options),
        }
    }

    pub fn active_zones(&self) -> Rc<ZoneAnalysis> {
        self.zone_analysis(self.active_document())
    }

    /// What a node's type picker offers; `None` for nodes without a choice.
    pub fn type_choice(&self, node_id: &str) -> Option<TypeChoice> {
        self.type_choice_at(node_id, &self.path)
    }

    /// Whether `type_choice` would give one for `node`, without working out its types.
    pub(crate) fn has_type_choice(&self, node: &GraphNode) -> bool {
        has_type_picker(node) && self.resolve_descriptor(node).has_pickable_types()
    }

    pub fn type_choice_at(&self, node_id: &str, path: &[String]) -> Option<TypeChoice> {
        let node = self.node(node_id)?;
        if !has_type_picker(node) {
            return None;
        }
        let descriptor = self.resolve_descriptor(node);
        let pickable = descriptor.pickable_types()?;
        let primary = descriptor
            .primary_input
            .as_deref()
            .and_then(|id| descriptor.input(id))
            .or(descriptor.inputs.first());
        Some(TypeChoice {
            types: pickable.types,
            inferable: pickable.inferable,
            forced: node.data.types.get(&pickable.key).copied(),
            inferred: if pickable.inferable {
                primary.map_or(WgslType::F32, |p| {
                    self.resolve_inferred_input_type_at(node_id, &p.id, path)
                })
            } else {
                self.resolve_node_output_type_at(node_id, path)
            },
        })
    }

    /// Force a node's type, or go back to inference with `None`.
    pub fn set_node_type(&mut self, node_id: &str, ty: Option<WgslType>) {
        if ty.is_some_and(WgslType::is_buffer) || self.type_choice(node_id).is_none() {
            return;
        }
        let Some(node) = self.node(node_id) else {
            return;
        };
        let Some(pickable) = self.resolve_descriptor(node).pickable_types() else {
            return;
        };
        self.update_node_data(node_id, |data| match ty {
            Some(t) => {
                data.types.insert(pickable.key.clone(), t);
            }
            None => {
                data.types.remove(&pickable.key);
            }
        });
    }

    /// The inputs of a group node hidden by its enums' values and its types, or a Color Ramp's unused ones.
    pub fn hidden_inputs(&self, node_id: &str) -> FxHashSet<String> {
        self.hidden_inputs_at(node_id, &self.path)
    }

    pub fn hidden_inputs_at(&self, node_id: &str, path: &[String]) -> FxHashSet<String> {
        let Some(node) = self.node(node_id) else {
            return FxHashSet::default();
        };
        if node.is(COLOR_RAMP) {
            let linked = self
                .project
                .document_of(node_id)
                .map(|doc| {
                    doc.edges_into(node_id)
                        .map(|e| e.target_handle.clone())
                        .collect()
                })
                .unwrap_or_default();
            return color_ramp_hidden_inputs(&node.data, &linked);
        }
        let Some(def) = node.definition_ref().and_then(|r| self.project.document(r)) else {
            return FxHashSet::default();
        };
        let bindings = self
            .types_of(node_id, Some(path))
            .and_then(|t| t.bindings.clone())
            .unwrap_or_default();
        let Some(doc) = self.project.document_of(node_id) else {
            return FxHashSet::default();
        };
        let values = group_constants(
            &EnumDocument::of(doc),
            node,
            &self.project,
            &bindings,
            &BTreeMap::new(),
        );
        hidden_inputs_of(&def.inputs, &values, &bindings)
            .into_iter()
            .collect()
    }

    // ── Node data ────────────────────────────────────────────────────────────

    /// Change a node's data (in whichever document holds it).
    pub fn update_node_data(&mut self, node_id: &str, f: impl FnOnce(&mut NodeData)) {
        self.update_node_data_with(node_id, f, true);
    }

    /// Like `update_node_data`; `retype` false leaves the node types as they were.
    pub fn update_node_data_with(
        &mut self,
        node_id: &str,
        f: impl FnOnce(&mut NodeData),
        retype: bool,
    ) {
        let Some(key) = self.project.definition_ref_of(node_id).map(str::to_owned) else {
            return;
        };
        let edited = self
            .project
            .definitions
            .get_mut(&key)
            .and_then(|d| d.edit_node(node_id, |node| f(&mut node.data)));
        if edited.is_none() {
            return;
        }
        self.changed_with(retype);
    }

    /// Replaces a node's curve. Types don't depend on it.
    pub fn set_curve(&mut self, node_id: &str, curve: Vec<CurvePoint>) {
        self.update_node_data_with(node_id, |data| data.curve = Some(curve), false);
    }

    /// Set the value an input holds while unlinked (`None` clears it).
    pub fn set_input_value(&mut self, node_id: &str, input: &str, value: Option<InputValue>) {
        let converted = self.converted_colors(node_id, input, value.as_ref());
        self.update_node_data_with(
            node_id,
            |data| {
                match value {
                    Some(v) => {
                        data.values.insert(input.to_owned(), v);
                    }
                    None => {
                        data.values.remove(input);
                    }
                }
                for (component, number) in converted {
                    data.values.insert(component, number.into());
                }
            },
            false,
        );
    }

    /// The components a colour widget's mode change sets so the colour stays
    /// the same.
    fn converted_colors(
        &self,
        node_id: &str,
        input: &str,
        value: Option<&InputValue>,
    ) -> Vec<(String, f64)> {
        let Some(node) = self.node(node_id) else {
            return Vec::new();
        };
        let Some(def) = node.definition_ref().and_then(|r| self.project.document(r)) else {
            return Vec::new();
        };
        let Some(widget @ GroupWidget::Color { mode, .. }) = &def.widget else {
            return Vec::new();
        };
        if mode != input {
            return Vec::new();
        }
        let Some(variants) = def
            .inputs
            .iter()
            .find(|h| h.id == *mode)
            .and_then(|h| h.variants.as_deref())
        else {
            return Vec::new();
        };
        let mut after = node.data.values.clone();
        match value {
            Some(v) => after.insert(input.to_owned(), *v),
            None => after.remove(input),
        };
        let linked: FxHashSet<String> = self
            .project
            .document_of(node_id)
            .map(|doc| {
                doc.edges_into(node_id)
                    .map(|e| e.target_handle.clone())
                    .collect()
            })
            .unwrap_or_default();
        color_mode_conversion(
            widget,
            variants,
            &def.defaults,
            &node.data.values,
            &after,
            &linked,
        )
        .unwrap_or_default()
    }

    /// Pick an option of one of the node's settings.
    pub fn set_setting(&mut self, node_id: &str, key: &str, value: &str) {
        self.update_node_data(node_id, |data| {
            data.settings.insert(key.to_owned(), value.to_owned());
        });
    }

    pub fn default_node_label(&self, node_id: &str) -> String {
        self.node(node_id).map_or_else(String::new, |n| {
            resolve_descriptor(n, &self.project).label.clone()
        })
    }

    pub fn node_label(&self, node_id: &str) -> String {
        self.node(node_id)
            .map_or_else(String::new, |n| self.group_label(n))
    }

    pub fn set_node_label(&mut self, node_id: &str, label: Option<String>) {
        let label = label.map(|l| l.trim().to_owned()).filter(|l| !l.is_empty());
        self.update_node_data(node_id, |data| data.label = label);
    }

    /// Names a node for group text, or clears its name. A name must be a text name
    /// (see `group_text::check_node_name`) and no other node of the same document may have it.
    pub fn set_node_name(&mut self, node_id: &str, name: Option<String>) -> Result<(), String> {
        let name = name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
        if let Some(name) = &name {
            super::group_text::check_node_name(name)?;
            let key = self
                .project
                .definition_ref_of(node_id)
                .map(str::to_owned)
                .ok_or_else(|| format!("no node \"{node_id}\""))?;
            let taken = self.project.document(&key).is_some_and(|doc| {
                doc.nodes()
                    .iter()
                    .any(|n| n.id != node_id && n.data.name.as_deref() == Some(name))
            });
            if taken {
                return Err(format!(
                    "another node in this document is already named \"{name}\""
                ));
            }
        }
        self.update_node_data(node_id, |data| data.name = name);
        Ok(())
    }

    /// Put nodes' input values, settings and picked types back to their
    /// defaults. What makes a node what it is (its code, sockets, zone items,
    /// label) is kept.
    pub fn reset_nodes(&mut self, node_ids: &[String]) {
        if self.is_locked() {
            return;
        }
        self.batched(|model| {
            for id in node_ids {
                let Some(node) = model.node(id) else { continue };
                let descriptor = model.resolve_descriptor(node);
                let defaults = descriptor.default_data.clone();
                model.update_node_data(id, |data| {
                    data.values = defaults.values.clone();
                    // An input that falls back holds no value of its own.
                    data.values.retain(|handle, _| {
                        !descriptor
                            .inputs
                            .iter()
                            .any(|i| i.id == *handle && i.fallback)
                    });
                    data.settings = defaults.settings.clone();
                    data.types = defaults.types.clone();
                    data.curve = defaults.curve.clone();
                });
            }
        });
    }

    /// Show only the linked sockets of nodes, or all of them again when every
    /// one of them already shows only those.
    pub fn toggle_unlinked_sockets(&mut self, node_ids: &[String]) {
        if self.is_locked() {
            return;
        }
        let all_hidden = node_ids
            .iter()
            .filter_map(|id| self.node(id))
            .all(|n| n.data.hide_unlinked == Some(true));
        self.batched(|model| {
            for id in node_ids {
                model.update_node_data(id, |data| {
                    data.hide_unlinked = (!all_hidden).then_some(true)
                });
            }
        });
    }

    // ── Adding and removing ──────────────────────────────────────────────────

    pub(crate) fn doc_mut(&mut self, key: &str) -> Option<&mut GraphDocument> {
        self.project.definitions.get_mut(key)
    }

    /// Add a node of a registered type to the active document; `None` when
    /// the document is locked or the type is unknown.
    pub fn add_node(&mut self, node_type: &str, position: Point) -> Option<String> {
        self.add_node_with(node_type, position, None)
    }

    pub fn add_node_with(
        &mut self,
        node_type: &str,
        position: Point,
        data: Option<NodeData>,
    ) -> Option<String> {
        if self.is_locked() || !is_addable(node_type) {
            return None;
        }
        let mut node = GraphNode::new(self.next_id(), node_type, position);
        let defaults = default_data_for_type(node_type);
        node.data = match data {
            Some(d) => d.with_defaults(&defaults),
            None => defaults,
        };
        let id = node.id.clone();
        let key = self.active_definition_ref();
        self.doc_mut(&key)?.add_node(node);
        self.changed();
        Some(id)
    }

    /// A Group Input or Group Output in the active document. Its sockets come
    /// from the definition's interface, so it has no registered descriptor.
    pub fn add_boundary_node(&mut self, node_type: &str, position: Point) -> Option<String> {
        if self.is_locked() {
            return None;
        }
        let node = GraphNode::new(self.next_id(), node_type, position);
        let id = node.id.clone();
        let key = self.active_definition_ref();
        self.doc_mut(&key)?.add_node(node);
        self.changed();
        Some(id)
    }

    /// Zone nodes always go in pairs: the ids given, plus the partner of every
    /// zone boundary among them.
    fn with_zone_partners(&self, ids: &FxHashSet<String>) -> FxHashSet<String> {
        let zones = self.active_zones();
        let mut all = ids.clone();
        for id in ids {
            if let Some(zone) = zones.zone_of(id) {
                all.insert(zone.input_id.clone());
                all.insert(zone.output_id.clone());
            }
        }
        all
    }

    /// Delete nodes (and links) of the active document; zone partners go too.
    pub fn delete_nodes(&mut self, node_ids: &[String], edge_ids: &[String]) -> bool {
        if self.is_locked() {
            return false;
        }
        let key = self.active_definition_ref();
        let Some(doc) = self.project.document(&key) else {
            return false;
        };
        let wanted: FxHashSet<String> = node_ids
            .iter()
            .filter(|id| doc.node(id).is_some_and(GraphNode::deletable))
            .cloned()
            .collect();
        let removed: FxHashSet<String> = self.with_zone_partners(&wanted);
        let edge_set: FxHashSet<&String> = edge_ids.iter().collect();
        let kept_edges = doc
            .edges()
            .iter()
            .filter(|e| {
                !edge_set.contains(&e.id)
                    && !removed.contains(&e.source)
                    && !removed.contains(&e.target)
            })
            .count();
        if removed.is_empty() && kept_edges == doc.edges().len() {
            return false;
        }
        let frame_of = self.active_frames().frame_of;
        // What a deleted frame held stays, in the frame around it.
        let reframed: Vec<(String, Option<String>)> = doc
            .nodes()
            .iter()
            .filter_map(|node| {
                let mut frame = node.frame.clone();
                while let Some(f) = &frame {
                    if !removed.contains(f) {
                        break;
                    }
                    frame = frame_of.get(f).cloned();
                }
                (frame != node.frame).then(|| (node.id.clone(), frame))
            })
            .collect();
        let doc = self.doc_mut(&key).expect("checked");
        doc.retain_nodes(|n| !removed.contains(&n.id));
        doc.retain_edges(|e| {
            !edge_set.contains(&e.id)
                && !removed.contains(&e.source)
                && !removed.contains(&e.target)
        });
        for (id, frame) in reframed {
            doc.edit_node(&id, |node| node.frame = frame);
        }
        self.selected.retain(|id| !removed.contains(id));
        self.changed();
        true
    }

    /// Delete nodes, linking what fed them to what they fed: each link out of
    /// the deleted nodes is traced back through them, along the input of the
    /// same type as the output it leaves (or the first linked input), to a
    /// node that stays. Links that wouldn't be valid are dropped.
    pub fn dissolve_nodes(&mut self, node_ids: &[String]) -> bool {
        if self.is_locked() {
            return false;
        }
        let doc = self.active_document();
        let wanted: FxHashSet<String> = node_ids.iter().cloned().collect();
        let mut removed = self.with_zone_partners(&wanted);
        removed.retain(|id| doc.node(id).is_some_and(GraphNode::deletable));
        let links: Vec<Connection> = doc
            .edges()
            .iter()
            .filter(|e| removed.contains(&e.source) && !removed.contains(&e.target))
            .filter_map(|edge| {
                let upstream =
                    self.upstream_through(&removed, &edge.source, &edge.source_handle)?;
                Some(Connection::new(
                    upstream.source,
                    upstream.source_handle,
                    &edge.target,
                    &edge.target_handle,
                ))
            })
            .collect();
        let removed: Vec<String> = removed.into_iter().collect();
        if !self.delete_nodes(&removed, &[]) {
            return false;
        }
        for link in links {
            if self.is_valid_connection(&link) {
                self.connect(link);
            }
        }
        true
    }

    fn upstream_through(
        &self,
        removed: &FxHashSet<String>,
        node_id: &str,
        handle: &str,
    ) -> Option<GraphEdge> {
        let doc = self.active_document();
        let mut seen = FxHashSet::default();
        let (mut node, mut handle) = (node_id.to_owned(), handle.to_owned());
        while seen.insert(node.clone()) {
            let ty = self.resolve_output_handle_type(&node, &handle);
            let hidden = self.hidden_inputs(&node);
            let incoming: Vec<&GraphEdge> = self
                .resolve_node_inputs(&node)
                .iter()
                .filter(|i| !hidden.contains(&i.id))
                .flat_map(|input| {
                    doc.edges_into(&node)
                        .filter(move |e| e.target_handle == input.id)
                })
                .collect();
            let fed = incoming
                .iter()
                .find(|e| self.resolve_input_type(&node, &e.target_handle) == ty)
                .or(incoming.first())?;
            if !removed.contains(&fed.source) {
                return Some((*fed).clone());
            }
            (node, handle) = (fed.source.clone(), fed.source_handle.clone());
        }
        None
    }

    // ── Clipboard ────────────────────────────────────────────────────────────

    /// Copy nodes (zone partners with them) and the links among them.
    pub fn copy_nodes(&self, node_ids: &[String]) -> Option<NodeClipboard> {
        let doc = self.active_document();
        let ids = self.with_zone_partners(&self.with_frame_contents(node_ids));
        let nodes: Vec<GraphNode> = doc
            .nodes()
            .iter()
            .filter(|n| ids.contains(&n.id) && n.deletable())
            .cloned()
            .collect();
        if nodes.is_empty() {
            return None;
        }
        let kept: FxHashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        let edges = doc
            .edges()
            .iter()
            .filter(|e| kept.contains(e.source.as_str()) && kept.contains(e.target.as_str()))
            .cloned()
            .collect();
        Some(NodeClipboard {
            from: self.active_definition_ref(),
            nodes,
            edges,
        })
    }

    /// Paste a clipboard into the active document, its top-left at `position`
    /// (where it was copied from by default). Group nodes of a group that's
    /// gone, or that would contain itself, are skipped, and so are boundary
    /// nodes of another group: they show their own group's inputs and outputs.
    /// Returns the new nodes' ids.
    pub fn paste_nodes(
        &mut self,
        clipboard: &NodeClipboard,
        position: Option<Point>,
    ) -> Vec<String> {
        if self.is_locked() {
            return Vec::new();
        }
        let home = clipboard.from == self.active_definition_ref();
        let pasted: Vec<GraphNode> = clipboard
            .nodes
            .iter()
            .filter(|n| {
                (home || n.side().is_none())
                    && n.definition_ref().is_none_or(|r| {
                        self.project.document(r).is_some() && !self.would_create_group_cycle(r)
                    })
            })
            .cloned()
            .collect();
        if pasted.is_empty() {
            return Vec::new();
        }
        let clipboard = &NodeClipboard {
            from: clipboard.from.clone(),
            nodes: pasted,
            edges: clipboard.edges.clone(),
        };
        let min_x = clipboard
            .nodes
            .iter()
            .map(|n| n.position.x)
            .fold(f64::INFINITY, f64::min);
        let min_y = clipboard
            .nodes
            .iter()
            .map(|n| n.position.y)
            .fold(f64::INFINITY, f64::min);
        let offset = position.map_or(Point::default(), |p| Point::new(p.x - min_x, p.y - min_y));
        let (nodes, edges, _) =
            clone_subgraph(&clipboard.nodes, &clipboard.edges, offset, &self.ids);
        let ids: Vec<String> = nodes.iter().map(|n| n.id.clone()).collect();
        let key = self.active_definition_ref();
        let Some(doc) = self.doc_mut(&key) else {
            return Vec::new();
        };
        doc.add_nodes(nodes);
        doc.add_edges(edges);
        self.selected = ids.clone();
        self.changed();
        ids
    }

    pub fn duplicate_nodes(&mut self, node_ids: &[String]) -> Vec<String> {
        match self.copy_nodes(node_ids) {
            Some(clipboard) => self.paste_nodes(&clipboard, None),
            None => Vec::new(),
        }
    }

    // ── Connections ──────────────────────────────────────────────────────────

    pub(crate) fn link_fits(
        &self,
        source: &GraphNode,
        source_handle: &str,
        target: &GraphNode,
        target_handle: &str,
    ) -> bool {
        self.link_fits_at(source, source_handle, target, target_handle, &self.path)
    }

    /// `link_fits` as seen from `path`: the types the two nodes resolve to there.
    pub(crate) fn link_fits_at(
        &self,
        source: &GraphNode,
        source_handle: &str,
        target: &GraphNode,
        target_handle: &str,
        path: &[String],
    ) -> bool {
        let source_type = self.resolve_output_handle_type_at(&source.id, source_handle, path);
        let descriptor = self.resolve_descriptor(target);

        // For nodes with resolve_inputs, validate against active inputs only.
        if descriptor.resolve_inputs.is_some() && descriptor.type_family.is_some() {
            return self
                .resolve_node_inputs_at(&target.id, path)
                .iter()
                .find(|i| i.id == target_handle)
                .is_some_and(|i| is_connection_compatible(source_type, i.default_type()));
        }
        let Some(input) = descriptor.input(target_handle) else {
            return false;
        };

        // An inferred zone item takes the type of any initial value, and its
        // next value converts to that type. A compute output's item has no
        // initial value: it takes the type of the value written to it.
        if input.family.as_deref() == Some(&inferred_item_family(target_handle)) {
            return ((is_zone_input(&target.node_type) || target.is(COMPUTE_OUTPUT))
                && !source_type.is_buffer())
                || is_connection_compatible(
                    source_type,
                    self.resolve_input_type_at(&target.id, target_handle, path),
                );
        }
        // If the target has a node-wide override, validate against that type.
        if let Some(forced) = target
            .data
            .types
            .get(&input_family_key(input, &descriptor.inputs))
        {
            return is_connection_compatible(source_type, *forced);
        }
        // Valid if the source can be converted to any type within the family.
        input
            .types
            .iter()
            .any(|t| is_connection_compatible(source_type, *t))
    }

    /// Whether `connection` may be made in the active document. Rejects
    /// connections that would close a cycle (zones included), type
    /// mismatches (a higher-N value into a lower-N input), connections
    /// breaking zone rules or invalidating existing links, and anything but
    /// an enum picking a Match node's case. Dropping on a zone's virtual
    /// "new item" handle accepts any type.
    pub fn is_valid_connection(&self, c: &Connection) -> bool {
        let doc = self.active_document();
        let (Some(source), Some(target)) = (doc.node(&c.source), doc.node(&c.target)) else {
            return false;
        };
        if c.source_handle == NEW_ITEM_HANDLE && c.target_handle == NEW_ITEM_HANDLE {
            return false;
        }
        if would_create_cycle(doc.nodes(), doc.edges(), &c.source, &c.target) {
            return false;
        }
        if c.source_handle != NEW_ITEM_HANDLE
            && c.target_handle != NEW_ITEM_HANDLE
            && !self.link_fits(source, &c.source_handle, target, &c.target_handle)
        {
            return false;
        }
        // A Match node's cases come from its enum: nothing else can pick one.
        if target.is(MATCH)
            && c.target_handle == MATCH_SELECTOR
            && EnumDocument::of(doc)
                .enum_of_output(&c.source, &c.source_handle)
                .is_none()
        {
            return false;
        }
        self.respects_zones(doc, target, c)
    }

    /// Whether adding the link leaves every existing one as valid as it was.
    fn respects_zones(&self, doc: &GraphDocument, target: &GraphNode, c: &Connection) -> bool {
        let descriptor = self.resolve_descriptor(target);
        let variadic = descriptor
            .input(&c.target_handle)
            .is_some_and(|i| i.variadic);
        let candidate = GraphEdge {
            id: "__candidate__".to_owned(),
            source: c.source.clone(),
            target: c.target.clone(),
            source_handle: c.source_handle.clone(),
            target_handle: c.target_handle.clone(),
        };
        let mut edges: Vec<GraphEdge> = doc
            .edges()
            .iter()
            .filter(|e| {
                variadic
                    || c.target_handle == NEW_ITEM_HANDLE
                    || !(e.target == c.target && e.target_handle == c.target_handle)
            })
            .cloned()
            .collect();
        edges.push(candidate);
        let before = self.zone_analysis(doc).invalid_edges.clone();
        let after = analyze_zones_checked(
            &self.resolver,
            &self.project,
            doc,
            doc.nodes(),
            &edges,
            &zone_options(&self.project),
        )
        .invalid_edges;
        after.iter().all(|id| before.contains(id))
    }

    /// Link two handles of the active document. Non-variadic inputs keep a
    /// single incoming link (the new one replaces it); a zone's virtual handle
    /// creates a state item. Returns whether anything was linked.
    pub fn connect(&mut self, c: Connection) -> bool {
        if self.is_locked() {
            return false;
        }
        if c.source_handle == NEW_ITEM_HANDLE || c.target_handle == NEW_ITEM_HANDLE {
            return self.connect_new_zone_item(&c);
        }
        let key = self.active_definition_ref();
        let Some(doc) = self.project.document(&key) else {
            return false;
        };
        let Some(target) = doc.node(&c.target) else {
            return false;
        };
        // Refused rather than kept invalid: nothing could compute a cycle.
        if would_create_cycle(doc.nodes(), doc.edges(), &c.source, &c.target) {
            return false;
        }
        let variadic = self
            .resolve_descriptor(target)
            .input(&c.target_handle)
            .is_some_and(|i| i.variadic);
        // A group's output is linked on one of its Group Output nodes at a time.
        let output = target.is(GROUP_OUTPUT);
        let replaced = |e: &GraphEdge| {
            e.target_handle == c.target_handle
                && (e.target == c.target
                    || (output && doc.node(&e.target).is_some_and(|n| n.is(GROUP_OUTPUT))))
                && (!variadic || (e.source == c.source && e.source_handle == c.source_handle))
        };
        let gone: Vec<String> = doc
            .edges()
            .iter()
            .filter(|e| replaced(e))
            .map(|e| e.id.clone())
            .collect();
        let edge_id = self.next_id();
        let doc = self.doc_mut(&key).expect("checked");
        doc.remove_edges(gone.iter().map(String::as_str));
        doc.add_edge(c.into_edge(edge_id));
        self.changed();
        true
    }

    // ── Code generation ──────────────────────────────────────────────────────

    /// Generate the program drawing the project's root document, reading
    /// unlinked input values of the root from uniforms.
    pub fn generate(&self) -> Result<Program, CodegenError> {
        self.generate_with(&ShaderOptions {
            glsl: false,
            uniform_scopes: vec![ROOT_ID.to_owned()],
            interface_only: false,
            no_folding: false,
            no_hoisting: false,
        })
    }

    pub fn generate_with(&self, options: &ShaderOptions) -> Result<Program, CodegenError> {
        generate_program(&self.project, &self.resolver, options)
    }

    // ── Layout ───────────────────────────────────────────────────────────────

    /// Lay out a document's nodes left to right, among themselves (`node_ids`
    /// only, if given), after splitting its branching outputs at reroutes.
    /// Returns whether any node moved or reroute was added.
    pub fn layout_document(
        &mut self,
        definition_ref: &str,
        node_ids: Option<&[String]>,
        options: &LayoutOptions<'_>,
    ) -> Result<bool, LayoutError> {
        if self.project.document(definition_ref).is_none() || is_library_ref(definition_ref) {
            return Ok(false);
        }
        if let LayoutEngine::Answers(placements) = options.engine {
            return self.layout_placed(definition_ref, node_ids, placements);
        }
        let mint = Mint::new(None);
        let only: Option<FxHashSet<&str>> =
            node_ids.map(|ids| ids.iter().map(String::as_str).collect());
        let branched = self.split_branches(definition_ref, only.as_ref(), &mint);
        let Some(doc) = self.project.document(definition_ref) else {
            return Ok(false);
        };
        let nodes: Vec<GraphNode> = doc
            .nodes()
            .iter()
            .filter(|n| {
                only.as_ref().is_none_or(|o| o.contains(n.id.as_str())) || branched.contains(&n.id)
            })
            .cloned()
            .collect();
        let zones = self.zone_analysis(doc);
        let frames = self.frame_analysis(doc);
        let bindings = self.view_bindings(definition_ref, &self.path);
        let geometry = |node: &GraphNode| {
            let estimate = self.estimated_geometry_in(doc, node, Some(&bindings));
            match options
                .measure
                .and_then(|measure| measure(definition_ref, node))
            {
                Some(size) => NodeGeometry {
                    width: size.width,
                    height: size.height,
                    ..estimate
                },
                None => estimate,
            }
        };
        let mut engine = |graph: ElkGraph| -> Result<Option<Vec<Option<Point>>>, LayoutError> {
            if let LayoutEngine::Ask(asked) = options.engine {
                asked.borrow_mut().push(LayoutGraph {
                    definition_ref: definition_ref.to_owned(),
                    graph: base64::prelude::BASE64_STANDARD.encode(&graph.graph),
                    nodes: graph.nodes,
                    sizes: graph.sizes,
                    ids: mint.made(),
                });
                return Ok(None);
            }
            layout_positions(&graph).map(Some)
        };
        let positions = compute_layout(
            &LayoutInput {
                nodes: &nodes,
                edges: doc.edges(),
                zones: &zones,
                frames: &frames,
                geometry: &geometry,
                spacing: options.spacing,
            },
            &mut engine,
        )?;
        Ok(self.apply_positions(definition_ref, &positions) || !branched.is_empty())
    }

    /// `layout_document` with the layout made elsewhere: the placement of the document's graph
    /// (see `LayoutGraph`). The reroutes are made with the ids the placement carries, so the nodes
    /// are those the graph held. A placement that doesn't fit the document is refused, with
    /// nothing changed.
    fn layout_placed(
        &mut self,
        definition_ref: &str,
        node_ids: Option<&[String]>,
        placements: &[LayoutPlacement],
    ) -> Result<bool, LayoutError> {
        let only: Option<FxHashSet<&str>> =
            node_ids.map(|ids| ids.iter().map(String::as_str).collect());
        let Some(doc) = self.project.document(definition_ref) else {
            return Ok(false);
        };
        let has_nodes = doc
            .nodes()
            .iter()
            .any(|n| only.as_ref().is_none_or(|o| o.contains(n.id.as_str())));
        let placement = placements
            .iter()
            .find(|p| p.definition_ref == definition_ref);
        let Some(placement) = placement else {
            return if has_nodes {
                Err(LayoutError::Missing(definition_ref.to_owned()))
            } else {
                Ok(false)
            };
        };
        self.check_placement(definition_ref, placement)?;
        let mint = Mint::new(Some(&placement.ids));
        let branched = self.split_branches(definition_ref, only.as_ref(), &mint);
        let Some(doc) = self.project.document(definition_ref) else {
            return Ok(false);
        };
        let nodes: Vec<GraphNode> = placement
            .nodes
            .iter()
            .filter_map(|id| doc.node(id).cloned())
            .collect();
        let positions = nodes
            .iter()
            .zip(placement.positions.as_chunks::<2>().0)
            .filter_map(|(node, xy)| match xy {
                [Some(x), Some(y)] => Some((node.id.clone(), Point::new(*x, *y))),
                _ => None,
            })
            .collect();
        let frames = self.frame_analysis(doc);
        let positions = finish_layout(&nodes, &placement.sizes, &frames, positions);
        Ok(self.apply_positions(definition_ref, &positions) || !branched.is_empty())
    }

    /// Whether `placement` fits the document: a position and a size for each node it names, and
    /// each of those nodes is the document's, or a reroute the layout makes.
    fn check_placement(
        &self,
        definition_ref: &str,
        placement: &LayoutPlacement,
    ) -> Result<(), LayoutError> {
        let misfit = |what: String| LayoutError::Misfit(definition_ref.to_owned(), what);
        let count = placement.nodes.len();
        if placement.positions.len() != count * 2 || placement.sizes.len() != count * 2 {
            return Err(misfit(format!(
                "{count} nodes, {} positions and {} sizes",
                placement.positions.len(),
                placement.sizes.len()
            )));
        }
        let Some(doc) = self.project.document(definition_ref) else {
            return Err(misfit("the document is gone".to_owned()));
        };
        let made: FxHashSet<&str> = placement.ids.iter().map(String::as_str).collect();
        match placement
            .nodes
            .iter()
            .find(|id| doc.node(id).is_none() && !made.contains(id.as_str()))
        {
            Some(gone) => Err(misfit(format!("the node \"{gone}\" isn't in it"))),
            None => Ok(()),
        }
    }

    /// Lay out the selected nodes of the active document, among themselves.
    pub fn layout_selection(&mut self, options: &LayoutOptions<'_>) -> Result<bool, LayoutError> {
        if self.is_locked() || self.selected.is_empty() {
            return Ok(false);
        }
        let key = self.active_definition_ref();
        let selected = self.selected.clone();
        self.layout_document(&key, Some(&selected), options)
    }

    /// Lay out every document of the project (the standard library excluded).
    pub fn layout_project(&mut self, options: &LayoutOptions<'_>) -> Result<bool, LayoutError> {
        let definitions = self.layout_definitions();
        if let LayoutEngine::Answers(placements) = options.engine {
            // All of them fit, or nothing is laid out.
            for placement in placements {
                if !definitions.contains(&placement.definition_ref) {
                    return Err(LayoutError::Misfit(
                        placement.definition_ref.clone(),
                        "it isn't a document of the project".to_owned(),
                    ));
                }
            }
            for key in &definitions {
                if let Some(placement) = placements.iter().find(|p| &p.definition_ref == key) {
                    self.check_placement(key, placement)?;
                } else if self
                    .project
                    .document(key)
                    .is_some_and(|doc| !doc.nodes().is_empty())
                {
                    return Err(LayoutError::Missing(key.clone()));
                }
            }
        }
        let mut moved = false;
        for key in definitions {
            moved |= self.layout_document(&key, None, options)?;
        }
        Ok(moved)
    }

    /// The keys of the documents a layout arranges: every project document but the standard library's.
    pub fn layout_definitions(&self) -> Vec<String> {
        self.project
            .definitions
            .keys()
            .filter(|r| !is_library_ref(r))
            .cloned()
            .collect()
    }

    /// Split each output linked to several inputs at a reroute, among `only`
    /// (all nodes if absent). Returns the reroutes added.
    fn split_branches(
        &mut self,
        definition_ref: &str,
        only: Option<&FxHashSet<&str>>,
        mint: &Mint<'_>,
    ) -> FxHashSet<String> {
        let Some(doc) = self.project.document(definition_ref) else {
            return FxHashSet::default();
        };
        let skipped: FxHashSet<String> = self
            .zone_analysis(doc)
            .invalid_edges
            .iter()
            .cloned()
            .collect();
        let among = |id: &str| only.is_none_or(|o| o.contains(id));
        let RerouteBranches {
            reroutes,
            links,
            moved,
        } = reroute_branches(
            doc.nodes(),
            doc.edges(),
            among,
            || mint.next(&self.ids),
            &skipped,
        );
        if reroutes.is_empty() {
            return FxHashSet::default();
        }
        let added: FxHashSet<String> = reroutes.iter().map(|n| n.id.clone()).collect();
        let moved: FxHashMap<String, GraphEdge> =
            moved.into_iter().map(|e| (e.id.clone(), e)).collect();
        let Some(doc) = self.doc_mut(definition_ref) else {
            return FxHashSet::default();
        };
        let replacements: Vec<GraphEdge> = doc
            .edges()
            .iter()
            .filter_map(|e| moved.get(&e.id).cloned())
            .collect();
        for replacement in replacements {
            let id = replacement.id.clone();
            doc.edit_edge(&id, |edge| *edge = replacement);
        }
        doc.add_edges(links);
        doc.add_nodes(reroutes);
        self.changed();
        added
    }

    /// Move nodes of a document to `positions`, where they differ. Returns whether any moved.
    fn apply_positions(
        &mut self,
        definition_ref: &str,
        positions: &FxHashMap<String, Point>,
    ) -> bool {
        let Some(doc) = self.doc_mut(definition_ref) else {
            return false;
        };
        let moves: Vec<(String, Point)> = doc
            .nodes()
            .iter()
            .filter_map(|node| {
                positions
                    .get(&node.id)
                    .filter(|at| **at != node.position)
                    .map(|at| (node.id.clone(), *at))
            })
            .collect();
        let moved = !moves.is_empty();
        for (id, at) in &moves {
            doc.set_position(id, *at);
        }
        if moved {
            self.changed();
        }
        moved
    }

    /// A node's geometry when no front end measured it.
    pub(crate) fn estimated_geometry(&self, doc: &GraphDocument, node: &GraphNode) -> NodeGeometry {
        let bindings = self
            .project
            .definition_ref_of(&node.id)
            .map(|doc_ref| self.view_bindings(doc_ref, &self.path));
        self.estimated_geometry_in(doc, node, bindings.as_ref())
    }

    /// `estimated_geometry` with the type bindings of the document the node is in (its
    /// `view_bindings`), which are the same for every node of it.
    pub(crate) fn estimated_geometry_in(
        &self,
        doc: &GraphDocument,
        node: &GraphNode,
        bindings: Option<&TypeBindings>,
    ) -> NodeGeometry {
        if node.is(LAYOUT_FRAME) {
            let header = estimate_frame_header(&self.node_label(&node.id), frame_note(&node.data));
            return NodeGeometry {
                width: header.width,
                height: header.height,
                ..Default::default()
            };
        }
        if node.is(REROUTE) {
            return NodeGeometry {
                width: 18.0,
                height: 18.0,
                inputs: vec![("in".to_owned(), 9.0)],
                outputs: vec![("out".to_owned(), 9.0)],
            };
        }
        estimate_node_geometry(&self.layout_rows(doc, node, bindings))
    }

    /// What a node shows, top to bottom, for estimating its geometry.
    fn layout_rows(
        &self,
        doc: &GraphDocument,
        node: &GraphNode,
        bindings: Option<&TypeBindings>,
    ) -> NodeRows {
        let descriptor = self.resolve_descriptor(node);
        let linked: Vec<&str> = doc
            .edges_into(&node.id)
            .map(|e| e.target_handle.as_str())
            .collect();
        let linked_out: Vec<&str> = doc
            .edges_from(&node.id)
            .map(|e| e.source_handle.as_str())
            .collect();
        // Only a group node or a Color Ramp has inputs to hide.
        let hidden = if node.is(COLOR_RAMP) || node.definition_ref().is_some() {
            self.hidden_inputs(&node.id)
        } else {
            FxHashSet::default()
        };
        let shown = |id: &str, linked_to: &[&str]| {
            node.data.hide_unlinked != Some(true) || linked_to.contains(&id)
        };
        // A group's buttons (enter, copy, unlock) take a row under its title.
        let header = descriptor.settings.len()
            + usize::from(self.has_type_choice(node))
            + self.variable_choice_count(node)
            + usize::from(node.is(NODE_GROUP));
        let zone = is_zone_node_type(&node.node_type);
        let types = bindings.map(|bindings| self.resolver.resolve(&self.project, node, bindings));
        NodeRows {
            width: node_width(&node.node_type),
            header,
            outputs: types
                .iter()
                .flat_map(|types| &types.resolved_outputs)
                .map(|o| o.id.as_str())
                .filter(|id| shown(id, &linked_out))
                .map(str::to_owned)
                .collect(),
            // The add-socket button of a group's input, and a zone's new-item socket.
            outputs_spare: if node.is(GROUP_INPUT) || zone {
                vec![ROW]
            } else {
                Vec::new()
            },
            widget: descriptor
                .widget
                .as_ref()
                .map_or(0.0, |widget| widget_height(widget, &node.data)),
            inputs: types
                .iter()
                .flat_map(|types| types.resolved_inputs.iter().map(move |i| (types, i)))
                .filter(|(_, i)| !hidden.contains(&i.id) && shown(&i.id, &linked))
                .map(|(types, i)| {
                    let ty = types.input_type(&i.id).unwrap_or(WgslType::F32);
                    let shows_editor = !linked.contains(&i.id.as_str())
                        && !i.fallback
                        && !i.variadic
                        && !ty.is_texture()
                        && !ty.is_buffer();
                    InputRow {
                        editor: shows_editor
                            .then(|| editor_height(&input_control(i, ty), ty.components())),
                        id: i.id.clone(),
                    }
                })
                .collect(),
            // The add-socket button of a group's output; a zone's new-item socket and its button.
            inputs_spare: if node.is(GROUP_OUTPUT) {
                vec![ROW]
            } else if zone {
                vec![ROW, SOCKET_BUTTON]
            } else {
                Vec::new()
            },
        }
    }
}

/// The width the editor's CSS gives a node's card: the default, and wider for a curve's graph
/// and a custom WGSL node's code.
fn node_width(node_type: &str) -> f64 {
    match node_type {
        "curve" => 240.0,
        CUSTOM_WGSL => 320.0,
        _ => DEFAULT_WIDTH,
    }
}

/// The height of a node's widget at the editor's default size: the tallest it draws (a code
/// editor's minimum, a curve's graph, a ramp, an asset's preview, a list of items, a colour
/// wheel). Measured in the editor's node components.
fn widget_height(widget: &NodeWidget, data: &NodeData) -> f64 {
    match widget {
        NodeWidget::Code => 172.0,
        NodeWidget::Cases => 24.0,
        NodeWidget::Curve => 308.0,
        NodeWidget::Ramp => 100.0,
        // Each item is a block of 108 px with its gap, under the 32 px around the list.
        NodeWidget::Items => 32.0 + 108.0 * render_texture_items(data).len().max(1) as f64,
        NodeWidget::Color(_) => 144.0,
        NodeWidget::Asset(_) => 271.0,
        NodeWidget::Camera => 32.0,
    }
}

fn area_id(area: &Value) -> Option<&str> {
    area.get("id").and_then(Value::as_str)
}

fn is_graph_area(area: &Value) -> bool {
    area.pointer("/editor/type").and_then(Value::as_str) == Some("graph")
}

fn graph_path(area: &Value) -> Vec<String> {
    area.pointer("/editor/path")
        .and_then(Value::as_array)
        .map(|path| {
            path.iter()
                .filter_map(|id| id.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn area_at(layout: &Value, index: usize) -> Option<&Value> {
    layout.get("areas")?.as_array()?.get(index)
}

fn set_path_field(area: &mut Value, path: &[String]) {
    if let Some(editor) = area.get_mut("editor").and_then(Value::as_object_mut) {
        editor.insert("path".to_owned(), json!(path));
    }
}

/// Whether a node of this kind can show a type picker at all.
fn has_type_picker(node: &GraphNode) -> bool {
    !(node.is(NODE_GROUP) || node.side().is_some() || is_zone_node_type(&node.node_type))
}

/// Copy nodes and the edges between them with fresh ids (keeping zone
/// pairings), shifted by `offset`. Returns the copies and the id mapping.
pub fn clone_subgraph(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    offset: Point,
    ids: &IdSource,
) -> (Vec<GraphNode>, Vec<GraphEdge>, FxHashMap<String, String>) {
    let id_map: FxHashMap<String, String> = nodes
        .iter()
        .map(|n| (n.id.clone(), ids.next_id()))
        .collect();
    let remap = |id: &str| id_map.get(id).cloned().unwrap_or_else(|| id.to_owned());
    let cloned_nodes = nodes
        .iter()
        .map(|n| {
            let mut data = n.data.clone();
            // A copy is a new node: its name would clash with the original's.
            data.name = None;
            if let Some(paired) = data.paired_output.as_ref().and_then(|p| id_map.get(p)) {
                data.paired_output = Some(paired.clone());
            }
            GraphNode {
                id: remap(&n.id),
                node_type: n.node_type.clone(),
                data,
                position: Point::new(n.position.x + offset.x, n.position.y + offset.y),
                group: n.group.clone(),
                frame: n
                    .frame
                    .as_ref()
                    .filter(|f| id_map.contains_key(*f))
                    .map(|f| remap(f)),
            }
        })
        .collect();
    let cloned_edges = edges
        .iter()
        .filter(|e| id_map.contains_key(&e.source) && id_map.contains_key(&e.target))
        .map(|e| GraphEdge {
            id: ids.next_id(),
            source: remap(&e.source),
            target: remap(&e.target),
            source_handle: e.source_handle.clone(),
            target_handle: e.target_handle.clone(),
        })
        .collect();
    (cloned_nodes, cloned_edges, id_map)
}
