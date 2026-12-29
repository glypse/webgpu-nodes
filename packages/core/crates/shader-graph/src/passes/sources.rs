//! Resolves Texture sockets to the images they read.

use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use super::item_size::{
    ItemSizeMode, SizeHandles, item_size_handles, node_size_handles, stored_size,
};
use super::loops::{
    LoopRead, LoopRef, LoopSource, LoopState, loop_read_id, loop_source, loop_texture_id,
};
use super::simulation::{
    Attachment, BufferItem, ComputeDispatch, DispatchDomain, KeptBuffer, SimulationRef,
    SimulationState, StateItem, StateRead, attachment_groups, domain_index, state_format,
    state_read_id, state_texture_id,
};
use super::textures::{CANVAS_SIZE, FrameArg, SizeBase, TextureFormat, TextureSize};
use crate::assets::{DEFAULT_PLAYBACK, VideoEnd, VideoPlayback};
use crate::codegen::CodegenGraph;
use crate::enums::{
    EdgeList, EnumDocument, MATCH, case_handle, fallback_of, group_constants, varying_key,
};
use crate::frame::{FrameResult, FrameValueAnalysis};
use crate::given::{Place, is_given};
use crate::graph::{
    GROUP_INPUT, GROUP_OUTPUT, GraphDocument, GraphEdge, GraphNode, MAX_GROUP_INSTANCES,
    NODE_GROUP, REROUTE, ROOT_ID,
};
use crate::nodes::block::ARRAY_TO_TEXTURE;
use crate::nodes::tracking::{
    BODY, BODY_POINTS, BODY_TRACKING, DEFAULT_SMOOTHING, FACE, HANDS, MAX_PEOPLE, PEOPLE, PERSON,
    POINTS_BUFFER, Quality, SMOOTHING, TRACKING, TRACKING_TEXTURE, is_on, on_gpu, points_set,
    quality as tracker_quality,
};
use crate::nodes::{
    CUSTOM_COMPUTE, INDEX_SWITCH, INDEX_SWITCH_INDEX, RENDER_LIKE, RENDER_TEXTURE, can_fall_back,
    compute_input_sockets, compute_items, frame_inputs, group_descriptor, index_switch_cases,
    mips_problem, render_item_format, render_item_type, render_texture_items, renders_in_pixels,
    renders_mips, resolve_descriptor,
};

use crate::types::{
    BufferElement, NodeDescriptor, ResolvedNodeTypes, TypeBindings, WgslType, ZoneItem,
    unavailable_edges,
};
use crate::zones::{
    COMPUTE_OUTPUT, DEFAULT_BUFFER_LENGTH, DEFAULT_DOMAIN_SIZE, DOMAIN_SETTING, DOMAIN_SIZE_HANDLE,
    PASS_REPEAT_INPUT, PASS_REPEAT_OUTPUT, SIMULATION_INPUT, SIMULATION_OUTPUT, TEXELS_SETTING,
    WORKGROUP_SETTING, ZoneAnalysis, ZoneKind, ZoneOptions, buffer_length_handle,
    cached_zone_analysis, cached_zone_analysis_of, has_domain_size, item_buffer_element,
    keeps_textures, kept_buffer_element, parse_size_setting, size_node_of, texture_position_handle,
    zone_items, zone_options,
};

/// What a value linked to a Texture input is rendered into: the canvas' size, in half float.
pub const IMPLICIT_RENDER_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

/// The id of the texture an unlinked Texture input reads: transparent black.
pub const EMPTY_TEXTURE: &str = "empty";

/// An output of a node of the document computed at `path` (see `TextureSources::instance`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SocketRef {
    pub path: Vec<String>,
    pub node: String,
    pub handle: String,
}

/// The id of the texture a value is rendered into: one per output and group instance.
pub fn render_texture_id(target: &SocketRef) -> String {
    format!(
        "render:{}:{}",
        path_key(target.path.iter().chain([&target.node])),
        target.handle
    )
}

/// The `/`-joined ids of a document path, as keys of what is computed at it.
pub fn path_key<'a>(parts: impl IntoIterator<Item = &'a String>) -> String {
    parts
        .into_iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("/")
}

/// The id of the texture an asset gives, played as `video` says when it's a
/// video: one per Video node (`owner`), as each shows a time of its own.
pub fn media_texture_id(asset: &str, video: Option<&VideoPlayback>, owner: &str) -> String {
    match video {
        Some(v) => format!(
            "media:{asset}:{owner}:{}:{}:{}",
            v.start,
            v.speed,
            end_id(v.end)
        ),
        None => format!("media:{asset}"),
    }
}

fn end_id(end: VideoEnd) -> &'static str {
    match end {
        VideoEnd::Loop => "loop",
        VideoEnd::Hold => "hold",
        VideoEnd::Transparent => "transparent",
    }
}

/// Compiles the frame values sizes are made of. Sources have none until a
/// plan gives them one: sizes then are the node's stored numbers.
pub trait FrameSizing {
    fn input_arg(
        &self,
        path: &[String],
        node: &str,
        input: &str,
        component: usize,
    ) -> Option<FrameArg>;

    /// An input's value as a frame location, even when it's unlinked: the plan then holds no number.
    fn input_value_arg(&self, path: &[String], node: &str, input: &str) -> Option<FrameArg>;
}

/// An item of a Render Texture node, as it's typed and kept.
#[derive(Clone)]
struct RenderItem {
    item: ZoneItem,
    ty: WgslType,
    format: TextureFormat,
}

impl Attachment for RenderItem {
    fn format(&self) -> TextureFormat {
        self.format
    }

    fn size(&self) -> Option<&TextureSize> {
        None
    }
}

/// An item of a Render Texture node as a pass draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderItemDraw {
    /// The id of the texture it's drawn into.
    pub id: String,
    /// The id of the item on the node.
    pub item: String,
    pub ty: WgslType,
    pub format: TextureFormat,
}

/// How an item of a Render Texture node is drawn: one pass draws a run of its
/// items, as colour attachments, at the node's size.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderDraw {
    pub path: Vec<String>,
    pub node: String,
    pub run: Vec<RenderItemDraw>,
    /// The texture its size is relative to, if it has one: it exists before the pass.
    pub like: Option<Rc<TextureSource>>,
}

/// A chain of `like` textures is as long as the chain of Render Textures, so
/// dropping its last owner walks it here rather than once per link through
/// the compiler-generated drop glue, which would overflow a small stack.
impl Drop for RenderDraw {
    fn drop(&mut self) {
        let mut next = self.like.take();
        while let Some(shared) = next.take() {
            if let Ok(mut source) = Rc::try_unwrap(shared)
                && let TextureSource::Render {
                    draw: Some(draw), ..
                } = &mut source
            {
                next = draw.like.take();
            }
        }
    }
}

/// A GPU buffer a buffer socket reads, known while compiling. Its `id` names
/// it: sockets reading the same buffer have the same id.
#[derive(Clone, Debug, PartialEq)]
pub enum BufferSource {
    /// Written by the dispatch of a compute zone or a Custom Compute node,
    /// `length` elements long.
    Compute {
        id: String,
        zone: SimulationRef,
        element: BufferElement,
        length: FrameArg,
    },
    /// A simulation's buffer item, kept in a pair of buffers between frames.
    State {
        id: String,
        /// The pair keeping it (see `state_texture_id`), whichever frame is read.
        buffer: String,
        read: StateRead,
        element: BufferElement,
        length: FrameArg,
        simulation: SimulationRef,
    },
    /// An item of a Repeat Passes zone, kept in a pair of buffers between iterations.
    Loop {
        id: String,
        /// The pair keeping it (see `loop_texture_id`), whichever is read.
        buffer: String,
        read: LoopRead,
        element: BufferElement,
        length: FrameArg,
        loop_ref: LoopRef,
    },
    /// The points of a tracked person's set, a buffer of `vec4f` the host writes each frame:
    /// position, depth and confidence, zero where a point isn't seen.
    Tracked {
        id: String,
        /// The tracker's id (`TrackerDecl::id`).
        tracker: String,
        person: u32,
        set: frame_ir::tracking::Set,
        length: FrameArg,
    },
}

impl BufferSource {
    /// The id of the buffer item `item` of `zone`.
    pub fn compute_id(zone: &SimulationRef, item: &str) -> String {
        format!("buffer:{}:{item}", zone.id())
    }

    /// The read of a simulation's buffer item.
    pub fn state(simulation: &SimulationRef, item: &KeptBuffer, read: StateRead) -> Self {
        Self::State {
            id: state_read_id(&item.buffer, read),
            buffer: item.buffer.clone(),
            read,
            element: item.element,
            length: item.length.clone(),
            simulation: simulation.clone(),
        }
    }

    /// The read of a loop's buffer item.
    pub fn kept_loop(loop_ref: &LoopRef, item: &KeptBuffer, read: LoopRead) -> Self {
        Self::Loop {
            id: loop_read_id(&item.buffer, read),
            buffer: item.buffer.clone(),
            read,
            element: item.element,
            length: item.length.clone(),
            loop_ref: loop_ref.clone(),
        }
    }

    /// The buffer of a tracked person's set.
    pub fn tracked(tracker: &str, person: u32, set: frame_ir::tracking::Set) -> Self {
        Self::Tracked {
            id: format!("tracked:{tracker}:{person}:{}", set.key()),
            tracker: tracker.to_owned(),
            person,
            set,
            length: FrameArg::Literal(set.len() as f64),
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Compute { id, .. }
            | Self::State { id, .. }
            | Self::Loop { id, .. }
            | Self::Tracked { id, .. } => id,
        }
    }

    pub fn element(&self) -> BufferElement {
        match self {
            Self::Compute { element, .. }
            | Self::State { element, .. }
            | Self::Loop { element, .. } => *element,
            Self::Tracked { .. } => BufferElement::Vec4f,
        }
    }

    pub fn length(&self) -> &FrameArg {
        match self {
            Self::Compute { length, .. }
            | Self::State { length, .. }
            | Self::Loop { length, .. }
            | Self::Tracked { length, .. } => length,
        }
    }
}

const PICTURE_REQUIRED: &str =
    "The texture of a Body Tracking has to come from a Webcam, a Video or an Image.";

/// What picture a tracker reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackerSourceKind {
    Camera,
    Video,
    Image,
}

/// The video a tracker reads: its playback, and the project time it shows at, a frame value when
/// a Video's `time` is linked (else the project's time).
#[derive(Clone, Debug, PartialEq)]
pub struct TrackerVideo {
    pub playback: VideoPlayback,
    pub time: Option<FrameArg>,
}

/// What one Body Tracking node, or several equal ones, tracks. Two nodes are one tracker when
/// their picture and settings are the same (smoothing aside, which the first one found gives).
/// A video is one picture per Video node: two Video nodes of one file are two trackers.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackerDecl {
    /// The part of its live names (`frame_ir::tracking::tracker_id`).
    pub id: String,
    /// The media name of its picture: a camera's (`frame_ir::live::camera_source`) or an asset's id.
    pub source: String,
    pub kind: TrackerSourceKind,
    /// Set for a video: which seconds of it the frame shows.
    pub video: Option<TrackerVideo>,
    /// Which models are on, by `frame_ir::tracking::Model`: hands, body, face.
    pub hands: bool,
    pub body: bool,
    pub face: bool,
    pub quality: Quality,
    pub people: u32,
    pub gpu: bool,
    /// How much to steady the points: the frame value of the first Body Tracking's input.
    pub smoothing: FrameArg,
}

/// The Body Tracking node a reading node's `tracking` link leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackerRef {
    /// The instance the node is computed in.
    pub path: Vec<String>,
    pub node: String,
}

/// An image a Texture socket reads, known while compiling. Its `id` names
/// it: sockets reading the same image have the same id.
#[derive(Clone, Debug, PartialEq)]
pub enum TextureSource {
    /// An asset's file, which the runtime is given; a video's frame at the
    /// project's time or, with `time`, at that project time instead.
    Media {
        id: String,
        asset: String,
        video: Option<VideoPlayback>,
        time: Option<FrameArg>,
    },
    /// A value rendered over a texture of `size` and `format`, in a pass of its own.
    Render {
        id: String,
        target: SocketRef,
        size: TextureSize,
        format: TextureFormat,
        /// Whether it has a full chain of mip levels.
        mips: bool,
        /// Set for an item of a Render Texture node, drawn with the others of its run.
        draw: Option<RenderDraw>,
    },
    /// A simulation's state item, kept in a texture between frames.
    State {
        id: String,
        /// The texture keeping it (see `state_texture_id`), whichever frame is read.
        texture: String,
        read: StateRead,
        format: TextureFormat,
        size: TextureSize,
        simulation: SimulationRef,
    },
    /// An item of a Repeat Passes zone, kept in a texture pair between iterations.
    Loop(LoopSource),
    /// An item of a compute zone, written one texel per invocation by the zone's dispatch.
    Compute {
        id: String,
        zone: SimulationRef,
        item: String,
        format: TextureFormat,
        size: TextureSize,
    },
    /// A block-rate array, `length` texels wide, written from `node`'s `handle` each frame.
    Array {
        id: String,
        node: String,
        handle: String,
        length: u32,
    },
    Empty,
}

