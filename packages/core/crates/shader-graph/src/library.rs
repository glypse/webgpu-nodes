//! The standard library: locked group definitions shipped with the app.

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError, RwLock};

use rustc_hash::{FxHashMap, FxHashSet};

use serde::Deserialize;
use serde_json::{Map, Value};
use thiserror::Error;
use xxhash_rust::xxh3::xxh3_64;

use crate::graph::{
    GraphDocument, GraphProject, GroupWidget, NodeRevisions, breaks_no_rule, first_revisions,
};
use crate::library_reader::{Table, read_definition, read_headers};
use crate::types::WgslType;
use crate::zones::{ZoneHoldings, outside_compute_zones};

/// The id of each library file, in menu order. `build.rs` reads this list, and writes the files'
/// compact form that `LIBRARY_BYTES` holds.
pub(crate) const IDS: &[&str] = &[
    "std-aspect-uv",
    "std-remap",
    "std-color",
    "std-linear-rgb-to-xyz",
    "std-xyz-to-linear-rgb",
    "std-xyz-to-oklab",
    "std-oklab-to-xyz",
    "std-linear-rgb-to-oklab",
    "std-oklab-to-linear-rgb",
    "std-oklab-to-oklch",
    "std-oklch-to-oklab",
    "std-linear-rgb-to-oklch",
    "std-oklch-to-linear-rgb",
    "std-in-display-gamut",
    "std-oklch-gamut-map",
    "std-noise-coordinates",
    "std-hash",
    "std-lattice-neighbor",
    "std-voronoi-point",
    "std-voronoi-distance",
    "std-voronoi-texture",
    "std-fractal-octave",
    "std-fractal-voronoi",
    "std-voronoi-nearest",
    "std-voronoi-edges",
    "std-voronoi-radius",
    "std-voronoi-smooth",
    "std-voronoi-bisector",
    "std-pad-vector",
    "std-component-sum",
    "std-max-component",
    "std-lattice-gradient",
    "std-simplex-kernel",
    "std-opensimplex-orientation",
    "std-gradient-noise-1d",
    "std-opensimplex-2d",
    "std-opensimplex-3d-half",
    "std-opensimplex-3d",
    "std-opensimplex-4d",
    "std-opensimplex-noise",
    "std-noise-distortion",
    "std-octave-shift",
    "std-fractal-noise-octaves",
    "std-fractal-noise",
    "std-fit-uv",
    "std-gaussian-blur-1d",
    "std-box-blur-1d",
    "std-gaussian-blur",
    "std-box-blur",
    "std-box-blur-once",
    "std-gaussian-blur-2d",
    "std-box-blur-2d",
    "std-luma",
    "std-previous-frame",
    "std-image-gradient",
    "std-warp",
    "std-flow-wheel",
    "std-flow-to-color",
    "std-flow-legend",
    "std-motion-arrows",
    "std-flow-error",
    "std-lucas-kanade-step",
    "std-optical-flow",
    "std-sample-cubic",
    "std-blend-clip-color",
    "std-blend-set-sat",
    "std-premultiply",
    "std-srgb-decode",
    "std-srgb-encode",
    "std-quadtree-pixelate",
    "std-blend-set-lum",
    "std-blend",
    "std-workgroup-reduce",
    "std-reduce-texture",
    "std-reduce-texture-fully",
    "std-texture-statistics",
    "std-pixel-sort-before",
    "std-pixel-sort-element",
    "std-pixel-sort-geometry",
    "std-pixel-sort-hash",
    "std-pixel-sort-index-texel",
    "std-pixel-sort-pixel-index",
    "std-pixel-sort-texel-index",
    "std-pixel-sort-chunk-sort",
    "std-pixel-sort-key",
    "std-pixel-sort-read",
    "std-pixel-sort-build",
    "std-pixel-sort-merge",
    "std-pixel-sort-selected",
    "std-pixel-sort-spans",
    "std-pixel-sort",
    "std-pixel-sort-block-split",
    "std-block-match",
    "std-median-of-nine",
    "std-block-motion",
    "std-pixel-sort-line-keys",
    "std-pixel-sort-prefix",
    "std-pixel-sort-radix-block",
    "std-pixel-sort-radix-scatter",
    "std-pixel-sort-rekey",
    "std-pixel-sort-sequence-finish",
    "std-pixel-sort-radix",
    "std-pixel-sort-line-build",
    "std-pixel-sort-line-sort",
    "std-pixel-sort-sequence",
    "std-motion-blur",
    "std-global-motion-vote",
    "std-stabilize-step",
    "std-global-motion-blocks",
    "std-global-motion-fit",
    "std-global-motion-peak",
    "std-global-motion",
    "std-stabilize",
    "std-interpolate-fastest",
    "std-interpolate-frames",
    "std-datamosh",
    "std-block-match-search",
    "std-block-mean",
    "std-blue-noise-tile",
    "std-color-to-components",
    "std-dither-light",
    "std-dither-noise",
    "std-dither-cells",
    "std-dither-screen",
    "std-dither-pattern",
    "std-components-to-color",
    "std-palette",
    "std-diffusion-value",
    "std-dithering",
    "std-error-diffusion",
    "std-bokeh-compose",
    "std-bokeh-edge",
    "std-bokeh-exact",
    "std-bokeh-fill",
    "std-bokeh-highlights",
    "std-bokeh-layers",
    "std-bokeh-prefix",
    "std-bokeh-rows",
    "std-bokeh-shape",
    "std-bokeh-source",
    "std-bokeh-tiles",
    "std-bokeh-brute",
    "std-bokeh-gather",
    "std-bokeh-blur",
    "std-variable-blur",
    "std-voronoi-edge-ring",
    "std-bokeh-peaks",
    "std-bokeh-sprite",
    "std-bokeh-sprites",
    "std-palette-search",
    "std-palette-table",
    "std-box-runs",
    "std-box-blur-axes",
];

