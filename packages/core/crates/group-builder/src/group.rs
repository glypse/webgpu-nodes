use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::{Deref, Index, IndexMut};
use std::slice::SliceIndex;
use std::sync::Arc;

use shader_graph::assets::VideoPlayback;
use shader_graph::curve::CurvePoint;
use shader_graph::enums::{
    CASES_FAMILY, MATCH, MATCH_SELECTOR, WIDTH_SWITCH, WIDTH_SWITCH_VALUE, case_handle,
};
use shader_graph::graph::{
    Connection, FrameTint, GROUP_INPUT, GROUP_OUTPUT, GraphDocument, GraphEdge, GraphModel,
    GraphNode, GraphProject, GroupRef, IdSource, LAYOUT_FRAME, NODE_GROUP, REROUTE, ROOT_ID,
    set_frame_note, set_frame_tint,
};
use shader_graph::layout::reroute_branches;
use shader_graph::library;
use shader_graph::nodes::{
    COLOR_RAMP, CUSTOM_COMPUTE, CUSTOM_WGSL, DEFAULT_RENDER_FORMAT, INDEX_SWITCH,
    INDEX_SWITCH_INDEX, MEDIA_NODE_TYPES, RENDER_LIKE, RENDER_PIXELS, RENDER_SCALE, RENDER_TEXTURE,
    VIDEO, build_color_ramp_descriptor, build_index_switch_descriptor, build_match_descriptor,
    build_render_texture_descriptor, fallback_handle_ids, has_valid_compute_names, registered,
};
use shader_graph::passes::{ItemSizeMode, TextureFormat, item_size_handles, size_inputs};
use shader_graph::ramp::RampStop;
use shader_graph::types::{
    BufferElement, BufferMode, CustomSockets, FeedType, GroupHandleDef, HandleDef, HandleType,
    InputValue, NodeData, NodeDescriptor, ScalarKind, ScalarValue, Slot, TypeVariable, WgslType,
    ZoneItem, declared_types, input_family_key, literal_feed, settle, stored_components,
};
use shader_graph::zones::{
    DELTA_TIME_HANDLE, DOMAIN_OF_SIZE, DOMAIN_SETTING, DOMAIN_SIZE_HANDLE, ITERATION_HANDLE,
    ITERATIONS_HANDLE, TEXEL_HANDLE, TEXELS_SETTING, UV_HANDLE, WORKGROUP_SETTING, ZoneKind,
    buffer_index_handle, buffer_length_handle, check_compute_settings, has_domain_size,
    is_zone_node_type, texture_position_handle,
};

use super::error::ErrorKind;
use super::ids::{handle_id, stable_id};
use super::interface::{EnumRef, Input, Output, TypeVar};
use super::operand::{Operand, Operands, Ref};

/// What the builder knows of a group it calls.
#[derive(Clone, Debug)]
pub struct ResolvedGroup {
    /// What group nodes reference: the id and version.
    pub reference: String,
    /// Input keys and the handle ids they have.
    pub inputs: Vec<(String, String)>,
    pub outputs: Vec<(String, String)>,
}

pub type Resolver<'r> = &'r dyn Fn(&str) -> Result<ResolvedGroup, ErrorKind>;

#[derive(Clone, Debug)]
struct Socket {
    /// What the description calls it: the handle, or a called group's key.
    name: String,
    handle: String,
}

impl Socket {
    fn plain(handle: &str) -> Self {
        Self {
            name: handle.to_owned(),
            handle: handle.to_owned(),
        }
    }
}

struct NodeRec {
    node: GraphNode,
    /// Takes any handle: the sockets of a group's boundary nodes are its interface.
    open: bool,
    inputs: Vec<Socket>,
    outputs: Vec<Socket>,
    variadic: Vec<String>,
}

impl NodeRec {
    fn input(&self, name: &str) -> Option<&Socket> {
        self.inputs
            .iter()
            .find(|s| s.name == name)
            .or_else(|| self.inputs.iter().find(|s| s.handle == name))
    }

    fn output(&self, name: &str) -> Option<&Socket> {
        self.outputs
            .iter()
            .find(|s| s.name == name)
            .or_else(|| self.outputs.iter().find(|s| s.handle == name))
    }
}

fn names(sockets: &[Socket]) -> String {
    let names: Vec<&str> = sockets.iter().map(|s| s.name.as_str()).collect();
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

fn sockets_of(descriptor: &NodeDescriptor) -> (Vec<Socket>, Vec<Socket>, Vec<String>) {
    (
        descriptor
            .inputs
            .iter()
            .map(|i| Socket::plain(&i.id))
            .collect(),
        descriptor
            .outputs
            .iter()
            .map(|o| Socket::plain(&o.id))
            .collect(),
        descriptor
            .inputs
            .iter()
            .filter(|i| i.variadic)
            .map(|i| i.id.clone())
            .collect(),
    )
}

/// Node types with a method of their own, or none at all in a group.
fn own_method(node_type: &str) -> Option<&'static str> {
    Some(match node_type {
        GROUP_INPUT | GROUP_OUTPUT => "`input` and `output`",
        NODE_GROUP => "`call`",
        REROUTE => "`reroute` or `wireless`",
        LAYOUT_FRAME => "`frame`",
        MATCH => "`match_on`",
        INDEX_SWITCH => "`index_switch`",
        CUSTOM_WGSL => "`custom_wgsl`",
        CUSTOM_COMPUTE => "`custom_compute`",
        "frag-output" => "nothing: a group has no fragment output",
        RENDER_TEXTURE => "`render_texture`",
        t if is_zone_node_type(t) => "`repeat`, `repeat_passes` or `simulation`",
        _ => return None,
    })
}

thread_local! {
    static VERIFY_TYPES: Cell<bool> = const { Cell::new(false) };
}

/// Makes every type query of this thread's builders also work its answer out from
/// nothing and panic when the two differ. For tests of the incremental answers.
pub fn verify_types_from_nothing(on: bool) {
    VERIFY_TYPES.set(on);
}

/// The nodes built so far, remembering which were reached for changing after they
/// were added, so the type queries bring only those up to date.
#[derive(Default)]
struct Nodes {
    list: Vec<NodeRec>,
    touched: BTreeSet<usize>,
}

impl Nodes {
    fn push(&mut self, rec: NodeRec) {
        self.list.push(rec);
    }

    fn get_mut(&mut self, index: usize) -> Option<&mut NodeRec> {
        let rec = self.list.get_mut(index)?;
        self.touched.insert(index);
        Some(rec)
    }
}

impl IntoIterator for Nodes {
    type Item = NodeRec;
    type IntoIter = std::vec::IntoIter<NodeRec>;

    fn into_iter(self) -> Self::IntoIter {
        self.list.into_iter()
    }
}

impl Deref for Nodes {
    type Target = [NodeRec];

    fn deref(&self) -> &[NodeRec] {
        &self.list
    }
}

impl<I: SliceIndex<[NodeRec]>> Index<I> for Nodes {
    type Output = I::Output;

    fn index(&self, index: I) -> &I::Output {
        &self.list[index]
    }
}

impl IndexMut<usize> for Nodes {
    fn index_mut(&mut self, index: usize) -> &mut NodeRec {
        self.touched.insert(index);
        &mut self.list[index]
    }
}

/// The model the type queries ask, and how much of the group it holds.
struct TypeModel {
    model: GraphModel,
    /// How many of `known` it was built with.
    known: usize,
    nodes: usize,
    edges: usize,
}

#[derive(Default)]
struct State {
    nodes: Nodes,
    edges: Vec<GraphEdge>,
    /// Handle ids refs point at, by index.
    handles: Vec<String>,
    inputs: Vec<GroupHandleDef>,
    outputs: Vec<GroupHandleDef>,
    input_keys: Vec<(String, String)>,
    output_keys: Vec<(String, String)>,
    type_variables: Vec<TypeVariable>,
    defaults: BTreeMap<String, InputValue>,
    /// The frames being described, outermost first.
    frames: Vec<String>,
    /// Group Input and Group Output nodes, by side and the top-level frame they're in.
    boundaries: Vec<((bool, Option<String>), u32)>,
    dependencies: Vec<String>,
    errors: Vec<ErrorKind>,
    /// Definitions of groups this one calls that aren't in the library, for the type queries.
    known: Vec<(String, Arc<GraphDocument>)>,
    /// The model type queries ask: each query adds to its root what the group has
    /// gained since the last one, so only the types that can change are worked out again.
    types: Option<TypeModel>,
    /// The inputs that fall back of each group a call named, by reference (which holds its
    /// version, so an answer stays right).
    fallbacks: HashMap<String, BTreeSet<String>>,
}

impl State {
    fn intern(&mut self, handle: &str) -> u32 {
        let index = self
            .handles
            .iter()
            .position(|h| h == handle)
            .unwrap_or_else(|| {
                self.handles.push(handle.to_owned());
                self.handles.len() - 1
            });
        index as u32
    }

    fn handle(&self, r: Ref) -> Option<&str> {
        self.handles.get(r.handle as usize).map(String::as_str)
    }

    fn add_node(
        &mut self,
        group: &str,
        node_type: &str,
        data: NodeData,
        group_ref: Option<GroupRef>,
        frame: Option<String>,
        sockets: (Vec<Socket>, Vec<Socket>, Vec<String>),
    ) -> u32 {
        let id = stable_id(&format!("{group}/node/{}", self.nodes.len()));
        let mut node = GraphNode::new(id, node_type, shader_graph::graph::Point::default());
        node.data = data;
        node.group = group_ref;
        node.frame = frame;
        let (inputs, outputs, variadic) = sockets;
        self.nodes.push(NodeRec {
            node,
            open: false,
            inputs,
            outputs,
            variadic,
        });
        (self.nodes.len() - 1) as u32
    }

    fn add_registered(
        &mut self,
        group: &str,
        node_type: &str,
        data: NodeData,
        descriptor: &NodeDescriptor,
    ) -> Result<u32, ErrorKind> {
        let frame = self.frames.last().cloned();
        Ok(self.add_node(group, node_type, data, None, frame, sockets_of(descriptor)))
    }

    /// The Group Input or Group Output node of the top-level frame being
    /// described (or of none), added the first time it's needed. Each shows
    /// only its linked sockets.
    fn boundary(&mut self, group: &str, input: bool) -> u32 {
        let frame = self.frames.first().cloned();
        let key = (input, frame.clone());
        if let Some((_, node)) = self.boundaries.iter().find(|(k, _)| *k == key) {
            return *node;
        }
        let data = NodeData {
            hide_unlinked: Some(true),
            ..Default::default()
        };
        let node_type = if input { GROUP_INPUT } else { GROUP_OUTPUT };
        let index = self.add_node(
            group,
            node_type,
            data,
            None,
            frame,
            (Vec::new(), Vec::new(), Vec::new()),
        );
        if let Some(rec) = self.nodes.get_mut(index as usize) {
            rec.open = true;
        }
        self.boundaries.push((key, index));
        index
    }

    fn link(&mut self, group: &str, source: Ref, target: u32, target_handle: &str) {
        if source == Ref::INVALID || target == Ref::INVALID.node {
            return;
        }
        let Some(handle) = self.handle(source).map(str::to_owned) else {
            return;
        };
        let Some(target_rec) = self.nodes.get(target as usize) else {
            return;
        };
        let target_id = target_rec.node.id.clone();
        let target_handle = if target_rec.open {
            target_handle.to_owned()
        } else if let Some(socket) = target_rec.input(target_handle) {
            socket.handle.clone()
        } else {
            let error = ErrorKind::NoSocket {
                node: target_rec.node.node_type.clone(),
                side: "input",
                name: target_handle.to_owned(),
                known: names(&target_rec.inputs),
            };
            self.errors.push(error);
            return;
        };
        let source_node = if source.node == Ref::GROUP_INPUT_NODE {
            let boundary = self.boundary(group, true);
            let known = self.inputs.iter().any(|h| h.id == handle);
            if !known {
                self.errors.push(ErrorKind::Invalid(
                    "a link from a group input of another group".to_owned(),
                ));
                return;
            }
            boundary
        } else {
            source.node
        };
        let Some(source_rec) = self.nodes.get(source_node as usize) else {
            self.errors.push(ErrorKind::Invalid(
                "a link from a socket of another group".to_owned(),
            ));
            return;
        };
        if source.node != Ref::GROUP_INPUT_NODE && source_rec.output(&handle).is_none() {
            self.errors.push(ErrorKind::Invalid(format!(
                "a link from an output that a {} node doesn't have",
                source_rec.node.node_type
            )));
            return;
        }
        let connection =
            Connection::new(source_rec.node.id.clone(), handle, target_id, target_handle);
        let edge = connection.into_edge(stable_id(&format!("{group}/edge/{}", self.edges.len())));
        self.edges.push(edge);
    }