impl TextureSource {
    /// `id`, borrowed.
    pub fn id_str(&self) -> &str {
        match self {
            Self::Media { id, .. }
            | Self::Render { id, .. }
            | Self::State { id, .. }
            | Self::Array { id, .. } => id,
            Self::Loop(source) => &source.id,
            Self::Compute { id, .. } => id,
            Self::Empty => EMPTY_TEXTURE,
        }
    }

    pub fn id(&self) -> String {
        match self {
            Self::Media { id, .. }
            | Self::Render { id, .. }
            | Self::State { id, .. }
            | Self::Array { id, .. } => id.clone(),
            Self::Loop(source) => source.id.clone(),
            Self::Compute { id, .. } => id.clone(),
            Self::Empty => EMPTY_TEXTURE.to_owned(),
        }
    }

    /// The format a source's texels are in; media is half float.
    pub fn format(&self) -> TextureFormat {
        match self {
            Self::Render { format, .. }
            | Self::State { format, .. }
            | Self::Compute { format, .. } => *format,
            Self::Loop(source) => source.format,
            Self::Array { .. } => TextureFormat::R32Float,
            _ => TextureFormat::Rgba16Float,
        }
    }

    /// The size of a source made by a pass, if it's known while compiling: media has its own.
    pub fn size(&self) -> Option<&TextureSize> {
        match self {
            Self::Render { size, .. } | Self::State { size, .. } | Self::Compute { size, .. } => {
                Some(size)
            }
            Self::Loop(source) => Some(&source.size),
            _ => None,
        }
    }
}

/// What a Texture socket reads: an image, or nothing it can read, and why.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum TextureResolution {
    Source(TextureSource),
    Invalid {
        reason: String,
        /// The link where it can't be read; empty until it's found right past one.
        edge: String,
    },
}

impl TextureResolution {
    /// The image it reads: nothing for an invalid one.
    pub fn source(&self) -> TextureSource {
        self.source_ref().clone()
    }

    /// `source`, borrowed.
    pub fn source_ref(&self) -> &TextureSource {
        const NONE: TextureSource = TextureSource::Empty;
        match self {
            Self::Source(s) => s,
            Self::Invalid { .. } => &NONE,
        }
    }
}

const EMPTY: TextureResolution = TextureResolution::Source(TextureSource::Empty);

fn invalid(reason: impl Into<String>, edge: impl Into<String>) -> TextureResolution {
    TextureResolution::Invalid {
        reason: reason.into(),
        edge: edge.into(),
    }
}

const ZONE_STATE_REASON: &str = "A value computed in a repeat zone can't be rendered to a texture: it changes with every iteration.";

/// What every instance of one document shares: its zones and the descriptors
/// of its nodes that don't depend on an instance's values.
struct DocInfo {
    zones: Rc<ZoneAnalysis>,
    /// By node index, built on first use.
    descriptors: RefCell<Vec<Option<Arc<NodeDescriptor>>>>,
    /// See `Instance::scan_digest`.
    scan: std::cell::Cell<Option<u64>>,
}

/// What the instances of one document entered with the same bindings share:
/// the links codegen follows and the nodes' types.
struct Shape {
    bindings: TypeBindings,
    /// The place in the document of each link codegen follows.
    edges: Vec<u32>,
    /// Indices into `edges`, by target node index, in document order.
    by_target: Vec<Vec<u32>>,
    /// The node index of each edge's source, `u32::MAX` for a missing one.
    edge_sources: Vec<u32>,
    /// The node indices of the source and target of each link of the document, by its place in
    /// it, `u32::MAX` for an end that is no node, and for a link codegen doesn't follow.
    ends: Vec<(u32, u32)>,
    /// By node index, resolved on first use.
    types: RefCell<Vec<Option<Rc<ResolvedNodeTypes>>>>,
}

/// What resolves the values an instance's group nodes set (`TextureSources::constants_of`),
/// for the instances it made.
trait GroupSettings {
    /// The values the group node at `node` of the instance with id `instance` sets.
    fn group_settings(&self, instance: u32, node: usize) -> BTreeMap<String, i64>;
    /// The shape the instances of `doc` entered with `bindings` share.
    fn shape_of(
        &self,
        doc: &GraphDocument,
        zones: &ZoneAnalysis,
        bindings: &TypeBindings,
    ) -> Rc<Shape>;
}

impl<'g> GroupSettings for TextureSources<'g> {
    fn shape_of(
        &self,
        doc: &GraphDocument,
        zones: &ZoneAnalysis,
        bindings: &TypeBindings,
    ) -> Rc<Shape> {
        self.shape(doc, zones, bindings)
    }

    fn group_settings(&self, instance: u32, node: usize) -> BTreeMap<String, i64> {
        let parent = self.get(instance);
        match parent.doc.nodes().get(node) {
            Some(node) => self.constants_of(&parent, node),
            None => BTreeMap::new(),
        }
    }
}

/// A document as computed for one group node (the root for the empty path).
pub struct Instance<'g> {
    /// Its index in the `TextureSources` that made it, so caches can key on it.
    pub id: u32,
    pub path: Vec<String>,
    /// `path`, shared by what records the instance it read.
    pub shared_path: Rc<[String]>,
    pub doc: &'g GraphDocument,
    pub bindings: TypeBindings,
    pub zones: Rc<ZoneAnalysis>,
    /// Enum values known while compiling, by group-input handle.
    pub constants: BTreeMap<String, i64>,
    /// The instance computing the group node this one is computed for, and
    /// that node's index in its document.
    pub parent: Option<(u32, u32)>,
    graph: CodegenGraph<'g>,
    /// What made it, to resolve what its group nodes' settings come to.
    sources: Weak<dyn GroupSettings + 'g>,
    info: Rc<DocInfo>,
    /// Made at first use: an instance only asked whether its document is as it was has no need
    /// of its links and types. What it is made of is the document and the bindings, as
    /// `TextureSources::shape` keeps it.
    shape: std::cell::OnceCell<Rc<Shape>>,
    /// The instances of its group nodes, by node index, once looked up.
    children: RefCell<FxHashMap<u32, Option<u32>>>,
    /// What its group nodes' settings come to here, by node index, once resolved.
    resolved: RefCell<FxHashMap<usize, Rc<BTreeMap<String, i64>>>>,
    /// The group nodes, by index, whose settings are being resolved.
    resolving: RefCell<FxHashSet<usize>>,
    /// The descriptors of its group nodes, by node index, once built.
    groups: RefCell<FxHashMap<usize, Arc<NodeDescriptor>>>,
}

impl<'g> Instance<'g> {
    fn shape(&self) -> &Shape {
        self.shape.get_or_init(|| {
            self.sources
                .upgrade()
                .expect("the sources outlive the instances they made")
                .shape_of(self.doc, &self.zones, &self.bindings)
        })
    }

    /// The links codegen follows: the document's own unless some are dropped.
    pub fn edges(&self) -> Vec<&'g GraphEdge> {
        self.shape()
            .edges
            .iter()
            .map(|&i| &self.doc.edges()[i as usize])
            .collect()
    }

    /// The node indices of the source and target of a link this instance follows, `None` for
    /// an end that is no node of the document, or for a link it doesn't follow.
    pub fn ends_of(&self, edge: &GraphEdge) -> (Option<usize>, Option<usize>) {
        let at = self
            .doc
            .edge_index_of(edge)
            .and_then(|at| self.shape().ends.get(at));
        let node = |i: u32| (i != u32::MAX).then_some(i as usize);
        at.map_or((None, None), |&(s, t)| (node(s), node(t)))
    }

    /// The node indices of the source and target of the link at `place` of the document, by
    /// `ends_of`'s rules.
    pub fn ends_at(&self, place: usize) -> (Option<usize>, Option<usize>) {
        let node = |i: u32| (i != u32::MAX).then_some(i as usize);
        self.shape()
            .ends
            .get(place)
            .map_or((None, None), |&(s, t)| (node(s), node(t)))
    }

    /// The links into a node, in document order.
    pub fn edges_into(&self, node: &str) -> impl Iterator<Item = &'g GraphEdge> + '_ {
        self.edges_into_at(self.doc.node_index(node).unwrap_or(usize::MAX))
    }

    /// The links into the node at `index` of the document, in document order.
    pub fn edges_into_at(&self, index: usize) -> impl Iterator<Item = &'g GraphEdge> + '_ {
        let shape = self.shape();
        let edges = self.doc.edges();
        shape
            .by_target
            .get(index)
            .into_iter()
            .flatten()
            .map(move |&i| &edges[shape.edges[i as usize] as usize])
    }

    /// The types of a node of the document, as this instance binds them.
    pub fn types(&self, node: &GraphNode) -> Rc<ResolvedNodeTypes> {
        let Some(index) = self.doc.index_of(node) else {
            return self
                .graph
                .resolver
                .resolve(self.graph.project, node, &self.bindings);
        };
        let shape = self.shape();
        if let Some(Some(known)) = shape.types.borrow().get(index) {
            return known.clone();
        }
        let types = self
            .graph
            .resolver
            .resolve(self.graph.project, node, &shape.bindings);
        let mut cache = shape.types.borrow_mut();
        if cache.len() <= index {
            cache.resize(self.doc.nodes().len().max(index + 1), None);
        }
        cache[index] = Some(types.clone());
        types
    }

    /// Identifies what instances of the same document entered with the same
    /// bindings share; equal for such instances of one `TextureSources`.
    pub fn shape_key(&self) -> usize {
        std::ptr::from_ref(self.shape()) as usize
    }

    /// The position of a node's output among its resolved outputs.
    pub fn output_index(&self, node: usize, handle: &str) -> Option<usize> {
        if let Some(Some(types)) = self.shape().types.borrow().get(node) {
            return types.resolved_outputs.iter().position(|o| o.id == handle);
        }
        let types = self.types(self.doc.nodes().get(node)?);
        types.resolved_outputs.iter().position(|o| o.id == handle)
    }

    /// The type of a node's output, a texture's included; a float for a node it doesn't have.
    pub fn output_type(&self, node: &str, handle: &str) -> WgslType {
        self.doc
            .node(node)
            .map_or(WgslType::F32, |n| self.types(n).output_handle_type(handle))
    }

    /// The links into the node at `index`, with their sources' node indices.
    pub fn feeds_at(
        &self,
        index: usize,
    ) -> impl Iterator<Item = (&'g GraphEdge, Option<usize>)> + '_ {
        let shape = self.shape();
        let edges = self.doc.edges();
        shape
            .by_target
            .get(index)
            .into_iter()
            .flatten()
            .map(move |&i| {
                let source = shape.edge_sources[i as usize];
                (
                    &edges[shape.edges[i as usize] as usize],
                    (source != u32::MAX).then_some(source as usize),
                )
            })
    }

    /// The enum and compiled values this group node has in this instance, as
    /// `TextureSources::constants_of` resolves them.
    fn group_constants_of(&self, node: &GraphNode) -> BTreeMap<String, i64> {
        let resolved = (self.id != u32::MAX)
            .then(|| self.sources.upgrade())
            .flatten()
            .zip(self.doc.index_of(node))
            .map(|(sources, index)| sources.group_settings(self.id, index));
        resolved.unwrap_or_else(|| self.static_constants_of(node))
    }

    /// The values this group node sets, from its own settings and what this instance's
    /// values give it: before any of them is resolved for what varies per pixel.
    fn static_constants_of(&self, node: &GraphNode) -> BTreeMap<String, i64> {
        let bindings = self.types(node).bindings.clone().unwrap_or_default();
        let edges = self.edges();
        let enums = EnumDocument {
            nodes: self.doc.nodes(),
            edges: EdgeList::Refs(&edges),
            inputs: &self.doc.inputs,
            input_type: None,
        };
        group_constants(&enums, node, self.graph.project, &bindings, &self.constants)
    }

    /// The digest of what deciding whether this instance hoists looks at (`reads::scan_digest`),
    /// made by `make` once for every instance of the document in the plan. Its key is the
    /// document: the digest reads the document's nodes and links, the zones and the descriptors of
    /// the nodes that call no group, which are all what `DocInfo` holds for it, and nothing an
    /// instance's bindings, constants or place decide.
    pub fn scan_digest(&self, make: impl FnOnce() -> u64) -> u64 {
        if let Some(known) = self.info.scan.get() {
            return known;
        }
        let digest = make();
        self.info.scan.set(Some(digest));
        digest
    }

    /// The descriptor of a node of the document. A group's depends on this
    /// instance's values, so it is kept here and not with the document's nodes.
    pub fn descriptor(&self, node: &GraphNode) -> Arc<NodeDescriptor> {
        let project = self.graph.project;
        let Some(index) = self.doc.index_of(node) else {
            return resolve_descriptor(node, project);
        };
        if node.is(NODE_GROUP)
            && node
                .definition_ref()
                .is_some_and(|r| project.document(r).is_some())
        {
            if let Some(known) = self.groups.borrow().get(&index) {
                return known.clone();
            }
            let descriptor = group_descriptor(node, project, &self.group_constants_of(node));
            self.groups.borrow_mut().insert(index, descriptor.clone());
            return descriptor;
        }
        if let Some(Some(known)) = self.info.descriptors.borrow().get(index) {
            return known.clone();
        }
        let descriptor = resolve_descriptor(node, project);
        let mut cache = self.info.descriptors.borrow_mut();
        if cache.len() <= index {
            cache.resize(self.doc.nodes().len().max(index + 1), None);
        }
        cache[index] = Some(descriptor.clone());
        descriptor
    }
}