/// Older stored versions of library entries, resolvable by ref only. Empty
/// while every entry has shipped in one version.
const OLDER_SOURCES: &[(&str, &str)] = &[];

/// Separates a library id from its version in a definition ref.
const VERSION_SEPARATOR: char = '@';

#[derive(Debug, Error)]
pub enum LibraryError {
    #[error("library file {id}.json is not valid: {source}")]
    Invalid {
        id: &'static str,
        source: serde_json::Error,
    },
    #[error("the library isn't readable: {0}")]
    Unreadable(String),
}

/// A library group at its latest version.
#[derive(Clone, Debug)]
pub struct LibraryEntry {
    pub id: String,
    pub version: String,
    /// What group nodes reference: the id and version.
    pub reference: String,
    pub label: String,
    pub aliases: Vec<String>,
    /// A node category's id, or the name of a menu heading of its own.
    pub category: String,
    /// Nested menu sections under its heading, outermost first.
    pub section: Vec<String>,
    /// The section of search results it is listed in.
    pub search_section: Option<String>,
    pub dependencies: Vec<String>,
    /// The widget of the group, as its definition carries it.
    pub widget: Option<GroupWidget>,
    /// Decoded when first read, by `definition`.
    definition: OnceLock<Arc<GraphDocument>>,
    /// Where the definition is in the library's bytes, while it isn't decoded.
    stored: Option<Stored>,
    facts: Arc<OnceLock<SharedFacts>>,
}

/// A library definition in the compact form, read when the entry is first used.
#[derive(Clone, Debug)]
struct Stored {
    table: Arc<Table<'static>>,
    range: Range<usize>,
}

/// The number of entries whose definition is decoded so far: `reference_of_node` checks it
/// against the entries it has indexed.
static DECODED: AtomicUsize = AtomicUsize::new(0);

/// What holds of a library document for as long as a project shares it unchanged: found once
/// for every project, since the library has far more nodes than most projects.
#[derive(Debug)]
pub(crate) struct SharedFacts {
    /// Whether it breaks no rule a document keeps by itself.
    pub valid: bool,
    /// The groups it instances, each once.
    pub refs: Vec<String>,
    /// What a project's first sync records of it.
    pub revisions: NodeRevisions,
    pub holds: ZoneHoldings,
    /// The places `outside_compute_zones` gives.
    pub outside_compute: Vec<usize>,
    /// The types of its outputs that its nodes decide, by the types its type variables take
    /// and the output's id. They follow from the document and the library groups it calls,
    /// whichever project asks, so each is worked out once for every project.
    inferred_outputs: Mutex<FxHashMap<(Vec<WgslType>, String), WgslType>>,
}

