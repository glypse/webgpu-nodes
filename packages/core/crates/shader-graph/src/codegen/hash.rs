//! Identities of what gets compiled. A plan's key says whether its compiled
//! programs can be reused; a shader hash says whether a project's shader
//! changed. Both skip what doesn't contribute, so most edits keep them.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io;
use std::rc::Rc;
use std::sync::Arc;

use indexmap::IndexMap;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Serialize;
use serde_json::{Value, json};
use xxhash_rust::xxh3::Xxh3;

use super::generate::find_reachable;
use super::literals::{UniformInput, UniformValue, param_value, uniform_input_key, uniform_value};
use super::plan::{RenderPlan, ResourceDecl, plan_passes};
use super::program::{PassProgram, ProgramTexture};
use crate::assets::Asset;
use crate::graph::{
    FRAG_OUTPUT, GROUP_INPUT, GraphDocument, GraphEdge, GraphNode, GraphProject, ROOT_ID,
};
use crate::nodes::resolve_descriptor;
use crate::passes::TextureSource;
use crate::types::{NodeData, NodeDescriptor};
use crate::zones::{
    analyze_zones, is_zone_node_type, options_digest, root_analysis_unchecked, zone_options,
};

/// The definitions whose values a user can edit: every unlocked one, the root
/// included. Making them all uniform scopes keeps the shader independent of
/// which documents are being looked at, so navigating never recompiles it.
pub fn editable_scopes(project: &GraphProject) -> Vec<String> {
    let mut keys: Vec<String> = project
        .definitions
        .iter()
        .filter(|(_, doc)| !doc.locked)
        .map(|(key, _)| key.clone())
        .collect();
    keys.sort();
    keys
}

/// The shader's identity: the nodes and links of the root that reach the
/// fragment output, the group definitions those nest (recursively), and the
/// assets, whose metadata may be compiled in. Disconnected nodes and unused
/// definitions don't count. Neither do the values of the uniform inputs in
/// `ignored` (keys of `uniform_input_key`): those are uniforms, see `plan_uniforms`.
///
/// The identity is a 128-bit digest of the canonical serialisation, written
/// straight into the hasher rather than built as text, so it's only ever
/// compared for equality. Node ids must not contain `|`, as `ignored` keys
/// split on the first one.
pub fn reachable_shader_hash(
    project: &GraphProject,
    assets: &[Asset],
    ignored: &FxHashSet<String>,
) -> String {
    reachable_shader_hash_of(project, assets, &IgnoredValues::new(ignored))
}

/// The assets some node of the project names, which are the only ones a plan can read: adding,
/// renaming or removing any other leaves the shader as it was.
fn assets_read<'a>(project: &GraphProject, assets: &'a [Asset]) -> Vec<&'a Asset> {
    if assets.is_empty() {
        return Vec::new();
    }
    let mut named: FxHashSet<&str> = FxHashSet::default();
    let documents = std::iter::once(project.root()).chain(
        project
            .definitions
            .iter_with_facts()
            .map(|(_, document, _)| document),
    );
    for document in documents {
        named.extend(
            document
                .nodes()
                .iter()
                .filter_map(|n| n.data.asset.as_deref()),
        );
    }
    assets
        .iter()
        .filter(|asset| named.contains(asset.id()))
        .collect()
}

/// `reachable_shader_hash` with the ignored values already indexed, as a plan keeps them.
pub(crate) fn reachable_shader_hash_of(
    project: &GraphProject,
    assets: &[Asset],
    ignored: &IgnoredValues,
) -> String {
    let root = project.root();
    let mut memo = project.identities.0.borrow_mut();
    let reach = memo.reach(project);

    let mut identity = Identity::default();
    let read = assets_read(project, assets);
    serde_json::to_writer(&mut identity, &read).expect("assets serialise");
    identity.separate();
    identity.write_bytes(&reach.zones.to_le_bytes());
    let root_nodes = reach.nodes.iter().filter_map(|&at| root.nodes().get(at));
    let root_edges = reach.edges.iter().filter_map(|&at| root.edges().get(at));
    hash_doc(
        &mut identity,
        project,
        &mut memo,
        ROOT_ID,
        Some(root),
        root_nodes,
        root_edges,
        ignored,
        Some(&reach),
    );
    for reference in &reach.definitions {
        let Some(doc) = project.document(reference) else {
            continue;
        };
        identity.write_str(reference);
        identity.separate();
        hash_doc(
            &mut identity,
            project,
            &mut memo,
            reference,
            Some(doc),
            doc.nodes().iter(),
            doc.edges().iter(),
            ignored,
            None,
        );
    }
    memo.prune(project);
    identity.finish()
}