/// Values kept per output of a node of an instance: by `Instance::id`, node
/// index, then handle, so a lookup hashes nothing.
pub struct OutputTable<T> {
    /// By instance, then node, then the node's handles.
    slots: Vec<Vec<Handles<T>>>,
}

type Handles<T> = Vec<(Box<str>, T)>;

impl<T> Default for OutputTable<T> {
    fn default() -> Self {
        Self { slots: Vec::new() }
    }
}

impl<T> OutputTable<T> {
    pub fn get(&self, instance: u32, node: usize, handle: &str) -> Option<&T> {
        self.slots
            .get(instance as usize)?
            .get(node)?
            .iter()
            .find(|(h, _)| &**h == handle)
            .map(|(_, v)| v)
    }

    pub fn contains(&self, instance: u32, node: usize, handle: &str) -> bool {
        self.get(instance, node, handle).is_some()
    }

    pub fn insert(&mut self, instance: u32, node: usize, handle: &str, value: T) {
        let instance = instance as usize;
        if self.slots.len() <= instance {
            self.slots.resize_with(instance + 1, Vec::new);
        }
        let nodes = &mut self.slots[instance];
        if nodes.len() <= node {
            nodes.resize_with(node + 1, Vec::new);
        }
        let handles = &mut nodes[node];
        match handles.iter_mut().find(|(h, _)| &**h == handle) {
            Some((_, slot)) => *slot = value,
            None => handles.push((handle.into(), value)),
        }
    }
}

/// Resolves Texture sockets to the images they read, per group instance:
/// a group's Texture input reads what the group node it's computed for is
/// given, so a group used twice may read two images. Memoised: build one
/// per graph state.
pub struct TextureSources<'g> {
    /// Itself, for the instances it makes.
    me: Weak<TextureSources<'g>>,
    graph: CodegenGraph<'g>,
    zone_options: Rc<ZoneOptions>,
    instances: RefCell<FxHashMap<Vec<String>, Option<u32>>>,
    /// Every instance made, by id.
    arena: RefCell<Vec<Rc<Instance<'g>>>>,
    /// By document address: they depend on the document alone, not on the instance.
    docs: RefCell<FxHashMap<usize, Rc<DocInfo>>>,
    shapes: RefCell<FxHashMap<(usize, TypeBindings), Rc<Shape>>>,
    /// What Texture inputs and outputs read, by instance, node and handle.
    resolved_inputs: RefCell<OutputTable<Rc<TextureResolution>>>,
    resolved_outputs: RefCell<OutputTable<Rc<TextureResolution>>>,
    known: RefCell<FxHashMap<String, TextureSource>>,
    /// The buffers sockets have read, by id.
    seen_buffers: RefCell<FxHashMap<String, BufferSource>>,
    visiting: RefCell<FxHashSet<String>>,
    /// Kept zones' items, by `kept_key`.
    kept: RefCell<FxHashMap<String, Option<Rc<SimulationState>>>>,
    /// Kept zones being built, by `kept_key`: a nested build doesn't cache.
    building: RefCell<FxHashSet<String>>,
    /// Sizes of kept items, by `item_key`, once computed.
    item_sizes: RefCell<FxHashMap<String, (TextureSize, Option<TextureSource>)>>,
    /// Kept items whose sizes are being computed, by `item_key`.
    resolving: RefCell<FxHashSet<String>>,
    zone_state: RefCell<OutputTable<bool>>,
    /// Where the sizes of Render Textures' textures read their frame values.
    sizing: RefCell<Option<std::rc::Weak<dyn FrameSizing + 'g>>>,
}

impl<'g> TextureSources<'g> {
    pub fn new(graph: CodegenGraph<'g>) -> Rc<Self> {
        Rc::new_cyclic(|me| Self::with_me(me.clone(), graph))
    }

    fn with_me(me: Weak<Self>, graph: CodegenGraph<'g>) -> Self {
        Self {
            me,
            graph,
            zone_options: zone_options(graph.project),
            instances: RefCell::default(),
            arena: RefCell::default(),
            docs: RefCell::default(),
            shapes: RefCell::default(),
            resolved_inputs: RefCell::default(),
            resolved_outputs: RefCell::default(),
            known: RefCell::default(),
            seen_buffers: RefCell::default(),
            visiting: RefCell::default(),
            kept: RefCell::default(),
            building: RefCell::default(),
            item_sizes: RefCell::default(),
            resolving: RefCell::default(),
            zone_state: RefCell::default(),
            sizing: RefCell::default(),
        }
    }

    pub fn set_sizing(&self, sizing: std::rc::Weak<dyn FrameSizing + 'g>) {
        *self.sizing.borrow_mut() = Some(sizing);
    }