impl SharedFacts {
    fn of(reference: &str, doc: &GraphDocument) -> Self {
        let holds = ZoneHoldings::of(doc);
        let refs: FxHashSet<&str> = doc.group_refs().collect();
        Self {
            valid: breaks_no_rule(reference, doc),
            refs: refs.into_iter().map(str::to_owned).collect(),
            revisions: first_revisions(doc),
            outside_compute: outside_compute_zones(doc, holds.computing),
            holds,
            inferred_outputs: Mutex::default(),
        }
    }

    /// The type of the output `handle` under `bindings`, from `found` when no project has
    /// worked it out yet. It is kept when `holds_everywhere`: a project that lacks a group the
    /// document calls finds a type of its own.
    pub(crate) fn inferred_output(
        &self,
        bindings: Vec<WgslType>,
        handle: &str,
        found: impl FnOnce() -> Option<WgslType>,
        holds_everywhere: impl FnOnce() -> bool,
    ) -> Option<WgslType> {
        let key = (bindings, handle.to_owned());
        if let Some(known) = self.lock_outputs().get(&key) {
            return Some(*known);
        }
        let ty = found()?;
        if holds_everywhere() {
            self.lock_outputs().insert(key, ty);
        }
        Some(ty)
    }

    fn lock_outputs(
        &self,
    ) -> std::sync::MutexGuard<'_, FxHashMap<(Vec<WgslType>, String), WgslType>> {
        self.inferred_outputs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The facts of `doc`, when it is the library's own document of `reference`: a project that
/// changes one holds a copy.
pub(crate) fn shared_facts(
    reference: &str,
    doc: &Arc<GraphDocument>,
) -> Option<&'static SharedFacts> {
    static CURRENT: LazyLock<FxHashMap<&'static str, &'static LibraryEntry>> =
        LazyLock::new(|| {
            entries()
                .iter()
                .map(|e| (e.reference.as_str(), e))
                .collect()
        });
    // Loading the library makes projects of its own, which can't share what isn't loaded yet.
    LazyLock::get(&LIBRARY)?;
    let entry = CURRENT.get(reference)?;
    // A document that was never decoded is no project's.
    let shared = entry.definition.get()?;
    Arc::ptr_eq(shared, doc).then(|| entry.facts.get_or_init(|| SharedFacts::of(reference, doc)))
}

/// The current entries whose definitions have been decoded, and the nodes they hold.
struct NodeIndex {
    /// Whether each current entry is in `nodes`.
    indexed: Vec<bool>,
    /// How many entries are.
    count: usize,
    nodes: FxHashMap<&'static str, &'static str>,
}

static NODE_INDEX: LazyLock<RwLock<NodeIndex>> = LazyLock::new(|| {
    RwLock::new(NodeIndex {
        indexed: Vec::new(),
        count: 0,
        nodes: FxHashMap::default(),
    })
});

/// The reference of the current entry whose definition has a node `id`. Only decoded
/// definitions are looked at, so a node of a group nobody has read is not found: a node id is
/// only ever known from a document that was read.
pub(crate) fn reference_of_node(id: &str) -> Option<&'static str> {
    // As in `shared_facts`.
    LazyLock::get(&LIBRARY)?;
    {
        let index = NODE_INDEX.read().unwrap_or_else(PoisonError::into_inner);
        if index.count == DECODED.load(Ordering::Acquire) {
            return index.nodes.get(id).copied();
        }
    }
    let mut guard = NODE_INDEX.write().unwrap_or_else(PoisonError::into_inner);
    let index = &mut *guard;
    let all = entries();
    if index.indexed.len() != all.len() {
        index.indexed = vec![false; all.len()];
    }
    for (entry, indexed) in all.iter().zip(&mut index.indexed) {
        let Some(definition) = entry.definition.get().filter(|_| !*indexed) else {
            continue;
        };
        *indexed = true;
        index.count += 1;
        for node in definition.nodes() {
            index
                .nodes
                .insert(node.id.as_str(), entry.reference.as_str());
        }
    }
    index.nodes.get(id).copied()
}