/// What the shader hash reads of a project: the root's nodes that reach the
/// fragment output and the links between them, by place, and the definitions
/// they nest, recursively. It depends on the structure alone.
struct Reach {
    /// What the zones say that the reached part is made from: the sets of groups holding what
    /// only a compute zone can call, which are found over every document, and, in the root, each
    /// reached node's zone and whether each reached link breaks a zone's rules, which are found
    /// over all its nodes and links, reached or not.
    zones: u128,
    nodes: Vec<usize>,
    edges: Vec<usize>,
    definitions: Vec<String>,
    /// Tells this reach from every other one made, which a reach carried over edits keeps.
    id: u64,
    /// The analysis revision it holds at: what moved it on since is what `carries` reads.
    analysis: std::cell::Cell<u64>,
    /// What the project's zone options came to when it was found.
    options: u128,
    /// Whether the root holds a zone node.
    zoned: bool,
    /// The last node and link read, by place and id: a node or link taken out from before them
    /// moves them, so if they are where they were, no place read has moved.
    last: (Option<Place>, Option<Place>),
}

/// How many reaches were carried over an edit, and how many documents' digests were kept
/// because nothing they read changed, in all models: for the tests to count work that wasn't done.
static REUSED: [std::sync::atomic::AtomicUsize; 2] = [
    std::sync::atomic::AtomicUsize::new(0),
    std::sync::atomic::AtomicUsize::new(0),
];

/// `(reaches carried over an edit, digests kept)` so far, in all models.
pub fn shader_hash_reuse() -> (usize, usize) {
    let read = |at: usize| REUSED[at].load(std::sync::atomic::Ordering::Relaxed);
    (read(0), read(1))
}