    fn sizing(&self) -> Option<Rc<dyn FrameSizing + 'g>> {
        self.sizing
            .borrow()
            .as_ref()
            .and_then(std::rc::Weak::upgrade)
    }

    /// The size the size inputs `handles` of a node give, in `mode`: the
    /// stored numbers, or the frame values linked to them once a frame
    /// compiler is sizing.
    fn size_of(
        &self,
        path: &[String],
        node: &GraphNode,
        handles: &SizeHandles,
        mode: ItemSizeMode,
        like: Option<&TextureSource>,
    ) -> TextureSize {
        let base = like.map_or(SizeBase::Canvas, |l| SizeBase::Resource(l.id()));
        let stored = stored_size(&node.data, handles, mode, base);
        let Some(sizing) = self.sizing() else {
            return stored;
        };
        let arg = |input: &str, component: usize, fallback: FrameArg| {
            sizing
                .input_arg(path, &node.id, input, component)
                .unwrap_or(fallback)
        };
        match stored {
            TextureSize::Pixels { width, height } => TextureSize::Pixels {
                width: arg(&handles.pixels, 0, width),
                height: arg(&handles.pixels, 1, height),
            },
            TextureSize::Scale { scale, of } => TextureSize::Scale {
                scale: arg(&handles.scale, 0, scale),
                of,
            },
        }
    }

    /// The document computed at `path`, as group nodes there bind and set it.
    pub fn instance(&self, path: &[String]) -> Option<Rc<Instance<'g>>> {
        let found = self.instances.borrow().get(path).copied();
        if let Some(found) = found {
            return found.map(|id| self.get(id));
        }
        // Validation refuses a project over the cap; this stops an edit that skipped it from
        // expanding without bound. The caller then sees no instance, as for a missing definition.
        let full = self.arena.borrow().len() as u64 >= MAX_GROUP_INSTANCES;
        let instance = if full {
            None
        } else {
            self.create_instance(path)
        };
        let id = instance.map(|instance| {
            let mut arena = self.arena.borrow_mut();
            let id = arena.len() as u32;
            arena.push(Rc::new(Instance { id, ..instance }));
            id
        });
        self.instances.borrow_mut().insert(path.to_vec(), id);
        id.map(|id| self.get(id))
    }

    /// The project the instances are of.
    pub fn project(&self) -> &'g crate::graph::GraphProject {
        self.graph.project
    }

    /// Every instance made, by id.
    pub fn instances(&self) -> Vec<Rc<Instance<'g>>> {
        self.arena.borrow().clone()
    }

    /// The instance with this id, which this made.
    pub fn get(&self, id: u32) -> Rc<Instance<'g>> {
        self.arena.borrow()[id as usize].clone()
    }

    /// The instance of a group node of `instance`'s document.
    pub fn child(&self, instance: &Instance<'g>, node: &str) -> Option<Rc<Instance<'g>>> {
        let index = instance.doc.node_index(node)? as u32;
        let known = instance.children.borrow().get(&index).copied();
        let id = match known {
            Some(id) => id,
            None => {
                let path: Vec<String> = instance
                    .path
                    .iter()
                    .cloned()
                    .chain([node.to_owned()])
                    .collect();
                let id = self.instance(&path).map(|i| i.id);
                instance.children.borrow_mut().insert(index, id);
                id
            }
        };
        id.map(|id| self.get(id))
    }

    /// The instance computing the group node `instance` is computed for.
    pub fn parent(&self, instance: &Instance<'g>) -> Option<Rc<Instance<'g>>> {
        instance.parent.map(|(id, _)| self.get(id))
    }

    fn create_instance(&self, path: &[String]) -> Option<Instance<'g>> {
        let project = self.graph.project;
        let Some((last, parent_path)) = path.split_last() else {
            return Some(self.document_instance(
                path,
                None,
                project.root(),
                ROOT_ID,
                TypeBindings::new(),
                BTreeMap::new(),
            ));
        };
        let parent = self.instance(parent_path)?;
        let node = parent.doc.node(last)?;
        let definition = node.definition_ref()?;
        let doc = project.document(definition)?;
        let index = parent.doc.index_of(node)? as u32;
        let bindings = parent.types(node).bindings.clone().unwrap_or_default();
        let constants = self.constants_of(&parent, node);
        Some(self.document_instance(
            path,
            Some((parent.id, index)),
            doc,
            definition,
            bindings,
            constants,
        ))
    }

    /// The zones of a document, as the instances of it have them.
    pub fn zone_analysis(&self, doc: &GraphDocument) -> Rc<ZoneAnalysis> {
        self.doc_info(doc, None).zones.clone()
    }

    /// A document's analysis: `definition` is the key of the definition it is, when it is known.
    fn doc_info(&self, doc: &GraphDocument, definition: Option<&str>) -> Rc<DocInfo> {
        let key = std::ptr::from_ref(doc) as usize;
        if let Some(known) = self.docs.borrow().get(&key) {
            return known.clone();
        }
        let zones = match definition {
            Some(definition) => cached_zone_analysis_of(
                self.graph.resolver,
                self.graph.project,
                doc,
                definition,
                &self.zone_options,
            ),
            None => cached_zone_analysis(
                self.graph.resolver,
                self.graph.project,
                doc,
                &self.zone_options,
            ),
        };
        let info = Rc::new(DocInfo {
            zones,
            descriptors: RefCell::default(),
            scan: std::cell::Cell::default(),
        });
        self.docs.borrow_mut().insert(key, info.clone());
        info
    }

    fn shape(
        &self,
        doc: &GraphDocument,
        zones: &ZoneAnalysis,
        bindings: &TypeBindings,
    ) -> Rc<Shape> {
        let key = (std::ptr::from_ref(doc) as usize, bindings.clone());
        if let Some(known) = self.shapes.borrow().get(&key) {
            return known.clone();
        }
        let project = self.graph.project;
        let types: RefCell<Vec<Option<Rc<ResolvedNodeTypes>>>> =
            RefCell::new(vec![None; doc.nodes().len()]);
        let unavailable = unavailable_edges(doc.edges(), |id| {
            let index = doc.node_index(id)?;
            if let Some(known) = &types.borrow()[index] {
                return Some(known.clone());
            }
            let resolved = self
                .graph
                .resolver
                .resolve(project, &doc.nodes()[index], bindings);
            types.borrow_mut()[index] = Some(resolved.clone());
            Some(resolved)
        });
        let mut kept: Vec<usize> = Vec::new();
        let mut edge_sources: Vec<u32> = Vec::new();
        let mut ends = vec![(u32::MAX, u32::MAX); doc.edges().len()];
        let mut by_target: Vec<Vec<u32>> = vec![Vec::new(); doc.nodes().len()];
        for (i, e) in doc.edges().iter().enumerate() {
            if zones.invalid_edges.contains(&e.id) || unavailable.contains(&e.id) {
                continue;
            }
            let target = doc.node_index(&e.target);
            if let Some(target) = target {
                by_target[target].push(kept.len() as u32);
            }
            let source = doc.node_index(&e.source).map_or(u32::MAX, |s| s as u32);
            ends[i] = (source, target.map_or(u32::MAX, |t| t as u32));
            edge_sources.push(source);
            kept.push(i);
        }
        let shape = Rc::new(Shape {
            bindings: bindings.clone(),
            edges: kept.iter().map(|&i| i as u32).collect(),
            by_target,
            edge_sources,
            ends,
            types,
        });
        self.shapes.borrow_mut().insert(key, shape.clone());
        shape
    }

    fn document_instance(
        &self,
        path: &[String],
        parent: Option<(u32, u32)>,
        doc: &'g GraphDocument,
        definition: &str,
        bindings: TypeBindings,
        constants: BTreeMap<String, i64>,
    ) -> Instance<'g> {
        let info = self.doc_info(doc, Some(definition));
        Instance {
            id: u32::MAX,
            path: path.to_vec(),
            shared_path: path.into(),
            doc,
            bindings,
            zones: info.zones.clone(),
            constants,
            parent,
            graph: self.graph,
            sources: self.me.clone(),
            info,
            shape: std::cell::OnceCell::new(),
            children: RefCell::default(),
            resolved: RefCell::default(),
            resolving: RefCell::default(),
            groups: RefCell::default(),
        }
    }

    /// The zones of a document, analysed once: they depend on the document alone.
    pub fn zones_of(&self, doc: &GraphDocument) -> Rc<ZoneAnalysis> {
        self.doc_info(doc, None).zones.clone()
    }

    /// Runs `f` with the enum tracing of an instance's document.
    pub fn with_enums<R>(
        &self,
        instance: &Instance<'g>,
        f: impl FnOnce(&EnumDocument<'_>) -> R,
    ) -> R {
        let input_type = |node: &str, input: &str| {
            let node = instance.doc.node(node)?;
            let ty = instance.types(node).input_type(input)?;
            (!ty.is_resource()).then_some(ty)
        };
        f(&EnumDocument {
            nodes: instance.doc.nodes(),
            edges: EdgeList::Refs(&instance.edges()),
            inputs: &instance.doc.inputs,
            input_type: Some(&input_type),
        })
    }

    /// The values the group node `node` of `parent` sets while compiling: its settings and the
    /// values `parent` has give them, then what varies per pixel in `parent` changes them.
    /// An enum on a variant that falls back (`EnumVariant::falls_back_to`) takes the fallback
    /// when an input that variant wants per frame is linked to a value that varies per pixel;
    /// and an input of the definition that makes something nested in it fall back, linked to
    /// one, is noted in the constants (`varying_key`), so that what is keyed by them tells
    /// such an instance from one given a value for the whole frame. Everything that decides
    /// what an instance computes goes through this.
    pub fn constants_of(
        &self,
        parent: &Rc<Instance<'g>>,
        node: &GraphNode,
    ) -> BTreeMap<String, i64> {
        let Some(index) = parent.doc.index_of(node) else {
            return parent.static_constants_of(node);
        };
        if let Some(known) = parent.resolved.borrow().get(&index) {
            return (**known).clone();
        }
        let base = parent.static_constants_of(node);
        // Resolving asks what varies per pixel upstream, never about this node itself: asked
        // again while resolving, it has no fallbacks yet.
        if !parent.resolving.borrow_mut().insert(index) {
            return base;
        }
        let resolved = Rc::new(self.resolve_fallbacks(parent, node, index, base));
        parent.resolving.borrow_mut().remove(&index);
        parent.resolved.borrow_mut().insert(index, resolved.clone());
        (*resolved).clone()
    }

    fn resolve_fallbacks(
        &self,
        parent: &Rc<Instance<'g>>,
        node: &GraphNode,
        index: usize,
        mut constants: BTreeMap<String, i64>,
    ) -> BTreeMap<String, i64> {
        let project = self.graph.project;
        let Some(reference) = node.definition_ref() else {
            return constants;
        };
        let Some(definition) = project.document(reference) else {
            return constants;
        };
        if !can_fall_back(definition, project) {
            return constants;
        }
        let analysis: OnceCell<Option<FrameValueAnalysis<'g>>> = OnceCell::new();
        let varies = |handle: &str| {
            let feeds: Vec<_> = parent
                .feeds_at(index)
                .filter(|(e, _)| e.target_handle == handle)
                .collect();
            if feeds.is_empty() {
                return false;
            }
            let analysis = analysis.get_or_init(|| {
                self.me
                    .upgrade()
                    .map(|sources| FrameValueAnalysis::new(self.graph, sources))
            });
            analysis.as_ref().is_some_and(|analysis| {
                feeds.iter().any(|(edge, source)| {
                    matches!(
                        analysis.output_at(parent, *source, &edge.source_handle),
                        FrameResult::PerPixel(_)
                    )
                })
            })
        };
        let wanted = |constants: &BTreeMap<String, i64>| {
            frame_inputs(reference, definition, constants, project, false)
        };
        for handle in &definition.inputs {
            let Some(variants) = &handle.variants else {
                continue;
            };
            let fallback = constants
                .get(&handle.id)
                .and_then(|value| fallback_of(variants, *value));
            let Some(fallback) = fallback else {
                continue;
            };
            let mut switched = constants.clone();
            switched.insert(handle.id.clone(), fallback);
            let (before, after) = (wanted(&constants), wanted(&switched));
            if before.difference(&after).any(|h| varies(h)) {
                constants = switched;
            }
        }
        let wanted = wanted(&constants);
        let required = frame_inputs(reference, definition, &constants, project, true);
        for handle in wanted.difference(&required) {
            if varies(handle) {
                constants.insert(varying_key(handle), 1);
            }
        }
        constants
    }

    /// The link codegen follows into a node's input at `path`, if any.
    pub fn feed(&self, path: &[String], node: &str, input: &str) -> Option<&'g GraphEdge> {
        self.instance(path)?
            .edges_into(node)
            .find(|e| e.target_handle == input)
    }

    /// What a node's Texture input reads, at `path`.
    pub fn input(&self, path: &[String], node: &str, input: &str) -> TextureResolution {
        (*self.input_rc(path, node, input)).clone()
    }

    /// `input`, shared rather than copied.
    pub fn input_rc(&self, path: &[String], node: &str, input: &str) -> Rc<TextureResolution> {
        let Some(instance) = self.instance(path) else {
            return Rc::new(EMPTY);
        };
        let Some(index) = instance.doc.node_index(node) else {
            return Rc::new(EMPTY);
        };
        if self
            .resolved_inputs
            .borrow()
            .get(instance.id, index, input)
            .is_none()
        {
            self.resolve_chain(Link::input(path, node, input));
        }
        self.input_memo(path, node, input)
    }

    /// `input_rc` without resolving the links it reads first.
    fn input_memo(&self, path: &[String], node: &str, input: &str) -> Rc<TextureResolution> {
        let Some(instance) = self.instance(path) else {
            return Rc::new(EMPTY);
        };
        let Some(index) = instance.doc.node_index(node) else {
            return Rc::new(EMPTY);
        };
        let visit = || input_key(path, node, input);
        self.memo(
            &self.resolved_inputs,
            &instance,
            index,
            input,
            visit,
            || {
                let Some(edge) = self.feed(path, node, input) else {
                    return EMPTY;
                };
                let source_type = instance.output_type(&edge.source, &edge.source_handle);
                if source_type.is_texture() {
                    return through(edge, self.output(path, &edge.source, &edge.source_handle));
                }
                // A value is rendered once per frame: it can't change per iteration of a loop.
                if self.reads_zone_state(path, &edge.source, &edge.source_handle) {
                    return invalid(ZONE_STATE_REASON, edge.id.clone());
                }
                let target = SocketRef {
                    path: path.to_vec(),
                    node: edge.source.clone(),
                    handle: edge.source_handle.clone(),
                };
                TextureResolution::Source(TextureSource::Render {
                    id: render_texture_id(&target),
                    target,
                    size: CANVAS_SIZE,
                    format: IMPLICIT_RENDER_FORMAT,
                    mips: false,
                    draw: None,
                })
            },
        )
    }

    /// What a node's Texture output gives, at `path`.
    pub fn output(&self, path: &[String], node: &str, handle: &str) -> TextureResolution {
        (*self.output_rc(path, node, handle)).clone()
    }

    /// `output`, shared rather than copied.
    pub fn output_rc(&self, path: &[String], node: &str, handle: &str) -> Rc<TextureResolution> {
        let Some(instance) = self.instance(path) else {
            return Rc::new(EMPTY);
        };
        let Some(index) = instance.doc.node_index(node) else {
            return Rc::new(EMPTY);
        };
        if self
            .resolved_outputs
            .borrow()
            .get(instance.id, index, handle)
            .is_none()
        {
            self.resolve_chain(Link::output(path, node, handle));
        }
        self.output_memo(path, node, handle)
    }

    /// `output_rc` without resolving the links it reads first.
    fn output_memo(&self, path: &[String], node: &str, handle: &str) -> Rc<TextureResolution> {
        let Some(instance) = self.instance(path) else {
            return Rc::new(EMPTY);
        };
        let Some(index) = instance.doc.node_index(node) else {
            return Rc::new(EMPTY);
        };
        let visit = || output_key(path, node, handle);
        self.memo(
            &self.resolved_outputs,
            &instance,
            index,
            handle,
            visit,
            || self.compute_output(path, node, handle),
        )
    }

    /// The buffer the socket `input` of `node` reads, followed up through
    /// reroutes, groups and switches; `None` when nothing gives it one.
    pub fn buffer_input(&self, path: &[String], node: &str, input: &str) -> Option<BufferSource> {
        let mut path = path.to_vec();
        let mut node = node.to_owned();
        let mut input = input.to_owned();
        loop {
            let instance = self.instance(&path)?;
            let edge = self.feed(&path, &node, &input)?;
            let source = instance.doc.node(&edge.source)?;
            let handle = &edge.source_handle;
            if let Some(made) = self.buffer_made_by(&path, source, handle) {
                self.seen_buffers
                    .borrow_mut()
                    .insert(made.id().to_owned(), made.clone());
                return Some(made);
            }
            (node, input) = match source.node_type.as_str() {
                REROUTE => (source.id.clone(), "in".to_owned()),
                GROUP_INPUT => {
                    let caller = path.pop()?;
                    (caller, handle.clone())
                }
                NODE_GROUP => {
                    let output = self.group_output_id(source, handle)?;
                    path.push(source.id.clone());
                    (output, handle.clone())
                }
                MATCH => {
                    let case = self.with_enums(&instance, |e| {
                        e.matched_case(&source.id, &instance.constants)
                    })?;
                    (source.id.clone(), case)
                }
                INDEX_SWITCH => {
                    let index = self.known_index(&instance, source)?;
                    let last = i64::from(index_switch_cases(&source.data)) - 1;
                    (source.id.clone(), case_handle(index.clamp(0, last)))
                }
                _ => return None,
            };
        }
    }

    /// The Body Tracking the socket `input` of `node` reads, followed up through reroutes,
    /// groups and switches; `None` when nothing gives it one.
    pub fn tracker_input(&self, path: &[String], node: &str, input: &str) -> Option<TrackerRef> {
        let mut path = path.to_vec();
        let mut node = node.to_owned();
        let mut input = input.to_owned();
        loop {
            let instance = self.instance(&path)?;
            let edge = self.feed(&path, &node, &input)?;
            let source = instance.doc.node(&edge.source)?;
            let handle = &edge.source_handle;
            if source.is(BODY_TRACKING) && handle == TRACKING {
                return Some(TrackerRef {
                    path,
                    node: source.id.clone(),
                });
            }
            (node, input) = match source.node_type.as_str() {
                REROUTE => (source.id.clone(), "in".to_owned()),
                GROUP_INPUT => {
                    let caller = path.pop()?;
                    (caller, handle.clone())
                }
                NODE_GROUP => {
                    let output = self.group_output_id(source, handle)?;
                    path.push(source.id.clone());
                    (output, handle.clone())
                }
                MATCH => {
                    let case = self.with_enums(&instance, |e| {
                        e.matched_case(&source.id, &instance.constants)
                    })?;
                    (source.id.clone(), case)
                }
                INDEX_SWITCH => {
                    let index = self.known_index(&instance, source)?;
                    let last = i64::from(index_switch_cases(&source.data)) - 1;
                    (source.id.clone(), case_handle(index.clamp(0, last)))
                }
                _ => return None,
            };
        }
    }

    /// What the Body Tracking `at` tracks, or why it can't: its picture has to be a Webcam's, a
    /// Video's or an Image's, straight or through groups and reroutes.
    pub fn tracker(&self, at: &TrackerRef) -> Result<TrackerDecl, String> {
        let instance = self
            .instance(&at.path)
            .ok_or_else(|| "The Body Tracking isn't in the project.".to_owned())?;
        let node = instance
            .doc
            .node(&at.node)
            .filter(|n| n.is(BODY_TRACKING))
            .ok_or_else(|| "The Body Tracking isn't in the project.".to_owned())?;
        if self.feed(&at.path, &at.node, TRACKING_TEXTURE).is_none() {
            return Err(PICTURE_REQUIRED.to_owned());
        }
        let resolution = self.input(&at.path, &at.node, TRACKING_TEXTURE);
        // What the key names the picture by: a video's media texture, which holds its node and
        // playback, so two Video nodes of one file are two pictures; else the asset or camera.
        let (source, kind, picture, video) = match resolution {
            TextureResolution::Invalid { reason, .. } => return Err(reason),
            TextureResolution::Source(TextureSource::Media {
                id,
                asset,
                video,
                time,
            }) => {
                if frame_ir::live::camera_of(&asset).is_some() {
                    (asset.clone(), TrackerSourceKind::Camera, asset, None)
                } else if let Some(playback) = video {
                    let video = TrackerVideo { playback, time };
                    (asset, TrackerSourceKind::Video, id, Some(video))
                } else {
                    (asset.clone(), TrackerSourceKind::Image, asset, None)
                }
            }
            TextureResolution::Source(TextureSource::Empty) => {
                return Err(PICTURE_REQUIRED.to_owned());
            }
            TextureResolution::Source(_) => {
                return Err(format!(
                    "{PICTURE_REQUIRED} What is linked is drawn or computed in the project, which a tracker can't read."
                ));
            }
        };
        let data = &node.data;
        let (hands, body, face) = (is_on(data, HANDS), is_on(data, BODY), is_on(data, FACE));
        let people = self.people_of(&instance, node);
        let quality = tracker_quality(data);
        let gpu = on_gpu(data);
        let key = format!(
            "{picture}|{hands}|{body}|{face}|{}|{people}|{gpu}",
            quality.key()
        );
        let descriptor = instance.descriptor(node);
        // Until a plan gives the frame value (`trackers`), the stored number.
        let smoothing = node
            .data
            .values
            .get(SMOOTHING)
            .or_else(|| descriptor.default_value(SMOOTHING))
            .and_then(|v| {
                crate::nodes::cpu::stored_value(Some(v), WgslType::F32)
                    .first()
                    .copied()
            })
            .unwrap_or(DEFAULT_SMOOTHING);
        let smoothing = FrameArg::Literal(smoothing);
        Ok(TrackerDecl {
            id: frame_ir::tracking::tracker_id(&key),
            source,
            kind,
            video,
            hands,
            body,
            face,
            quality,
            people,
            gpu,
            smoothing,
        })
    }

    /// How many people a Body Tracking looks for: the number its `people` input stores, within
    /// the range the node allows.
    fn people_of(&self, instance: &Instance<'g>, node: &GraphNode) -> u32 {
        let descriptor = instance.descriptor(node);
        let stored = node
            .data
            .values
            .get(PEOPLE)
            .or_else(|| descriptor.default_value(PEOPLE));
        let value = crate::nodes::cpu::stored_value(stored, WgslType::I32)
            .first()
            .copied()
            .unwrap_or(1.0);
        (value.max(1.0) as u32).min(MAX_PEOPLE as u32)
    }

    /// The person a reading node follows, as it stores it.
    pub fn people_index(&self, instance: &Instance<'g>, node: &GraphNode) -> u32 {
        let descriptor = instance.descriptor(node);
        let stored = node
            .data
            .values
            .get(PERSON)
            .or_else(|| descriptor.default_value(PERSON));
        let value = crate::nodes::cpu::stored_value(stored, WgslType::I32)
            .first()
            .copied()
            .unwrap_or(0.0);
        (value.max(0.0) as u32).min(MAX_PEOPLE as u32 - 1)
    }

    /// Every tracker the instances made so far have, once each: the first Body Tracking found
    /// gives a tracker's smoothing, as a frame value of the frame compiler when there is one.
    /// A node with no readable picture gives none.
    pub fn trackers(&self) -> Vec<TrackerDecl> {
        let mut found: Vec<TrackerDecl> = Vec::new();
        for instance in self.instances() {
            for node in instance.doc.nodes() {
                if !node.is(BODY_TRACKING) {
                    continue;
                }
                let at = TrackerRef {
                    path: instance.path.clone(),
                    node: node.id.clone(),
                };
                if let Ok(mut tracker) = self.tracker(&at)
                    && found.iter().all(|t| t.id != tracker.id)
                {
                    if let Some(sizing) = self.sizing()
                        && let Some(arg) = sizing.input_value_arg(&at.path, &at.node, SMOOTHING)
                    {
                        tracker.smoothing = arg;
                    }
                    found.push(tracker);
                }
            }
        }
        found
    }

    /// The Body Points nodes whose buffer is `id`, as the instance path and node id of each.
    pub fn tracked_readers(&self, ids: &[&str]) -> Vec<(Vec<String>, String)> {
        let mut found = Vec::new();
        for instance in self.instances() {
            for node in instance.doc.nodes() {
                if !node.is(BODY_POINTS) {
                    continue;
                }
                if let Some(BufferSource::Tracked { id, .. }) =
                    self.buffer_made_by(&instance.path, node, POINTS_BUFFER)
                    && ids.contains(&id.as_str())
                {
                    found.push((instance.path.clone(), node.id.clone()));
                }
            }
        }
        found
    }

    /// Why the node `node` gives no buffer though links reach it, if so.
    pub fn buffer_refusal(&self, path: &[String], node: &str) -> Option<String> {
        let instance = self.instance(path)?;
        let node = instance.doc.node(node)?;
        (node.is(INDEX_SWITCH) && self.known_index(&instance, node).is_none()).then(|| {
            let label = resolve_descriptor(node, self.graph.project).label.clone();
            format!("A {label} picks a buffer only by an index known while compiling.")
        })
    }

    /// A buffer some socket has read, by id.
    pub fn buffer_by_id(&self, id: &str) -> Option<BufferSource> {
        self.seen_buffers.borrow().get(id).cloned()
    }

    /// The buffer `handle` of `node` gives, for a node that makes one.
    fn buffer_made_by(
        &self,
        path: &[String],
        node: &GraphNode,
        handle: &str,
    ) -> Option<BufferSource> {
        if node.is(BODY_POINTS) {
            if handle != POINTS_BUFFER {
                return None;
            }
            let at = self.tracker_input(path, &node.id, TRACKING)?;
            let tracker = self.tracker(&at).ok()?;
            let person = self.people_index(&*self.instance(path)?, node);
            return Some(BufferSource::tracked(
                &tracker.id,
                person,
                points_set(&node.data),
            ));
        }
        let kept = matches!(
            node.node_type.as_str(),
            SIMULATION_INPUT | SIMULATION_OUTPUT | PASS_REPEAT_INPUT | PASS_REPEAT_OUTPUT
        );
        let kernel = node.is(CUSTOM_COMPUTE);
        if !node.is(COMPUTE_OUTPUT) && !kept && !kernel {
            return None;
        }
        let instance = self.instance(path)?;
        let zone = if kernel {
            &node.id
        } else {
            instance.zones.zone_of_boundary.get(&node.id)?
        };
        if kept {
            let looping = node.is(PASS_REPEAT_INPUT) || node.is(PASS_REPEAT_OUTPUT);
            let state = if looping {
                self.loop_state(path, zone)?
            } else {
                self.simulation(path, zone)?
            };
            let item = state.kept_buffers.iter().find(|b| b.item.id == handle)?;
            let reference = &state.reference;
            return Some(match node.node_type.as_str() {
                SIMULATION_INPUT => BufferSource::state(reference, item, StateRead::Previous),
                SIMULATION_OUTPUT => BufferSource::state(reference, item, StateRead::Current),
                PASS_REPEAT_INPUT => BufferSource::kept_loop(reference, item, LoopRead::Current),
                _ => BufferSource::kept_loop(reference, item, LoopRead::Final),
            });
        }
        let state = self.compute_state(path, zone)?;
        let buffer = state.buffers.iter().find(|b| b.item.id == handle)?;
        Some(BufferSource::Compute {
            id: BufferSource::compute_id(&state.reference, handle),
            zone: state.reference.clone(),
            element: buffer.element,
            length: buffer.length.clone(),
        })
    }

    fn compute_output(&self, path: &[String], node_id: &str, handle: &str) -> TextureResolution {
        let Some(instance) = self.instance(path) else {
            return EMPTY;
        };
        let Some(node) = instance.doc.node(node_id) else {
            return EMPTY;
        };
        match node.node_type.as_str() {
            crate::nodes::IMAGE | crate::nodes::VIDEO => self.media(path, node),
            crate::nodes::WEBCAM => self.camera(node),
            ARRAY_TO_TEXTURE => self.array(path, &instance, node),
            SIMULATION_INPUT => self.state(path, &instance, node_id, handle, StateRead::Previous),
            SIMULATION_OUTPUT => self.state(path, &instance, node_id, handle, StateRead::Current),
            PASS_REPEAT_INPUT => {
                self.loop_item(path, &instance, node_id, handle, LoopRead::Current)
            }
            PASS_REPEAT_OUTPUT => self.loop_item(path, &instance, node_id, handle, LoopRead::Final),
            REROUTE => self.input(path, node_id, "in"),
            GROUP_INPUT => match path.split_last() {
                None => EMPTY,
                Some((caller, parent)) => self.input(parent, caller, handle),
            },
            NODE_GROUP => match self.group_output_id(node, handle) {
                None => EMPTY,
                Some(output) => {
                    let inner: Vec<String> =
                        path.iter().cloned().chain([node_id.to_owned()]).collect();
                    self.input(&inner, &output, handle)
                }
            },
            MATCH => {
                match self.with_enums(&instance, |e| e.matched_case(node_id, &instance.constants)) {
                    None => self.unknown_case(node, "an enum known while compiling"),
                    Some(picked) => self.input(path, node_id, &picked),
                }
            }
            RENDER_TEXTURE => self.render_texture(path, &instance, node, handle),
            COMPUTE_OUTPUT => match instance.zones.zone_of_boundary.get(node_id) {
                Some(zone) => self.compute_item(path, zone, handle),
                None => EMPTY,
            },
            CUSTOM_COMPUTE => self.compute_item(path, node_id, handle),
            INDEX_SWITCH => {
                let Some(index) = self.known_index(&instance, node) else {
                    return self.unknown_case(node, "an index known while compiling");
                };
                let last = i64::from(index_switch_cases(&node.data)) - 1;
                self.input(path, node_id, &case_handle(index.clamp(0, last)))
            }
            _ => EMPTY,
        }
    }

    /// An item of the Render Texture node `node`, drawn with the items of its run.
    fn render_texture(
        &self,
        path: &[String],
        instance: &Instance<'g>,
        node: &GraphNode,
        handle: &str,
    ) -> TextureResolution {
        let (items, format) = match self.render_texture_gate(path, node, handle) {
            Ok(gated) => gated,
            Err(resolution) => return *resolution,
        };
        let run = attachment_groups(&items)
            .into_iter()
            .find(|r| r.iter().any(|i| i.item.id == handle))
            .unwrap_or_default();
        let first = items.first().map(|i| i.item.id.as_str());
        let like = self.like_of(path, instance, node, first);
        let mode = if renders_in_pixels(&node.data) {
            ItemSizeMode::Pixels
        } else {
            ItemSizeMode::Scale
        };
        let size = self.size_of(path, node, &node_size_handles(), mode, like.as_ref());
        let target = SocketRef {
            path: path.to_vec(),
            node: node.id.clone(),
            handle: handle.to_owned(),
        };
        TextureResolution::Source(TextureSource::Render {
            id: render_texture_id(&target),
            target,
            size,
            format,
            mips: renders_mips(&node.data),
            draw: Some(RenderDraw {
                path: path.to_vec(),
                node: node.id.clone(),
                run: run
                    .iter()
                    .map(|i| RenderItemDraw {
                        id: render_texture_id(&SocketRef {
                            path: path.to_vec(),
                            node: node.id.clone(),
                            handle: i.item.id.clone(),
                        }),
                        item: i.item.id.clone(),
                        ty: i.ty,
                        format: i.format,
                    })
                    .collect(),
                like: like.map(Rc::new),
            }),
        })
    }

    /// The texture linked to a Texture input, if it gives an image.
    fn linked_texture(
        &self,
        path: &[String],
        instance: &Instance<'g>,
        node: &str,
        input: &str,
    ) -> Option<TextureSource> {
        let edge = self.feed(path, node, input)?;
        let source_type = instance.output_type(&edge.source, &edge.source_handle);
        if !source_type.is_texture() {
            return None;
        }
        match self.output(path, &edge.source, &edge.source_handle) {
            TextureResolution::Source(TextureSource::Empty) | TextureResolution::Invalid { .. } => {
                None
            }
            TextureResolution::Source(source) => Some(source),
        }
    }

    /// What a Render Texture's scale is relative to: its `like` texture, else
    /// the texture linked to its first item, else the canvas.
    fn like_of(
        &self,
        path: &[String],
        instance: &Instance<'g>,
        node: &GraphNode,
        first: Option<&str>,
    ) -> Option<TextureSource> {
        self.linked_texture(path, instance, &node.id, RENDER_LIKE)
            .or_else(|| first.and_then(|f| self.linked_texture(path, instance, &node.id, f)))
    }

    /// The state of the simulation zone `zone` (its input's id) of the document
    /// computed at `path`, its items typed as they are there.
    pub fn simulation(&self, path: &[String], zone: &str) -> Option<Rc<SimulationState>> {
        self.kept_state(path, zone, ZoneKind::Simulation)
    }

    /// The items of the Repeat Passes zone `zone` of the document computed at `path`.
    pub fn loop_state(&self, path: &[String], zone: &str) -> Option<Rc<LoopState>> {
        self.kept_state(path, zone, ZoneKind::Passes)
    }

    fn kept_state(
        &self,
        path: &[String],
        zone: &str,
        kind: ZoneKind,
    ) -> Option<Rc<SimulationState>> {
        let reference = SimulationRef {
            path: path.to_vec(),
            zone: zone.to_owned(),
        };
        let key = kept_key(kind, &reference);
        if let Some(found) = self.kept.borrow().get(&key) {
            return found.clone();
        }
        // An item's size can read this zone's own items: then the zone is
        // built again inside, with the item being sized at the canvas' size.
        // That nested build isn't kept.
        let nested = !self.building.borrow_mut().insert(key.clone());
        let state = self.build_kept(&reference, kind).map(Rc::new);
        if !nested {
            self.building.borrow_mut().remove(&key);
            self.kept.borrow_mut().insert(key, state.clone());
        }
        state
    }

    fn build_kept(&self, reference: &SimulationRef, kind: ZoneKind) -> Option<SimulationState> {
        let instance = self.instance(&reference.path)?;
        let input = instance.doc.node(&reference.zone)?;
        let kernel = kind == ZoneKind::Compute && input.is(CUSTOM_COMPUTE);
        let output = if kernel {
            Some(input)
        } else {
            let analysed = instance.zones.zones.get(&reference.zone)?;
            if analysed.kind != kind {
                return None;
            }
            instance.doc.node(&analysed.output_id)
        };
        // A passes zone's items are sized by the output, so by its iteration.
        let size_node = size_node_of(kind, input, output.unwrap_or(input));
        // A compute zone's items are its output's inputs; the others' are the input's outputs.
        let resolution = instance.types(if kind == ZoneKind::Compute {
            output.unwrap_or(input)
        } else {
            input
        });
        let items = if kernel {
            compute_items(&input.data)
        } else {
            zone_items(output)
        };
        let (buffer_items, items): (Vec<_>, Vec<_>) =
            items.into_iter().partition(|i| i.buffer.is_some());
        let (kept_items, items): (Vec<_>, Vec<_>) = items
            .into_iter()
            .partition(|i| kept_buffer_element(i).is_some());
        let kept_buffers = kept_items
            .into_iter()
            .filter_map(|item| {
                let element = kept_buffer_element(&item)?;
                let length = self.buffer_length(reference, size_node, &item.id);
                let buffer = match kind {
                    ZoneKind::Passes => loop_texture_id(reference, &item.id),
                    _ => state_texture_id(reference, &item.id),
                };
                Some(KeptBuffer {
                    item,
                    element,
                    length,
                    buffer,
                })
            })
            .collect();
        let buffers = buffer_items
            .into_iter()
            .filter_map(|item| {
                let element = item_buffer_element(&item)?;
                let length = self.buffer_length(reference, size_node, &item.id);
                Some(BufferItem {
                    mode: item.buffer?,
                    item,
                    element,
                    length,
                })
            })
            .collect();
        let items = items
            .into_iter()
            .map(|item| {
                let ty = if kernel {
                    item.ty.fixed()
                } else if kind == ZoneKind::Compute {
                    resolution.input_type(&item.id)
                } else {
                    resolution
                        .resolved_outputs
                        .iter()
                        .find(|o| o.id == item.id)
                        .map(|o| o.ty)
                }
                .unwrap_or(WgslType::F32);
                let (size, like) = self.item_sizing(reference, kind, &instance, size_node, &item);
                StateItem {
                    format: match item.format.as_deref() {
                        Some(id) => TextureFormat::from_id(id).unwrap_or_else(|| {
                            log::warn!("state item {} has unknown texture format {id:?}", item.id);
                            state_format(ty)
                        }),
                        None => state_format(ty),
                    },
                    texture: match kind {
                        ZoneKind::Passes => loop_texture_id(reference, &item.id),
                        ZoneKind::Compute => compute_texture_id(reference, &item.id),
                        _ => state_texture_id(reference, &item.id),
                    },
                    item,
                    ty,
                    size,
                    like: like.map(Rc::new),
                }
            })
            .collect();
        Some(SimulationState {
            reference: reference.clone(),
            id: reference.id(),
            items,
            buffers,
            kept_buffers,
        })
    }

    /// The elements of the buffer item `item`, from the node taking its length.
    fn buffer_length(&self, reference: &SimulationRef, node: &GraphNode, item: &str) -> FrameArg {
        let input = buffer_length_handle(item);
        let stored = FrameArg::Literal(
            node.data
                .values
                .get(&input)
                .map_or(DEFAULT_BUFFER_LENGTH, |v| v.component(0)),
        );
        // As a size can, a length can ask for its own zone.
        let key = format!("{}|{input}", kept_key(ZoneKind::Compute, reference));
        let Some(sizing) = self.sizing() else {
            return stored;
        };
        if !self.resolving.borrow_mut().insert(key.clone()) {
            return stored;
        }
        let found = sizing.input_arg(&reference.path, &node.id, &input, 0);
        self.resolving.borrow_mut().remove(&key);
        found.unwrap_or(stored)
    }

    /// The size of the texture keeping a kept item, and the texture it's
    /// relative to. Computed once. While it's being computed, asking for it
    /// again (through the zone's own items) gives the canvas' size, uncached.
    fn item_sizing(
        &self,
        reference: &SimulationRef,
        kind: ZoneKind,
        instance: &Instance<'g>,
        size_node: &GraphNode,
        item: &ZoneItem,
    ) -> (TextureSize, Option<TextureSource>) {
        let key = format!("{}|{}", kept_key(kind, reference), item.id);
        if let Some(known) = self.item_sizes.borrow().get(&key) {
            return known.clone();
        }
        if !self.resolving.borrow_mut().insert(key.clone()) {
            return (CANVAS_SIZE, None);
        }
        let sized = self.compute_item_sizing(&reference.path, instance, size_node, item);
        self.resolving.borrow_mut().remove(&key);
        self.item_sizes.borrow_mut().insert(key, sized.clone());
        sized
    }

    fn compute_item_sizing(
        &self,
        path: &[String],
        instance: &Instance<'g>,
        size_node: &GraphNode,
        item: &ZoneItem,
    ) -> (TextureSize, Option<TextureSource>) {
        let Some(mode) = ItemSizeMode::parse(item.size.as_deref()) else {
            return (CANVAS_SIZE, None);
        };
        let handles = item_size_handles(&item.id);
        let linked = |input: &str| self.linked_texture(path, instance, &size_node.id, input);
        let like = (mode == ItemSizeMode::Scale)
            .then(|| {
                linked(&handles.like).or_else(|| {
                    // A kernel's output is the size of its first linked texture, as a Render Texture's is.
                    let kernel = size_node.is(CUSTOM_COMPUTE);
                    let inputs = kernel.then(|| compute_input_sockets(&size_node.data).inputs)?;
                    inputs
                        .iter()
                        .filter(|s| s.ty.is_texture())
                        .find_map(|s| linked(&s.id))
                })
            })
            .flatten();
        (
            self.size_of(path, size_node, &handles, mode, like.as_ref()),
            like,
        )
    }

    /// A state item of the simulation computed at `path` that a boundary node gives.
    fn state(
        &self,
        path: &[String],
        instance: &Instance<'g>,
        node: &str,
        handle: &str,
        read: StateRead,
    ) -> TextureResolution {
        let Some(zone) = instance.zones.zone_of_boundary.get(node) else {
            return EMPTY;
        };
        let Some(state) = self.simulation(path, zone) else {
            return EMPTY;
        };
        let Some(item) = state.items.iter().find(|i| i.item.id == handle) else {
            return EMPTY;
        };
        TextureResolution::Source(state_source(&state.reference, item, read))
    }

    /// The item `handle` of a compute zone or a Custom Compute node: a texture written by its dispatch.
    fn compute_item(&self, path: &[String], zone: &str, handle: &str) -> TextureResolution {
        let Some(state) = self.compute_state(path, zone) else {
            return EMPTY;
        };
        let Some(item) = state.items.iter().find(|i| i.item.id == handle) else {
            return EMPTY;
        };
        TextureResolution::Source(TextureSource::Compute {
            id: item.texture.clone(),
            zone: state.reference.clone(),
            item: handle.to_owned(),
            format: item.format,
            size: item.size.clone(),
        })
    }

    /// The items of the compute zone, or the Custom Compute node, `zone` of the document
    /// computed at `path`.
    pub fn compute_state(&self, path: &[String], zone: &str) -> Option<Rc<SimulationState>> {
        self.kept_state(path, zone, ZoneKind::Compute)
    }

    /// Whether a compute zone's texture item is written at a position of its own: its
    /// position input is given a value (see `given`).
    pub fn is_scattered(&self, state: &SimulationState, item: &str) -> bool {
        let reference = &state.reference;
        let Some(instance) = self.instance(&reference.path) else {
            return false;
        };
        let Some(output) = instance.zones.zones.get(&reference.zone) else {
            return false;
        };
        self.is_given(&instance, &output.output_id, &texture_position_handle(item))
    }

    /// `instance` as a place `given` asks about.
    pub fn place<'a>(&'a self, instance: &Rc<Instance<'g>>) -> InstancePlace<'a, 'g> {
        InstancePlace {
            sources: self,
            instance: instance.clone(),
        }
    }

    /// Whether `input` of the node `node` of `instance` is given a value, as `given` has it.
    pub fn is_given(&self, instance: &Rc<Instance<'g>>, node: &str, input: &str) -> bool {
        is_given(self.place(instance), node, input)
    }

    /// The dispatch of a compute zone or a Custom Compute node, from the settings of the zone's
    /// output or of the node: the workgroup size, the
    /// texels each workgroup covers, and the index of the item the dispatch covers in `items`.
    pub fn compute_dispatch(&self, state: &SimulationState) -> Option<ComputeDispatch> {
        let (path, zone) = (&state.reference.path, &state.reference.zone);
        let items = &state.items;
        let instance = self.instance(path)?;
        let output = match instance.doc.node(zone)? {
            kernel if kernel.is(CUSTOM_COMPUTE) => kernel,
            _ => instance
                .doc
                .node(&instance.zones.zones.get(zone)?.output_id)?,
        };
        let workgroup = parse_size_setting(
            output
                .data
                .settings
                .get(WORKGROUP_SETTING)
                .map_or("8x8", String::as_str),
        );
        let texels = output
            .data
            .settings
            .get(TEXELS_SETTING)
            .map_or(workgroup, |v| parse_size_setting(v));
        let setting = output.data.settings.get(DOMAIN_SETTING).map(String::as_str);
        let declared = if output.is(CUSTOM_COMPUTE) {
            compute_items(&output.data)
        } else {
            zone_items(Some(output))
        };
        let domain = if has_domain_size(&declared, setting) {
            let side = |component: usize| {
                let stored = output
                    .data
                    .values
                    .get(DOMAIN_SIZE_HANDLE)
                    .map_or(DEFAULT_DOMAIN_SIZE, |v| v.component(component));
                self.sizing()
                    .and_then(|s| s.input_arg(path, &output.id, DOMAIN_SIZE_HANDLE, component))
                    .unwrap_or(FrameArg::Literal(stored))
            };
            DispatchDomain::Size(TextureSize::Pixels {
                width: side(0),
                height: side(1),
            })
        } else {
            DispatchDomain::Item(domain_index(items, setting))
        };
        Some(ComputeDispatch {
            workgroup,
            texels,
            domain,
        })
    }

    /// The item of the Repeat Passes zone that a boundary node of the document
    /// computed at `path` gives, read as `read`.
    fn loop_item(
        &self,
        path: &[String],
        instance: &Instance<'g>,
        node: &str,
        handle: &str,
        read: LoopRead,
    ) -> TextureResolution {
        let Some(zone) = instance.zones.zone_of_boundary.get(node) else {
            return EMPTY;
        };
        let Some(state) = self.loop_state(path, zone) else {
            return EMPTY;
        };
        let Some(item) = state.items.iter().find(|i| i.item.id == handle) else {
            return EMPTY;
        };
        TextureResolution::Source(TextureSource::Loop(loop_source(
            &state.reference,
            item,
            read,
        )))
    }

    /// The block array an Array to Texture node reads, as a texture of its length.
    fn array(
        &self,
        path: &[String],
        instance: &Instance<'g>,
        node: &GraphNode,
    ) -> TextureResolution {
        let Some(edge) = self
            .graph
            .project
            .root()
            .edges_into(&node.id)
            .find(|e| e.target_handle == "array")
        else {
            return EMPTY;
        };
        let length = match instance.types(node).input_type("array") {
            Some(WgslType::Array(length)) => length,
            _ => return EMPTY,
        };
        TextureResolution::Source(TextureSource::Array {
            id: path_key(path.iter().chain([&node.id])),
            node: edge.source.clone(),
            handle: edge.source_handle.clone(),
            length,
        })
    }

    /// A Webcam's picture: media the host answers by the camera's name, which no asset has.
    fn camera(&self, node: &GraphNode) -> TextureResolution {
        let source = crate::nodes::webcam_source(&node.data);
        TextureResolution::Source(TextureSource::Media {
            id: media_texture_id(&source, None, ""),
            asset: source,
            video: None,
            time: None,
        })
    }

    fn media(&self, path: &[String], node: &GraphNode) -> TextureResolution {
        let Some(asset) = node
            .data
            .asset
            .as_deref()
            .filter(|id| self.graph.project.assets.iter().any(|a| a.id() == *id))
        else {
            return EMPTY;
        };
        if !node.is(crate::nodes::VIDEO) {
            return TextureResolution::Source(TextureSource::Media {
                id: media_texture_id(asset, None, ""),
                asset: asset.to_owned(),
                video: None,
                time: None,
            });
        }
        let video = node.data.playback.unwrap_or(DEFAULT_PLAYBACK);
        let owner = path_key(path.iter().chain([&node.id]));
        // A time that isn't a frame value can't be read: the link is invalid.
        let time = self
            .feed(path, &node.id, crate::nodes::VIDEO_TIME)
            .and_then(|_| {
                self.sizing()?
                    .input_arg(path, &node.id, crate::nodes::VIDEO_TIME, 0)
            });
        TextureResolution::Source(TextureSource::Media {
            id: media_texture_id(asset, Some(&video), &owner),
            asset: asset.to_owned(),
            video: Some(video),
            time,
        })
    }

    /// An Index Switch's index while compiling: set by the calling group node, or stored while unlinked.
    fn known_index(&self, instance: &Instance<'g>, node: &GraphNode) -> Option<i64> {
        let constant = self.with_enums(instance, |e| {
            e.constant_at(&node.id, INDEX_SWITCH_INDEX, &instance.constants)
        });
        if constant.is_some() {
            return constant;
        }
        if instance
            .edges_into(&node.id)
            .any(|e| e.target_handle == INDEX_SWITCH_INDEX)
        {
            return None;
        }
        Some(
            node.data
                .values
                .get(INDEX_SWITCH_INDEX)
                .map_or(0, crate::types::InputValue::as_i64),
        )
    }

    /// A switch over textures whose case is only known per pixel: it reads nothing.
    fn unknown_case(&self, node: &GraphNode, what: &str) -> TextureResolution {
        let label = resolve_descriptor(node, self.graph.project).label.clone();
        invalid(format!("A {label} picks a texture only by {what}."), "")
    }

    /// Whether a node's outputs at `path` depend on the state or iteration of
    /// a repeat zone they're computed in (or that the group node they're
    /// computed through is fed from). A zone's final values don't, nor does a
    /// simulation's state, the same over a frame.
    pub fn reads_zone_state(&self, path: &[String], node: &str, handle: &str) -> bool {
        let Some(instance) = self.instance(path) else {
            return false;
        };
        // A node the document doesn't have reads nothing, as the walk would find.
        let Some(index) = instance.doc.node_index(node) else {
            return false;
        };
        if let Some(known) = self.zone_state.borrow().get(instance.id, index, handle) {
            return *known;
        }
        let reads = self.visit_zone_state(
            path,
            &instance,
            node,
            handle,
            &BTreeSet::new(),
            &mut FxHashMap::default(),
        );
        self.zone_state
            .borrow_mut()
            .insert(instance.id, index, handle, reads);
        reads
    }

    /// The repeat zone a node is computed in, a Repeat Output's being around its loop.
    fn zone_of<'i>(instance: &'i Instance<'g>, id: &str) -> Option<&'i str> {
        let zones = &instance.zones;
        let own = zones
            .zone_of_boundary
            .get(id)
            .and_then(|z| zones.zones.get(z));
        let zone = match own {
            Some(own) if id == own.output_id => own.parent.as_deref(),
            Some(own) => Some(own.id.as_str()),
            None => zones.node_zone.get(id).map(String::as_str),
        };
        // A zone keeping its items in textures is never in a repeat zone: what's
        // in one is computed by passes, and is in none.
        zone.filter(|z| {
            !zones
                .zones
                .get(*z)
                .is_some_and(|zone| keeps_textures(Some(zone.kind)))
        })
    }

    fn visit_zone_state(
        &self,
        path: &[String],
        instance: &Instance<'g>,
        id: &str,
        handle: &str,
        // Zones whose final values are read: what they compute is complete.
        closed: &BTreeSet<String>,
        done: &mut FxHashMap<String, bool>,
    ) -> bool {
        let mut stack = match self.enter_zone_state(path, instance, id, handle, closed, done) {
            ZoneVisit::Known(reads) => return reads,
            ZoneVisit::Open(frame) => vec![frame],
        };
        // The result of the frame that finished last, for the frame that opened it.
        let mut child: Option<bool> = None;
        loop {
            let top = stack
                .last_mut()
                .expect("the walk ends when its first frame does");
            let mut opened = None;
            let reads = if child == Some(true) {
                Some(true)
            } else if let Some(edge) = top.feeds.get(top.next).copied() {
                top.next += 1;
                match self.enter_zone_state(
                    path,
                    instance,
                    &edge.source,
                    &edge.source_handle,
                    &top.inner,
                    done,
                ) {
                    ZoneVisit::Known(true) => Some(true),
                    ZoneVisit::Known(false) => None,
                    ZoneVisit::Open(frame) => {
                        opened = Some(frame);
                        None
                    }
                }
            } else {
                Some(false)
            };
            child = None;
            if let Some(frame) = opened {
                stack.push(frame);
                continue;
            }
            if let Some(reads) = reads {
                let finished = stack
                    .pop()
                    .expect("the frame that finished is on the stack");
                done.insert(finished.key, reads);
                if stack.is_empty() {
                    return reads;
                }
                child = Some(reads);
            }
        }
    }

    /// Starts the visit of `id`'s `handle`: its answer when it is known or
    /// settled without reading its feeds, else the frame that reads them.
    fn enter_zone_state(
        &self,
        path: &[String],
        instance: &Instance<'g>,
        id: &str,
        handle: &str,
        closed: &BTreeSet<String>,
        done: &mut FxHashMap<String, bool>,
    ) -> ZoneVisit<'g> {
        let node = instance.doc.node(id);
        let is_input = node.is_some_and(|n| n.is(GROUP_INPUT));
        let key = format!(
            "{id}|{}|{}",
            if is_input { handle } else { "" },
            closed.iter().cloned().collect::<Vec<_>>().join(",")
        );
        if let Some(known) = done.get(&key) {
            return ZoneVisit::Known(*known);
        }
        done.insert(key.clone(), false);
        let zone = Self::zone_of(instance, id);
        let mut reads = zone.is_some_and(|z| !closed.contains(z));
        if !reads
            && is_input
            && let Some((caller, parent)) = path.split_last()
        {
            reads = self.feeds_zone_state(parent, caller, handle);
        }
        if reads {
            done.insert(key, true);
            return ZoneVisit::Known(true);
        }
        let zones = &instance.zones;
        let own = zones
            .zone_of_boundary
            .get(id)
            .and_then(|z| zones.zones.get(z));
        let closing = own.filter(|z| z.output_id == id);
        let mut inner = closed.clone();
        if let Some(z) = closing {
            inner.insert(z.id.clone());
        }
        let mut feeds: Vec<&'g GraphEdge> = instance.edges_into(id).collect();
        if let Some(z) = closing {
            feeds.extend(instance.edges_into(&z.input_id));
        }
        ZoneVisit::Open(ZoneFrame {
            key,
            inner,
            feeds,
            next: 0,
        })
    }

    /// Whether what feeds a group node's input at `path` reads a zone's state there.
    fn feeds_zone_state(&self, path: &[String], group_node: &str, input: &str) -> bool {
        self.feed(path, group_node, input)
            .is_some_and(|feed| self.reads_zone_state(path, &feed.source, &feed.source_handle))
    }

    /// A texture any socket resolved to so far, by its id.
    /// Makes `by_id` give `source`, unless it gives one already: one an
    /// earlier plan resolved, read by a frame value this plan reuses.
    pub fn remember(&self, source: &TextureSource) {
        if !matches!(source, TextureSource::Empty) {
            self.known
                .borrow_mut()
                .entry(source.id())
                .or_insert_with(|| source.clone());
        }
    }

    pub fn by_id(&self, id: &str) -> Option<TextureSource> {
        self.known.borrow().get(id).cloned()
    }

    /// `remember` for a buffer.
    pub fn remember_buffer(&self, source: &BufferSource) {
        self.seen_buffers
            .borrow_mut()
            .entry(source.id().to_owned())
            .or_insert_with(|| source.clone());
    }

    /// Resolves the texture links `root` reads, bottom up on an explicit stack,
    /// so the recursion in `memo` only goes one link deep however long the
    /// chain. Each link is computed once the links it reads are memoised, in
    /// the order the recursion would reach them, so the results are the same.
    /// A cycle, or a link whose reads this walk doesn't order (the state and
    /// repeat boundaries), ends the walk: the recursion handles the rest.
    fn resolve_chain(&self, root: Link) {
        if !self.warmable(&root) || self.visiting.borrow().contains(&root.visit_key()) {
            return;
        }
        let mut on_stack = FxHashSet::default();
        on_stack.insert(root.clone());
        let mut stack = vec![root];
        while let Some(top) = stack.last().cloned() {
            match self.next_dependency(&top) {
                Some(dep) => {
                    if !self.warmable(&dep)
                        || self.visiting.borrow().contains(&dep.visit_key())
                        || !on_stack.insert(dep.clone())
                    {
                        return;
                    }
                    stack.push(dep);
                }
                None => {
                    self.compute_link(&top);
                    on_stack.remove(&top);
                    stack.pop();
                }
            }
        }
    }

    fn compute_link(&self, link: &Link) {
        match link {
            Link::Input { path, node, input } => {
                self.input_memo(path, node, input);
            }
            Link::Output { path, node, handle } => {
                self.output_memo(path, node, handle);
            }
        }
    }

    /// The first texture link `link` reads that isn't resolved yet, in the
    /// order computing it reaches them.
    fn next_dependency(&self, link: &Link) -> Option<Link> {
        match link {
            Link::Input { path, node, input } => {
                let instance = self.instance(path)?;
                let edge = self.feed(path, node, input)?;
                let texture = instance
                    .output_type(&edge.source, &edge.source_handle)
                    .is_texture();
                let dep = texture.then(|| Link::output(path, &edge.source, &edge.source_handle))?;
                self.unresolved(dep)
            }
            Link::Output { path, node, handle } => {
                let instance = self.instance(path)?;
                let node_ref = instance.doc.node(node)?;
                let dep = match node_ref.node_type.as_str() {
                    REROUTE => Link::input(path, node, "in"),
                    GROUP_INPUT => {
                        let (caller, parent) = path.split_last()?;
                        Link::input(parent, caller, handle)
                    }
                    NODE_GROUP => {
                        let output = self.group_output_id(node_ref, handle)?;
                        let inner: Vec<String> =
                            path.iter().cloned().chain([node.clone()]).collect();
                        Link::input(&inner, &output, handle)
                    }
                    MATCH => {
                        let picked = self
                            .with_enums(&instance, |e| e.matched_case(node, &instance.constants))?;
                        Link::input(path, node, &picked)
                    }
                    INDEX_SWITCH => {
                        let index = self.known_index(&instance, node_ref)?;
                        let last = i64::from(index_switch_cases(&node_ref.data)) - 1;
                        Link::input(path, node, &case_handle(index.clamp(0, last)))
                    }
                    RENDER_TEXTURE => {
                        return self.render_texture_dependency(path, &instance, node_ref, handle);
                    }
                    _ => return None,
                };
                self.unresolved(dep)
            }
        }
    }

    /// The texture a Render Texture reads first, as `render_texture` reaches it:
    /// its `like` texture, else the texture linked to its first item.
    fn render_texture_dependency(
        &self,
        path: &[String],
        instance: &Instance<'g>,
        node: &GraphNode,
        handle: &str,
    ) -> Option<Link> {
        let Ok((items, _)) = self.render_texture_gate(path, node, handle) else {
            return None;
        };
        if let Some(like) = self.linked_output(path, instance, &node.id, RENDER_LIKE) {
            match self.cached(&like) {
                None => return Some(like),
                Some(resolved)
                    if matches!(
                        &*resolved,
                        TextureResolution::Source(source)
                            if !matches!(source, TextureSource::Empty)
                    ) =>
                {
                    return None;
                }
                Some(_) => {}
            }
        }
        let first = items.first()?;
        let linked = self.linked_output(path, instance, &node.id, &first.item.id)?;
        self.unresolved(linked)
    }

    /// The items of a Render Texture, and the format of its item `handle`, if
    /// `handle` draws; else what the item gives instead.
    fn render_texture_gate(
        &self,
        path: &[String],
        node: &GraphNode,
        handle: &str,
    ) -> Result<(Vec<RenderItem>, TextureFormat), Box<TextureResolution>> {
        let items: Vec<RenderItem> = render_texture_items(&node.data)
            .into_iter()
            .map(|item| RenderItem {
                ty: render_item_type(&item),
                format: render_item_format(&item),
                item,
            })
            .collect();
        let format = items
            .iter()
            .find(|i| i.item.id == handle)
            .ok_or_else(|| Box::new(EMPTY))?
            .format;
        if let Some(problem) = mips_problem(&node.data) {
            return Err(Box::new(invalid(problem, "")));
        }
        if let Some(feed) = self.feed(path, &node.id, handle)
            && self.reads_zone_state(path, &feed.source, &feed.source_handle)
        {
            return Err(Box::new(invalid(ZONE_STATE_REASON, feed.id.clone())));
        }
        Ok((items, format))
    }

    /// The texture output a Texture input is linked to, if it is a texture.
    fn linked_output(
        &self,
        path: &[String],
        instance: &Instance<'g>,
        node: &str,
        input: &str,
    ) -> Option<Link> {
        let edge = self.feed(path, node, input)?;
        instance
            .output_type(&edge.source, &edge.source_handle)
            .is_texture()
            .then(|| Link::output(path, &edge.source, &edge.source_handle))
    }

    /// The output node of a group node's definition that output `handle` reads from.
    fn group_output_id(&self, node: &GraphNode, handle: &str) -> Option<String> {
        let def = node
            .definition_ref()
            .and_then(|r| self.graph.project.document(r))?;
        let outputs: Vec<&GraphNode> = def.nodes().iter().filter(|n| n.is(GROUP_OUTPUT)).collect();
        outputs
            .iter()
            .find(|n| def.edges_into(&n.id).any(|e| e.target_handle == handle))
            .or(outputs.first())
            .map(|o| o.id.clone())
    }

    /// Whether computing `link` reads only links the walk orders. The state and
    /// repeat boundaries build their zone's items through their own recursion.
    fn warmable(&self, link: &Link) -> bool {
        let Link::Output { path, node, .. } = link else {
            return true;
        };
        let Some(instance) = self.instance(path) else {
            return true;
        };
        let Some(boundary) = instance.doc.node(node) else {
            return true;
        };
        !matches!(
            boundary.node_type.as_str(),
            SIMULATION_INPUT | SIMULATION_OUTPUT | PASS_REPEAT_INPUT | PASS_REPEAT_OUTPUT
        )
    }

    /// The memoised resolution of `link`. A link of a node or instance the
    /// document doesn't have resolves to nothing, without a memo.
    fn cached(&self, link: &Link) -> Option<Rc<TextureResolution>> {
        let (path, node) = match link {
            Link::Input { path, node, .. } | Link::Output { path, node, .. } => (path, node),
        };
        let Some(instance) = self.instance(path) else {
            return Some(Rc::new(EMPTY));
        };
        let Some(index) = instance.doc.node_index(node) else {
            return Some(Rc::new(EMPTY));
        };
        match link {
            Link::Input { input, .. } => self
                .resolved_inputs
                .borrow()
                .get(instance.id, index, input)
                .cloned(),
            Link::Output { handle, .. } => self
                .resolved_outputs
                .borrow()
                .get(instance.id, index, handle)
                .cloned(),
        }
    }

    fn unresolved(&self, link: Link) -> Option<Link> {
        self.cached(&link).is_none().then_some(link)
    }

    fn memo(
        &self,
        table: &RefCell<OutputTable<Rc<TextureResolution>>>,
        instance: &Instance<'g>,
        node: usize,
        handle: &str,
        visit: impl FnOnce() -> String,
        compute: impl FnOnce() -> TextureResolution,
    ) -> Rc<TextureResolution> {
        if let Some(done) = table.borrow().get(instance.id, node, handle) {
            return done.clone();
        }
        let key = visit();
        // A texture sized by itself has no size to start from.
        if !self.visiting.borrow_mut().insert(key.clone()) {
            return Rc::new(invalid("A texture can't depend on itself.", ""));
        }
        let result = compute();
        self.visiting.borrow_mut().remove(&key);
        if let TextureResolution::Source(source) = &result
            && !matches!(source, TextureSource::Empty)
        {
            self.known.borrow_mut().insert(source.id(), source.clone());
        }
        let result = Rc::new(result);
        table
            .borrow_mut()
            .insert(instance.id, node, handle, result.clone());
        result
    }
}