/// The id and version a library ref points at; `None` for other refs.
pub fn parse_ref(reference: &str) -> Option<(&str, &str)> {
    let at = reference.rfind(VERSION_SEPARATOR).filter(|at| *at > 0)?;
    Some((&reference[..at], &reference[at + 1..]))
}

/// Whether `reference` is any version of a library entry.
pub fn is_library_ref(reference: &str) -> bool {
    let Some((id, _)) = parse_ref(reference) else {
        return false;
    };
    entries().iter().any(|e| e.id == id)
}

/// The standard library's stored versions.
pub struct Library {
    /// The current version of each entry, in menu order.
    pub(crate) entries: Vec<LibraryEntry>,
    /// Older versions, kept so saved projects that reference them still load.
    pub(crate) older: Vec<LibraryEntry>,
}

/// A library file's header: everything the file holds but its definition, which the compact
/// form stores apart so that it is read only when used.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LibraryHeader {
    id: String,
    label: String,
    version: String,
    #[serde(default)]
    aliases: Vec<String>,
    category: String,
    #[serde(default)]
    section: Vec<String>,
    #[serde(default)]
    search_section: Option<String>,
    #[serde(default)]
    dependencies: Vec<String>,
    #[serde(default)]
    widget: Option<GroupWidget>,
}

/// A library file as the generator writes it, with its definition, which `load_source` reads
/// (`version_of` its definition is the version).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LibraryFile {
    #[serde(flatten)]
    header: LibraryHeader,
    definition: GraphDocument,
}

fn load_source(id: &'static str, source: &str) -> Result<LibraryEntry, LibraryError> {
    let invalid = |source| LibraryError::Invalid { id, source };
    let file: LibraryFile = serde_json::from_str(source).map_err(invalid)?;
    let definition = prepared(
        file.definition,
        &file.header.label,
        file.header.widget.clone(),
    );
    Ok(entry_of(
        file.header,
        OnceLock::from(Arc::new(definition)),
        None,
    ))
}

/// The document of a library file as a project holds it: locked, labelled, carrying the
/// entry's widget. Projects share it and copy it only when they change it, so it has no changes
/// to hand over, and every project's first sync reads it whole.
fn prepared(
    mut definition: GraphDocument,
    label: &str,
    widget: Option<GroupWidget>,
) -> GraphDocument {
    definition.label = Some(label.to_owned());
    definition.locked = true;
    definition.widget = widget;
    // The file holds the document normalised (`stdlib` writes it so), which is what loading relies on.
    definition.take_changes();
    definition
}

fn entry_of(
    header: LibraryHeader,
    definition: OnceLock<Arc<GraphDocument>>,
    stored: Option<Stored>,
) -> LibraryEntry {
    LibraryEntry {
        reference: make_ref(&header.id, &header.version),
        id: header.id,
        version: header.version,
        label: header.label,
        aliases: header.aliases,
        category: header.category,
        section: header.section,
        search_section: header.search_section,
        dependencies: header.dependencies,
        widget: header.widget,
        definition,
        stored,
        facts: Arc::default(),
    }
}

impl LibraryEntry {
    /// The entry's document, decoded from the library's bytes the first time it is asked for. A
    /// file that can't be read is logged and gives an empty document: the tests decode every
    /// entry, so a broken file fails them.
    pub fn definition(&self) -> &Arc<GraphDocument> {
        self.definition.get_or_init(|| {
            let decoded = match &self.stored {
                Some(stored) => stored.decode(&self.id).unwrap_or_else(|e| {
                    log::error!("the standard library's {} isn't readable: {e}", self.id);
                    GraphDocument::default()
                }),
                None => GraphDocument::default(),
            };
            let document = Arc::new(prepared(decoded, &self.label, self.widget.clone()));
            DECODED.fetch_add(1, Ordering::AcqRel);
            document
        })
    }
}

/// The document of `entry` as its bytes hold it, before `prepared` (the tests read it so).
#[cfg(test)]
pub(crate) fn decode_definition(
    entry: &LibraryEntry,
) -> Result<GraphDocument, serde::de::value::Error> {
    let stored = entry.stored.as_ref().expect("a library entry is stored");
    stored.decode(&entry.id)
}