    /// Link or store `operand` on the node's input `name`. A value for a
    /// variadic input becomes a Declare node (an f32), as links are all it collects.
    fn feed(&mut self, group: &str, node: u32, name: &str, operand: Operand) {
        match operand {
            Operand::Ref(source) => self.link(group, source, node, name),
            Operand::Value(value) | Operand::Stated(value, _) => {
                let Some(rec) = self.nodes.get(node as usize) else {
                    return;
                };
                let handle = if rec.open {
                    name.to_owned()
                } else if let Some(socket) = rec.input(name) {
                    socket.handle.clone()
                } else {
                    let error = ErrorKind::NoSocket {
                        node: rec.node.node_type.clone(),
                        side: "input",
                        name: name.to_owned(),
                        known: names(&rec.inputs),
                    };
                    self.errors.push(error);
                    return;
                };
                if rec.variadic.contains(&handle) {
                    let constant =
                        self.constant(group, literal_type(ScalarKind::F32, &value), value);
                    self.link(group, constant, node, &handle);
                } else if let Some(rec) = self.nodes.get_mut(node as usize) {
                    rec.node.data.values.insert(handle, value);
                }
            }
        }
    }

    fn constant(&mut self, group: &str, ty: WgslType, value: InputValue) -> Ref {
        let value = match value {
            InputValue::Scalar(s) => shader_graph::types::VectorValue {
                x: Some(s),
                y: Some(s),
                z: Some(s),
                w: Some(s),
            },
            InputValue::Vector(v) => v,
        };
        let mut data = NodeData::default();
        data.types.insert("declare".to_owned(), ty);
        data.values.extend(
            [
                ("x", value.x),
                ("y", value.y),
                ("z", value.z),
                ("w", value.w),
            ]
            .into_iter()
            .filter_map(|(k, v)| Some((k.to_owned(), InputValue::Scalar(v?)))),
        );
        let declare = registered("declare").expect("the declare node");
        match self.add_registered(group, "declare", data, &declare) {
            Ok(node) => self.primary(node),
            Err(e) => {
                self.errors.push(e);
                Ref::INVALID
            }
        }
    }

    /// The socket a node gives when used as a value: its first output.
    fn primary(&mut self, node: u32) -> Ref {
        let Some(rec) = self.nodes.get(node as usize) else {
            return Ref::INVALID;
        };
        let Some(output) = rec.outputs.first().map(|s| s.handle.clone()) else {
            let error = ErrorKind::NoOutput {
                node: rec.node.node_type.clone(),
            };
            self.errors.push(error);
            return Ref::INVALID;
        };
        Ref {
            node,
            handle: self.intern(&output),
        }
    }
}

/// The inputs of `definition` that fall back where unlinked, found from the definitions it
/// nests alone, not from a model of the group being built.
fn fallbacks_of(
    known: &[(String, Arc<GraphDocument>)],
    definition: &GraphDocument,
) -> BTreeSet<String> {
    let mut project = GraphProject::default();
    let mut pending: Vec<&str> = definition
        .nodes()
        .iter()
        .filter_map(|n| n.definition_ref())
        .collect();
    while let Some(reference) = pending.pop() {
        if project.definitions.contains_key(reference) {
            continue;
        }
        if let Some((_, nested)) = known.iter().find(|(id, _)| id == reference) {
            pending.extend(nested.nodes().iter().filter_map(|n| n.definition_ref()));
            project
                .definitions
                .insert_shared(reference.to_owned(), Arc::clone(nested));
        } else if let Some(entry) = library::entry_for_ref(reference) {
            pending.extend(
                entry
                    .definition()
                    .nodes()
                    .iter()
                    .filter_map(|n| n.definition_ref()),
            );
            project
                .definitions
                .insert_shared(reference.to_owned(), Arc::clone(entry.definition()));
        }
    }
    fallback_handle_ids(definition, &project, &mut Vec::new())
}

/// A node of the group being described.
#[derive(Clone, Copy)]
pub struct Node<'g> {
    g: &'g GroupBuilder<'g>,
    index: u32,
}

impl<'g> Node<'g> {
    /// The socket `name` of the node: an output's id, or a called group's output key.
    pub fn out(&self, name: &str) -> Ref {
        if self.index == Ref::INVALID.node {
            return Ref::INVALID;
        }
        let mut state = self.g.state.borrow_mut();
        let Some(rec) = state.nodes.get(self.index as usize) else {
            return Ref::INVALID;
        };
        let Some(socket) = rec.output(name) else {
            let error = ErrorKind::NoSocket {
                node: rec.node.node_type.clone(),
                side: "output",
                name: name.to_owned(),
                known: names(&rec.outputs),
            };
            state.errors.push(error);
            return Ref::INVALID;
        };
        let handle = socket.handle.clone();
        Ref {
            node: self.index,
            handle: state.intern(&handle),
        }
    }

    /// The id of the node, or `None` when its creation failed.
    pub fn id(&self) -> Option<String> {
        if self.index == Ref::INVALID.node {
            return None;
        }
        self.g
            .state
            .borrow()
            .nodes
            .get(self.index as usize)
            .map(|rec| rec.node.id.clone())
    }

    /// The node's first output.
    pub fn first(&self) -> Ref {
        if self.index == Ref::INVALID.node {
            return Ref::INVALID;
        }
        self.g.state.borrow_mut().primary(self.index)
    }

    pub(super) fn operand(self) -> Operand {
        Operand::Ref(self.first())
    }
}

/// What a zone block states of one of its two nodes.
#[derive(Clone, Debug, Default)]
pub struct ZoneNode {
    pub label: Option<String>,
    pub shown: Shown,
}

/// What a finished node stores of how it's drawn: a stated `false` is the default, so it
/// is nothing, and a wireless reroute that states nothing hides its links.
pub fn settle_shown(node: &mut GraphNode) {
    node.data.hide_unlinked = node.data.hide_unlinked.filter(|hide| *hide);
    node.data.hide_links = match node.data.hide_links {
        None if node.is(REROUTE) && node.data.label.is_some() => Some(true),
        links => links.filter(|hide| *hide),
    };
}

fn apply_shown(data: &mut NodeData, shown: Shown) {
    if shown.hide_unlinked.is_some() {
        data.hide_unlinked = shown.hide_unlinked;
    }
    if shown.hide_links.is_some() {
        data.hide_links = shown.hide_links;
    }
}

/// A frame around the nodes a description adds.
#[derive(Clone, Debug)]
pub struct Frame {
    label: Option<String>,
    note: Option<String>,
    tint: Option<FrameTint>,
    hide_unlinked: Option<bool>,
}

impl Frame {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: Some(label.into()),
            note: None,
            tint: None,
            hide_unlinked: None,
        }
    }

    /// A frame with no label, which reads and writes as no label at all, not as an empty one.
    pub fn unlabelled() -> Self {
        Self {
            label: None,
            note: None,
            tint: None,
            hide_unlinked: None,
        }
    }

    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    pub fn tint(mut self, tint: FrameTint) -> Self {
        self.tint = Some(tint);
        self
    }

    /// Whether the frame shows only its linked sockets, as stated: `None` leaves it as it is.
    pub fn hide_unlinked(mut self, hide: bool) -> Self {
        self.hide_unlinked = Some(hide);
        self
    }
}

/// How the editor draws a node, which its type doesn't say. A field left `None` is not
/// stated: an edit leaves what the node has, and a new node gets the default. A stated
/// `false` is the opposite of the default, which a finished group stores as nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shown {
    /// Only the node's linked sockets are shown.
    pub hide_unlinked: Option<bool>,
    /// A reroute's links out are drawn as tags on the inputs they reach.
    pub hide_links: Option<bool>,
}

impl Shown {
    pub fn is_stated(self) -> bool {
        self.hide_unlinked.is_some() || self.hide_links.is_some()
    }
}

impl From<&str> for Frame {
    fn from(label: &str) -> Self {
        Frame::new(label)
    }
}

/// A node being described: what feeds its inputs, and its settings.
pub struct NodeBuilder<'g> {
    g: &'g GroupBuilder<'g>,
    node_type: String,
    call: bool,
    allow_own: bool,
    positional: Vec<Operand>,
    named: Vec<(String, Vec<Operand>)>,
    settings: Vec<(String, String)>,
    types: Vec<(String, WgslType)>,
    label: Option<String>,
    shown: Shown,
    /// What a Curve, Color Ramp, Image, Video or Audio In node holds besides its inputs.
    held: NodeHeld,
    /// The group a call runs, when the caller knows it (instead of the builder's resolver).
    resolved: Option<ResolvedGroup>,
}

/// The data of a node that isn't an input or a setting.
#[derive(Default)]
struct NodeHeld {
    curve: Option<Vec<CurvePoint>>,
    ramp: Option<Vec<RampStop>>,
    asset: Option<String>,
    playback: Option<VideoPlayback>,
}

impl<'g> NodeBuilder<'g> {
    fn new(g: &'g GroupBuilder<'g>, node_type: &str) -> Self {
        Self {
            g,
            node_type: node_type.to_owned(),
            call: false,
            allow_own: false,
            positional: Vec::new(),
            named: Vec::new(),
            settings: Vec::new(),
            types: Vec::new(),
            label: None,
            shown: Shown::default(),
            held: NodeHeld::default(),
            resolved: None,
        }
    }

    /// A Curve node's points, in order of x.
    pub fn curve(mut self, points: Vec<CurvePoint>) -> Self {
        self.held.curve = Some(points);
        self
    }

    /// A Color Ramp's stops, sorted by position; each stop's colour is the input named by its id.
    pub fn ramp(mut self, stops: Vec<RampStop>) -> Self {
        self.held.ramp = Some(stops);
        self
    }

    /// The id of the asset an Image, Video or Audio In node reads.
    pub fn asset(mut self, id: &str) -> Self {
        self.held.asset = Some(id.to_owned());
        self
    }

    /// How a Video node plays its asset.
    pub fn playback(mut self, playback: VideoPlayback) -> Self {
        self.held.playback = Some(playback);
        self
    }

    /// Feed the inputs in the order the node declares them; a variadic last one takes the rest.
    pub fn args(mut self, operands: impl Operands) -> Self {
        self.positional.extend(operands.into_operands());
        self
    }

    /// Feed the input `name` (a node's input id; a called group's input key).
    /// A variadic input takes several operands.
    pub fn input(mut self, name: &str, operands: impl Operands) -> Self {
        self.named.push((name.to_owned(), operands.into_operands()));
        self
    }

    /// Pick `value` of the enum setting `key`.
    pub fn setting(mut self, key: &str, value: &str) -> Self {
        self.settings.push((key.to_owned(), value.to_owned()));
        self
    }

    /// Force the type of the family `family` (an input id or family key).
    pub fn typed(mut self, family: &str, ty: WgslType) -> Self {
        self.types.push((family.to_owned(), ty));
        self
    }

    /// Adds the node even where a group has its own method for it, such as a
    /// fragment output: a document's sinks are made this way.
    pub fn document_node(mut self) -> Self {
        self.allow_own = true;
        self
    }

    /// Name the node, shown instead of its type's.
    pub fn label(mut self, label: &str) -> Self {
        self.label = Some(label.to_owned());
        self
    }

    /// How the editor draws the node.
    pub fn shown(mut self, shown: Shown) -> Self {
        self.shown = shown;
        self
    }

    pub fn add(self) -> Node<'g> {
        let g = self.g;
        match g.add_described(self) {
            Ok(index) => Node { g, index },
            Err(error) => {
                g.err(error);
                Node {
                    g,
                    index: Ref::INVALID.node,
                }
            }
        }
    }
}

/// A Match, Width Switch or Index Switch node's cases, added in the order given.
pub struct Switch<'g> {
    g: &'g GroupBuilder<'g>,
    kind: SwitchKind,
    cases: Vec<(i64, Operand)>,
    ty: Option<WgslType>,
    partial: bool,
}

enum SwitchKind {
    Match(EnumRef),
    Index(Operand, WgslType),
}

impl<'g> Switch<'g> {
    /// What the case of the enum's variant `value` is. On an Index Switch, `value` is ignored: cases are in order.
    pub fn case(mut self, value: i64, operand: impl Into<Operand>) -> Self {
        self.cases.push((value, operand.into()));
        self
    }

    /// A Match whose cases are only some of its enum's variants: the others
    /// are left unlinked, for variants the group's inputs rule out.
    pub fn partial(mut self) -> Self {
        self.partial = true;
        self
    }

    /// The type of the result when no case decides it.
    pub fn typed(mut self, ty: WgslType) -> Self {
        self.ty = Some(ty);
        self
    }

    pub fn add(self) -> Node<'g> {
        let g = self.g;
        match g.add_switch(self) {
            Ok(index) => Node { g, index },
            Err(error) => {
                g.err(error);
                Node {
                    g,
                    index: Ref::INVALID.node,
                }
            }
        }
    }
}

