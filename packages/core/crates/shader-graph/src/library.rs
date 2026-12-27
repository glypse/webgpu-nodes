//! The standard library: locked group definitions shipped with the app.

use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use rustc_hash::{FxHashMap, FxHashSet};

use serde::Deserialize;
use serde_json::{Map, Value};
use thiserror::Error;
use xxhash_rust::xxh3::xxh3_64;

use crate::graph::{
    GraphDocument, GraphProject, GroupWidget, NodeRevisions, breaks_no_rule, first_revisions,
};
use crate::types::WgslType;
use crate::zones::{ZoneHoldings, outside_compute_zones};

/// Each library file's id and text, in menu order.
const SOURCES: &[(&str, &str)] = &[
    ("std-aspect-uv", include_str!("library/std-aspect-uv.json")),
    ("std-remap", include_str!("library/std-remap.json")),
    ("std-color", include_str!("library/std-color.json")),
    (
        "std-linear-rgb-to-xyz",
        include_str!("library/std-linear-rgb-to-xyz.json"),
    ),
    (
        "std-xyz-to-linear-rgb",
        include_str!("library/std-xyz-to-linear-rgb.json"),
    ),
    (
        "std-xyz-to-oklab",
        include_str!("library/std-xyz-to-oklab.json"),
    ),
    (
        "std-oklab-to-xyz",
        include_str!("library/std-oklab-to-xyz.json"),
    ),
    (
        "std-linear-rgb-to-oklab",
        include_str!("library/std-linear-rgb-to-oklab.json"),
    ),
    (
        "std-oklab-to-linear-rgb",
        include_str!("library/std-oklab-to-linear-rgb.json"),
    ),
    (
        "std-oklab-to-oklch",
        include_str!("library/std-oklab-to-oklch.json"),
    ),
    (
        "std-oklch-to-oklab",
        include_str!("library/std-oklch-to-oklab.json"),
    ),
    (
        "std-linear-rgb-to-oklch",
        include_str!("library/std-linear-rgb-to-oklch.json"),
    ),
    (
        "std-oklch-to-linear-rgb",
        include_str!("library/std-oklch-to-linear-rgb.json"),
    ),
    (
        "std-in-display-gamut",
        include_str!("library/std-in-display-gamut.json"),
    ),
    (
        "std-oklch-gamut-map",
        include_str!("library/std-oklch-gamut-map.json"),
    ),
    (
        "std-noise-coordinates",
        include_str!("library/std-noise-coordinates.json"),
    ),
    ("std-hash", include_str!("library/std-hash.json")),
    (
        "std-lattice-neighbor",
        include_str!("library/std-lattice-neighbor.json"),
    ),
    (
        "std-voronoi-point",
        include_str!("library/std-voronoi-point.json"),
    ),
    (
        "std-voronoi-distance",
        include_str!("library/std-voronoi-distance.json"),
    ),
    (
        "std-voronoi-texture",
        include_str!("library/std-voronoi-texture.json"),
    ),
    (
        "std-fractal-octave",
        include_str!("library/std-fractal-octave.json"),
    ),
    (
        "std-fractal-voronoi",
        include_str!("library/std-fractal-voronoi.json"),
    ),
    (
        "std-voronoi-nearest",
        include_str!("library/std-voronoi-nearest.json"),
    ),
    (
        "std-voronoi-edges",
        include_str!("library/std-voronoi-edges.json"),
    ),
    (
        "std-voronoi-radius",
        include_str!("library/std-voronoi-radius.json"),
    ),
    (
        "std-voronoi-smooth",
        include_str!("library/std-voronoi-smooth.json"),
    ),
    (
        "std-voronoi-bisector",
        include_str!("library/std-voronoi-bisector.json"),
    ),
    (
        "std-pad-vector",
        include_str!("library/std-pad-vector.json"),
    ),
    (
        "std-component-sum",
        include_str!("library/std-component-sum.json"),
    ),
    (
        "std-max-component",
        include_str!("library/std-max-component.json"),
    ),
    (
        "std-lattice-gradient",
        include_str!("library/std-lattice-gradient.json"),
    ),
    (
        "std-simplex-kernel",
        include_str!("library/std-simplex-kernel.json"),
    ),
    (
        "std-opensimplex-orientation",
        include_str!("library/std-opensimplex-orientation.json"),
    ),
    (
        "std-gradient-noise-1d",
        include_str!("library/std-gradient-noise-1d.json"),
    ),
    (
        "std-opensimplex-2d",
        include_str!("library/std-opensimplex-2d.json"),
    ),
    (
        "std-opensimplex-3d-half",
        include_str!("library/std-opensimplex-3d-half.json"),
    ),
    (
        "std-opensimplex-3d",
        include_str!("library/std-opensimplex-3d.json"),
    ),
    (
        "std-opensimplex-4d",
        include_str!("library/std-opensimplex-4d.json"),
    ),
    (
        "std-opensimplex-noise",
        include_str!("library/std-opensimplex-noise.json"),
    ),
    (
        "std-noise-distortion",
        include_str!("library/std-noise-distortion.json"),
    ),
    (
        "std-octave-shift",
        include_str!("library/std-octave-shift.json"),
    ),
    (
        "std-fractal-noise-octaves",
        include_str!("library/std-fractal-noise-octaves.json"),
    ),
    (
        "std-fractal-noise",
        include_str!("library/std-fractal-noise.json"),
    ),
    ("std-fit-uv", include_str!("library/std-fit-uv.json")),
    (
        "std-gaussian-blur-1d",
        include_str!("library/std-gaussian-blur-1d.json"),
    ),
    (
        "std-box-blur-1d",
        include_str!("library/std-box-blur-1d.json"),
    ),
    (
        "std-gaussian-blur",
        include_str!("library/std-gaussian-blur.json"),
    ),
    ("std-box-blur", include_str!("library/std-box-blur.json")),
    (
        "std-box-blur-once",
        include_str!("library/std-box-blur-once.json"),
    ),
    (
        "std-gaussian-blur-2d",
        include_str!("library/std-gaussian-blur-2d.json"),
    ),
    (
        "std-box-blur-2d",
        include_str!("library/std-box-blur-2d.json"),
    ),
    ("std-luma", include_str!("library/std-luma.json")),
    (
        "std-previous-frame",
        include_str!("library/std-previous-frame.json"),
    ),
    (
        "std-image-gradient",
        include_str!("library/std-image-gradient.json"),
    ),
    ("std-warp", include_str!("library/std-warp.json")),
    (
        "std-flow-wheel",
        include_str!("library/std-flow-wheel.json"),
    ),
    (
        "std-flow-to-color",
        include_str!("library/std-flow-to-color.json"),
    ),
    (
        "std-flow-legend",
        include_str!("library/std-flow-legend.json"),
    ),
    (
        "std-motion-arrows",
        include_str!("library/std-motion-arrows.json"),
    ),
    (
        "std-flow-error",
        include_str!("library/std-flow-error.json"),
    ),
    (
        "std-lucas-kanade-step",
        include_str!("library/std-lucas-kanade-step.json"),
    ),
    (
        "std-optical-flow",
        include_str!("library/std-optical-flow.json"),
    ),
    (
        "std-sample-cubic",
        include_str!("library/std-sample-cubic.json"),
    ),
    (
        "std-blend-clip-color",
        include_str!("library/std-blend-clip-color.json"),
    ),
    (
        "std-blend-set-sat",
        include_str!("library/std-blend-set-sat.json"),
    ),
    (
        "std-premultiply",
        include_str!("library/std-premultiply.json"),
    ),
    (
        "std-srgb-decode",
        include_str!("library/std-srgb-decode.json"),
    ),
    (
        "std-srgb-encode",
        include_str!("library/std-srgb-encode.json"),
    ),
    (
        "std-quadtree-pixelate",
        include_str!("library/std-quadtree-pixelate.json"),
    ),
    (
        "std-blend-set-lum",
        include_str!("library/std-blend-set-lum.json"),
    ),
    ("std-blend", include_str!("library/std-blend.json")),
    (
        "std-workgroup-reduce",
        include_str!("library/std-workgroup-reduce.json"),
    ),
    (
        "std-reduce-texture",
        include_str!("library/std-reduce-texture.json"),
    ),
    (
        "std-reduce-texture-fully",
        include_str!("library/std-reduce-texture-fully.json"),
    ),
    (
        "std-texture-statistics",
        include_str!("library/std-texture-statistics.json"),
    ),
    (
        "std-pixel-sort-before",
        include_str!("library/std-pixel-sort-before.json"),
    ),
    (
        "std-pixel-sort-element",
        include_str!("library/std-pixel-sort-element.json"),
    ),
    (
        "std-pixel-sort-geometry",
        include_str!("library/std-pixel-sort-geometry.json"),
    ),
    (
        "std-pixel-sort-hash",
        include_str!("library/std-pixel-sort-hash.json"),
    ),
    (
        "std-pixel-sort-index-texel",
        include_str!("library/std-pixel-sort-index-texel.json"),
    ),
    (
        "std-pixel-sort-pixel-index",
        include_str!("library/std-pixel-sort-pixel-index.json"),
    ),
    (
        "std-pixel-sort-texel-index",
        include_str!("library/std-pixel-sort-texel-index.json"),
    ),
    (
        "std-pixel-sort-chunk-sort",
        include_str!("library/std-pixel-sort-chunk-sort.json"),
    ),
    (
        "std-pixel-sort-key",
        include_str!("library/std-pixel-sort-key.json"),
    ),
    (
        "std-pixel-sort-read",
        include_str!("library/std-pixel-sort-read.json"),
    ),
    (
        "std-pixel-sort-build",
        include_str!("library/std-pixel-sort-build.json"),
    ),
    (
        "std-pixel-sort-merge",
        include_str!("library/std-pixel-sort-merge.json"),
    ),
    (
        "std-pixel-sort-selected",
        include_str!("library/std-pixel-sort-selected.json"),
    ),
    (
        "std-pixel-sort-spans",
        include_str!("library/std-pixel-sort-spans.json"),
    ),
    (
        "std-pixel-sort",
        include_str!("library/std-pixel-sort.json"),
    ),
    (
        "std-pixel-sort-block-split",
        include_str!("library/std-pixel-sort-block-split.json"),
    ),
    (
        "std-block-match",
        include_str!("library/std-block-match.json"),
    ),
    (
        "std-median-of-nine",
        include_str!("library/std-median-of-nine.json"),
    ),
    (
        "std-block-motion",
        include_str!("library/std-block-motion.json"),
    ),
    (
        "std-pixel-sort-line-keys",
        include_str!("library/std-pixel-sort-line-keys.json"),
    ),
    (
        "std-pixel-sort-prefix",
        include_str!("library/std-pixel-sort-prefix.json"),
    ),
    (
        "std-pixel-sort-radix-block",
        include_str!("library/std-pixel-sort-radix-block.json"),
    ),
    (
        "std-pixel-sort-radix-scatter",
        include_str!("library/std-pixel-sort-radix-scatter.json"),
    ),
    (
        "std-pixel-sort-rekey",
        include_str!("library/std-pixel-sort-rekey.json"),
    ),
    (
        "std-pixel-sort-sequence-finish",
        include_str!("library/std-pixel-sort-sequence-finish.json"),
    ),
    (
        "std-pixel-sort-radix",
        include_str!("library/std-pixel-sort-radix.json"),
    ),
    (
        "std-pixel-sort-line-build",
        include_str!("library/std-pixel-sort-line-build.json"),
    ),
    (
        "std-pixel-sort-line-sort",
        include_str!("library/std-pixel-sort-line-sort.json"),
    ),
    (
        "std-pixel-sort-sequence",
        include_str!("library/std-pixel-sort-sequence.json"),
    ),
    (
        "std-motion-blur",
        include_str!("library/std-motion-blur.json"),
    ),
    (
        "std-global-motion-vote",
        include_str!("library/std-global-motion-vote.json"),
    ),
    (
        "std-stabilize-step",
        include_str!("library/std-stabilize-step.json"),
    ),
    (
        "std-global-motion-blocks",
        include_str!("library/std-global-motion-blocks.json"),
    ),
    (
        "std-global-motion-fit",
        include_str!("library/std-global-motion-fit.json"),
    ),
    (
        "std-global-motion-peak",
        include_str!("library/std-global-motion-peak.json"),
    ),
    (
        "std-global-motion",
        include_str!("library/std-global-motion.json"),
    ),
    ("std-stabilize", include_str!("library/std-stabilize.json")),
    (
        "std-interpolate-fastest",
        include_str!("library/std-interpolate-fastest.json"),
    ),
    (
        "std-interpolate-frames",
        include_str!("library/std-interpolate-frames.json"),
    ),
    ("std-datamosh", include_str!("library/std-datamosh.json")),
    (
        "std-block-match-search",
        include_str!("library/std-block-match-search.json"),
    ),
    (
        "std-block-mean",
        include_str!("library/std-block-mean.json"),
    ),
    (
        "std-blue-noise-tile",
        include_str!("library/std-blue-noise-tile.json"),
    ),
    (
        "std-color-to-components",
        include_str!("library/std-color-to-components.json"),
    ),
    (
        "std-dither-light",
        include_str!("library/std-dither-light.json"),
    ),
    (
        "std-dither-noise",
        include_str!("library/std-dither-noise.json"),
    ),
    (
        "std-dither-cells",
        include_str!("library/std-dither-cells.json"),
    ),
    (
        "std-dither-screen",
        include_str!("library/std-dither-screen.json"),
    ),
    (
        "std-dither-pattern",
        include_str!("library/std-dither-pattern.json"),
    ),
    (
        "std-components-to-color",
        include_str!("library/std-components-to-color.json"),
    ),
    ("std-palette", include_str!("library/std-palette.json")),
    (
        "std-diffusion-value",
        include_str!("library/std-diffusion-value.json"),
    ),
    ("std-dithering", include_str!("library/std-dithering.json")),
    (
        "std-error-diffusion",
        include_str!("library/std-error-diffusion.json"),
    ),
    (
        "std-bokeh-compose",
        include_str!("library/std-bokeh-compose.json"),
    ),
    (
        "std-bokeh-edge",
        include_str!("library/std-bokeh-edge.json"),
    ),
    (
        "std-bokeh-exact",
        include_str!("library/std-bokeh-exact.json"),
    ),
    (
        "std-bokeh-fill",
        include_str!("library/std-bokeh-fill.json"),
    ),
    (
        "std-bokeh-highlights",
        include_str!("library/std-bokeh-highlights.json"),
    ),
    (
        "std-bokeh-layers",
        include_str!("library/std-bokeh-layers.json"),
    ),
    (
        "std-bokeh-prefix",
        include_str!("library/std-bokeh-prefix.json"),
    ),
    (
        "std-bokeh-rows",
        include_str!("library/std-bokeh-rows.json"),
    ),
    (
        "std-bokeh-shape",
        include_str!("library/std-bokeh-shape.json"),
    ),
    (
        "std-bokeh-source",
        include_str!("library/std-bokeh-source.json"),
    ),
    (
        "std-bokeh-tiles",
        include_str!("library/std-bokeh-tiles.json"),
    ),
    (
        "std-bokeh-brute",
        include_str!("library/std-bokeh-brute.json"),
    ),
    (
        "std-bokeh-gather",
        include_str!("library/std-bokeh-gather.json"),
    ),
    (
        "std-bokeh-blur",
        include_str!("library/std-bokeh-blur.json"),
    ),
    (
        "std-variable-blur",
        include_str!("library/std-variable-blur.json"),
    ),
    (
        "std-voronoi-edge-ring",
        include_str!("library/std-voronoi-edge-ring.json"),
    ),
    (
        "std-bokeh-peaks",
        include_str!("library/std-bokeh-peaks.json"),
    ),
    (
        "std-bokeh-sprite",
        include_str!("library/std-bokeh-sprite.json"),
    ),
    (
        "std-bokeh-sprites",
        include_str!("library/std-bokeh-sprites.json"),
    ),
    (
        "std-palette-search",
        include_str!("library/std-palette-search.json"),
    ),
    (
        "std-palette-table",
        include_str!("library/std-palette-table.json"),
    ),
    ("std-box-runs", include_str!("library/std-box-runs.json")),
    (
        "std-box-blur-axes",
        include_str!("library/std-box-blur-axes.json"),
    ),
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
    /// Locked, labelled and carrying the entry's widget, as the file holds it.
    pub definition: GraphDocument,
    /// `definition` with the node defaults a file's definitions get on load: what projects share.
    pub(crate) shared: Arc<GraphDocument>,
    facts: Arc<OnceLock<SharedFacts>>,
}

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
    Arc::ptr_eq(&entry.shared, doc)
        .then(|| entry.facts.get_or_init(|| SharedFacts::of(reference, doc)))
}