fn count_reuse(at: usize) {
    REUSED[at].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// A node or link by place and id.
type Place = (usize, String);

/// The reaches made, to tell them apart.
static REACHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Reach {
    /// Whether an edit since this was found left it as it is: it touched only nodes and links of
    /// the root that no reached link or node is, that aren't zone nodes or the output, and no
    /// link into a reached node, and nothing was taken out from before a place read. Then adding
    /// a node, or a link between nodes nothing reads, costs nothing here. In a root with zones, a
    /// link of any kind may put a reached node into one (a path from it through nodes nothing
    /// reads to a zone's output), so only nodes with no links at all are let go.
    fn carries(&self, project: &GraphProject) -> bool {
        let Some(touched) = project.analysis_touched_since(self.analysis.get()) else {
            return false;
        };
        if options_digest(project, &zone_options(project)) != self.options {
            return false;
        }
        let root = project.root();
        let (last_node, last_edge) = &self.last;
        if last_node
            .as_ref()
            .is_some_and(|(at, id)| root.nodes().get(*at).is_none_or(|n| n.id != *id))
            || last_edge
                .as_ref()
                .is_some_and(|(at, id)| root.edges().get(*at).is_none_or(|e| e.id != *id))
        {
            return false;
        }
        for id in &touched.nodes {
            // One taken out was read by nobody, or the places would have moved.
            let Some(at) = root.node_index(id) else {
                // A node taken out may have been a zone node, whose pairing the zones digest reads.
                if self.zoned {
                    return false;
                }
                continue;
            };
            let node = &root.nodes()[at];
            if self.nodes.binary_search(&at).is_ok()
                || node.is(FRAG_OUTPUT)
                || is_zone_node_type(&node.node_type)
                || (self.zoned
                    && (root.edges_into(id).next().is_some()
                        || root.edges_from(id).next().is_some()))
            {
                return false;
            }
        }
        if self.zoned && !touched.edges.is_empty() {
            return false;
        }
        for id in &touched.edges {
            let Some(edge) = root.edge(id) else {
                continue;
            };
            let Some(at) = root.edge_index_of(edge) else {
                return false;
            };
            let reached_target = root
                .node_index(&edge.target)
                .is_some_and(|at| self.nodes.binary_search(&at).is_ok());
            if reached_target || self.edges.binary_search(&at).is_ok() {
                return false;
            }
        }
        true
    }

    fn of(project: &GraphProject) -> Self {
        let root = project.root();
        let reachable: FxHashSet<&str> = find_reachable(
            root.nodes(),
            root.edges(),
            FRAG_OUTPUT,
            &FxHashSet::default(),
            &|_: &GraphNode| true,
        )
        .into_iter()
        .collect();

        let mut definitions: Vec<String> = Vec::new();
        let mut seen: FxHashSet<&str> = FxHashSet::default();
        let mut queue: Vec<&GraphNode> = root
            .nodes()
            .iter()
            .filter(|n| reachable.contains(n.id.as_str()))
            .collect();
        while let Some(node) = queue.pop() {
            let Some(reference) = node.definition_ref() else {
                continue;
            };
            if !seen.insert(reference) {
                continue;
            }
            definitions.push(reference.to_owned());
            if let Some(doc) = project.document(reference) {
                queue.extend(doc.nodes().iter());
            }
        }
        let nodes: Vec<usize> = (0..root.nodes().len())
            .filter(|&at| reachable.contains(root.nodes()[at].id.as_str()))
            .collect();
        let edges: Vec<usize> = (0..root.edges().len())
            .filter(|&at| {
                let e = &root.edges()[at];
                reachable.contains(e.source.as_str()) && reachable.contains(e.target.as_str())
            })
            .collect();
        let options = zone_options(project);
        let mut zones = Identity::default();
        for set in [
            &options.simulating,
            &options.looping,
            &options.varying,
            &options.computing,
            &options.invoking,
            &options.sharing,
            &options.reading,
        ] {
            let mut keys: Vec<&String> = set.iter().collect();
            keys.sort_unstable();
            for key in keys {
                zones.write_str(key);
                zones.separate();
            }
            zones.write_str("\u{1e}");
        }
        if root.nodes().iter().any(|n| is_zone_node_type(&n.node_type)) {
            let analysis = root_analysis_unchecked(project, &options).unwrap_or_else(|| {
                std::rc::Rc::new(analyze_zones(root.nodes(), root.edges(), &options, true))
            });
            for &at in &nodes {
                let id = root.nodes()[at].id.as_str();
                let zone = analysis.node_zone.get(id).map(String::as_str);
                for text in [
                    zone.unwrap_or(""),
                    analysis.zone_of_boundary.get(id).map_or("", String::as_str),
                ] {
                    zones.write_str(text);
                    zones.separate();
                }
                zones.write_str(if analysis.unpaired.contains(id) {
                    "u"
                } else {
                    "p"
                });
                zones.write_str(if analysis.uniform_reads.contains(id) {
                    "r"
                } else {
                    "w"
                });
            }
            for &at in &edges {
                let invalid = analysis.invalid_edges.contains(&root.edges()[at].id);
                zones.write_str(if invalid { "i" } else { "v" });
            }
        }
        let place = |at: Option<&usize>, id: &dyn Fn(usize) -> String| at.map(|&at| (at, id(at)));
        Self {
            zones: zones.0.digest128(),
            last: (
                place(nodes.last(), &|at| root.nodes()[at].id.clone()),
                place(edges.last(), &|at| root.edges()[at].id.clone()),
            ),
            nodes,
            edges,
            definitions,
            id: REACHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            analysis: std::cell::Cell::new(project.tracker.analysis),
            options: options_digest(project, &options),
            zoned: root.nodes().iter().any(|n| is_zone_node_type(&n.node_type)),
        }
    }
}

/// The ignored uniform inputs, by node id, each node's names sorted.
#[derive(Clone, Debug, Default)]
pub(crate) struct IgnoredValues {
    by_node: FxHashMap<String, Vec<String>>,
    /// Tells sets apart for the memos: a digest of the set, 0 for the empty
    /// one, so the plans made after an edit that keeps the set share memos.
    pub(crate) id: u64,
}

impl IgnoredValues {
    /// Whether some node's input named `input` is ignored.
    fn holds_input(&self, input: &str) -> bool {
        self.by_node
            .values()
            .any(|names| names.binary_search_by(|n| n.as_str().cmp(input)).is_ok())
    }

    /// Indexes uniform input keys, `node|input`.
    pub(crate) fn new(ignored: &FxHashSet<String>) -> Self {
        Self::of_pairs(ignored.iter().filter_map(|key| key.split_once('|')))
    }

    /// Indexes the inputs of nodes, as (node, input) pairs.
    pub(crate) fn of_pairs<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut sorted: Vec<(&str, &str)> = pairs.into_iter().collect();
        sorted.sort_unstable();
        sorted.dedup();
        let mut by_node: FxHashMap<String, Vec<String>> = FxHashMap::default();
        let mut digest = Xxh3::new();
        for (at, &(node, input)) in sorted.iter().enumerate() {
            if at == 0 || sorted[at - 1].0 != node {
                by_node.insert(node.to_owned(), Vec::new());
            }
            if let Some(names) = by_node.get_mut(node) {
                names.push(input.to_owned());
            }
            digest.update(node.as_bytes());
            digest.update(b"|");
            digest.update(input.as_bytes());
            digest.update(&[SEPARATOR]);
        }
        let id = if by_node.is_empty() {
            0
        } else {
            digest.digest().max(1)
        };
        Self { by_node, id }
    }

    /// The ignored values a node holds, sorted so the same set always gives the same list.
    fn removed_from(&self, node: &GraphNode) -> Vec<&str> {
        let Some(names) = self.by_node.get(node.id.as_str()) else {
            return Vec::new();
        };
        let mut removed: Vec<&str> = names
            .iter()
            .filter(|name| node.data.values.contains_key(name.as_str()))
            .map(String::as_str)
            .collect();
        if node.node_type == CURVE && names.iter().any(|n| is_curve_number(n)) {
            removed.push(CURVE_SHAPE);
        }
        removed
    }
}

const SEPARATOR: u8 = 0x1f;

/// Each node's and link's serialised identity, by document, kept while the
/// document record gives the same revision and the same removed values. A value
/// edit then re-serialises only what it changed. Documents are told apart by
/// `born`, so one removed and added again never matches its earlier entries.
#[derive(Default)]
pub(crate) struct IdentityMemo(RefCell<IdentityMemos>);

#[derive(Default)]
struct IdentityMemos {
    docs: FxHashMap<String, DocMemo>,
    /// What the hash reads, at the structure revision it was found at.
    reach: Option<(u64, Rc<Reach>)>,
}

/// How many entries of removed documents, nodes or links a memo keeps before it looks for them.
const STALE_IDENTITIES: usize = 64;