/// A Custom WGSL node: its code and sockets, named as the code uses them.
pub struct CustomWgsl {
    code: String,
    module: Option<String>,
    inputs: Vec<(String, WgslType)>,
    outputs: Vec<(String, WgslType)>,
}

impl CustomWgsl {
    pub fn new(code: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            module: None,
            inputs: Vec::new(),
            outputs: Vec::new(),
        }
    }

    /// Module-scope code the body's function can use.
    pub fn module(mut self, code: impl Into<String>) -> Self {
        self.module = Some(code.into());
        self
    }

    pub fn input(mut self, name: &str, ty: WgslType) -> Self {
        self.inputs.push((name.to_owned(), ty));
        self
    }

    pub fn output(mut self, name: &str, ty: WgslType) -> Self {
        self.outputs.push((name.to_owned(), ty));
        self
    }
}

/// A Custom Compute node: its code, named inputs, and the textures and buffers it writes.
pub struct CustomCompute {
    custom: CustomWgsl,
    items: Vec<KernelItem>,
    settings: BTreeMap<String, String>,
    domain: Option<String>,
    domain_size: Option<Operand>,
}

struct KernelItem {
    label: String,
    ty: WgslType,
    held: Held,
}

enum Held {
    Texture {
        format: TextureFormat,
        size: Option<Size>,
    },
    Buffer {
        mode: BufferMode,
        length: Option<Operand>,
    },
}

impl CustomCompute {
    pub fn new(code: impl Into<String>) -> Self {
        Self {
            custom: CustomWgsl::new(code),
            items: Vec::new(),
            settings: BTreeMap::new(),
            domain: None,
            domain_size: None,
        }
    }

    /// Module-scope code the body can use.
    pub fn module(mut self, code: impl Into<String>) -> Self {
        self.custom = self.custom.module(code);
        self
    }

    /// A texture, a buffer, or a value that's the same for the whole frame.
    pub fn input(mut self, name: &str, ty: WgslType) -> Self {
        self.custom = self.custom.input(name, ty);
        self
    }

    /// A texture the code writes: a variable of type `ty` it sets, kept as `format`.
    /// Without a size it's the canvas'.
    pub fn output(
        mut self,
        name: &str,
        ty: WgslType,
        format: TextureFormat,
        size: Option<Size>,
    ) -> Self {
        self.items.push(KernelItem {
            label: name.to_owned(),
            ty,
            held: Held::Texture { format, size },
        });
        self
    }

    /// A buffer the code writes, of `element`s. Without a length it has the default one.
    pub fn buffer(
        mut self,
        name: &str,
        element: BufferElement,
        mode: BufferMode,
        length: Option<Operand>,
    ) -> Self {
        self.items.push(KernelItem {
            label: name.to_owned(),
            ty: element.ty(),
            held: Held::Buffer { mode, length },
        });
        self
    }

    /// The texels the dispatch covers, as a vec2i, instead of an output's.
    pub fn domain_size(mut self, size: Operand) -> Self {
        self.domain_size = Some(size);
        self
    }

    /// The workgroup and the texels it covers (both as `WxH`, the model's values), and the
    /// output the dispatch covers, the first without one.
    pub fn dispatch(mut self, workgroup: &str, texels: &str, domain: Option<&str>) -> Self {
        self.settings
            .insert(WORKGROUP_SETTING.to_owned(), workgroup.to_owned());
        self.settings
            .insert(TEXELS_SETTING.to_owned(), texels.to_owned());
        self.domain = domain.map(str::to_owned);
        self
    }
}

/// The size of a texture: a scale of `like`'s (or of the canvas, without
/// one), or a size in pixels.
#[derive(Clone, Copy, Debug)]
pub enum Size {
    Scale {
        scale: Operand,
        like: Option<Operand>,
    },
    Pixels(Operand),
}

/// A state item of a zone: its label, type and the value it starts as. In a
/// Repeat Passes or simulation zone, its texture's format and size too.
pub struct RepeatItem {
    label: String,
    ty: HandleType,
    /// `None` for a texture that starts transparent black: the input is left unlinked.
    initial: Option<Operand>,
    format: Option<TextureFormat>,
    size: Option<Size>,
    mode: Option<BufferMode>,
    length: Option<Operand>,
}

impl RepeatItem {
    pub fn new(
        label: impl Into<String>,
        ty: impl Into<HandleType>,
        initial: impl Into<Operand>,
    ) -> Self {
        Self {
            label: label.into(),
            ty: ty.into(),
            initial: Some(initial.into()),
            format: None,
            size: None,
            mode: None,
            length: None,
        }
    }

    /// An item with no initial value: its input stays unlinked, which a texture reads as transparent black.
    pub fn unlinked(label: impl Into<String>, ty: impl Into<HandleType>) -> Self {
        Self {
            label: label.into(),
            ty: ty.into(),
            initial: None,
            format: None,
            size: None,
            mode: None,
            length: None,
        }
    }

    pub fn format(mut self, format: TextureFormat) -> Self {
        self.format = Some(format);
        self
    }

    pub fn size(mut self, size: Size) -> Self {
        self.size = Some(size);
        self
    }

    /// How a compute zone's buffer item is written, `write` unless given.
    pub fn mode(mut self, mode: BufferMode) -> Self {
        self.mode = Some(mode);
        self
    }

    /// The elements of a compute zone's buffer item.
    pub fn length(mut self, length: impl Into<Operand>) -> Self {
        self.length = Some(length.into());
        self
    }
}

/// An item of a Render Texture: the value it draws, and the type and format of its texture.
pub struct RenderItem {
    label: String,
    value: Operand,
    ty: WgslType,
    format: TextureFormat,
}

impl RenderItem {
    pub fn new(label: impl Into<String>, value: impl Into<Operand>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            ty: WgslType::Vec4f,
            format: DEFAULT_RENDER_FORMAT,
        }
    }

    /// The type of the value drawn, when it isn't a `vec4f`.
    pub fn ty(mut self, ty: WgslType) -> Self {
        self.ty = ty;
        self
    }

    pub fn format(mut self, format: TextureFormat) -> Self {
        self.format = format;
        self
    }
}

/// How a Render Texture sizes its textures: in `pixels` if given, else at
/// `scale` of `like`'s texture (of the canvas, without one).
#[derive(Default)]
pub struct RenderOptions {
    pub pixels: Option<Operand>,
    pub scale: Option<Operand>,
    pub like: Option<Operand>,
    pub mips: bool,
    /// The node's own label.
    pub label: Option<String>,
}

/// A zone being described between `start_zone` and `close_zone`.
pub struct OpenZone {
    kind: ZoneKind,
    /// The index the zone's first node has: its items' ids are derived from it.
    zone: usize,
    input: u32,
    output: u32,
    iteration: Ref,
    state: Vec<(String, Ref)>,
    items: Vec<ZoneItem>,
}

impl OpenZone {
    /// The index of the iteration being run (or the seconds since the last step).
    pub fn iteration(&self) -> Ref {
        self.iteration
    }

    /// The value of the item `label` at the start of the iteration, if the zone has it.
    pub fn state(&self, label: &str) -> Option<Ref> {
        self.state.iter().find(|(l, _)| l == label).map(|(_, r)| *r)
    }
}

/// The body of a repeat zone: the iteration and the items' values, and what
/// each item becomes next.
pub struct RepeatBody<'g> {
    g: &'g GroupBuilder<'g>,
    iteration: Ref,
    items: Vec<(String, Ref)>,
    next: RefCell<Vec<(String, Operand)>>,
}

impl RepeatBody<'_> {
    /// The index of the iteration being run.
    pub fn iteration(&self) -> Ref {
        self.iteration
    }

    /// The value of the item `label` at the start of the iteration.
    pub fn state(&self, label: &str) -> Ref {
        match self.items.iter().find(|(l, _)| l == label) {
            Some((_, r)) => *r,
            None => {
                self.g
                    .err(ErrorKind::Invalid(format!("no repeat item \"{label}\"")));
                Ref::INVALID
            }
        }
    }

    /// The value of the item `label` for the next iteration.
    pub fn set(&self, label: &str, operand: impl Into<Operand>) {
        self.next
            .borrow_mut()
            .push((label.to_owned(), operand.into()));
    }
}

/// The items of a repeat zone as it leaves it.
pub struct Repeated<'g> {
    g: &'g GroupBuilder<'g>,
    items: Vec<(String, Ref)>,
}

impl Repeated<'_> {
    /// The final value of the item `label`.
    pub fn get(&self, label: &str) -> Ref {
        match self.items.iter().find(|(l, _)| l == label) {
            Some((_, r)) => *r,
            None => {
                self.g
                    .err(ErrorKind::Invalid(format!("no repeat item \"{label}\"")));
                Ref::INVALID
            }
        }
    }
}

/// Where a socket reads from, as the builder made it: a node's output, or a group input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// The output `handle` of the node `node`.
    Node { node: String, handle: String },
    /// The group input whose handle id is `handle`.
    Input { handle: String },
    /// A socket whose creation failed; the error is already recorded.
    Invalid,
}

/// The nodes and links described so far, as they are. Unlike `finish`, a link
/// from an output to several inputs stays a link from that output.
pub struct Raw {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub errors: Vec<String>,
}

/// What a described group has become.
pub struct Finished {
    pub document: GraphDocument,
    pub dependencies: Vec<String>,
    pub input_keys: Vec<(String, String)>,
    pub output_keys: Vec<(String, String)>,
}

/// Describes one group: its interface and nodes. Mistakes are collected and
/// reported together when the group is built, never panicking.
pub struct GroupBuilder<'r> {
    id: String,
    resolver: Resolver<'r>,
    state: RefCell<State>,
}

impl<'r> GroupBuilder<'r> {
    pub fn new(id: &str, resolver: Resolver<'r>) -> Self {
        Self {
            id: id.to_owned(),
            resolver,
            state: RefCell::new(State::default()),
        }
    }

    fn err(&self, error: ErrorKind) {
        self.state.borrow_mut().errors.push(error);
    }

    /// Records a mistake the caller found, reported with the group's others.
    pub fn invalid(&self, message: impl Into<String>) {
        self.err(ErrorKind::Invalid(message.into()));
    }

    /// How many nodes and links the group has so far.
    pub fn element_counts(&self) -> (usize, usize) {
        let state = self.state.borrow();
        (state.nodes.len(), state.edges.len())
    }

    /// The ids of the nodes and links added since `element_counts` gave `(nodes, links)`.
    pub fn element_ids_since(&self, (nodes, links): (usize, usize)) -> (Vec<String>, Vec<String>) {
        let state = self.state.borrow();
        let nodes = state.nodes[nodes.min(state.nodes.len())..]
            .iter()
            .map(|n| n.node.id.clone())
            .collect();
        let links = state.edges[links.min(state.edges.len())..]
            .iter()
            .map(|e| e.id.clone())
            .collect();
        (nodes, links)
    }

    /// How many errors the group has so far.
    pub fn error_count(&self) -> usize {
        self.state.borrow().errors.len()
    }