/// The reference of the current entry whose definition has a node `id`.
pub(crate) fn reference_of_node(id: &str) -> Option<&'static str> {
    static NODES: LazyLock<FxHashMap<&'static str, &'static str>> = LazyLock::new(|| {
        entries()
            .iter()
            .flat_map(|e| {
                e.shared
                    .nodes()
                    .iter()
                    .map(|n| (n.id.as_str(), e.reference.as_str()))
            })
            .collect()
    });
    // As in `shared_facts`.
    LazyLock::get(&LIBRARY)?;
    NODES.get(id).copied()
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

/// A library file as the generator writes it: a group entry with its version, which is
/// `version_of` its definition, so that loading takes one typed parse.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LibraryFile {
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
    definition: Arc<GraphDocument>,
    #[serde(default)]
    widget: Option<GroupWidget>,
}

fn load_source(id: &'static str, source: &str) -> Result<LibraryEntry, LibraryError> {
    let invalid = |source| LibraryError::Invalid { id, source };
    let file: LibraryFile = serde_json::from_str(source).map_err(invalid)?;
    let version = file.version;
    let mut definition = Arc::unwrap_or_clone(file.definition);
    definition.label = Some(file.label.clone());
    definition.locked = true;
    definition.widget = file.widget;
    // Shared between projects, which are copied only when they change it: a library
    // document has no changes to hand over, so every project's first sync reads it whole.
    // The file holds the document normalised (`stdlib` writes it so), which is what loading relies on.
    let mut shared = definition.clone();
    shared.take_changes();
    Ok(LibraryEntry {
        reference: make_ref(&file.id, &version),
        id: file.id,
        version,
        label: file.label,
        aliases: file.aliases,
        category: file.category,
        section: file.section,
        search_section: file.search_section,
        dependencies: file.dependencies,
        definition,
        shared: Arc::new(shared),
        facts: Arc::default(),
    })
}