impl IdentityMemos {
    fn reach(&mut self, project: &GraphProject) -> Rc<Reach> {
        let revision = project.structure_revision();
        if let Some((at, reach)) = &mut self.reach {
            if *at == revision {
                return Rc::clone(reach);
            }
            if reach.carries(project) {
                #[cfg(debug_assertions)]
                {
                    let fresh = Reach::of(project);
                    assert!(
                        fresh.nodes == reach.nodes
                            && fresh.edges == reach.edges
                            && fresh.definitions == reach.definitions
                            && fresh.zones == reach.zones,
                        "a reach carried over an edit is the one found afresh"
                    );
                }
                count_reuse(0);
                *at = revision;
                reach.analysis.set(project.tracker.analysis);
                return Rc::clone(reach);
            }
        }
        let reach = Rc::new(Reach::of(project));
        self.reach = Some((revision, Rc::clone(&reach)));
        reach
    }

    /// Drops the entries of documents, nodes and links no longer in the
    /// project, once there are enough of them that looking is worth it: every
    /// new link or node would otherwise stay memoised for the rest of the session.
    fn prune(&mut self, project: &GraphProject) {
        let docs = &project.tracker.docs;
        if self.docs.len() > docs.len() + STALE_IDENTITIES {
            self.docs.retain(|key, _| docs.contains_key(key));
        }
        for (key, memo) in &mut self.docs {
            let Some(record) = docs.get(key) else {
                continue;
            };
            if memo.nodes.len() > record.nodes.len() + STALE_IDENTITIES {
                memo.nodes.retain(|id, _| record.nodes.contains_key(id));
            }
            if memo.edges.len() > record.edges.len() + STALE_IDENTITIES {
                memo.edges.retain(|id, _| record.edges.contains_key(id));
            }
        }
    }
}

#[derive(Default)]
struct DocMemo {
    born: u64,
    /// The document's digests, by its revision and the ignored set's id. The
    /// reachable hash and a plan's are asked for after each edit, so two are kept.
    digests: Vec<(u64, u64, u128)>,
    nodes: FxHashMap<String, Memoised>,
    edges: FxHashMap<String, Memoised>,
    /// The digest of the root as the last reach gave it.
    carried: Option<Carried>,
}

/// A digest of a document, with what it was made at: while the reach is the same one and no
/// node or link it reads changed since, the digest is the same, and nothing is read again.
#[derive(Clone, Copy)]
struct Carried {
    reach: u64,
    revision: u64,
    meta: u64,
    ignored: u64,
    digest: u128,
}

/// An entry's serialisations at one revision, by the names it removes: the
/// reachable hash removes none, a plan's hash its uniform inputs, and both are
/// asked for after each edit.
struct Memoised {
    revision: u64,
    variants: Vec<Variant>,
}

/// The names an entry's serialisation removes, the serialisation, and its digest once asked for.
type Variant = (Vec<String>, Box<[u8]>, std::cell::Cell<Option<u128>>);

const MEMOISED_VARIANTS: usize = 2;

impl IdentityMemo {
    /// How many nodes' and links' identities are memoised.
    pub(crate) fn len(&self) -> usize {
        let memos = self.0.borrow();
        memos
            .docs
            .values()
            .map(|doc| doc.nodes.len() + doc.edges.len())
            .sum()
    }
}

impl Clone for IdentityMemo {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for IdentityMemo {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for IdentityMemo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("IdentityMemo")
    }
}

/// The canonical serialisation's 128-bit digest, computed as it's written.
#[derive(Default)]
struct Identity(Xxh3);

impl Identity {
    fn write_str(&mut self, text: &str) {
        self.0.update(text.as_bytes());
    }