    /// The errors recorded since `error_count` gave `from`, as messages.
    pub fn errors_since(&self, from: usize) -> Vec<String> {
        let state = self.state.borrow();
        state.errors[from.min(state.errors.len())..]
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    /// Makes `definition` known to type queries under `id`: a group this one
    /// calls that isn't in the library.
    pub fn know(&self, id: &str, definition: Arc<GraphDocument>) {
        self.state
            .borrow_mut()
            .known
            .push((id.to_owned(), definition));
    }

    /// The model of the group built so far, from nothing.
    fn build_model(&self, state: &State) -> GraphModel {
        let mut document = GraphDocument::from_parts(
            state.nodes.iter().map(|rec| rec.node.clone()).collect(),
            state.edges.clone(),
        );
        document.inputs = state.inputs.clone();
        document.outputs = state.outputs.clone();
        document.type_variables = state.type_variables.clone();
        document.defaults = state.defaults.clone();
        let mut project = GraphProject::default();
        for (id, definition) in &state.known {
            project
                .definitions
                .insert_shared(id.clone(), Arc::clone(definition));
        }
        project.definitions.insert(ROOT_ID.to_owned(), document);
        // A group that differs from the library's version shares its node ids,
        // so that version is left out, as this group's own is.
        let replaced: Vec<&str> = state
            .known
            .iter()
            .filter(|(reference, _)| library::entry_for_ref(reference).is_none())
            .map(|(reference, _)| reference.split('@').next().unwrap_or_default())
            .chain([self.id.as_str()])
            .collect();
        GraphModel::with_ids_replacing(project, IdSource::sequential(), &replaced)
    }

    /// Brings the model the type queries ask up to the group built so far.
    fn refresh_model(&self, state: &mut State) {
        let known = state.known.len();
        let State {
            nodes,
            edges,
            inputs,
            outputs,
            type_variables,
            defaults,
            types,
            ..
        } = state;
        let Some(held) = types.as_mut().filter(|held| held.known == known) else {
            let model = self.build_model(state);
            state.nodes.touched.clear();
            state.types = Some(TypeModel {
                model,
                known,
                nodes: state.nodes.len(),
                edges: state.edges.len(),
            });
            return;
        };
        let touched = std::mem::take(&mut nodes.touched);
        let root = held.model.root();
        let changed = nodes.len() != held.nodes
            || edges.len() != held.edges
            || touched
                .iter()
                .any(|&at| root.nodes().get(at) != Some(&nodes[at].node))
            || root.inputs != *inputs
            || root.outputs != *outputs
            || root.type_variables != *type_variables
            || root.defaults != *defaults;
        if !changed {
            return;
        }
        let (held_nodes, held_edges) = (held.nodes, held.edges);
        held.model.edit_root_for_types(|root| {
            for &at in touched.iter().filter(|&&at| at < held_nodes) {
                let node = &nodes[at].node;
                if root.nodes().get(at) != Some(node) {
                    root.edit_node(&node.id, |held| *held = node.clone());
                }
            }
            root.add_nodes(nodes[held_nodes..].iter().map(|rec| rec.node.clone()));
            root.add_edges(edges[held_edges..].iter().cloned());
            if root.inputs != *inputs
                || root.outputs != *outputs
                || root.type_variables != *type_variables
                || root.defaults != *defaults
            {
                root.edit_meta(|meta| {
                    meta.inputs.clone_from(inputs);
                    meta.outputs.clone_from(outputs);
                    meta.type_variables.clone_from(type_variables);
                    meta.defaults.clone_from(defaults);
                });
            }
        });
        held.nodes = nodes.len();
        held.edges = edges.len();
    }

    /// The type of a socket as the core infers it for the group built so far.
    /// `None` for a group input typed by a type variable, which no socket
    /// resolves until its variable is bound.
    pub fn type_of(&self, socket: Ref) -> Option<WgslType> {
        let mut state = self.state.borrow_mut();
        if socket.node == Ref::GROUP_INPUT_NODE {
            let id = state.handle(socket)?;
            let input = state.inputs.iter().find(|h| h.id == id)?;
            return match &input.ty {
                HandleType::Fixed(ty) => Some(*ty),
                _ => None,
            };
        }
        let node = state.nodes.get(socket.node as usize)?.node.id.clone();
        let handle = state.handle(socket)?.to_owned();
        self.refresh_model(&mut state);
        let held = state.types.as_ref()?;
        let found = held.model.resolve_output_handle_type(&node, &handle);
        if VERIFY_TYPES.get() {
            let scratch = self
                .build_model(&state)
                .resolve_output_handle_type(&node, &handle);
            assert_eq!(
                found, scratch,
                "the type of {node}/{handle} differs from the one worked out from nothing"
            );
        }
        Some(found)
    }

    // ── Interface ────────────────────────────────────────────────────────

    /// A type the sockets typed with it share, decided per group node among `types`.
    pub fn type_variable(&self, key: &str, name: &str, types: &[WgslType]) -> TypeVar {
        let id = stable_id(&format!("{}/type/{key}", self.id));
        let mut state = self.state.borrow_mut();
        if state.type_variables.iter().any(|v| v.id == id) {
            state.errors.push(ErrorKind::Duplicate {
                what: "type variable",
                key: key.to_owned(),
            });
        } else {
            state.type_variables.push(TypeVariable {
                id: id.clone(),
                key: Some(key.to_owned()),
                name: name.to_owned(),
                types: types.to_vec(),
            });
        }
        TypeVar { id }
    }

    fn add_input(&self, key: &str, input: Input) -> (String, Ref) {
        let id = handle_id(&self.id, true, key);
        let mut state = self.state.borrow_mut();
        if state.input_keys.iter().any(|(k, _)| k == key) {
            state.errors.push(ErrorKind::Duplicate {
                what: "input",
                key: key.to_owned(),
            });
        }
        state.input_keys.push((key.to_owned(), id.clone()));
        let mut handle = GroupHandleDef::new(
            id.clone(),
            input.label.unwrap_or_else(|| key.to_owned()),
            input.ty,
        );
        handle.key = Some(key.to_owned());
        handle.variants = input.variants;
        handle.compiled = input.compiled.then_some(true);
        handle.owner = input.owner;
        handle.type_owner = input.type_owner;
        handle.variants_by = input.variants_by;
        handle.min = input.min;
        handle.max = input.max;
        handle.display = input.display;
        state.inputs.push(handle);
        if let Some(default) = input.default {
            state.defaults.insert(id.clone(), default);
        }
        let socket = Ref {
            node: Ref::GROUP_INPUT_NODE,
            handle: state.intern(&id),
        };
        (id, socket)
    }

    /// An input of the group, linked from the Group Input node of wherever it's used.
    pub fn input(&self, key: &str, input: impl Into<Input>) -> Ref {
        self.add_input(key, input.into()).1
    }

    /// An enum input: made with `Input::enumeration` or `Input::toggle`.
    pub fn enum_input(&self, key: &str, input: Input) -> EnumRef {
        let variants = input.variants.clone();
        let (handle, socket) = self.add_input(key, input);
        let Some(variants) = variants else {
            self.err(ErrorKind::NotEnum(key.to_owned()));
            return EnumRef {
                socket,
                handle,
                variants: Vec::new(),
            };
        };
        EnumRef {
            socket,
            handle,
            variants,
        }
    }

    /// An output of the group fed by `source`.
    pub fn output(&self, key: &str, source: impl Into<Operand>, output: impl Into<Output>) {
        let (output, source): (Output, Operand) = (output.into(), source.into());
        let id = handle_id(&self.id, false, key);
        let source = self.settle_one(key, &output.ty, source);
        let mut state = self.state.borrow_mut();
        if state.output_keys.iter().any(|(k, _)| k == key) {
            state.errors.push(ErrorKind::Duplicate {
                what: "output",
                key: key.to_owned(),
            });
        }
        state.output_keys.push((key.to_owned(), id.clone()));
        let mut handle = GroupHandleDef::new(
            id.clone(),
            output.label.unwrap_or_else(|| key.to_owned()),
            output.ty,
        );
        handle.key = Some(key.to_owned());
        state.outputs.push(handle);
        let boundary = state.boundary(&self.id, false);
        state.feed(&self.id, boundary, &id, source);
    }

    /// An operand for a socket of a declared type, as it's fed.
    fn settle_one(&self, key: &str, ty: &HandleType, operand: Operand) -> Operand {
        // A type variable is decided by what else binds it.
        let Some(declared) = Declared::of(key, ty, &[]) else {
            return operand;
        };
        let declared = [(key.to_owned(), declared)];
        match self.settle_declared(&declared, vec![(key.to_owned(), operand)]) {
            Ok(feeds) => feeds.first().map_or(operand, |(_, op)| *op),
            Err(error) => {
                self.err(error);
                operand
            }
        }
    }

    /// An output no value is linked to: declared with its type, and left unlinked.
    pub fn output_unlinked(&self, key: &str, output: impl Into<Output>) {
        let output: Output = output.into();
        let id = handle_id(&self.id, false, key);
        let mut state = self.state.borrow_mut();
        if state.output_keys.iter().any(|(k, _)| k == key) {
            state.errors.push(ErrorKind::Duplicate {
                what: "output",
                key: key.to_owned(),
            });
        }
        state.output_keys.push((key.to_owned(), id.clone()));
        let mut handle = GroupHandleDef::new(
            id,
            output.label.unwrap_or_else(|| key.to_owned()),
            output.ty,
        );
        handle.key = Some(key.to_owned());
        state.outputs.push(handle);
    }

    // ── Nodes ────────────────────────────────────────────────────────────

    /// A node of the registered type `node_type`, to feed and configure.
    pub fn node(&self, node_type: &str) -> NodeBuilder<'_> {
        NodeBuilder::new(self, node_type)
    }