/// A texture socket resolution, keyed as `input_rc` and `output_rc` memoise it.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Link {
    Input {
        path: Vec<String>,
        node: String,
        input: String,
    },
    Output {
        path: Vec<String>,
        node: String,
        handle: String,
    },
}

impl Link {
    fn input(path: &[String], node: &str, input: &str) -> Self {
        Self::Input {
            path: path.to_vec(),
            node: node.to_owned(),
            input: input.to_owned(),
        }
    }

    fn output(path: &[String], node: &str, handle: &str) -> Self {
        Self::Output {
            path: path.to_vec(),
            node: node.to_owned(),
            handle: handle.to_owned(),
        }
    }

    fn visit_key(&self) -> String {
        match self {
            Self::Input { path, node, input } => input_key(path, node, input),
            Self::Output { path, node, handle } => output_key(path, node, handle),
        }
    }
}

/// The key a resolution is in progress under while `memo` computes it.
fn input_key(path: &[String], node: &str, input: &str) -> String {
    format!("in|{}|{node}|{input}", path_key(path))
}

fn output_key(path: &[String], node: &str, handle: &str) -> String {
    format!("out|{}|{node}|{handle}", path_key(path))
}

/// A frame of `visit_zone_state`: the feeds of a node still to read.
struct ZoneFrame<'g> {
    key: String,
    inner: BTreeSet<String>,
    feeds: Vec<&'g GraphEdge>,
    next: usize,
}