    fn separate(&mut self) {
        self.write_str("\u{1f}");
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    fn finish(self) -> String {
        format!("{:032x}", self.0.digest128())
    }
}

impl io::Write for Identity {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A node as the shader identity sees it: without its label, and without the
/// values `ignored` names.
#[derive(Serialize)]
struct NodeIdentity<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    node_type: &'a str,
    group: Option<&'a str>,
    data: Cow<'a, NodeData>,
}

/// A link as the shader identity sees it.
#[derive(Serialize)]
struct EdgeIdentity<'a>(&'a str, &'a str, &'a str, &'a str);

/// The canonical serialisation of a node or link, ended by the separator, in one exact allocation.
fn serialised<T: Serialize>(value: &T) -> Box<[u8]> {
    thread_local! {
        static SCRATCH: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }
    SCRATCH.with_borrow_mut(|bytes| {
        bytes.clear();
        serde_json::to_writer(&mut *bytes, value).expect("identity serialises");
        bytes.push(SEPARATOR);
        Box::from(bytes.as_slice())
    })
}

/// The serialised interface, nodes and links of a document, without node
/// labels, and without the values `ignored` names. Its group handles and
/// defaults are the definition's, when it has one.
#[allow(clippy::too_many_arguments)]
fn hash_doc<'n, 'e>(
    identity: &mut Identity,
    project: &GraphProject,
    memos: &mut IdentityMemos,
    key: &str,
    definition: Option<&GraphDocument>,
    nodes: impl Iterator<Item = &'n GraphNode>,
    edges: impl Iterator<Item = &'e GraphEdge>,
    ignored: &IgnoredValues,
    reach: Option<&Reach>,
) {
    let record = project.tracker.docs.get(key);
    let born = record.map(|r| r.born);
    let memo = memos.docs.entry(key.to_owned()).or_default();
    if born.is_none_or(|born| born != memo.born) {
        *memo = DocMemo {
            born: born.unwrap_or_default(),
            ..DocMemo::default()
        };
    }
    let revision = record.map(|r| r.revision);
    if let Some(revision) = revision
        && let Some((_, _, digest)) = memo
            .digests
            .iter()
            .find(|(at, set, _)| *at == revision && *set == ignored.id)
    {
        identity.write_bytes(&digest.to_le_bytes());
        return;
    }
    if let (Some(reach), Some(revision), Some(record), Some(doc)) =
        (reach, revision, record, definition)
        && let Some(kept) = memo.carried
        && kept.reach == reach.id
        && kept.ignored == ignored.id
        && kept.meta == record.meta
        && !reads_changed_since(doc, record, reach, kept.revision)
    {
        identity.write_bytes(&kept.digest.to_le_bytes());
        count_reuse(1);
        memo.carried = Some(Carried { revision, ..kept });
        keep_digest(memo, revision, ignored.id, kept.digest);
        return;
    }
    let mut part = Identity::default();
    if let Some(doc) = definition {
        // The root's defaults the plan reads as uniforms are left out, as their values are. A
        // group's are the value a call without one falls back on, which the plan's uniform
        // inputs hold as it was made.
        let defaults: BTreeMap<&String, &crate::types::InputValue> = doc
            .defaults
            .iter()
            .filter(|(handle, _)| key != ROOT_ID || !ignored.holds_input(handle))
            .collect();
        serde_json::to_writer(
            &mut part,
            &(&doc.inputs, &doc.outputs, &doc.type_variables, &defaults),
        )
        .expect("interface serialises");
    }
    part.separate();
    hash_content(&mut part, record, memo, nodes, edges, ignored);
    let digest = part.0.digest128();
    identity.write_bytes(&digest.to_le_bytes());
    if let Some(revision) = revision {
        keep_digest(memo, revision, ignored.id, digest);
        memo.carried = match (reach, record) {
            (Some(reach), Some(record)) => Some(Carried {
                reach: reach.id,
                revision,
                meta: record.meta,
                ignored: ignored.id,
                digest,
            }),
            _ => None,
        };
    }
}

/// Keeps a document's digest at a revision, with the one before it.
fn keep_digest(memo: &mut DocMemo, revision: u64, ignored: u64, digest: u128) {
    memo.digests.retain(|(at, _, _)| *at == revision);
    if memo.digests.len() >= MEMOISED_VARIANTS {
        memo.digests.remove(0);
    }
    memo.digests.push((revision, ignored, digest));
}

/// Whether a node or link `reach` reads changed after the document's revision `since`. Reading
/// it is one pass over the revisions, with no lookup of a node or link that didn't change.
fn reads_changed_since(
    doc: &GraphDocument,
    record: &crate::graph::DocRecord,
    reach: &Reach,
    since: u64,
) -> bool {
    let read = |places: &[usize], at: Option<usize>| {
        at.is_some_and(|at| places.binary_search(&at).is_ok())
    };
    record
        .nodes
        .iter()
        .any(|(id, rev)| *rev > since && read(&reach.nodes, doc.node_index(id)))
        || record.edges.iter().any(|(id, rev)| {
            *rev > since
                && read(
                    &reach.edges,
                    doc.edge(id).and_then(|edge| doc.edge_index_of(edge)),
                )
        })
}

/// A document's node and link identities, from the memo while unchanged.
pub(crate) struct DocIdentities<'a> {
    record: Option<&'a crate::graph::DocRecord>,
    memo: &'a mut DocMemo,
}

/// Runs `f` with the identity memo of a document, as `hash_doc` finds it.
pub(crate) fn with_identities<R>(
    project: &GraphProject,
    key: &str,
    f: impl FnOnce(&mut DocIdentities<'_>) -> R,
) -> R {
    let record = project.tracker.docs.get(key);
    let mut memos = project.identities.0.borrow_mut();
    if !memos.docs.contains_key(key) {
        memos.docs.insert(key.to_owned(), DocMemo::default());
    }
    let Some(memo) = memos.docs.get_mut(key) else {
        return f(&mut DocIdentities {
            record,
            memo: &mut DocMemo::default(),
        });
    };
    let born = record.map(|r| r.born);
    if born.is_none_or(|born| born != memo.born) {
        *memo = DocMemo {
            born: born.unwrap_or_default(),
            ..DocMemo::default()
        };
    }
    f(&mut DocIdentities { record, memo })
}

impl DocIdentities<'_> {
    /// The digest of a node as the shader identity sees it (its label and the values `removed`
    /// names aside).
    pub(crate) fn node(&mut self, node: &GraphNode, removed: &[&str]) -> u128 {
        let revision = self.record.and_then(|r| r.nodes.get(&node.id)).copied();
        memoised_digest(&mut self.memo.nodes, &node.id, revision, removed, || {
            let data = identity_data(node, removed);
            serialised(&NodeIdentity {
                id: &node.id,
                node_type: &node.node_type,
                group: node.definition_ref(),
                data,
            })
        })
    }

    /// The digest of a link as the shader identity sees it: its ends, not its id.
    pub(crate) fn edge(&mut self, e: &GraphEdge) -> u128 {
        let revision = self.record.and_then(|r| r.edges.get(&e.id)).copied();
        memoised_digest(&mut self.memo.edges, &e.id, revision, &[], || {
            serialised(&EdgeIdentity(
                &e.source,
                &e.source_handle,
                &e.target,
                &e.target_handle,
            ))
        })
    }
}