    /// A node of `node_type` fed `operands` in the order its inputs are declared.
    pub fn op(&self, node_type: &str, operands: impl Operands) -> Node<'_> {
        self.node(node_type).args(operands).add()
    }

    /// A node of the group `target`, fed by input key; its outputs are by key too.
    pub fn call(&self, target: &str) -> NodeBuilder<'_> {
        let mut builder = NodeBuilder::new(self, target);
        builder.call = true;
        builder
    }

    /// A node of the group `group`, which the caller describes by its ref and
    /// keys, so the builder needn't resolve it.
    pub fn call_resolved(&self, group: ResolvedGroup) -> NodeBuilder<'_> {
        let mut builder = NodeBuilder::new(self, &group.reference.clone());
        builder.call = true;
        builder.resolved = Some(group);
        builder
    }

    /// The output `name` of the node `socket` belongs to.
    pub fn output_of(&self, socket: Ref, name: &str) -> Ref {
        if socket.node == Ref::INVALID.node || socket.node == Ref::GROUP_INPUT_NODE {
            return Ref::INVALID;
        }
        Node {
            g: self,
            index: socket.node,
        }
        .out(name)
    }

    /// A Declare node holding `value` as a `ty` (a scalar fills every component).
    pub fn constant(&self, ty: WgslType, value: impl Into<InputValue>) -> Node<'_> {
        let r = self.state.borrow_mut().constant(&self.id, ty, value.into());
        let index = r.node;
        Node { g: self, index }
    }

    /// A `ty` vector (or scalar) made of `components`.
    pub fn vec(&self, ty: WgslType, components: impl Operands) -> Node<'_> {
        self.node("declare")
            .typed("declare", ty)
            .args(components)
            .add()
    }

    /// Give a node a name, shown instead of its type's.
    pub fn label<'g>(&'g self, node: Node<'g>, label: &str) -> Node<'g> {
        if let Some(rec) = self.state.borrow_mut().nodes.get_mut(node.index as usize) {
            rec.node.data.label = Some(label.to_owned());
        }
        node
    }

    /// States how the editor draws the node `at` is an output of, when it's one of those
    /// added after the first `since` (see `element_counts`). Returns whether it is.
    pub fn show(&self, at: Ref, shown: Shown, since: usize) -> bool {
        if at == Ref::INVALID || (at.node as usize) < since {
            return false;
        }
        match self.state.borrow_mut().nodes.get_mut(at.node as usize) {
            Some(rec) => {
                apply_shown(&mut rec.node.data, shown);
                true
            }
            None => false,
        }
    }

    /// Names the node `at` is an output of, when it's one of those added after the first
    /// `since` (see `element_counts`). Returns whether it is.
    pub fn label_made(&self, at: Ref, label: &str, since: usize) -> bool {
        if at == Ref::INVALID || (at.node as usize) < since {
            return false;
        }
        match self.state.borrow_mut().nodes.get_mut(at.node as usize) {
            Some(rec) => {
                rec.node.data.label = Some(label.to_owned());
                true
            }
            None => false,
        }
    }

    /// States the labels of a zone's two nodes, and how the editor draws each.
    pub fn show_zone(&self, open: &OpenZone, input: ZoneNode, output: ZoneNode) {
        let mut state = self.state.borrow_mut();
        for (index, stated) in [(open.input, input), (open.output, output)] {
            if let Some(rec) = state.nodes.get_mut(index as usize) {
                if let Some(label) = stated.label {
                    rec.node.data.label = Some(label);
                }
                apply_shown(&mut rec.node.data, stated.shown);
            }
        }
    }

    /// A reroute passing `source` on.
    pub fn reroute(&self, source: impl Into<Operand>) -> Node<'_> {
        self.raw_reroute(None, source.into())
    }

    /// A reroute named `label` passing `source` on, its links drawn as tags:
    /// for a value used far from where it's computed.
    pub fn wireless(&self, label: &str, source: impl Into<Operand>) -> Node<'_> {
        self.raw_reroute(Some(label), source.into())
    }

    fn raw_reroute(&self, label: Option<&str>, source: Operand) -> Node<'_> {
        let mut state = self.state.borrow_mut();
        let data = NodeData {
            label: label.map(str::to_owned),
            ..Default::default()
        };
        let frame = state.frames.last().cloned();
        let index = state.add_node(
            &self.id,
            REROUTE,
            data,
            None,
            frame,
            (
                vec![Socket::plain("in")],
                vec![Socket::plain("out")],
                Vec::new(),
            ),
        );
        state.feed(&self.id, index, "in", source);
        Node { g: self, index }
    }

    /// The case of `cases` (by component count, one to four) `value`'s type picks.
    pub fn width_switch(&self, value: impl Into<Operand>, cases: impl Operands) -> Node<'_> {
        self.width_switch_with(None, value.into(), cases.into_operands())
    }

    /// Like `width_switch`, converting every case to `ty`.
    pub fn width_switch_as(
        &self,
        ty: WgslType,
        value: impl Into<Operand>,
        cases: impl Operands,
    ) -> Node<'_> {
        self.width_switch_with(Some(ty), value.into(), cases.into_operands())
    }

    fn width_switch_with(
        &self,
        ty: Option<WgslType>,
        value: Operand,
        cases: Vec<Operand>,
    ) -> Node<'_> {
        let mut builder = NodeBuilder::new(self, WIDTH_SWITCH);
        builder.allow_own = true;
        builder = builder.input(WIDTH_SWITCH_VALUE, value);
        for (i, operand) in cases.into_iter().enumerate() {
            let handle = case_handle(i as i64 + 1);
            if let Some(ty) = ty {
                builder = builder.typed(&handle, ty);
            }
            builder = builder.input(&handle, operand);
        }
        builder.add()
    }

    /// A node picking by the enum input `selector`'s variant.
    pub fn match_on(&self, selector: &EnumRef) -> Switch<'_> {
        Switch {
            g: self,
            kind: SwitchKind::Match(selector.clone()),
            cases: Vec::new(),
            ty: None,
            partial: false,
        }
    }

    /// A node picking among cases (added with `case`, in order) by a runtime `index`, all of type `ty`.
    pub fn index_switch(&self, index: impl Into<Operand>, ty: WgslType) -> Switch<'_> {
        Switch {
            g: self,
            kind: SwitchKind::Index(index.into(), ty),
            cases: Vec::new(),
            ty: None,
            partial: false,
        }
    }

    /// A Custom WGSL node, its inputs fed by name.
    pub fn custom_wgsl<'a>(
        &self,
        custom: CustomWgsl,
        inputs: impl IntoIterator<Item = (&'a str, Operand)>,
    ) -> Node<'_> {
        if custom.inputs.iter().any(|(_, ty)| ty.is_buffer()) {
            self.invalid("only a Custom Compute node's code reads a buffer");
        }
        self.code_node(custom, inputs)
    }

    fn code_node<'a>(
        &self,
        custom: CustomWgsl,
        inputs: impl IntoIterator<Item = (&'a str, Operand)>,
    ) -> Node<'_> {
        let socket_id = |side: &str, name: &str| {
            stable_id(&format!(
                "{}/custom/{}/{side}/{name}",
                self.id,
                self.state.borrow().nodes.len()
            ))
        };
        let sockets = CustomSockets {
            inputs: custom
                .inputs
                .iter()
                .map(|(n, t)| HandleDef::new(socket_id("in", n), n.clone(), *t))
                .collect(),
            outputs: custom
                .outputs
                .iter()
                .map(|(n, t)| HandleDef::new(socket_id("out", n), n.clone(), *t))
                .collect(),
        };
        let data = NodeData {
            code: Some(custom.code),
            module: custom.module,
            sockets: Some(sockets.clone()),
            ..Default::default()
        };
        let named = |defs: &[HandleDef]| -> Vec<Socket> {
            defs.iter()
                .map(|h| Socket {
                    name: h.label.clone(),
                    handle: h.id.clone(),
                })
                .collect()
        };
        let sockets = (named(&sockets.inputs), named(&sockets.outputs), Vec::new());
        let mut state = self.state.borrow_mut();
        let frame = state.frames.last().cloned();
        let index = state.add_node(&self.id, CUSTOM_WGSL, data, None, frame, sockets);
        for (name, operand) in inputs {
            state.feed(&self.id, index, name, operand);
        }
        Node { g: self, index }
    }

    /// A Custom Compute node, its inputs fed by name.
    pub fn custom_compute<'a>(
        &self,
        kernel: CustomCompute,
        inputs: impl IntoIterator<Item = (&'a str, Operand)>,
    ) -> Node<'_> {
        let CustomCompute {
            custom,
            items,
            mut settings,
            domain,
            domain_size,
        } = kernel;
        let node = self.code_node(custom, inputs);
        let id = |label: &str| stable_id(&format!("{}/kernel/{}/{label}", self.id, node.index));
        let mut state = self.state.borrow_mut();
        let mut zone_items = Vec::with_capacity(items.len());
        let mut refused_mode = false;
        for item in items {
            let mut zone_item = ZoneItem::new(
                id(&item.label),
                item.label.clone(),
                HandleType::Fixed(item.ty),
            );
            state.nodes[node.index as usize].outputs.push(Socket {
                name: item.label,
                handle: zone_item.id.clone(),
            });
            match item.held {
                Held::Texture { format, size } => {
                    zone_item.format = Some(format.id().to_owned());
                    if let Some(size) = size {
                        let mode = self.size_item(&mut state, node.index, &zone_item.id, size);
                        zone_item.size = Some(mode.id().to_owned());
                    }
                }
                Held::Buffer { mode, length } => {
                    if !BufferElement::of(item.ty).is_some_and(|e| mode.takes(e)) {
                        refused_mode = true;
                    }
                    zone_item.buffer = Some(mode);
                    let handle = buffer_length_handle(&zone_item.id);
                    state.nodes[node.index as usize]
                        .inputs
                        .push(Socket::plain(&handle));
                    if let Some(length) = length {
                        state.feed(&self.id, node.index, &handle, length);
                    }
                }
            }
            zone_items.push(zone_item);
        }
        if has_domain_size(&zone_items, domain_size.is_some().then_some(DOMAIN_OF_SIZE)) {
            state.nodes[node.index as usize]
                .inputs
                .push(Socket::plain(DOMAIN_SIZE_HANDLE));
        }
        if let Some(size) = domain_size {
            state.feed(&self.id, node.index, DOMAIN_SIZE_HANDLE, size);
            settings.insert(DOMAIN_SETTING.to_owned(), DOMAIN_OF_SIZE.to_owned());
        }
        if let Some(label) = domain {
            settings.insert(DOMAIN_SETTING.to_owned(), id(&label));
        }
        let ids: Vec<&str> = zone_items
            .iter()
            .filter(|i| i.buffer.is_none())
            .map(|i| i.id.as_str())
            .collect();
        let refused = check_compute_settings(&settings, &ids).err();
        let rec = &mut state.nodes[node.index as usize].node;
        rec.node_type = CUSTOM_COMPUTE.to_owned();
        rec.data.settings = settings;
        rec.data.items = Some(zone_items);
        let named = has_valid_compute_names(&rec.data);
        drop(state);
        if !named {
            self.invalid(
                "a Custom Compute node's inputs and outputs each need a name of their own, which its code isn't given already",
            );
        }
        if let Some(reason) = refused {
            self.invalid(reason);
        }
        if refused_mode {
            self.invalid("a buffer's atomic mode takes i32 or u32 elements");
        }
        node
    }

    // ── Organisation ─────────────────────────────────────────────────────

    /// A frame around the nodes `body` adds (nested frames included),
    /// returning what `body` does. Group inputs used and outputs given inside
    /// a top-level frame come from Group Input and Group Output nodes of its own.
    pub fn frame<T>(&self, frame: impl Into<Frame>, body: impl FnOnce() -> T) -> T {
        self.begin_frame(frame);
        let result = body();
        self.end_frame();
        result
    }

    /// Opens a frame: the nodes added until `end_frame` are in it.
    pub fn begin_frame(&self, frame: impl Into<Frame>) {
        let frame: Frame = frame.into();
        {
            let mut state = self.state.borrow_mut();
            let mut data = NodeData {
                label: frame.label,
                ..Default::default()
            };
            set_frame_note(&mut data, frame.note.as_deref());
            set_frame_tint(&mut data, frame.tint);
            data.hide_unlinked = frame.hide_unlinked;
            let parent = state.frames.last().cloned();
            let index = state.add_node(
                &self.id,
                LAYOUT_FRAME,
                data,
                None,
                parent,
                (Vec::new(), Vec::new(), Vec::new()),
            );
            let id = state.nodes.get(index as usize).map(|r| r.node.id.clone());
            state.frames.extend(id);
        }
    }

    /// Closes the frame `begin_frame` opened.
    pub fn end_frame(&self) {
        self.state.borrow_mut().frames.pop();
    }

    // ── Zones ────────────────────────────────────────────────────────────

    /// A repeat zone running `iterations` times, carrying `items`: `body`
    /// gets the iteration and the items' current values and sets their next
    /// ones. Returns the items' final values.
    pub fn repeat(
        &self,
        iterations: impl Into<Operand>,
        items: Vec<RepeatItem>,
        body: impl FnOnce(&RepeatBody<'_>),
    ) -> Repeated<'_> {
        self.zone(ZoneKind::Repeat, Some(iterations.into()), items, body)
    }

    /// A Repeat Passes zone: its passes run `iterations` times, each item kept
    /// in a texture between them. An item's size is read on every iteration;
    /// with none, it's the canvas' size.
    pub fn repeat_passes(
        &self,
        iterations: impl Into<Operand>,
        items: Vec<RepeatItem>,
        body: impl FnOnce(&RepeatBody<'_>),
    ) -> Repeated<'_> {
        self.zone(ZoneKind::Passes, Some(iterations.into()), items, body)
    }

    /// A simulation zone: its step runs once a frame, each item kept per pixel
    /// from frame to frame. `body` gets the seconds since the previous step as
    /// its clock; the group's outputs take the values the frame ends with.
    pub fn simulation(
        &self,
        items: Vec<RepeatItem>,
        body: impl FnOnce(&RepeatBody<'_>),
    ) -> Repeated<'_> {
        self.zone(ZoneKind::Simulation, None, items, body)
    }

    /// A Render Texture drawing `items` into textures of one size. Returns
    /// each item's texture.
    pub fn render_texture(&self, items: Vec<RenderItem>, options: RenderOptions) -> Repeated<'_> {
        let mut state = self.state.borrow_mut();
        let node = state.nodes.len();
        let zone_items: Vec<ZoneItem> = items
            .iter()
            .map(|item| {
                let id = stable_id(&format!("{}/render/{node}/{}", self.id, item.label));
                let mut zone_item =
                    ZoneItem::new(id, item.label.clone(), HandleType::Fixed(item.ty));
                zone_item.format = Some(item.format.id().to_owned());
                zone_item
            })
            .collect();
        let mode = if options.pixels.is_some() {
            "pixels"
        } else {
            "scale"
        };
        let mut data = NodeData {
            items: Some(zone_items.clone()),
            label: options.label.clone(),
            ..Default::default()
        };
        data.settings.insert("mode".to_owned(), mode.to_owned());
        data.settings.insert(
            "mips".to_owned(),
            if options.mips { "on" } else { "off" }.to_owned(),
        );
        let sockets = sockets_of(&build_render_texture_descriptor(&data));
        let frame = state.frames.last().cloned();
        let index = state.add_node(&self.id, RENDER_TEXTURE, data, None, frame, sockets);
        for (item, def) in items.iter().zip(&zone_items) {
            state.feed(&self.id, index, &def.id, item.value);
        }
        for (key, value) in [
            (RENDER_PIXELS, options.pixels),
            (RENDER_SCALE, options.scale),
            (RENDER_LIKE, options.like),
        ] {
            if let Some(value) = value {
                state.feed(&self.id, index, key, value);
            }
        }
        let results = zone_items
            .iter()
            .map(|def| {
                let handle = state.intern(&def.id);
                (
                    def.label.clone(),
                    Ref {
                        node: index,
                        handle,
                    },
                )
            })
            .collect();
        Repeated {
            g: self,
            items: results,
        }
    }

    /// The zone of `kind`: its input and output nodes, the items, and the body.
    fn zone(
        &self,
        kind: ZoneKind,
        iterations: Option<Operand>,
        items: Vec<RepeatItem>,
        body: impl FnOnce(&RepeatBody<'_>),
    ) -> Repeated<'_> {
        let open = self.open_zone(kind, iterations, items);
        let repeat_body = RepeatBody {
            g: self,
            iteration: open.iteration,
            items: open.state.clone(),
            next: RefCell::new(Vec::new()),
        };
        body(&repeat_body);
        let next = repeat_body.next.into_inner();
        self.close_zone(open, next)
    }

    /// Marks an open repeat zone as unrolled: its body is emitted once per
    /// iteration, when its count is fixed when compiling. Only a repeat zone can be.
    pub fn unroll_zone(&self, open: &OpenZone) {
        let mut state = self.state.borrow_mut();
        if open.kind != ZoneKind::Repeat {
            state.errors.push(ErrorKind::Invalid(
                "only a repeat zone can be unrolled: a passes or simulation zone steps once per pass or frame".to_owned(),
            ));
            return;
        }
        state.nodes[open.input as usize].node.data.unroll = Some(true);
    }

    /// Caps a repeat zone's iteration count at `max`.
    pub fn cap_zone(&self, open: &OpenZone, max: u32) {
        let mut state = self.state.borrow_mut();
        if open.kind != ZoneKind::Repeat {
            state.errors.push(ErrorKind::Invalid(
                "only a repeat zone has a maximum iteration count".to_owned(),
            ));
            return;
        }
        state.nodes[open.input as usize].node.data.max_iterations = Some(max);
    }

    /// Opens a zone of `kind` (repeat, passes or simulation): its nodes and
    /// items, whose values its body reads and sets until `close_zone`.
    pub fn open_zone(
        &self,
        kind: ZoneKind,
        iterations: Option<Operand>,
        items: Vec<RepeatItem>,
    ) -> OpenZone {
        let mut open = self.start_zone(kind, iterations);
        for item in items {
            self.zone_item(&mut open, item);
        }
        open
    }

    /// Starts a zone of `kind`: its input and output nodes and its clock. Its
    /// items are added with `zone_item`, before the body reads them.
    pub fn start_zone(&self, kind: ZoneKind, iterations: Option<Operand>) -> OpenZone {
        let (input_type, output_type) = kind.boundaries();
        let clock = match kind {
            ZoneKind::Simulation => DELTA_TIME_HANDLE,
            ZoneKind::Compute => TEXEL_HANDLE,
            _ => ITERATION_HANDLE,
        };
        let input_outputs = if kind == ZoneKind::Compute {
            vec![Socket::plain(TEXEL_HANDLE), Socket::plain(UV_HANDLE)]
        } else {
            vec![Socket::plain(clock)]
        };
        let mut state = self.state.borrow_mut();
        let zone = state.nodes.len();
        let frame = state.frames.last().cloned();
        let output = state.add_node(
            &self.id,
            output_type,
            NodeData::default(),
            None,
            frame.clone(),
            (Vec::new(), Vec::new(), Vec::new()),
        );
        let output_id = state.nodes[output as usize].node.id.clone();
        let input_data = NodeData {
            paired_output: Some(output_id),
            ..Default::default()
        };
        let input_inputs = if iterations.is_some() {
            vec![Socket::plain(ITERATIONS_HANDLE)]
        } else {
            Vec::new()
        };
        let input = state.add_node(
            &self.id,
            input_type,
            input_data,
            None,
            frame,
            (input_inputs, input_outputs, Vec::new()),
        );
        if let Some(iterations) = iterations {
            state.feed(&self.id, input, ITERATIONS_HANDLE, iterations);
        }
        let iteration = Ref {
            node: input,
            handle: state.intern(clock),
        };
        OpenZone {
            kind,
            zone,
            input,
            output,
            iteration,
            state: Vec::new(),
            items: Vec::new(),
        }
    }

    /// Adds an item to an open zone: its size is fed to the zone's nodes, and
    /// its initial value to its input. Returns the item's value at the start of
    /// an iteration.
    pub fn zone_item(&self, open: &mut OpenZone, item: RepeatItem) -> Ref {
        let id = stable_id(&format!("{}/zone/{}/{}", self.id, open.zone, item.label));
        let size = item.size;
        let (input, output) = (open.input, open.output);
        let initial = item
            .initial
            .map(|initial| self.settle_one(&item.label, &item.ty, initial));
        let mut state = self.state.borrow_mut();
        let mut zone_item = ZoneItem::new(id.clone(), item.label.clone(), item.ty.clone());
        zone_item.format = item.format.map(|f| f.id().to_owned());
        let buffer = item.ty.fixed().is_some_and(WgslType::is_buffer);
        if item.mode.is_some() || (item.length.is_some() && !buffer) {
            self.invalid(format!(
                "zone item \"{}\" takes a length only as a buffer, and no mode",
                item.label
            ));
        }
        if buffer && (item.format.is_some() || size.is_some()) {
            self.invalid(format!(
                "buffer item \"{}\" has a length, not a format or size",
                item.label
            ));
        }
        // The node holding the items' sizes and lengths.
        let size_node = if open.kind == ZoneKind::Passes {
            output
        } else {
            input
        };
        for node in [input, output] {
            let rec = &mut state.nodes[node as usize];
            rec.inputs.push(Socket::plain(&id));
            rec.outputs.push(Socket::plain(&id));
        }
        if buffer {
            let handle = buffer_length_handle(&id);
            state.nodes[size_node as usize]
                .inputs
                .push(Socket::plain(&handle));
            if let Some(length) = item.length {
                state.feed(&self.id, size_node, &handle, length);
            }
        }
        if let Some(size) = size {
            let mode = self.size_item(&mut state, size_node, &id, size);
            zone_item.size = Some(mode.id().to_owned());
        }
        if let Some(initial) = initial {
            state.feed(&self.id, input, &id, initial);
        }
        open.items.push(zone_item);
        state.nodes[output as usize].node.data.items = Some(open.items.clone());
        let handle = state.intern(&id);
        let value = Ref {
            node: input,
            handle,
        };
        open.state.push((item.label, value));
        value
    }

    /// Adds an item to an open compute zone: the dispatch writes it from the value
    /// `close_zone` is given for it. Takes no initial value. A buffer type makes a
    /// buffer item, any other a texture, one texel per invocation, with its format
    /// and size as a passes zone's item has.
    pub fn compute_item(&self, open: &mut OpenZone, item: RepeatItem) {
        if item.initial.is_some() {
            self.invalid(format!(
                "compute item \"{}\" has no initial value: the dispatch writes it",
                item.label
            ));
        }
        let id = stable_id(&format!("{}/zone/{}/{}", self.id, open.zone, item.label));
        let size = item.size;
        let output = open.output;
        let mut state = self.state.borrow_mut();
        let mut zone_item = ZoneItem::new(id.clone(), item.label.clone(), item.ty.clone());
        zone_item.format = item.format.map(|f| f.id().to_owned());
        let element = match item.ty.fixed() {
            Some(WgslType::Buffer(element)) => Some(element),
            _ => None,
        };
        if let Some(element) = element {
            let mode = item.mode.unwrap_or(BufferMode::Write);
            if !mode.takes(element) {
                state.errors.push(ErrorKind::Invalid(format!(
                    "buffer item \"{}\" can't be written so: atomic modes take i32 or u32",
                    item.label
                )));
            }
            zone_item.ty = HandleType::Fixed(element.ty());
            zone_item.buffer = Some(mode);
        } else if item.mode.is_some() || item.length.is_some() {
            state.errors.push(ErrorKind::Invalid(format!(
                "item \"{}\" isn't a buffer: it has no mode or length",
                item.label
            )));
        }
        let rec = &mut state.nodes[output as usize];
        rec.inputs.push(Socket::plain(&id));
        rec.outputs.push(Socket::plain(&id));
        if element.is_none() {
            rec.inputs
                .push(Socket::plain(&texture_position_handle(&id)));
        } else {
            let length_handle = buffer_length_handle(&id);
            rec.inputs.push(Socket::plain(&buffer_index_handle(&id)));
            rec.inputs.push(Socket::plain(&length_handle));
            if let Some(length) = item.length {
                state.feed(&self.id, output, &length_handle, length);
            }
        }
        if let Some(size) = size {
            let mode = self.size_item(&mut state, output, &id, size);
            zone_item.size = Some(mode.id().to_owned());
        }
        open.items.push(zone_item);
        state.nodes[output as usize].node.data.items = Some(open.items.clone());
    }

    /// The element the invocation writes of the buffer item `label`.
    pub fn buffer_index(&self, open: &OpenZone, label: &str, index: impl Into<Operand>) {
        match open
            .items
            .iter()
            .find(|i| i.label == label && i.buffer.is_some())
        {
            Some(item) => {
                let handle = buffer_index_handle(&item.id);
                self.state
                    .borrow_mut()
                    .feed(&self.id, open.output, &handle, index.into());
            }
            None => self.invalid(format!("no buffer item \"{label}\" in the compute zone")),
        }
    }

    /// The texel, a vec2i with rows down, the invocation writes of the texture item `label`.
    pub fn texture_position(&self, open: &OpenZone, label: &str, position: impl Into<Operand>) {
        match open
            .items
            .iter()
            .find(|i| i.label == label && i.buffer.is_none())
        {
            Some(item) => {
                let handle = texture_position_handle(&item.id);
                // It falls back where unlinked and holds no value: a literal is a node.
                let position = match position.into() {
                    Operand::Value(value) => (value, None),
                    Operand::Stated(value, stated) => (value, stated),
                    linked => {
                        self.state
                            .borrow_mut()
                            .feed(&self.id, open.output, &handle, linked);
                        return;
                    }
                };
                if let Err(error) = check_fits(&position.0, position.1, true, WgslType::Vec2i) {
                    self.err(error);
                    return;
                }
                let mut state = self.state.borrow_mut();
                let constant = state.constant(&self.id, WgslType::Vec2i, position.0);
                state.feed(&self.id, open.output, &handle, Operand::Ref(constant));
            }
            None => self.invalid(format!("no texture item \"{label}\" in the compute zone")),
        }
    }

    /// Makes the compute zone's dispatch cover `size`, a vec2i, rather than a
    /// texture item's texels. Call once every item is added.
    pub fn compute_domain_size(&self, open: &OpenZone, size: impl Into<Operand>) {
        let mut state = self.state.borrow_mut();
        let node = &mut state.nodes[open.output as usize];
        if open.items.iter().any(|i| i.buffer.is_none()) {
            node.node
                .data
                .settings
                .insert(DOMAIN_SETTING.to_owned(), DOMAIN_OF_SIZE.to_owned());
        }
        node.inputs.push(Socket::plain(DOMAIN_SIZE_HANDLE));
        state.feed(&self.id, open.output, DOMAIN_SIZE_HANDLE, size.into());
    }

    /// Feeds an item's size to `node`, adding the size sockets it reads, and returns its mode.
    fn size_item(&self, state: &mut State, node: u32, id: &str, size: Size) -> ItemSizeMode {
        let mode = match size {
            Size::Scale { .. } => ItemSizeMode::Scale,
            Size::Pixels(_) => ItemSizeMode::Pixels,
        };
        let handles = item_size_handles(id);
        for def in size_inputs(&handles, Some(mode), None) {
            state.nodes[node as usize]
                .inputs
                .push(Socket::plain(&def.id));
        }
        match size {
            Size::Scale { scale, like } => {
                state.feed(&self.id, node, &handles.scale, scale);
                if let Some(like) = like {
                    state.feed(&self.id, node, &handles.like, like);
                }
            }
            Size::Pixels(pixels) => {
                state.feed(&self.id, node, &handles.pixels, pixels);
            }
        }
        mode
    }

    /// A value of a compute zone's Compute Input: its `texel` (the invocation's texel,
    /// as `vec2u`) or its `uv` (the centre of that texel, as `vec2f`).
    pub fn compute_input(&self, open: &OpenZone, socket: &str) -> Ref {
        let mut state = self.state.borrow_mut();
        let handle = state.intern(socket);
        Ref {
            node: open.input,
            handle,
        }
    }

    /// Sets an open compute zone's settings: its workgroup and the texels it covers
    /// (both as `WxH`, the model's values) and the domain, by the label of an item.
    /// The model's rules apply, reported with the group's other errors.
    pub fn compute_settings(
        &self,
        open: &OpenZone,
        workgroup: &str,
        texels: &str,
        domain: Option<&str>,
    ) {
        let mut settings = BTreeMap::from([
            (WORKGROUP_SETTING.to_owned(), workgroup.to_owned()),
            (TEXELS_SETTING.to_owned(), texels.to_owned()),
        ]);
        let textures = || open.items.iter().filter(|i| i.buffer.is_none());
        let item_ids: Vec<&str> = textures().map(|i| i.id.as_str()).collect();
        if let Some(label) = domain {
            match textures().find(|i| i.label == label) {
                Some(item) => {
                    settings.insert(DOMAIN_SETTING.to_owned(), item.id.clone());
                }
                None => {
                    self.invalid(format!("no item \"{label}\" in the compute zone"));
                    return;
                }
            }
        }
        if let Err(reason) = check_compute_settings(&settings, &item_ids) {
            self.invalid(reason);
            return;
        }
        let mut state = self.state.borrow_mut();
        state.nodes[open.output as usize]
            .node
            .data
            .settings
            .extend(settings);
    }

    /// Closes the zone `open_zone` opened, given each item's next value (one
    /// per item). Returns the items' final values.
    pub fn close_zone(&self, open: OpenZone, next: Vec<(String, Operand)>) -> Repeated<'_> {
        for (label, operand) in &next {
            let Operand::Stated(value, stated) = operand else {
                continue;
            };
            let Some((_, item)) = open.state.iter().find(|(l, _)| l == label) else {
                continue;
            };
            let ty = match self.type_of(*item) {
                Some(WgslType::Buffer(element)) => element.ty(),
                Some(ty) => ty,
                None => continue,
            };
            let exact = is_integer_literal(*stated);
            if let Err(error) = check_fits(value, *stated, exact, ty) {
                self.err(error);
            }
        }
        let OpenZone {
            output,
            items: zone_items,
            ..
        } = open;
        let mut state = self.state.borrow_mut();
        let mut results = Vec::new();
        for def in &zone_items {
            let operands: Vec<Operand> = next
                .iter()
                .filter(|(label, _)| *label == def.label)
                .map(|(_, o)| *o)
                .collect();
            match operands.as_slice() {
                [operand] => state.feed(&self.id, output, &def.id, *operand),
                // No next value: the item's output is left unlinked.
                [] => {}
                other => state.errors.push(ErrorKind::Invalid(format!(
                    "zone item \"{}\" is given {} next values, not one",
                    def.label,
                    other.len()
                ))),
            }
            let handle = state.intern(&def.id);
            results.push((
                def.label.clone(),
                Ref {
                    node: output,
                    handle,
                },
            ));
        }
        Repeated {
            g: self,
            items: results,
        }
    }

    // ── Adding nodes ─────────────────────────────────────────────────────

    fn add_described(&self, b: NodeBuilder<'_>) -> Result<u32, ErrorKind> {
        if b.call {
            return self.add_call(b);
        }
        let node_type = b.node_type.as_str();
        if !b.allow_own
            && let Some(instead) = own_method(node_type)
        {
            return Err(ErrorKind::OwnMethod {
                node: node_type.to_owned(),
                instead,
            });
        }
        let mut descriptor = registered(node_type)
            .ok_or_else(|| ErrorKind::UnknownNodeType(node_type.to_owned()))?;
        if descriptor.dev {
            return Err(ErrorKind::OwnMethod {
                node: node_type.to_owned(),
                instead: "nothing: it's for developing the editor",
            });
        }
        let mut data = NodeData {
            label: b.label.clone(),
            curve: b.held.curve.clone(),
            ramp: b.held.ramp.clone(),
            asset: b.held.asset.clone(),
            playback: b.held.playback,
            ..Default::default()
        };
        apply_shown(&mut data, b.shown);
        let holds = |kind: &str, fits: bool, given: bool| {
            if given && !fits {
                Err(ErrorKind::Invalid(format!(
                    "a {node_type} node has no {kind}"
                )))
            } else {
                Ok(())
            }
        };
        holds("curve", node_type == "curve", data.curve.is_some())?;
        holds("ramp", node_type == COLOR_RAMP, data.ramp.is_some())?;
        holds(
            "asset",
            MEDIA_NODE_TYPES.contains(&node_type),
            data.asset.is_some(),
        )?;
        holds("playback", node_type == VIDEO, data.playback.is_some())?;
        // A ramp's stops are inputs, so a node with its own has the descriptor they make.
        if node_type == COLOR_RAMP && data.ramp.is_some() {
            descriptor = Arc::new(build_color_ramp_descriptor(&data));
        }
        for (key, value) in &b.settings {
            let setting = descriptor
                .setting(key)
                .ok_or_else(|| ErrorKind::NoSetting {
                    node: node_type.to_owned(),
                    key: key.clone(),
                    known: descriptor
                        .settings
                        .iter()
                        .map(|s| s.key)
                        .collect::<Vec<_>>()
                        .join(", "),
                })?;
            if !setting.options.iter().any(|(v, _)| v == value) {
                return Err(ErrorKind::NoOption {
                    node: node_type.to_owned(),
                    key: key.clone(),
                    value: value.clone(),
                    options: setting
                        .options
                        .iter()
                        .map(|(v, _)| *v)
                        .collect::<Vec<_>>()
                        .join(", "),
                });
            }
            data.settings.insert(key.clone(), value.clone());
        }
        let mut families: Vec<String> = descriptor
            .inputs
            .iter()
            .flat_map(|i| [i.id.clone(), input_family_key(i, &descriptor.inputs)])
            .collect();
        families.extend(descriptor.type_family.iter().map(|f| f.key.clone()));
        for (family, ty) in &b.types {
            if !families.contains(family) {
                let mut known: Vec<&str> = families.iter().map(String::as_str).collect();
                known.sort_unstable();
                known.dedup();
                return Err(ErrorKind::NoFamily {
                    node: node_type.to_owned(),
                    key: family.clone(),
                    known: known.join(", "),
                });
            }
            data.types.insert(family.clone(), *ty);
        }
        let feeds = Self::feeds(node_type, &descriptor, b.positional, b.named)?;
        let feeds = self.settle(&descriptor, &data.types, feeds)?;
        let mut state = self.state.borrow_mut();
        let index = state.add_registered(&self.id, node_type, data, &descriptor)?;
        for (name, operand) in feeds {
            state.feed(&self.id, index, &name, operand);
        }
        Ok(index)
    }

    /// The feeds of a node, with each literal that has to be a node made one,
    /// before the node that reads it, as an operand is made before its node.
    fn settle(
        &self,
        descriptor: &NodeDescriptor,
        forced: &BTreeMap<String, WgslType>,
        feeds: Vec<(String, Operand)>,
    ) -> Result<Vec<(String, Operand)>, ErrorKind> {
        if feeds.iter().all(|(_, op)| matches!(op, Operand::Ref(_))) {
            return Ok(feeds);
        }
        let inputs = &descriptor.inputs;
        let families: Vec<String> = feeds
            .iter()
            .map(|(name, _)| {
                inputs
                    .iter()
                    .find(|i| i.id == *name)
                    .map_or_else(|| name.clone(), |i| input_family_key(i, inputs))
            })
            .collect();
        // A link's type is read only for a family with a literal it can change.
        let asked: HashSet<&str> = feeds
            .iter()
            .zip(&families)
            .filter(|((name, op), _)| {
                let links_only = inputs
                    .iter()
                    .any(|i| (i.variadic || i.fallback) && i.id == *name);
                matches!(op, Operand::Stated(..))
                    || matches!(op, Operand::Value(v) if links_only || !fits_anything(v))
            })
            .map(|(_, family)| family.as_str())
            .collect();
        if asked.is_empty() {
            return Ok(feeds);
        }
        let slots: Vec<Slot<'_>> = feeds
            .iter()
            .zip(&families)
            .map(|((name, op), family)| {
                let input = inputs.iter().find(|i| i.id == *name);
                Slot {
                    family: family.clone(),
                    types: input.map_or(&[][..], |i| &i.types),
                    forced: forced.get(family).copied(),
                    variadic: input.is_some_and(|i| i.variadic),
                    links_only: input.is_some_and(|i| i.fallback),
                    feed: match op {
                        Operand::Ref(r) => FeedType::Linked(
                            asked
                                .contains(family.as_str())
                                .then(|| self.type_of(*r))
                                .flatten(),
                        ),
                        Operand::Value(value) => literal_feed(value, None),
                        Operand::Stated(value, stated) => literal_feed(value, *stated),
                    },
                }
            })
            .collect();
        self.carry(&slots, &asked, feeds)
    }

    /// Settles `slots`, one for each of `feeds`, and makes the constants they ask for.
    fn carry(
        &self,
        slots: &[Slot<'_>],
        asked: &HashSet<&str>,
        feeds: Vec<(String, Operand)>,
    ) -> Result<Vec<(String, Operand)>, ErrorKind> {
        let settled = settle(slots).map_err(ErrorKind::Invalid)?;
        feeds
            .into_iter()
            .zip(slots)
            .zip(settled)
            .map(|(((name, op), slot), settled)| {
                let (value, stated) = match op {
                    Operand::Ref(_) => return Ok((name, op)),
                    Operand::Value(value) => (
                        value,
                        matches!(value, InputValue::Scalar(ScalarValue::Bool(_)))
                            .then_some(WgslType::Bool),
                    ),
                    Operand::Stated(value, stated) => (value, stated),
                };
                if let Some(ty) = settled.ty
                    && asked.contains(slot.family.as_str())
                {
                    let exact = matches!(op, Operand::Stated(_, s) if is_integer_literal(s));
                    check_fits(&value, stated, exact, ty)?;
                }
                let op = match settled.carry {
                    Some(ty) => Operand::Ref(self.state.borrow_mut().constant(&self.id, ty, value)),
                    None => Operand::Value(value),
                };
                Ok((name, op))
            })
            .collect()
    }

    /// The feeds of values whose types are given by their sockets' declarations:
    /// a group call's inputs, a group's output, a zone item's initial value.
    fn settle_declared(
        &self,
        declared: &[(String, Declared)],
        feeds: Vec<(String, Operand)>,
    ) -> Result<Vec<(String, Operand)>, ErrorKind> {
        let links_only = |name: &str| declared.iter().any(|(n, d)| n == name && d.fallback);
        if feeds.iter().all(|(name, op)| {
            matches!(op, Operand::Ref(_))
                || matches!(op, Operand::Value(v) if fits_anything(v) && !links_only(name))
        }) {
            return Ok(feeds);
        }
        let slots: Vec<Slot<'_>> = feeds
            .iter()
            .map(|(name, op)| {
                let found = declared.iter().find(|(n, _)| n == name).map(|(_, d)| d);
                Slot {
                    family: found.map_or_else(|| name.clone(), |d| d.family.clone()),
                    types: found.map_or(&[][..], |d| &d.types),
                    forced: None,
                    variadic: false,
                    links_only: found.is_some_and(|d| d.fallback),
                    feed: match op {
                        Operand::Ref(r) => FeedType::Linked(self.type_of(*r)),
                        Operand::Value(value) => literal_feed(value, None),
                        Operand::Stated(value, stated) => literal_feed(value, *stated),
                    },
                }
            })
            .collect();
        let asked: HashSet<&str> = slots
            .iter()
            .filter(|s| !s.types.is_empty())
            .map(|s| s.family.as_str())
            .collect();
        self.carry(&slots, &asked, feeds)
    }

    /// Operands by input: the positional ones in the descriptor's order, then the named.
    fn feeds(
        node_type: &str,
        descriptor: &NodeDescriptor,
        positional: Vec<Operand>,
        named: Vec<(String, Vec<Operand>)>,
    ) -> Result<Vec<(String, Operand)>, ErrorKind> {
        let mut feeds = Vec::new();
        let mut rest = positional.into_iter();
        for input in &descriptor.inputs {
            if input.variadic {
                feeds.extend(rest.by_ref().map(|o| (input.id.clone(), o)));
            } else if let Some(operand) = rest.next() {
                feeds.push((input.id.clone(), operand));
            }
        }
        let left = rest.count();
        if left > 0 {
            return Err(ErrorKind::TooManyOperands {
                node: node_type.to_owned(),
                max: descriptor.inputs.len(),
                given: descriptor.inputs.len() + left,
            });
        }
        for (name, operands) in named {
            let input = descriptor
                .inputs
                .iter()
                .find(|i| i.id == name)
                .ok_or_else(|| ErrorKind::NoSocket {
                    node: node_type.to_owned(),
                    side: "input",
                    name: name.clone(),
                    known: descriptor
                        .inputs
                        .iter()
                        .map(|i| i.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                })?;
            if !input.variadic && operands.len() != 1 {
                return Err(ErrorKind::NotVariadic {
                    node: node_type.to_owned(),
                    name,
                    given: operands.len(),
                });
            }
            feeds.extend(operands.into_iter().map(|o| (name.clone(), o)));
        }
        Ok(feeds)
    }

    fn add_call(&self, b: NodeBuilder<'_>) -> Result<u32, ErrorKind> {
        let resolved = match &b.resolved {
            Some(resolved) => resolved.clone(),
            None => (self.resolver)(&b.node_type)?,
        };
        if !b.positional.is_empty() {
            return Err(ErrorKind::Invalid(format!(
                "\"{}\" takes its inputs by key (`input`), not in order",
                b.node_type
            )));
        }
        let socket = |(key, handle): &(String, String)| Socket {
            name: key.clone(),
            handle: handle.clone(),
        };
        let inputs: Vec<Socket> = resolved.inputs.iter().map(socket).collect();
        let outputs: Vec<Socket> = resolved.outputs.iter().map(socket).collect();
        let single: Vec<(String, Operand)> = b
            .named
            .iter()
            .filter_map(|(name, operands)| match operands.as_slice() {
                [operand] => Some((name.clone(), *operand)),
                _ => None,
            })
            .collect();
        let declared = self.declared_inputs(&resolved);
        let feeds = self.settle_declared(&declared, single)?;
        let mut state = self.state.borrow_mut();
        if !state.dependencies.contains(&resolved.reference) {
            state.dependencies.push(resolved.reference.clone());
        }
        let frame = state.frames.last().cloned();
        let mut data = NodeData {
            label: b.label,
            ..Default::default()
        };
        apply_shown(&mut data, b.shown);
        let index = state.add_node(
            &self.id,
            NODE_GROUP,
            data,
            Some(GroupRef {
                definition_ref: resolved.reference,
                locked: true,
            }),
            frame,
            (inputs, outputs, Vec::new()),
        );
        for (name, operands) in &b.named {
            if operands.len() != 1 {
                state.errors.push(ErrorKind::NotVariadic {
                    node: b.node_type.clone(),
                    name: name.clone(),
                    given: operands.len(),
                });
            }
        }
        for (name, operand) in feeds {
            state.feed(&self.id, index, &name, operand);
        }
        Ok(index)
    }

    /// What a called group's inputs are declared as, by key.
    fn declared_inputs(&self, resolved: &ResolvedGroup) -> Vec<(String, Declared)> {
        let mut state = self.state.borrow_mut();
        let held: Arc<GraphDocument>;
        let known = state.known.iter().find(|(id, _)| *id == resolved.reference);
        let definition: &GraphDocument = if let Some((_, known)) = known {
            held = Arc::clone(known);
            &held
        } else if let Some(entry) = library::entry_for_ref(&resolved.reference) {
            entry.definition()
        } else {
            return Vec::new();
        };
        let falling_back = match state.fallbacks.get(&resolved.reference) {
            Some(found) => found.clone(),
            None => {
                let found = fallbacks_of(&state.known, definition);
                state
                    .fallbacks
                    .insert(resolved.reference.clone(), found.clone());
                found
            }
        };
        resolved
            .inputs
            .iter()
            .filter_map(|(key, handle)| {
                let input = definition.inputs.iter().find(|h| h.id == *handle)?;
                let mut declared = Declared::of(key, &input.ty, &definition.type_variables)?;
                declared.fallback = falling_back.contains(handle);
                Some((key.clone(), declared))
            })
            .collect()
    }

    fn add_switch(&self, switch: Switch<'_>) -> Result<u32, ErrorKind> {
        let (node_type, descriptor, mut data, selector, cases): (
            _,
            _,
            _,
            (String, Operand),
            Vec<(String, Operand)>,
        ) = match switch.kind {
            SwitchKind::Match(selector) => {
                let descriptor = build_match_descriptor(&selector.variants);
                let mut cases = Vec::new();
                for (value, operand) in &switch.cases {
                    if !selector.variants.iter().any(|v| v.value == *value) {
                        return Err(ErrorKind::Invalid(format!(
                            "Match has a case for {value}, which no variant of its enum has"
                        )));
                    }
                    cases.push((case_handle(*value), *operand));
                }
                let missing: Vec<String> = selector
                    .variants
                    .iter()
                    .filter(|v| !switch.cases.iter().any(|(value, _)| *value == v.value))
                    .map(|v| v.label.clone())
                    .collect();
                if !missing.is_empty() && !switch.partial {
                    return Err(ErrorKind::Invalid(format!(
                        "Match has no case for {}",
                        missing.join(", ")
                    )));
                }
                (
                    MATCH,
                    descriptor,
                    NodeData::default(),
                    (MATCH_SELECTOR.to_owned(), Operand::Ref(selector.socket)),
                    cases,
                )
            }
            SwitchKind::Index(index, ty) => {
                let count = switch.cases.len() as u32;
                let data = NodeData {
                    cases: Some(count),
                    types: BTreeMap::from([(CASES_FAMILY.to_owned(), ty)]),
                    ..Default::default()
                };
                let descriptor = build_index_switch_descriptor(&data);
                let cases = switch
                    .cases
                    .iter()
                    .enumerate()
                    .map(|(i, (_, o))| (case_handle(i as i64), *o))
                    .collect();
                (
                    INDEX_SWITCH,
                    descriptor,
                    data,
                    (INDEX_SWITCH_INDEX.to_owned(), index),
                    cases,
                )
            }
        };
        if let Some(ty) = switch.ty {
            data.types.insert(CASES_FAMILY.to_owned(), ty);
        }
        let mut feeds = self.settle(
            &descriptor,
            &data.types,
            std::iter::once(selector).chain(cases).collect(),
        )?;
        let selector = feeds.remove(0);
        let cases = feeds;
        let mut state = self.state.borrow_mut();
        let frame = state.frames.last().cloned();
        let index = state.add_node(
            &self.id,
            node_type,
            data,
            None,
            frame,
            sockets_of(&descriptor),
        );
        state.feed(&self.id, index, &selector.0, selector.1);
        for (handle, operand) in cases {
            state.feed(&self.id, index, &handle, operand);
        }
        Ok(index)
    }

    // ── Result ───────────────────────────────────────────────────────────

    /// Where `socket` reads from.
    pub fn source_of(&self, socket: Ref) -> Source {
        if socket == Ref::INVALID {
            return Source::Invalid;
        }
        let state = self.state.borrow();
        let Some(handle) = state.handle(socket).map(str::to_owned) else {
            return Source::Invalid;
        };
        if socket.node == Ref::GROUP_INPUT_NODE {
            return Source::Input { handle };
        }
        match state.nodes.get(socket.node as usize) {
            Some(rec) => Source::Node {
                node: rec.node.id.clone(),
                handle,
            },
            None => Source::Invalid,
        }
    }

    /// The group as described, with no reroutes split off: what the builder made.
    pub fn raw(self) -> Raw {
        let State {
            nodes,
            edges,
            errors,
            ..
        } = self.state.into_inner();
        Raw {
            nodes: nodes.into_iter().map(|r| r.node).collect(),
            edges,
            errors: errors.iter().map(ToString::to_string).collect(),
        }
    }

    /// The group described, each output linked to several inputs split at a reroute.
    pub fn finish(
        self,
        declared_inputs: &[&str],
        declared_outputs: &[&str],
    ) -> Result<Finished, Vec<ErrorKind>> {
        let State {
            nodes,
            edges,
            inputs,
            outputs,
            input_keys,
            output_keys,
            type_variables,
            defaults,
            dependencies,
            mut errors,
            ..
        } = self.state.into_inner();
        for (side, declared, added) in [
            ("input", declared_inputs, &input_keys),
            ("output", declared_outputs, &output_keys),
        ] {
            for key in declared {
                if !added.iter().any(|(k, _)| k == key) {
                    errors.push(ErrorKind::Missing {
                        side,
                        key: (*key).to_owned(),
                    });
                }
            }
            for (key, _) in added {
                if !declared.contains(&key.as_str()) {
                    errors.push(ErrorKind::Undeclared {
                        side,
                        key: key.clone(),
                    });
                }
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let nodes: Vec<GraphNode> = nodes
            .into_iter()
            .map(|r| {
                let mut node = r.node;
                settle_shown(&mut node);
                node
            })
            .collect();
        let mut keys = branch_keys(&nodes, &edges).into_iter();
        let branches = reroute_branches(
            &nodes,
            &edges,
            |_| true,
            || {
                stable_id(&format!(
                    "{}/branch/{}",
                    self.id,
                    keys.next().unwrap_or_default()
                ))
            },
            &Default::default(),
        );
        let moved: HashMap<&str, &GraphEdge> =
            branches.moved.iter().map(|e| (e.id.as_str(), e)).collect();
        let edges: Vec<GraphEdge> = edges
            .iter()
            .map(|e| {
                moved
                    .get(e.id.as_str())
                    .map_or_else(|| e.clone(), |m| (*m).clone())
            })
            .chain(branches.links.iter().cloned())
            .collect();
        let nodes: Vec<GraphNode> = nodes.into_iter().chain(branches.reroutes).collect();
        let mut document = GraphDocument::from_parts(nodes, edges);
        document.inputs = inputs;
        document.outputs = outputs;
        document.defaults = defaults;
        document.type_variables = type_variables;
        Ok(Finished {
            document,
            dependencies,
            input_keys,
            output_keys,
        })
    }
}

/// The key of each branch `reroute_branches` splits, in the order it asks for
/// ids: a reroute's, then its link's, for each branch. A key is an output's
/// node and handle, so the ids are the same whatever the order the graph was
/// built in.
fn branch_keys(nodes: &[GraphNode], edges: &[GraphEdge]) -> Vec<String> {
    let reroutes: HashSet<&str> = nodes
        .iter()
        .filter(|n| n.is(REROUTE))
        .map(|n| n.id.as_str())
        .collect();
    let mut order: Vec<(&str, &str)> = Vec::new();
    let mut counts: HashMap<(&str, &str), usize> = HashMap::new();
    for edge in edges {
        if reroutes.contains(edge.source.as_str()) {
            continue;
        }
        let key = (edge.source.as_str(), edge.source_handle.as_str());
        let count = counts.entry(key).or_insert(0);
        if *count == 0 {
            order.push(key);
        }
        *count += 1;
    }
    order
        .into_iter()
        .filter(|key| counts.get(key).copied().unwrap_or(0) > 1)
        .flat_map(|(source, handle)| {
            let key = format!("{source}\0{handle}");
            [format!("reroute/{key}"), format!("link/{key}")]
        })
        .collect()
}

/// What a socket's declaration says of its type.
struct Declared {
    family: String,
    types: Vec<WgslType>,
    /// Falls back where unlinked, so it holds no value: a literal is a node.
    fallback: bool,
}

impl Declared {
    fn of(key: &str, ty: &HandleType, variables: &[TypeVariable]) -> Option<Self> {
        let (family, types) = declared_types(key, ty, variables)?;
        Some(Self {
            family,
            types,
            fallback: false,
        })
    }
}

/// Whether every numeric type holds the value exactly: small whole numbers, not negative.
fn fits_anything(value: &InputValue) -> bool {
    stored_components(value).all(|s| match s {
        ScalarValue::Num(n) => n.fract() == 0.0 && (0.0..=16_777_216.0).contains(&n),
        ScalarValue::Bool(_) => false,
    })
}

/// Whether a stated value was written as an integer: `5u`, or one an f32 can't hold.
fn is_integer_literal(stated: Option<WgslType>) -> bool {
    stated.is_none_or(|t| matches!(t.kind(), ScalarKind::I32 | ScalarKind::U32))
}

/// Refuses a literal that `ty` would change. An f32 rounds a number with a point,
/// but not an `exact` one: an integer.
fn check_fits(
    value: &InputValue,
    stated: Option<WgslType>,
    exact: bool,
    ty: WgslType,
) -> Result<(), ErrorKind> {
    if !ty.is_value() {
        return Ok(());
    }
    if let Some(stated) = stated
        && stated.components() > 1
        && ty.components() < stated.components()
    {
        return Err(ErrorKind::Invalid(format!(
            "a {stated} doesn't fit in {ty}"
        )));
    }
    for component in stored_components(value) {
        let fits = match (ty.kind(), component) {
            (ScalarKind::Bool, ScalarValue::Bool(_)) => true,
            (ScalarKind::Bool, ScalarValue::Num(n)) => n == 0.0 || n == 1.0,
            (_, ScalarValue::Bool(_)) => false,
            (ScalarKind::I32, ScalarValue::Num(n)) => {
                n.fract() == 0.0 && n >= f64::from(i32::MIN) && n <= f64::from(i32::MAX)
            }
            (ScalarKind::U32, ScalarValue::Num(n)) => {
                n.fract() == 0.0 && n >= 0.0 && n <= f64::from(u32::MAX)
            }
            (ScalarKind::F32, ScalarValue::Num(n)) => {
                (n as f32).is_finite() && (!exact || f64::from(n as f32) == n)
            }
        };
        if !fits {
            let text = match component {
                ScalarValue::Num(n) => n.to_string(),
                ScalarValue::Bool(b) => b.to_string(),
            };
            return Err(ErrorKind::Invalid(
                if ty.kind() == ScalarKind::F32 && exact {
                    format!("{text} can't be held exactly in {ty}")
                } else {
                    format!("{text} doesn't fit in {ty}")
                },
            ));
        }
    }
    Ok(())
}

/// The type of a literal's constant: `kind` at the literal's width.
fn literal_type(kind: ScalarKind, value: &InputValue) -> WgslType {
    let width = match value {
        InputValue::Scalar(_) => 1,
        InputValue::Vector(v) => [&v.x, &v.y, &v.z, &v.w]
            .iter()
            .rposition(|c| c.is_some())
            .map_or(1, |last| last + 1),
    };
    match (kind, width) {
        (ScalarKind::F32, 1) => WgslType::F32,
        (ScalarKind::F32, 2) => WgslType::Vec2f,
        (ScalarKind::F32, 3) => WgslType::Vec3f,
        (ScalarKind::F32, _) => WgslType::Vec4f,
        (ScalarKind::I32, 1) => WgslType::I32,
        (ScalarKind::I32, 2) => WgslType::Vec2i,
        (ScalarKind::I32, 3) => WgslType::Vec3i,
        (ScalarKind::I32, _) => WgslType::Vec4i,
        (ScalarKind::U32, 1) => WgslType::U32,
        (ScalarKind::U32, 2) => WgslType::Vec2u,
        (ScalarKind::U32, 3) => WgslType::Vec3u,
        (ScalarKind::U32, _) => WgslType::Vec4u,
        (ScalarKind::Bool, 1) => WgslType::Bool,
        (ScalarKind::Bool, 2) => WgslType::Vec2b,
        (ScalarKind::Bool, 3) => WgslType::Vec3b,
        (ScalarKind::Bool, _) => WgslType::Vec4b,
    }
}