enum ZoneVisit<'g> {
    Known(bool),
    Open(ZoneFrame<'g>),
}

/// The key of a kept zone's items, by the kind of zone they're kept for.
/// The texture a compute zone's item is written to, one per item.
pub fn compute_texture_id(reference: &SimulationRef, item: &str) -> String {
    format!("compute:{}:{item}", reference.id())
}

fn kept_key(kind: ZoneKind, reference: &SimulationRef) -> String {
    format!("{kind:?}|{}", reference.id())
}

/// `resolution` reached through `edge`: an invalid one found right past it is shown on it.
fn through(edge: &GraphEdge, resolution: TextureResolution) -> TextureResolution {
    match resolution {
        TextureResolution::Invalid {
            reason,
            edge: found,
        } if found.is_empty() => TextureResolution::Invalid {
            reason,
            edge: edge.id.clone(),
        },
        other => other,
    }
}

/// The texture keeping a state item, as read in `read`'s frame.
pub fn state_source(
    simulation: &SimulationRef,
    item: &StateItem,
    read: StateRead,
) -> TextureSource {
    TextureSource::State {
        id: state_read_id(&item.texture, read),
        texture: item.texture.clone(),
        read,
        format: item.format,
        size: item.size.clone(),
        simulation: simulation.clone(),
    }
}