/// The nodes and links of a document into `identity`, each from its memo while unchanged.
fn hash_content<'n, 'e>(
    identity: &mut Identity,
    record: Option<&crate::graph::DocRecord>,
    memo: &mut DocMemo,
    nodes: impl Iterator<Item = &'n GraphNode>,
    edges: impl Iterator<Item = &'e GraphEdge>,
    ignored: &IgnoredValues,
) {
    for node in nodes {
        let removed = ignored.removed_from(node);
        let revision = record.and_then(|r| r.nodes.get(&node.id)).copied();
        memoised(
            identity,
            &mut memo.nodes,
            &node.id,
            revision,
            &removed,
            || {
                let data = identity_data(node, &removed);
                serialised(&NodeIdentity {
                    id: &node.id,
                    node_type: &node.node_type,
                    group: node.definition_ref(),
                    data,
                })
            },
        );
    }
    identity.separate();
    for e in edges {
        let revision = record.and_then(|r| r.edges.get(&e.id)).copied();
        memoised(identity, &mut memo.edges, &e.id, revision, &[], || {
            serialised(&EdgeIdentity(
                &e.source,
                &e.source_handle,
                &e.target,
                &e.target_handle,
            ))
        });
    }
}

/// Writes an entry's serialised bytes: the memoised ones while its record's
/// revision and the names it removes are the same, else freshly made and kept.
fn memoised(
    identity: &mut Identity,
    entries: &mut FxHashMap<String, Memoised>,
    id: &str,
    revision: Option<u64>,
    removed: &[&str],
    serialise: impl FnOnce() -> Box<[u8]>,
) {
    let Some(revision) = revision else {
        identity.write_bytes(&serialise());
        return;
    };
    let (_, bytes, _) = variant(entries, id, revision, removed, serialise);
    identity.write_bytes(bytes);
}

/// The digest of an entry's serialised bytes, as `memoised` writes them: kept with them.
fn memoised_digest(
    entries: &mut FxHashMap<String, Memoised>,
    id: &str,
    revision: Option<u64>,
    removed: &[&str],
    serialise: impl FnOnce() -> Box<[u8]>,
) -> u128 {
    let digest_of = |bytes: &[u8]| {
        let mut identity = Identity::default();
        identity.write_bytes(bytes);
        identity.0.digest128()
    };
    let Some(revision) = revision else {
        return digest_of(&serialise());
    };
    let (_, bytes, digest) = variant(entries, id, revision, removed, serialise);
    digest.get().unwrap_or_else(|| {
        let made = digest_of(bytes);
        digest.set(Some(made));
        made
    })
}

/// The memoised serialisation of an entry at `revision` that removes `removed`, made and kept
/// when there is none.
fn variant<'e>(
    entries: &'e mut FxHashMap<String, Memoised>,
    id: &str,
    revision: u64,
    removed: &[&str],
    serialise: impl FnOnce() -> Box<[u8]>,
) -> &'e Variant {
    let same = |known: &[String]| {
        known.len() == removed.len() && known.iter().zip(removed).all(|(a, b)| a == *b)
    };
    // Not `entry`, which would copy the id on every call.
    if !entries.contains_key(id) {
        let empty = Memoised {
            revision,
            variants: Vec::new(),
        };
        entries.insert(id.to_owned(), empty);
    }
    let known = entries.get_mut(id).expect("kept above");
    if known.revision != revision {
        known.revision = revision;
        known.variants.clear();
    }
    let at = match known.variants.iter().position(|(names, ..)| same(names)) {
        Some(at) => at,
        None => {
            let bytes = serialise();
            if known.variants.len() >= MEMOISED_VARIANTS {
                known.variants.remove(0);
            }
            let names = removed.iter().map(|name| (*name).to_owned()).collect();
            known
                .variants
                .push((names, bytes, std::cell::Cell::new(None)));
            known.variants.len() - 1
        }
    };
    &known.variants[at]
}

/// The source's kind as plans name it.
fn source_kind(source: &TextureSource) -> &'static str {
    match source {
        TextureSource::Media { .. } => "media",
        TextureSource::Array { .. } => "array",
        TextureSource::Render { .. } => "render",
        TextureSource::State { .. } => "state",
        TextureSource::Loop(_) => "loop",
        TextureSource::Compute { .. } => "compute",
        TextureSource::Empty => "empty",
    }
}