impl Stored {
    /// The definition of the entry `id`, as the library's bytes hold it.
    fn decode(&self, id: &str) -> Result<GraphDocument, serde::de::value::Error> {
        read_definition(&self.table, id, LIBRARY_BYTES, self.range.clone())
    }
}

/// The library files in their compact form, which `build.rs` writes from `library/*.json`.
pub(crate) static LIBRARY_BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/library.bin"));

pub(crate) fn load() -> Result<Library, LibraryError> {
    let (table, files) = read_headers::<LibraryHeader>(LIBRARY_BYTES)
        .map_err(|e| LibraryError::Unreadable(e.to_string()))?;
    let table = Arc::new(table);
    let listed = files
        .iter()
        .map(|(header, _)| header.id.as_str())
        .eq(IDS.iter().copied());
    if !listed {
        return Err(LibraryError::Unreadable(
            "its files aren't the ones library.rs lists".to_owned(),
        ));
    }
    let entries = files
        .into_iter()
        .map(|(header, range)| {
            let stored = Stored {
                table: Arc::clone(&table),
                range,
            };
            entry_of(header, OnceLock::new(), Some(stored))
        })
        .collect();
    let older = OLDER_SOURCES
        .iter()
        .map(|&(id, source)| load_source(id, source))
        .collect::<Result<_, _>>()?;
    Ok(Library { entries, older })
}

static LIBRARY: LazyLock<Result<Library, LibraryError>> =
    LazyLock::new(|| load().inspect_err(|e| log::error!("the standard library isn't loaded: {e}")));

fn loaded() -> Option<&'static Library> {
    (*LIBRARY).as_ref().ok()
}

/// The library's current entries in menu order; empty if the embedded files are broken.
pub fn entries() -> &'static [LibraryEntry] {
    loaded().map_or(&[], |l| l.entries.as_slice())
}

#[cfg(test)]
pub fn load_error() -> Option<&'static LibraryError> {
    (*LIBRARY).as_ref().err()
}

fn find_in<'a>(library: &'a Library, reference: &str) -> Option<&'a LibraryEntry> {
    library
        .entries
        .iter()
        .chain(&library.older)
        .find(|e| e.reference == reference)
}

/// What a library ref resolves to. Older versions are only used when they are
/// archived (none are shipped yet, so a ref to an older version of a known entry
/// gets the latest one's definition, and is reported as outdated). An unknown
/// id resolves to nothing.
fn resolve_in<'a>(library: &'a Library, reference: &str) -> Option<&'a LibraryEntry> {
    let (id, _) = parse_ref(reference)?;
    find_in(library, reference).or_else(|| library.entries.iter().find(|e| e.id == id))
}

/// The stored entry whose id and version are exactly `reference`.
pub fn entry_for_ref(reference: &str) -> Option<&'static LibraryEntry> {
    find_in(loaded()?, reference)
}

/// Gives `project` a definition for every current library entry, and for each
/// group ref to the library, the definition it resolves to (see `resolve_in`).
pub fn register(project: &mut GraphProject) {
    register_replacing(project, &[]);
}

/// `register`, leaving out the library's versions of the groups `replaced` names
/// (by id, not ref), and every library entry that calls one of those versions.
/// A project that holds a group in place of its library version shares that
/// version's node ids, and two copies of a node id would make lookups by id
/// find the wrong one.
pub fn register_replacing(project: &mut GraphProject, replaced: &[&str]) {
    register_replacing_for(project, replaced, None);
}

/// `register_replacing`, after edits that only `edited` (nodes by id, in documents by key) could
/// have made refer to library documents the project lacks.
pub(crate) fn register_replacing_for(
    project: &mut GraphProject,
    replaced: &[&str],
    edited: Option<&[(String, Vec<String>)]>,
) {
    if let Some(library) = loaded() {
        register_in(project, library, replaced, true, edited);
    }
}

/// `register_replacing`, holding only the library entries the project's documents reach
/// through their group refs. What the project's documents can read is the same, and
/// it costs what they reach rather than the whole library. A project of no replaced groups
/// also reads the library entries it doesn't hold from the library (`reaches_library`).
pub fn register_reached_replacing(project: &mut GraphProject, replaced: &[&str]) {
    register_reached_replacing_for(project, replaced, None);
}