pub(crate) fn load() -> Result<Library, LibraryError> {
    let entries = SOURCES
        .iter()
        .map(|&(id, source)| load_source(id, source))
        .collect::<Result<_, _>>()?;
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

/// Each current entry's reference, and the document projects share for it.
pub fn shared_definitions() -> impl Iterator<Item = (&'static str, &'static GraphDocument)> {
    entries().iter().map(|e| (e.reference.as_str(), &*e.shared))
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
    if let Some(library) = loaded() {
        register_in(project, library, replaced, true);
    }
}

/// `register_replacing`, holding only the library entries the project's documents reach
/// through their group refs. What the project's documents can read is the same, and
/// it costs what they reach rather than the whole library.
pub fn register_reached_replacing(project: &mut GraphProject, replaced: &[&str]) {
    if let Some(library) = loaded() {
        register_in(project, library, replaced, false);
    }
}

fn register_in(project: &mut GraphProject, library: &Library, replaced: &[&str], whole: bool) {
    let mut left_out: FxHashSet<&str> = library
        .entries
        .iter()
        .filter(|e| replaced.contains(&e.id.as_str()))
        .map(|e| e.reference.as_str())
        .collect();
    loop {
        let calling: Vec<&str> = library
            .entries
            .iter()
            .filter(|e| !left_out.contains(e.reference.as_str()))
            .filter(|e| e.definition.group_refs().any(|r| left_out.contains(r)))
            .map(|e| e.reference.as_str())
            .collect();
        if calling.is_empty() {
            break;
        }
        left_out.extend(calling);
    }
    for entry in &library.entries {
        if whole
            && !left_out.contains(entry.reference.as_str())
            && !project.definitions.contains_key(&entry.reference)
        {
            project
                .definitions
                .insert_shared(entry.reference.clone(), Arc::clone(&entry.shared));
        }
    }
    loop {
        let missing: Vec<(String, &LibraryEntry)> = project
            .definitions
            .values()
            .flat_map(GraphDocument::group_refs)
            .filter(|r| !project.definitions.contains_key(r))
            .filter_map(|r| Some((r.to_owned(), resolve_in(library, r)?)))
            .filter(|(_, entry)| !left_out.contains(entry.reference.as_str()))
            .collect();
        if missing.is_empty() {
            return;
        }
        for (reference, entry) in missing {
            project
                .definitions
                .insert_shared(reference, Arc::clone(&entry.shared));
        }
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
    older.definition.label = Some("Older test version".to_owned());
    Arc::make_mut(&mut older.shared).label = Some("Older test version".to_owned());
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
    register_in(project, library, &[], true);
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