fn resource_format(resource: Option<&ResourceDecl>) -> String {
    match resource {
        Some(ResourceDecl::Transient { format, .. }) => format.id().to_owned(),
        Some(ResourceDecl::State { format, .. } | ResourceDecl::Loop { format, .. }) => {
            format.id().to_owned()
        }
        Some(
            ResourceDecl::Buffer { element, .. }
            | ResourceDecl::StateBuffer { element, .. }
            | ResourceDecl::LoopBuffer { element, .. },
        ) => element.ty().id(),
        _ => String::new(),
    }
}

/// A digest of what a plan's compiled pipelines and bind group layouts are made
/// from: two plans with the same key share them, taking the other's sizes, uniforms,
/// iteration counts and frame values by an update. Pass ids are in it, in the
/// order the passes run, because a plan's programs are matched to the passes
/// of its updates by it.
pub fn plan_key(plan: &RenderPlan) -> String {
    let resources: BTreeMap<&str, &ResourceDecl> =
        plan.resources.iter().map(|r| (r.id(), r)).collect();
    let passes: Vec<Value> = plan_passes(&plan.passes)
        .into_iter()
        .map(|pass| {
            let program = &pass.program;
            let entries = match program {
                PassProgram::Render(p) => json!(["render", p.vertex_entry, p.fragment_entry]),
                PassProgram::Compute(p) => json!(["compute", p.entry, p.workgroup_size]),
            };
            let mut key = json!([
                pass.id,
                program.code(),
                entries,
                [program.frame().binding, program.frame().size],
                [program.uniforms().binding, program.uniforms().size],
                [program.frame_values().binding, program.frame_values().size],
                pass.writes
                    .iter()
                    .map(|w| json!([w, resource_format(resources.get(w.as_str()).copied())]))
                    .collect::<Vec<_>>(),
                pass.reads,
                program
                    .textures()
                    .iter()
                    .map(texture_key)
                    .collect::<Vec<_>>(),
                program
                    .samplers()
                    .iter()
                    .map(|s| json!([s.binding, s.filter.id(), s.address.id()]))
                    .collect::<Vec<_>>(),
            ]);
            if let Some(fields) = key.as_array_mut()
                && !program.buffers().is_empty()
            {
                let buffers = program.buffers().iter();
                fields.push(buffers.map(|b| json!([b.binding, b.source.id()])).collect());
            }
            key
        })
        .collect();
    let mut resource_keys: Vec<Value> = plan
        .resources
        .iter()
        .map(|r| {
            let mips = matches!(r, ResourceDecl::Transient { mips: true, .. });
            json!([r.id(), resource_kind(r), resource_format(Some(r)), mips])
        })
        .collect();
    resource_keys.sort_by(|a, b| a[0].as_str().cmp(&b[0].as_str()));
    let text = json!([passes, resource_keys]).to_string();
    format!("{:032x}", xxhash_rust::xxh3::xxh3_128(text.as_bytes()))
}

fn texture_key(texture: &ProgramTexture) -> Value {
    json!([
        texture.binding,
        format!("{:?}", texture.sample_type),
        source_kind(&texture.source),
        texture.source.id(),
    ])
}

fn resource_kind(resource: &ResourceDecl) -> &'static str {
    match resource {
        ResourceDecl::Transient { .. } => "transient",
        ResourceDecl::Media { .. } => "media",
        ResourceDecl::Array { .. } => "array",
        ResourceDecl::State { .. } => "state",
        ResourceDecl::Loop { .. } => "loop",
        ResourceDecl::Empty { .. } => "empty",
        ResourceDecl::Buffer { .. } => "buffer",
        ResourceDecl::Tracked { .. } => "tracked",
        ResourceDecl::StateBuffer { .. } => "state-buffer",
        ResourceDecl::LoopBuffer { .. } => "loop-buffer",
    }
}

/// The uniforms of `plan` with the values its uniform inputs have in
/// `project` now: editing one of them changes only these.
pub fn plan_uniforms(
    plan: &RenderPlan,
    project: &GraphProject,
) -> Vec<(super::UniformId, UniformValue)> {
    let mut uniforms: IndexMap<super::UniformId, UniformValue> =
        plan.uniforms.iter().cloned().collect();
    // Each node's descriptor is looked up once, however many of its inputs are uniforms.
    let mut nodes: FxHashMap<&str, Option<(&GraphNode, Arc<NodeDescriptor>)>> =
        FxHashMap::default();
    for (name, input) in &plan.uniform_inputs {
        let entry = nodes
            .entry(&*input.node)
            .or_insert_with(|| uniform_node(project, &input.node));
        uniforms.insert(*name, uniform_input_value(project, input, entry.as_ref()));
    }
    uniforms.into_iter().collect()
}

/// `plan_uniforms` with the uniforms' names written.
pub fn plan_uniforms_text(
    plan: &RenderPlan,
    project: &GraphProject,
) -> Vec<(String, UniformValue)> {
    plan_uniforms(plan, project)
        .into_iter()
        .map(|(id, value)| (plan.frame.names.name(id).to_string(), value))
        .collect()
}