/// `register_reached_replacing`, after edits that only `edited` could have made refer to
/// library documents the project lacks (see `register_replacing_for`).
pub(crate) fn register_reached_replacing_for(
    project: &mut GraphProject,
    replaced: &[&str],
    edited: Option<&[(String, Vec<String>)]>,
) {
    if let Some(library) = loaded() {
        register_in(project, library, replaced, false, edited);
    }
}

fn register_in(
    project: &mut GraphProject,
    library: &Library,
    replaced: &[&str],
    whole: bool,
    edited: Option<&[(String, Vec<String>)]>,
) {
    project.reaches_library = !whole && replaced.is_empty();
    let mut left_out: FxHashSet<&str> = library
        .entries
        .iter()
        .filter(|e| replaced.contains(&e.id.as_str()))
        .map(|e| e.reference.as_str())
        .collect();
    // Nothing left out means nothing calls one, and no definition needs reading for that.
    if !left_out.is_empty() {
        loop {
            let calling: Vec<&str> = library
                .entries
                .iter()
                .filter(|e| !left_out.contains(e.reference.as_str()))
                .filter(|e| e.definition().group_refs().any(|r| left_out.contains(r)))
                .map(|e| e.reference.as_str())
                .collect();
            if calling.is_empty() {
                break;
            }
            left_out.extend(calling);
        }
    }
    for entry in &library.entries {
        // Kept whole by the first registration: edits don't take documents out.
        if whole
            && edited.is_none()
            && !left_out.contains(entry.reference.as_str())
            && !project.definitions.contains_key(&entry.reference)
        {
            project
                .definitions
                .insert_shared(entry.reference.clone(), Arc::clone(entry.definition()));
        }
    }
    // The refs to look at: all of the project's, or those of the nodes edited; then those of
    // the documents just added, the only new ones.
    let mut refs: Vec<String> = match edited {
        Some(edited) => edited
            .iter()
            .filter_map(|(key, ids)| Some((project.definitions.get(key)?, ids)))
            .flat_map(|(doc, ids)| ids.iter().filter_map(|id| doc.node(id)?.definition_ref()))
            .map(str::to_owned)
            .collect(),
        None => project
            .definitions
            .values()
            .flat_map(GraphDocument::group_refs)
            .map(str::to_owned)
            .collect(),
    };
    loop {
        refs.sort_unstable();
        refs.dedup();
        let missing: Vec<(String, &LibraryEntry)> = refs
            .iter()
            .filter(|r| !project.definitions.contains_key(r.as_str()))
            .filter_map(|r| Some((r.clone(), resolve_in(library, r)?)))
            .filter(|(_, entry)| !left_out.contains(entry.reference.as_str()))
            .collect();
        if missing.is_empty() {
            break;
        }
        refs.clear();
        for (reference, entry) in missing {
            // Two nodes can miss one group, and adding it again would copy it.
            if !project.definitions.contains_key(&reference) {
                refs.extend(entry.definition().group_refs().map(str::to_owned));
                project
                    .definitions
                    .insert_shared(reference, Arc::clone(entry.definition()));
            }
        }
    }
    if edited.is_some() {
        // What the edits left unnoticed would be a refusal at the next full registration.
        debug_assert!(
            project
                .definitions
                .values()
                .flat_map(GraphDocument::group_refs)
                .all(|r| project.definitions.contains_key(r)
                    || resolve_in(library, r)
                        .is_none_or(|e| left_out.contains(e.reference.as_str()))),
            "an edit made a ref to a library document the project lacks"
        );
    }
}

/// The label of the current entry for a library ref that isn't its version;
/// `None` for the current version or a ref to an unknown id.
pub fn outdated_label(reference: &str) -> Option<String> {
    newer_version_label_in(loaded()?, reference)
}

fn newer_version_label_in(library: &Library, reference: &str) -> Option<String> {
    let (id, _) = parse_ref(reference)?;
    let latest = library.entries.iter().find(|e| e.id == id)?;
    (latest.reference != reference).then(|| latest.label.clone())
}