/// An instance of `TextureSources`, followed out through the group nodes it is computed for.
#[derive(Clone)]
pub struct InstancePlace<'a, 'g> {
    sources: &'a TextureSources<'g>,
    instance: Rc<Instance<'g>>,
}

impl<'g> Place for InstancePlace<'_, 'g> {
    fn node(&self, id: &str) -> Option<&GraphNode> {
        self.instance.doc.node(id)
    }

    fn link_into<'a>(&'a self, node: &'a str, input: &str) -> Option<&'a GraphEdge> {
        let index = self.instance.doc.node_index(node)?;
        self.instance
            .feeds_at(index)
            .map(|(edge, _)| edge)
            .find(|e| e.target_handle == input)
    }

    fn falls_back(&self, node: &str, input: &str) -> bool {
        self.instance.doc.node(node).is_some_and(|n| {
            self.instance
                .descriptor(n)
                .input(input)
                .is_some_and(|i| i.fallback)
        })
    }

    fn linked_inputs(&self, node: &str) -> Vec<String> {
        let Some(index) = self.instance.doc.node_index(node) else {
            return Vec::new();
        };
        self.instance
            .feeds_at(index)
            .map(|(edge, _)| edge.target_handle.clone())
            .collect()
    }

    fn outward(&self) -> Option<(Self, String)> {
        let (parent, group) = self.instance.parent?;
        let outer = self.sources.get(parent);
        let id = outer.doc.nodes().get(group as usize)?.id.clone();
        Some((
            Self {
                sources: self.sources,
                instance: outer,
            },
            id,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Point;
    use crate::testing::TestGraph;
    use crate::zones::ZoneKind;

    /// A passes zone with its input's id, its output's and its one item's.
    fn passes_zone() -> (TestGraph, String, String, String) {
        let mut g = TestGraph::new();
        let zone = g
            .model
            .create_zone(ZoneKind::Passes, Point::default())
            .expect("a zone");
        let item = g.model.zone_items_of(&zone)[0].id.clone();
        let output = g.model.zone_nodes(&zone).expect("zone nodes").output.id;
        (g, zone, output, item)
    }

    #[test]
    fn a_passes_zones_items_are_kept_in_a_texture_pair_named_by_the_zone() {
        let (g, zone, _, item) = passes_zone();
        let analysis = g.model.pass_analysis();
        let state = analysis
            .sources
            .loop_state(&[], &zone)
            .expect("the passes zone's items");
        assert_eq!(state.items.len(), 1);
        assert_eq!(state.items[0].texture, format!("loop:{zone}:{item}"));
        assert!(analysis.sources.simulation(&[], &zone).is_none());
    }

    fn loop_read_of(resolution: TextureResolution) -> LoopSource {
        match resolution.source() {
            TextureSource::Loop(source) => source,
            other => panic!("expected a loop item, got {other:?}"),
        }
    }

    #[test]
    fn a_passes_boundary_reads_its_item_as_current_on_the_input_and_final_on_the_output() {
        let (g, zone, output, item) = passes_zone();
        let analysis = g.model.pass_analysis();
        let final_read = loop_read_of(analysis.sources.output(&[], &output, &item));
        assert_eq!(final_read.id, format!("loop:{zone}:{item}:final"));
        assert_eq!(final_read.read, LoopRead::Final);
        assert_eq!(final_read.loop_ref.zone, zone);
        let current_read = loop_read_of(analysis.sources.output(&[], &zone, &item));
        assert_eq!(current_read.id, format!("loop:{zone}:{item}:current"));
        assert_eq!(current_read.read, LoopRead::Current);
        assert_eq!(
            analysis.sources.output(&[], &output, "missing").source(),
            TextureSource::Empty
        );
    }

    #[test]
    fn a_passes_boundary_socket_resolves_to_its_loop_item() {
        let (g, zone, output, item) = passes_zone();
        let analysis = g.model.pass_analysis();
        assert_eq!(
            analysis.sources.output(&[], &output, &item).source().id(),
            format!("loop:{zone}:{item}:final")
        );
    }
}