/// A uniform input's node and its descriptor, when the project has the node.
pub(crate) fn uniform_node<'p>(
    project: &'p GraphProject,
    node: &str,
) -> Option<(&'p GraphNode, Arc<NodeDescriptor>)> {
    let node = project.resolve_node(node)?;
    Some((node, resolve_descriptor(node, project)))
}

/// The value a uniform input has now, `node` being its node and descriptor.
pub(crate) fn uniform_input_value(
    project: &GraphProject,
    input: &UniformInput,
    node: Option<&(&GraphNode, Arc<NodeDescriptor>)>,
) -> UniformValue {
    // A root interface input has no node data: its value is the root's default.
    if let Some((group_input, _)) = node
        && group_input.is(GROUP_INPUT)
    {
        let default = project
            .document_of(&input.node)
            .and_then(|doc| doc.defaults.get(&*input.input));
        return uniform_value(input.ty, default);
    }
    // A param's value is its descriptor's, which the node's data gives now.
    let param = node.and_then(|(_, descriptor)| {
        descriptor
            .params
            .iter()
            .find(|p| *p.key == *input.input)
            .map(|p| param_value(&p.value))
    });
    let stored = param.as_ref().or_else(|| {
        node.and_then(|(node, _)| node.data.values.get(&*input.input))
            .or(input.fallback.as_ref())
    });
    uniform_value(input.ty, stored)
}

/// The inputs whose values can change without the plan, by `uniform_input_key`. A Curve's
/// numbers are not among them where a frame step holds its points: an edit then needs the
/// plan's frame program made again.
pub fn plan_uniform_inputs(plan: &RenderPlan) -> BTreeSet<String> {
    plan_uniform_pairs(plan)
        .into_iter()
        .map(|(node, input)| uniform_input_key(node, input))
        .collect()
}

/// `plan_uniform_inputs` as (node, input) pairs.
pub(crate) fn plan_uniform_pairs(plan: &RenderPlan) -> Vec<(&str, &str)> {
    let held = curve_names_held_by_frame(plan);
    plan.uniform_inputs
        .iter()
        .filter(|(name, input)| !(is_curve_number(&input.input) && held.contains(name)))
        .map(|(_, input)| (&*input.node, &*input.input))
        .collect()
}

/// Whether a frame step of the plan is a Curve's.
pub(crate) fn has_curve_step(plan: &RenderPlan) -> bool {
    use crate::frame::StepKind;
    plan.frame
        .steps
        .iter()
        .any(|step| matches!(step.kind(), StepKind::Node(node) if node.node_type == CURVE))
}

/// The names of the uniforms the plan's frame steps of a Curve read.
fn curve_names_held_by_frame(plan: &RenderPlan) -> FxHashSet<super::UniformId> {
    use crate::frame::{FrameSource, InputFrom, StepKind};
    let mut held = FxHashSet::default();
    for step in &plan.frame.steps {
        let StepKind::Node(node) = step.kind() else {
            continue;
        };
        if node.node_type != CURVE {
            continue;
        }
        for input in node.params.values() {
            if let InputFrom::Source {
                source: FrameSource::Uniform(name),
            } = &input.from
            {
                held.insert(*name);
            }
        }
    }
    held
}

/// The node type of a Curve, and whether an input name is one of its numbers.
const CURVE: &str = "curve";

fn is_curve_number(input: &str) -> bool {
    input == "level" || input.starts_with("segment")
}

/// Marks a node whose curve the hash holds only the length of, as it is in `removed`.
const CURVE_SHAPE: &str = "\u{0}curve";

/// The data of a node as the shader identity sees it: without its label and what only the editor
/// shows (its note, its tint, the sockets and links it hides), the values `removed` names and, where `removed` says so, its curve's points, which the shader reads as uniforms.
/// What the code is made from is the number of segments, which the count of points gives.
pub(crate) fn identity_data<'a>(node: &'a GraphNode, removed: &[&str]) -> Cow<'a, NodeData> {
    let NodeData {
        label,
        note,
        tint,
        hide_links,
        hide_unlinked,
        ..
    } = &node.data;
    let shown = label.is_some()
        || note.is_some()
        || tint.is_some()
        || hide_links.is_some()
        || hide_unlinked.is_some();
    if !shown && removed.is_empty() {
        return Cow::Borrowed(&node.data);
    }
    let mut copy = node.data.clone();
    copy.label = None;
    copy.note = None;
    copy.tint = None;
    copy.hide_links = None;
    copy.hide_unlinked = None;
    copy.values
        .retain(|name, _| !removed.contains(&name.as_str()));
    if removed.contains(&CURVE_SHAPE) {
        let count = copy.curve.as_ref().map_or(2, Vec::len).max(1);
        copy.curve = Some(vec![linear_point(); count]);
    }
    Cow::Owned(copy)
}

fn linear_point() -> crate::curve::CurvePoint {
    crate::curve::linear_curve()[0]
}