/// The library with an extra stored older version of `id`, whose definition
/// differs from the current one's. Returns the library and the older ref.
#[cfg(test)]
pub fn library_with_older_version(id: &str) -> (Library, String) {
    let entries: Vec<LibraryEntry> = loaded().expect("the library loads").entries.clone();
    let mut older = entries
        .iter()
        .find(|e| e.id == id)
        .expect("the entry is in the library")
        .clone();
    older.version = "000000000000000a".to_owned();
    older.reference = format!("{}{VERSION_SEPARATOR}{}", older.id, older.version);
    let mut document = GraphDocument::clone(older.definition());
    document.label = Some("Older test version".to_owned());
    older.definition = OnceLock::from(Arc::new(document));
    let reference = older.reference.clone();
    (
        Library {
            entries,
            older: vec![older],
        },
        reference,
    )
}

#[cfg(test)]
pub fn register_with(project: &mut GraphProject, library: &Library) {
    register_in(project, library, &[], true, None);
}

#[cfg(test)]
pub fn register_reached_with(project: &mut GraphProject, library: &Library) {
    register_in(project, library, &[], false, None);
}

#[cfg(test)]
impl LibraryEntry {
    pub fn is_decoded(&self) -> bool {
        self.definition.get().is_some()
    }
}

#[cfg(test)]
pub fn newer_version_label_with(library: &Library, reference: &str) -> Option<String> {
    newer_version_label_in(library, reference)
}

#[cfg(test)]
pub fn resolve_with<'a>(library: &'a Library, reference: &str) -> Option<&'a LibraryEntry> {
    resolve_in(library, reference)
}

/// The ref of the library entry `id` at `version`.
pub fn make_ref(id: &str, version: &str) -> String {
    format!("{id}{VERSION_SEPARATOR}{version}")
}

/// A version id derived from what a definition computes and exposes: node
/// positions and the camera don't count. It is xxh3 of the definition's JSON
/// with object keys sorted: saved refs hold these ids, so the hash must not
/// change without regenerating them.
pub fn version_of(definition: &Value) -> String {
    let mut hashed = Map::new();
    if let Some(Value::Array(nodes)) = definition.get("nodes") {
        let nodes = nodes
            .iter()
            .map(|node| {
                let mut kept = Map::new();
                for key in ["id", "type", "data", "group"] {
                    if let Some(value) = node.get(key) {
                        kept.insert(key.to_owned(), value.clone());
                    }
                }
                Value::Object(kept)
            })
            .collect();
        hashed.insert("nodes".to_owned(), Value::Array(nodes));
    }
    if let Some(value) = definition.get("edges") {
        hashed.insert("edges".to_owned(), value.clone());
    }
    if let Some(value) = definition.get("defaults") {
        hashed.insert("defaults".to_owned(), value.clone());
    }
    // A file leaves out an empty list of sockets; hashed as `[]`, as it always was.
    // A socket's or type variable's key is left out: its id is derived from the key, so
    // the hash already holds it.
    for key in ["inputs", "outputs"] {
        let value = definition
            .get(key)
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        hashed.insert(key.to_owned(), without_keys(value));
    }
    if let Some(value) = definition.get("typeVariables") {
        hashed.insert("typeVariables".to_owned(), without_keys(value.clone()));
    }
    let bytes =
        serde_json::to_vec(&sorted_keys(&Value::Object(hashed))).expect("a JSON value serialises");
    format!("{:016x}", xxh3_64(&bytes))
}

/// `value`'s list of sockets or type variables, each without its `key`.
fn without_keys(value: Value) -> Value {
    let Value::Array(items) = value else {
        return value;
    };
    Value::Array(
        items
            .into_iter()
            .map(|mut item| {
                if let Value::Object(map) = &mut item {
                    map.remove("key");
                }
                item
            })
            .collect(),
    )
}

/// `value` with every object's keys in sorted order, whatever the map type
/// keeps; the version hash reads the serialised bytes, so the order must be fixed here.
fn sorted_keys(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(sorted_keys).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|key| (key.clone(), sorted_keys(&map[key])))
                    .collect(),
            )
        }
        Value::Number(number) => match number.as_f64() {
            // A whole number hashes as an integer, however it was written: the
            // files store `1`, a built definition's float serialises as `1.0`.
            Some(n) if n.fract() == 0.0 && n.abs() <= 9.0e15 => Value::from(n as i64),
            _ => value.clone(),
        },
        other => other.clone(),
    }
}
