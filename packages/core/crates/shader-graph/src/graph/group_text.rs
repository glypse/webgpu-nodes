//! Writes a group as group text, the language that builds a group back from its
//! source. The nodes come out in the order the builder made them (see
//! `group_order`), so building the text gives the same ids and version; a
//! definition that order can't be said for is written in one its links give.
//!
//! A node read by one other node only is written inline in that node's
//! expression, when building the text makes it at the same point; any other node
//! is a `let`. Constructs the text can't write yet are refused with their name.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use crate::assets::{Asset, AssetKind, DEFAULT_PLAYBACK, VideoEnd, VideoPlayback};
use crate::curve::{CurvePointKind, linear_curve, smooth_handles};
use crate::enums::{
    CASES_FAMILY, MATCH, MATCH_SELECTOR, WIDTH_SWITCH, WIDTH_SWITCH_VALUE, case_handle,
};
use crate::graph::group_literals::{Carried, carried, constant_value, lone_constant, standalone};
use crate::graph::group_order::{Kind, Order};
use crate::graph::{ColorWidgetMode, GroupWidget};
use crate::graph::{
    FrameTint, GROUP_INPUT, GROUP_OUTPUT, GraphDocument, GraphEdge, GraphNode, LAYOUT_FRAME,
    NODE_GROUP, REROUTE,
};
use crate::graph::{GraphModel, GraphProject, IdSource, Point};
use crate::library;
use crate::nodes::{
    COLOR_RAMP, CUSTOM_COMPUTE, CUSTOM_WGSL, DEFAULT_RENDER_FORMAT, INDEX_SWITCH,
    INDEX_SWITCH_INDEX, MEDIA_NODE_TYPES, RENDER_LIKE, RENDER_PIXELS, RENDER_SCALE, RENDER_TEXTURE,
    VIDEO, build_color_ramp_descriptor, color_ramp_stops, compute_items, media_node_of, registered,
    registered_nodes, resolve_descriptor,
};
use crate::passes::item_size_handles;
use crate::ramp::{default_ramp, is_ramp_stop_id};
use crate::types::{
    BufferMode, ColorDisplay, EnumVariant, GroupHandleDef, HandleType, InputControl, InputValue,
    NodeData, NodeDescriptor, NodeOutputDef, ScalarKind, ScalarValue, TypeBindings, TypeResolver,
    WgslType, ZoneItem, input_family_key, is_connection_compatible, toggle_variants,
};
use crate::zones::{
    DEFAULT_DOMAIN_SIZE, DEFAULT_MAX_ITERATIONS, DEFAULT_WORKGROUP, DELTA_TIME_HANDLE,
    DOMAIN_OF_SIZE, DOMAIN_SETTING, DOMAIN_SIZE_HANDLE, ITERATION_HANDLE, ITERATIONS_HANDLE,
    TEXEL_HANDLE, TEXELS_SETTING, UV_HANDLE, WORKGROUP_SETTING, ZoneAnalysis, ZoneKind,
    ZoneOptions, analyze_zones, buffer_index_handle, buffer_length_handle, is_zone_input,
    is_zone_output, parse_size_setting, texture_position_handle, zone_kind_of, zone_max_iterations,
};

/// What a group is called in its menus: the metadata its definition file keeps
/// beside the definition.
pub struct GroupMeta<'a> {
    /// The bare id, without a version.
    pub id: &'a str,
    pub label: &'a str,
    pub category: &'a str,
    pub aliases: &'a [String],
    pub section: &'a [String],
    pub search_section: Option<&'a str>,
}

/// Finds the definition of a group by its ref.
pub type Lookup<'a> = &'a dyn Fn(&str) -> Option<&'a GraphDocument>;

/// The fields of a node's data that group text doesn't write on a node of a plain kind, by name,
/// and whether they're set. The nodes that hold them write them in their own forms. A frame's
/// note and tint, and a reroute's links, mean nothing on a plain node: they aren't written
/// there, and an edit leaves them as they are.
pub(crate) fn extra_fields(data: &NodeData) -> Vec<(&'static str, bool)> {
    vec![
        ("code", data.code.is_some()),
        ("sockets", data.sockets.is_some()),
        ("items", data.items.is_some()),
        ("paired output", data.paired_output.is_some()),
        ("max iterations", data.max_iterations.is_some()),
        ("cases", data.cases.is_some()),
    ]
}

/// How the editor draws a node, as the attributes that state it: `@hide_unlinked_sockets`, and
/// `@hide_links(false)` on a wireless reroute, which hides them unless told otherwise.
fn shown_attrs(node: &GraphNode) -> String {
    let mut attrs = String::new();
    if node.data.hide_unlinked == Some(true) {
        attrs.push_str("@hide_unlinked_sockets ");
    }
    if node.is(REROUTE) && node.data.hide_links != Some(true) {
        attrs.push_str("@hide_links(false) ");
    }
    attrs
}

/// What a zone block states of its two nodes: their labels, and which of them show only
/// their linked sockets.
fn zone_attrs(input: &GraphNode, output: &GraphNode) -> String {
    let mut attrs = String::new();
    let labels: Vec<String> = [("input", input), ("output", output)]
        .iter()
        .filter_map(|(side, node)| {
            node.data
                .label
                .as_deref()
                .map(|label| format!("{side} = {}", quoted(label)))
        })
        .collect();
    if !labels.is_empty() {
        let _ = write!(attrs, "@label({}) ", labels.join(", "));
    }
    match (input.data.hide_unlinked, output.data.hide_unlinked) {
        (Some(true), Some(true)) => attrs.push_str("@hide_unlinked_sockets "),
        (Some(true), _) => attrs.push_str("@hide_unlinked_sockets(input) "),
        (_, Some(true)) => attrs.push_str("@hide_unlinked_sockets(output) "),
        _ => {}
    }
    attrs
}

/// Node types the group text doesn't write yet.
const REFUSED: &[(&str, &str)] = &[("frag-output", "a frag output")];

/// The node type `select(false, true, condition)` writes.
const SWITCH: &str = "switch";

/// Precedence of the operator syntax: a child with a lower or equal value is parenthesised.
/// Bitwise and shift operators take parentheses whenever they're nested, as WGSL requires.
const PREC_LOGIC: u8 = 2;
const PREC_RELATIONAL: u8 = 3;
const PREC_ADD: u8 = 4;
const PREC_MUL: u8 = 5;
const PREC_PREFIX: u8 = 6;
const PREC_BITWISE: u8 = 9;
/// What a member access (`.x`) reads: only a call, a constructor or a name is left unparenthesised.
const PREC_MEMBER: u8 = 10;
const PREC_ATOM: u8 = 100;

/// A group as group text: the text of each group it calls outside the library comes
/// first, as its own definition. Errors name what the text can't say yet.
pub fn group_as_text<'a>(
    meta: &GroupMeta<'_>,
    doc: &'a GraphDocument,
    lookup: Lookup<'a>,
    names: HashMap<String, String>,
    assets: &'a [Asset],
) -> Result<String, String> {
    let mut context = Context {
        lookup,
        defined: HashSet::new(),
        names,
        assets,
        preamble: String::new(),
    };
    let text = write_group(&mut context, meta, doc)?;
    Ok(context.preamble + &text)
}

struct Context<'a> {
    lookup: Lookup<'a>,
    /// The definition refs already written, or being written.
    defined: HashSet<String>,
    /// The text name of each project group, by definition key (see `project_group_names`).
    names: HashMap<String, String>,
    /// The project's assets, which an Image, Video or Audio In node is written by the name of.
    assets: &'a [Asset],
    preamble: String,
}

fn write_group<'a>(
    context: &mut Context<'a>,
    meta: &GroupMeta<'_>,
    doc: &'a GraphDocument,
) -> Result<String, String> {
    let (defined, preamble) = (context.defined.clone(), context.preamble.clone());
    let stored = write_in_order(context, meta, doc, doc.nodes(), None);
    if stored.is_ok() {
        return stored;
    }
    // Text makes nodes in the order it states them, so a definition is written in its
    // own order, which keeps its ids, unless that order can't be said: then in one
    // its links give.
    (context.defined, context.preamble) = (defined, preamble);
    let zones = analyze_zones(doc.nodes(), doc.edges(), &ZoneOptions::default(), false);
    let (nodes, layout) = arrange_document(doc, &zones)?;
    // The arranged nodes live only here, so this attempt borrows everything as briefly.
    let outer = context.lookup;
    let lookup = |reference: &str| -> Option<&GraphDocument> { outer(reference) };
    let mut arranged = Context {
        lookup: &lookup,
        defined: std::mem::take(&mut context.defined),
        names: context.names.clone(),
        assets: context.assets,
        preamble: std::mem::take(&mut context.preamble),
    };
    let text = write_in_order(&mut arranged, meta, doc, &nodes, Some(layout.zone_ends));
    (context.defined, context.preamble) = (arranged.defined, arranged.preamble);
    text
}

fn write_in_order<'a>(
    context: &mut Context<'a>,
    meta: &GroupMeta<'_>,
    doc: &'a GraphDocument,
    nodes: &'a [GraphNode],
    zone_ends: Option<HashMap<usize, usize>>,
) -> Result<String, String> {
    let mut printer = Printer::new(context, doc, nodes, None)?;
    printer.zone_ends = zone_ends;
    printer.visible = Some(RefCell::new(Visibility::default()));
    printer.analyse()?;
    printer.render(meta)
}

/// What the text written so far of a group lets an expression name. A name said in a
/// zone's block is gone after it, and a node is in the frame it's stated in.
#[derive(Default)]
struct Visibility {
    /// The nodes stated at the top level, then in each open block.
    blocks: Vec<HashSet<usize>>,
    top: HashSet<usize>,
    /// The open frames, by node.
    frames: Vec<usize>,
}

impl Visibility {
    fn state(&mut self, node: usize) {
        self.blocks.last_mut().unwrap_or(&mut self.top).insert(node);
    }

    fn names(&self, node: usize) -> bool {
        self.top.contains(&node) || self.blocks.iter().any(|block| block.contains(&node))
    }
}

/// What an expression reads: a node's output, a component of a Separate Vector, a
/// group input, or a value.
#[derive(Clone, Debug, PartialEq)]
enum Feed {
    Node {
        node: usize,
        handle: String,
    },
    Component {
        separate: usize,
        component: char,
    },
    Input(String),
    Literal(InputValue),
    /// A value written with its type: `5u`, `vec3f(0.3)`.
    Typed(InputValue, WgslType),
    /// An enum's value, written as its variant's name, or as the number where the
    /// name would read as a binding.
    Variant(String, f64),
}

#[derive(Clone, Debug, PartialEq)]
struct Arg {
    name: Option<String>,
    feed: Feed,
}

/// The syntax of a node: an operator, a call, a constructor, or one of the nodes
/// that are statements of their own.
#[derive(Clone, Debug)]
enum Plan {
    /// `a + b + c`, or `a < b`: operands joined by the operator.
    Infix {
        symbol: &'static str,
        precedence: u8,
        operands: Vec<Feed>,
    },
    /// `-a`, `!a`, `~a`.
    Prefix { symbol: &'static str, operand: Feed },
    /// `name<T>(args, key = value)`: a registry node, a group, or a conversion. Its
    /// outputs are read with `.name` where it has several: `(handle, name)` of each.
    Call {
        name: String,
        type_arg: Option<WgslType>,
        args: Vec<Arg>,
        settings: Vec<(String, String)>,
        /// Items written before the arguments: the asset of an Image or Video, by name.
        pre: Vec<String>,
        /// Items written after the settings: a curve's points, a ramp's stops, a video's playback.
        post: Vec<Post>,
        outputs: Vec<(String, String)>,
    },
    /// `vec3f(a, b, c)`, or the swizzle `v.xyz` of a vector's components.
    Vector { ty: WgslType, parts: Vec<Feed> },
    /// A Declare with no links: a constant, bound with `let`.
    Constant { ty: WgslType, value: InputValue },
    /// A reroute with a label: a wireless link, bound with `let`.
    Wireless { source: Feed },
    /// A Separate Vector: made by its first swizzle, read by `.x` and the like.
    Separate { base: Feed },
    /// `match selector [as T] { a | b => value }`: each arm's variant names, and its value.
    Match {
        selector: Feed,
        typed: Option<WgslType>,
        arms: Vec<(Vec<String>, Feed)>,
    },
    /// `match width(value) [as T] { 1 => …, 2 | 3 | 4 => … }`: each arm's widths, and its value.
    WidthMatch {
        value: Feed,
        typed: Option<WgslType>,
        arms: Vec<(Vec<usize>, Feed)>,
    },
    /// `[a, b][index]`, its cases all of `ty`.
    Index {
        index: Feed,
        ty: WgslType,
        cases: Vec<Feed>,
    },
    /// `select(false, true, condition)`.
    Select {
        condition: Feed,
        when_false: Feed,
        when_true: Feed,
    },
    /// `render @size(…) [@mips] { out … }`, a statement of its own.
    Render {
        size: Option<SizeFeed>,
        mips: bool,
        items: Vec<RenderPart>,
    },
    /// A Custom WGSL node: its module and code, its inputs by name, and its outputs as (handle,
    /// name, type). A Custom Compute node's outputs have a format and a size each.
    Custom {
        kernel: Option<Kernel>,
        module: String,
        code: String,
        inputs: Vec<(String, Feed)>,
        outputs: Vec<(String, String, WgslType)>,
    },
}

/// An item a call writes after its arguments and settings.
#[derive(Clone, Debug)]
enum Post {
    Text(String),
    /// `stops = [stop(position, colour)]`: a ramp's stops, each with the colour it takes.
    Stops(Vec<(f64, Feed)>),
}

/// A Render Texture's size: its pixels, or a scale of `like` (or of the canvas).
#[derive(Clone, Debug)]
enum SizeFeed {
    Pixels(Feed),
    Scale {
        scale: Option<Feed>,
        like: Option<Feed>,
    },
}

/// An output of a Render Texture: its handle, name, texture format and the value it draws.
#[derive(Clone, Debug)]
struct RenderPart {
    handle: String,
    name: String,
    /// The output's label, written after its name when it differs from it.
    label: String,
    ty: WgslType,
    format: String,
    value: Feed,
}

impl Plan {
    fn feeds(&self) -> Vec<&Feed> {
        match self {
            Plan::Infix { operands, .. } => operands.iter().collect(),
            Plan::Prefix { operand, .. } => vec![operand],
            Plan::Call { args, post, .. } => {
                let stops = post.iter().flat_map(|p| match p {
                    Post::Stops(stops) => stops.iter().map(|(_, feed)| feed).collect(),
                    Post::Text(_) => Vec::new(),
                });
                args.iter().map(|a| &a.feed).chain(stops).collect()
            }
            Plan::Vector { parts, .. } => parts.iter().collect(),
            Plan::Wireless { source } => vec![source],
            Plan::Separate { base } => vec![base],
            Plan::Constant { .. } => Vec::new(),
            Plan::Match { selector, arms, .. } => std::iter::once(selector)
                .chain(arms.iter().map(|(_, f)| f))
                .collect(),
            Plan::WidthMatch { value, arms, .. } => std::iter::once(value)
                .chain(arms.iter().map(|(_, f)| f))
                .collect(),
            // In the order reading the text makes them: the cases, then the index.
            Plan::Index { index, cases, .. } => {
                cases.iter().chain(std::iter::once(index)).collect()
            }
            Plan::Select {
                condition,
                when_false,
                when_true,
            } => vec![when_false, when_true, condition],
            Plan::Render { size, items, .. } => {
                let mut feeds: Vec<&Feed> = match size {
                    Some(SizeFeed::Pixels(pixels)) => vec![pixels],
                    Some(SizeFeed::Scale { scale, like }) => {
                        scale.iter().chain(like.iter()).collect()
                    }
                    None => Vec::new(),
                };
                feeds.extend(items.iter().map(|item| &item.value));
                feeds
            }
            Plan::Custom { inputs, kernel, .. } => {
                let items = kernel.iter().flat_map(|k| &k.items);
                let sizes = items.flat_map(|(_, size)| {
                    [&size.scale, &size.like, &size.pixels, &size.length]
                        .into_iter()
                        .flatten()
                });
                let domain = kernel.iter().flat_map(|k| &k.domain);
                inputs
                    .iter()
                    .map(|(_, f)| f)
                    .chain(sizes)
                    .chain(domain)
                    .collect()
            }
        }
    }

    fn precedence(&self) -> u8 {
        match self {
            Plan::Infix { precedence, .. } => *precedence,
            Plan::Prefix { .. } => PREC_PREFIX,
            _ => PREC_ATOM,
        }
    }

    /// Whether the node can be written inline: an expression, not a statement.
    fn inlinable(&self) -> bool {
        matches!(
            self,
            Plan::Infix { .. }
                | Plan::Prefix { .. }
                | Plan::Call { .. }
                | Plan::Vector { .. }
                | Plan::Separate { .. }
                | Plan::Match { .. }
                | Plan::WidthMatch { .. }
                | Plan::Index { .. }
                | Plan::Select { .. }
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Owner {
    Node(usize),
    Output(usize),
    /// A zone's count, initial values, sizes or next values, by its output node. Never inlined.
    Zone(usize),
}

/// The feeds a zone reads, by its output node: its count, and each item's.
struct ZoneFeeds {
    count: Option<Feed>,
    items: Vec<ItemFeeds>,
    /// A compute zone's own domain size.
    domain: Option<Feed>,
}

/// What a Custom Compute node has besides its code: its index among the nodes, each
/// output's format or buffer mode, with its size or length, and its own domain size.
#[derive(Clone, Debug)]
struct Kernel {
    node: usize,
    items: Vec<(KernelAttr, ItemFeeds)>,
    domain: Option<Feed>,
}

#[derive(Clone, Debug)]
enum KernelAttr {
    Format(Option<String>),
    Mode(BufferMode),
}

#[derive(Clone, Debug)]
struct ItemFeeds {
    initial: Option<Feed>,
    scale: Option<Feed>,
    like: Option<Feed>,
    pixels: Option<Feed>,
    next: Option<Feed>,
    /// Where an item is written (a buffer's element, a texture's position when given),
    /// and a buffer's elements.
    index: Option<Feed>,
    length: Option<Feed>,
}

struct Printer<'a, 'c> {
    context: &'c mut Context<'a>,
    doc: &'a GraphDocument,
    order: Order<'a>,
    carried: Carried,
    /// What socket types are resolved in, made when first asked for.
    resolving: OnceCell<(GraphProject, TypeResolver)>,
    /// The key of each group input, by handle id: its name in text.
    keys: HashMap<String, String>,
    plans: Vec<Option<Plan>>,
    /// The feed of each output, by index into `doc.outputs`.
    /// By output index: what it reads, or `None` when it has no link.
    output_feeds: Vec<Option<Feed>>,
    mentions: Vec<usize>,
    owners: Vec<Vec<Owner>>,
    /// The node a node is written inside, when it's written inline.
    owner: Vec<Option<Owner>>,
    inline: Vec<bool>,
    /// The first node of each node's inline expression: the node itself when it has none.
    start: Vec<usize>,
    /// The component each Separate Vector is first read with.
    first_component: HashMap<usize, char>,
    names: HashMap<usize, String>,
    /// The name of a zone's state item, or clock, by the zone's node (its input or output) and the item's handle.
    item_names: HashMap<(usize, String), String>,
    zone_feeds: HashMap<usize, ZoneFeeds>,
    /// The name of each compute zone's clock, by its Compute Input node: the name its
    /// `texel` and `uv` are read through.
    compute_clocks: HashMap<usize, String>,
    used: HashSet<String>,
    /// Names a `let` must not take, since a call would then read as the binding: the
    /// registry's node types and the library's groups.
    callable: HashSet<String>,
    /// The last named value of each frame, by its node, and the frame it ends.
    frame_last: HashMap<usize, usize>,
    /// Set when printing a document rather than a group: its handles, zone ends and containers.
    document: Option<DocumentLayout>,
    /// The end of each zone's block, when the nodes were arranged by their links.
    zone_ends: Option<HashMap<usize, usize>>,
    /// Set when printing a group.
    visible: Option<RefCell<Visibility>>,
}

fn reserved(name: &str) -> bool {
    const WORDS: &[&str] = &[
        "group", "in", "out", "let", "state", "frame", "repeat", "passes", "simulate", "render",
        "match", "type", "delete", "rename", "enum", "as", "true", "false", "wgsl", "compute",
        // Refused by the parser where a statement or an expression starts.
        "const", "for", "while", "loop", "if", "fn", "var", "struct",
    ];
    WORDS.contains(&name) || WgslType::from_id(name).is_some()
}

/// The text name of each project group, by definition key. The printer writes a
/// group's block and its calls by this name, and the edit resolves both by it, so
/// they share this one rule: a key's id (before any `@version`) that is already a text
/// name (kebab case, not a library id) is the name, else the label in kebab case; a name that collides with
/// another group, a node type, a library group or a keyword gets `-2`, `-3`, ….
/// Library copies and the root have no name.
pub fn project_group_names(project: &GraphProject) -> HashMap<String, String> {
    let mut names = HashMap::new();
    let mut taken: HashSet<String> = HashSet::new();
    for (key, doc) in &project.definitions {
        if key == crate::graph::ROOT_ID || library::entry_for_ref(key).is_some() {
            continue;
        }
        let stem = key.split('@').next().unwrap_or(key);
        let base = if is_text_name(stem) {
            stem.to_owned()
        } else {
            label_name(doc.label.as_deref().unwrap_or_default())
        };
        let mut name = base.clone();
        let mut suffix = 2;
        while taken.contains(&name) || !free_group_name(&name) {
            name = format!("{base}-{suffix}");
            suffix += 1;
        }
        taken.insert(name.clone());
        names.insert(key.clone(), name);
    }
    names
}

fn is_text_name(key: &str) -> bool {
    key.starts_with(|c: char| c.is_ascii_lowercase())
        && key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !key.ends_with('-')
        && !key.contains("--")
        && !key.starts_with("std-")
}

/// A label in kebab case: `Moving Picture` is `moving-picture`. Empty labels are `group`.
fn label_name(label: &str) -> String {
    let words: Vec<String> = label
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let joined = words.join("-");
    match joined.chars().next() {
        None => "group".to_owned(),
        Some(c) if c.is_ascii_digit() => format!("group-{joined}"),
        Some(_) => joined,
    }
}

fn free_group_name(name: &str) -> bool {
    let snake = name.replace('-', "_");
    !reserved(&snake)
        && crate::nodes::registered(name).is_none()
        && !library::entries()
            .iter()
            .any(|e| e.id == format!("std-{name}"))
}

/// A text name for a group input key or a binding: the key as the text spells it.
fn ident(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "value".to_owned()
    } else if trimmed.starts_with(|c: char| c.is_ascii_digit()) {
        format!("v_{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

/// The text of a number: the shortest text that reads back as the same f64.
fn number(n: f64) -> Result<String, String> {
    if !n.is_finite() {
        return Err(format!("{n} can't be written as a number"));
    }
    // Past every integer type a number has to read as a float, and past i64 an
    // integer doesn't read at all.
    Ok(if n.abs() >= 9.2e18 {
        format!("{n:e}")
    } else if !(f64::from(i32::MIN)..=f64::from(u32::MAX)).contains(&n) {
        float(n)
    } else {
        format!("{n}")
    })
}

fn is_f32(n: f64) -> bool {
    f64::from(n as f32) == n
}

/// `n` with a point, which makes it a float.
fn float(n: f64) -> String {
    let text = format!("{n}");
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

/// A scalar an f32 takes: an integer it can't hold is refused, so one is written
/// with a point.
fn f32_text(scalar: ScalarValue) -> Result<String, String> {
    match scalar {
        ScalarValue::Num(n) if n.is_finite() && n.abs() < 9.2e18 && !is_f32(n) => Ok(float(n)),
        other => scalar_text(other),
    }
}

fn scalar_text(scalar: ScalarValue) -> Result<String, String> {
    match scalar {
        ScalarValue::Bool(b) => Ok(b.to_string()),
        ScalarValue::Num(n) => number(n),
    }
}

/// A stored value as written: a number, or a constructor of its components.
fn value_text(value: &InputValue) -> Result<String, String> {
    match value {
        InputValue::Scalar(scalar) => scalar_text(*scalar),
        InputValue::Vector(vector) => {
            let mut parts = Vec::new();
            for k in 0..4 {
                match vector.component(k) {
                    Some(scalar) => parts.push(scalar_text(scalar)?),
                    None => break,
                }
            }
            let ty = match parts.len() {
                2 => WgslType::Vec2f,
                3 => WgslType::Vec3f,
                4 => WgslType::Vec4f,
                _ => return Err("a vector value needs two to four components".to_owned()),
            };
            Ok(format!("{}({})", ty.id(), parts.join(", ")))
        }
    }
}

/// What an unlinked input of this type reads as: zero in every component.
fn zero_value(ty: WgslType) -> InputValue {
    match ty.components() {
        1 if ty.kind() == ScalarKind::Bool => InputValue::from(false),
        1 => InputValue::from(0.0),
        n => InputValue::vector(&[0.0, 0.0, 0.0, 0.0][..n]),
    }
}

/// Literal values of an enum socket written as the names of their variants.
fn variant_feeds(feeds: Vec<Feed>, variants: Option<&[EnumVariant]>) -> Vec<Feed> {
    let Some(variants) = variants.filter(|v| *v != toggle_variants()) else {
        return feeds;
    };
    feeds
        .into_iter()
        .map(|feed| {
            let named = match &feed {
                Feed::Literal(InputValue::Scalar(ScalarValue::Num(n))) => variants
                    .iter()
                    .find(|v| v.value as f64 == *n)
                    .and_then(|v| variant_name(v).ok())
                    .map(|name| Feed::Variant(name, *n)),
                _ => None,
            };
            named.unwrap_or(feed)
        })
        .collect()
}

/// A string as the lexer reads it: `\\ \" \n \t \r \0` escaped, other control characters
/// as `\u{…}`, everything else as it is.
pub(crate) fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn setting_text(value: &str) -> String {
    if !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        value.to_owned()
    } else {
        quoted(value)
    }
}

/// A variant's text name: its key, or else its label in snake case, so `Y Up` is
/// `y_up` and `Contain (Fit)` is `contain_fit`. Empty where neither gives one.
pub fn variant_key(variant: &EnumVariant) -> String {
    if let Some(key) = &variant.key {
        return key.clone();
    }
    variant
        .label
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("_")
}

fn variant_name(variant: &EnumVariant) -> Result<String, String> {
    let name = variant_key(variant);
    if name.is_empty() {
        return Err(format!(
            "the variant \"{}\" has no name in text",
            variant.label
        ));
    }
    if variant.key.is_some() {
        check_text_name(&name)?;
    }
    Ok(name)
}

/// The label a text name gets when none is written: `from_min` is `From Min`.
fn default_label(name: &str) -> String {
    name.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether the text writes a node where it is read, as a constant argument, and not as a
/// statement of its own: a Declare with no name, label or settings and a single reader.
pub fn is_written_inline(doc: &GraphDocument, node_id: &str) -> bool {
    let Ok(order) = Order::with_nodes(doc, doc.nodes()) else {
        return false;
    };
    order
        .index
        .get(node_id)
        .is_some_and(|&i| lone_constant(&order, i).is_some())
}

impl<'a, 'c> Printer<'a, 'c> {
    fn new(
        context: &'c mut Context<'a>,
        doc: &'a GraphDocument,
        nodes: &'a [GraphNode],
        document: Option<DocumentLayout>,
    ) -> Result<Self, String> {
        let mut order = Order::with_nodes(doc, nodes)?;
        // A document's nodes are edited by name, so its constants stay statements.
        let carried = match document {
            Some(_) => Carried::default(),
            None => carried(&order, context.lookup),
        };
        for &i in carried.constants.keys() {
            order.auto[i] = true;
        }
        let mut keys = HashMap::new();
        for input in &doc.inputs {
            let key = handle_key(input);
            keys.insert(input.id.clone(), key);
        }
        let n = order.nodes.len();
        let callable = registered_nodes()
            .iter()
            .filter(|d| !d.dev)
            .map(|d| ident(&d.type_id))
            .chain(
                library::entries()
                    .iter()
                    .map(|e| ident(e.id.trim_start_matches("std-"))),
            )
            .collect();
        Ok(Printer {
            context,
            doc,
            order,
            carried,
            resolving: OnceCell::new(),
            keys,
            plans: vec![None; n],
            output_feeds: Vec::new(),
            mentions: vec![0; n],
            owners: vec![Vec::new(); n],
            owner: vec![None; n],
            inline: vec![false; n],
            start: (0..n).collect(),
            first_component: HashMap::new(),
            names: HashMap::new(),
            item_names: HashMap::new(),
            zone_feeds: HashMap::new(),
            compute_clocks: HashMap::new(),
            used: HashSet::new(),
            callable,
            frame_last: HashMap::new(),
            document,
            zone_ends: None,
            visible: None,
        })
    }

    /// The text name of a group input, which is its key.
    fn input_name(&self, handle: &str) -> Result<String, String> {
        self.keys
            .get(handle)
            .cloned()
            .ok_or_else(|| format!("no group input {handle}"))
    }

    fn feed_of(&mut self, edge: &'a GraphEdge) -> Feed {
        let origin = self.order.origin(edge);
        let src = self.order.index[origin.source.as_str()];
        let node = &self.order.nodes[src];
        if node.is(GROUP_INPUT) {
            return Feed::Input(origin.source_handle.clone());
        }
        if let Some(&ty) = self.carried.constants.get(&src)
            && let Some((_, value)) = constant_value(&self.order, src)
        {
            return match ty {
                Some(ty) => Feed::Typed(value, ty),
                None => Feed::Literal(value),
            };
        }
        if self.order.auto[src] {
            let value = self
                .order
                .declared_value(src)
                .unwrap_or(InputValue::from(0.0));
            return Feed::Literal(value);
        }
        if node.node_type == SEPARATE {
            let component = origin.source_handle.chars().next().unwrap_or('x');
            return Feed::Component {
                separate: src,
                component,
            };
        }
        Feed::Node {
            node: src,
            handle: origin.source_handle.clone(),
        }
    }

    /// The feeds of one input, in the order its links were made.
    fn feeds_into(&mut self, node: usize, handle: &str) -> Vec<Feed> {
        let edges: Vec<&'a GraphEdge> = self.order.incoming[node]
            .iter()
            .copied()
            .filter(|e| e.target_handle == handle)
            .collect();
        if !edges.is_empty() {
            return edges.into_iter().map(|e| self.feed_of(e)).collect();
        }
        self.order.nodes[node]
            .data
            .values
            .get(handle)
            .filter(|value| self.is_changed(node, handle, value))
            .cloned()
            .map(|value| self.stored_feed(node, handle, value))
            .into_iter()
            .collect()
    }

    /// A value stored on a socket. A vector is written with the socket's type where
    /// that isn't a float's, since written bare it reads as `vecNf`.
    fn stored_feed(&self, node: usize, handle: &str, value: InputValue) -> Feed {
        if let Some(&ty) = self.carried.stored.get(&(node, handle.to_owned())) {
            return Feed::Typed(value, ty);
        }
        if matches!(value, InputValue::Vector(_))
            && let Some(ty) = self.socket_type(node, handle)
            && ty.components() > 1
            && ty.kind() != ScalarKind::F32
        {
            return Feed::Typed(value, ty);
        }
        // A select's text has no place for its type, so its values state the integer one.
        if (self.order.nodes[node].node_type == SWITCH || self.is_operator(node))
            && let Some(ty) = self.picked_integer(node, handle)
        {
            return Feed::Typed(value, ty);
        }
        Feed::Literal(value)
    }

    fn is_operator(&self, node: usize) -> bool {
        matches!(
            self.order.nodes[node].node_type.as_str(),
            "compare" | "boolean-math" | "bitwise" | "bit-shift"
        )
    }

    /// The i32 or u32 picked for an input's family, where no link into the family states it.
    fn picked_integer(&self, node: usize, handle: &str) -> Option<WgslType> {
        let data = &self.order.nodes[node];
        let inputs = &registered(&data.node_type)?.inputs;
        let family = |id: &str| {
            let input = inputs.iter().find(|i| i.id == id)?;
            Some(input_family_key(input, inputs))
        };
        let own = family(handle)?;
        let ty = *data.data.types.get(&own)?;
        let linked = self.order.incoming[node]
            .iter()
            .any(|e| family(&e.target_handle).as_ref() == Some(&own));
        (!linked && matches!(ty, WgslType::I32 | WgslType::U32)).then_some(ty)
    }

    /// The type of an input of a node, as its links and picked types give it.
    fn socket_type(&self, node: usize, handle: &str) -> Option<WgslType> {
        let data = &self.order.nodes[node];
        if data.is(GROUP_OUTPUT) {
            return self
                .doc
                .outputs
                .iter()
                .find(|o| o.id == handle)
                .and_then(|o| o.ty.fixed());
        }
        let (project, resolver) = self.resolving.get_or_init(|| {
            (
                standalone(self.doc, self.context.lookup),
                TypeResolver::new(),
            )
        });
        let node = project.resolve_node(&data.id)?;
        resolver
            .resolve(project, node, &TypeBindings::new())
            .input_type(handle)
    }

    /// Whether the input is one that falls back where nothing is linked.
    fn falls_back(&self, node: usize, handle: &str) -> bool {
        let data = &self.order.nodes[node];
        if data.is(GROUP_OUTPUT) || data.is(GROUP_INPUT) || data.is(REROUTE) {
            return false;
        }
        let (project, _) = self.resolving.get_or_init(|| {
            (
                standalone(self.doc, self.context.lookup),
                TypeResolver::new(),
            )
        });
        project.resolve_node(&data.id).is_some_and(|node| {
            resolve_descriptor(node, project)
                .inputs
                .iter()
                .any(|i| i.id == handle && i.fallback)
        })
    }

    /// Whether a stored literal is written: in a document, one at its node type's default is left out.
    fn is_changed(&self, node: usize, handle: &str, value: &InputValue) -> bool {
        let node_data = &self.order.nodes[node];
        // An input that falls back holds no value: one found stored there is never read, so
        // it is never written.
        if self.falls_back(node, handle) {
            return false;
        }
        if self.document.is_none()
            || is_zone_input(&node_data.node_type)
            || node_data.node_type == "declare"
        {
            return true;
        }
        self.default_of(node, handle) != Some(*value)
    }

    /// The default of an input of a node: a group's own, or its node type's.
    fn default_of(&self, node: usize, handle: &str) -> Option<InputValue> {
        let node_data = &self.order.nodes[node];
        match node_data.definition_ref() {
            Some(reference) => {
                let definition = library::entry_for_ref(reference)
                    .map(|entry| entry.definition().as_ref())
                    .or_else(|| (self.context.lookup)(reference))?;
                definition.defaults.get(handle).copied()
            }
            None => registered(&node_data.node_type)?
                .default_value(handle)
                .copied(),
        }
    }

    fn plan(&mut self, i: usize) -> Result<Option<Plan>, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let node = &nodes[i];
        if is_zone_input(&node.node_type) {
            return Ok(None);
        }
        match self.order.kind(i)? {
            Kind::Skip | Kind::Outputs | Kind::Frame | Kind::Zone(_) => Ok(None),
            Kind::Match => self.match_plan(i).map(Some),
            Kind::WidthSwitch => self.width_plan(i).map(Some),
            Kind::IndexSwitch => self.index_plan(i).map(Some),
            Kind::RenderTexture => self.render_plan(i).map(Some),
            Kind::Custom => self.custom_plan(i).map(Some),
            Kind::Kernel => self.kernel_plan(i).map(Some),
            Kind::Wireless => {
                let feeds = self.feeds_into(i, "in");
                let [source] = <[Feed; 1]>::try_from(feeds)
                    .map_err(|_| "a reroute takes one link".to_owned())?;
                Ok(Some(Plan::Wireless { source }))
            }
            Kind::Declare => {
                if self.order.auto[i] {
                    return Ok(None);
                }
                self.declare_plan(i)
            }
            Kind::Call => self.call_plan(i).map(Some),
            Kind::Generic => {
                if node.node_type == SEPARATE {
                    return Ok(self.separate_plan(i));
                }
                if node.node_type == SWITCH {
                    return self.select_plan(i).map(Some);
                }
                if let Some((_, what)) = REFUSED
                    .iter()
                    .find(|(t, _)| *t == node.node_type && self.document.is_none())
                {
                    return Err(format!("{what} can't be written yet"));
                }
                let extras = extra_fields(&node.data);
                if let Some((field, _)) = extras.iter().find(|(_, present)| *present) {
                    return Err(format!(
                        "a {} node's {field} can't be written yet",
                        node.node_type
                    ));
                }
                self.generic_plan(i).map(Some)
            }
        }
    }

    fn declare_plan(&mut self, i: usize) -> Result<Option<Plan>, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let node = &nodes[i];
        let ty = match node.data.types.get("declare").copied() {
            Some(ty) => ty,
            None => self
                .document
                .as_ref()
                .and_then(|d| d.declare_types.get(&node.id).copied())
                .ok_or_else(|| format!("declare {} has no type", node.id))?,
        };
        let components = ty.components();
        let linked = !self.order.incoming[i].is_empty();
        if !linked {
            let mut comps = Vec::new();
            for c in ["x", "y", "z", "w"] {
                match node.data.values.get(c) {
                    Some(InputValue::Scalar(s)) => comps.push(*s),
                    _ => break,
                }
            }
            let value = match comps.as_slice() {
                [first, second, third, fourth]
                    if first == second && second == third && third == fourth =>
                {
                    InputValue::Scalar(*first)
                }
                // Components past the type's width can be stored, but aren't read.
                _ if comps.len() > components => {
                    let mut vector = crate::types::VectorValue::default();
                    for (k, s) in comps.iter().take(components).enumerate() {
                        vector.set(k, *s);
                    }
                    InputValue::Vector(vector)
                }
                _ => {
                    let mut vector = crate::types::VectorValue::default();
                    for (k, s) in comps.iter().enumerate() {
                        vector.set(k, *s);
                    }
                    InputValue::Vector(vector)
                }
            };
            return Ok(Some(Plan::Constant { ty, value }));
        }
        let mut parts: Vec<Feed> = Vec::new();
        for c in ["x", "y", "z", "w"].iter().take(components) {
            let mut feeds = self.feeds_into(i, c);
            match feeds.len() {
                1 => parts.push(feeds.remove(0)),
                _ => return Err(format!("declare {} has a component with no value", node.id)),
            }
        }
        if parts.len() > 1 && parts.iter().all(|p| *p == parts[0]) {
            parts.truncate(1);
        }
        Ok(Some(Plan::Vector { ty, parts }))
    }

    fn call_plan(&mut self, i: usize) -> Result<Plan, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let node = &nodes[i];
        let group = node
            .group
            .as_ref()
            .ok_or_else(|| format!("call {} names no group", node.id))?;
        let reference = group.definition_ref.clone();
        let definition = self.definition_of(&reference)?;
        let name = self.callee_name(&reference)?;
        let keys: HashMap<&str, String> = definition
            .inputs
            .iter()
            .map(|h| (h.id.as_str(), handle_key(h)))
            .collect();
        let mut args = Vec::new();
        for edge in self.order.incoming[i].clone() {
            let key = keys
                .get(edge.target_handle.as_str())
                .ok_or_else(|| format!("no input {} on {name}", edge.target_handle))?;
            let feed = self.feed_of(edge);
            args.push(Arg {
                name: Some(key.clone()),
                feed,
            });
        }
        for (handle, value) in node.data.values.clone() {
            if !self.is_changed(i, &handle, &value) {
                continue;
            }
            let key = keys
                .get(handle.as_str())
                .ok_or_else(|| format!("no input {handle} on {name}"))?;
            let variants = definition
                .inputs
                .iter()
                .find(|h| h.id == handle)
                .and_then(|h| h.variants.as_deref());
            let stored = self.stored_feed(i, &handle, value);
            let feed = variant_feeds(vec![stored], variants).remove(0);
            args.push(Arg {
                name: Some(key.clone()),
                feed,
            });
        }
        // Arguments that come in the group's input order are written positionally.
        let order: Vec<String> = definition.inputs.iter().map(handle_key).collect();
        let mut positional = true;
        for (index, arg) in args.iter_mut().enumerate() {
            if positional && arg.name.as_deref() == order.get(index).map(String::as_str) {
                arg.name = None;
            } else {
                positional = false;
            }
        }
        let outputs: Vec<(String, String)> = definition
            .outputs
            .iter()
            .map(|h| (h.id.clone(), handle_key(h)))
            .collect();
        Ok(Plan::Call {
            name,
            type_arg: None,
            args,
            settings: Vec::new(),
            pre: Vec::new(),
            post: Vec::new(),
            outputs,
        })
    }

    /// The definition a group call runs: a library group's or one defined in the context.
    fn definition_of(&mut self, reference: &str) -> Result<&'a GraphDocument, String> {
        if let Some(entry) = library::entry_for_ref(reference) {
            return Ok(entry.definition());
        }
        (self.context.lookup)(reference).ok_or_else(|| format!("no group \"{reference}\""))
    }

    /// The name a group call is written with, and the group's definition written first
    /// when it isn't in the library.
    fn callee_name(&mut self, reference: &str) -> Result<String, String> {
        let stem = reference.split('@').next().unwrap_or(reference).to_owned();
        if library::entry_for_ref(reference).is_some() {
            return Ok(ident(stem.trim_start_matches("std-")));
        }
        let doc = self.definition_of(reference)?;
        let Some(id) = self.context.names.get(reference).cloned() else {
            return Err(format!("no name for group \"{reference}\" in this project"));
        };
        let label = doc.label.clone().unwrap_or_else(|| id.clone());
        let name = id.replace('-', "_");
        if self.context.defined.insert(reference.to_owned()) {
            let meta = GroupMeta {
                id: &id,
                label: &label,
                category: doc.category.as_deref().unwrap_or("custom"),
                aliases: &[],
                section: &[],
                search_section: None,
            };
            let text = write_group(self.context, &meta, doc)?;
            self.context.preamble.push_str(&text);
        }
        Ok(name)
    }

    fn generic_plan(&mut self, i: usize) -> Result<Plan, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let node = &nodes[i];
        let ty = node.node_type.as_str();
        let descriptor =
            registered(ty).ok_or_else(|| format!("a {ty} node can't be written yet"))?;
        let mut inputs: Vec<(String, bool, Vec<Feed>)> = Vec::new();
        for input in &descriptor.inputs {
            // A ramp's stops are written in its `stops`, with their colours.
            if ty == COLOR_RAMP && is_ramp_stop_id(&input.id) {
                continue;
            }
            let feeds = self.feeds_into(i, &input.id);
            inputs.push((input.id.clone(), input.variadic, feeds));
        }
        let feeds_in_order: Vec<Feed> = inputs.iter().flat_map(|(_, _, f)| f.clone()).collect();
        let outputs: Vec<(String, String)> = descriptor
            .outputs
            .iter()
            .map(|o| (o.id.clone(), o.id.clone()))
            .collect();
        let operator = |symbol: &'static str, precedence: u8| Plan::Infix {
            symbol,
            precedence,
            operands: feeds_in_order.clone(),
        };
        let setting = |key: &str| node.data.settings.get(key).map(String::as_str);
        let only_op = node.data.settings.len() == 1 && setting("op").is_some();
        let plain = node.data.settings.is_empty() && node.data.types.is_empty();
        let binary = feeds_in_order.len() == 2;
        {
            match ty {
                "add" | "mul" if plain && feeds_in_order.len() >= 2 => {
                    let (symbol, precedence) = if ty == "add" {
                        ("+", PREC_ADD)
                    } else {
                        ("*", PREC_MUL)
                    };
                    return Ok(operator(symbol, precedence));
                }
                "sub" if plain && binary => return Ok(operator("-", PREC_ADD)),
                "div" if plain && binary => return Ok(operator("/", PREC_MUL)),
                "mod" if plain && binary => return Ok(operator("%", PREC_MUL)),
                "negate" if plain && feeds_in_order.len() == 1 => {
                    return Ok(Plan::Prefix {
                        symbol: "-",
                        operand: feeds_in_order[0].clone(),
                    });
                }
                "not" if plain && feeds_in_order.len() == 1 => {
                    return Ok(Plan::Prefix {
                        symbol: "!",
                        operand: feeds_in_order[0].clone(),
                    });
                }
                "bitwise-not" if plain && feeds_in_order.len() == 1 => {
                    return Ok(Plan::Prefix {
                        symbol: "~",
                        operand: feeds_in_order[0].clone(),
                    });
                }
                "compare" if only_op && binary => {
                    let symbol = match setting("op") {
                        Some("==") => Some("=="),
                        Some("!=") => Some("!="),
                        Some("<") => Some("<"),
                        Some("<=") => Some("<="),
                        Some(">") => Some(">"),
                        Some(">=") => Some(">="),
                        _ => None,
                    };
                    if let Some(symbol) = symbol {
                        return Ok(operator(symbol, PREC_RELATIONAL));
                    }
                }
                "boolean-math" if only_op && binary => match setting("op") {
                    Some("and") => return Ok(operator("&&", 2)),
                    Some("or") => return Ok(operator("||", 1)),
                    _ => {}
                },
                "bitwise" if only_op && binary => {
                    if let Some(op @ ("&" | "|" | "^")) = setting("op") {
                        return Ok(operator(static_op(op), PREC_BITWISE));
                    }
                }
                "bit-shift" if only_op && binary => {
                    if let Some(op @ ("<<" | ">>")) = setting("op") {
                        return Ok(operator(static_op(op), PREC_BITWISE));
                    }
                }
                // A conversion whose settings are the defaults is written as a constructor: a
                // text builds it without them, and a loaded project fills them in.
                "to-float" | "to-int" | "to-uint" | "to-bool"
                    if feeds_in_order.len() == 1
                        && node.data.types.is_empty()
                        && node.data.settings.iter().all(|(key, value)| {
                            descriptor.default_data.settings.get(key) == Some(value)
                        }) =>
                {
                    let name = match ty {
                        "to-float" => "f32",
                        "to-int" => "i32",
                        "to-uint" => "u32",
                        _ => "bool",
                    };
                    return Ok(Plan::Call {
                        name: name.to_owned(),
                        type_arg: None,
                        args: vec![Arg {
                            name: None,
                            feed: feeds_in_order[0].clone(),
                        }],
                        settings: Vec::new(),
                        pre: Vec::new(),
                        post: Vec::new(),
                        outputs,
                    });
                }
                _ => {}
            }
        }
        let named_only = MEDIA_NODE_TYPES.contains(&ty) && node.data.asset.is_some();
        let mut plan = self.call_args(i, &descriptor, inputs, outputs, named_only)?;
        let (extra_pre, extra_post) = match ty {
            "curve" => (Vec::new(), self.curve_post(i)?),
            COLOR_RAMP => (Vec::new(), self.ramp_post(i)?),
            _ if MEDIA_NODE_TYPES.contains(&ty) => self.media_parts(i)?,
            _ => (Vec::new(), Vec::new()),
        };
        if let Plan::Call { pre, post, .. } = &mut plan {
            *pre = extra_pre;
            *post = extra_post;
        }
        Ok(plan)
    }

    /// `points = [point(x, y), …]`, unless the node has the default curve. A point
    /// says its kind when it isn't aligned, and each handle that isn't the one a new
    /// point gets, so a vector point's hidden handles are kept.
    fn curve_post(&self, i: usize) -> Result<Vec<Post>, String> {
        let Some(points) = self.order.nodes[i]
            .data
            .curve
            .as_deref()
            .filter(|p| *p != linear_curve().as_slice())
        else {
            return Ok(Vec::new());
        };
        let mut items = Vec::new();
        for (k, point) in points.iter().enumerate() {
            let (default_left, default_right) = smooth_handles(points, k);
            let (left, right) = (point.left != default_left, point.right != default_right);
            let mut parts = vec![number(point.x)?, number(point.y)?];
            if point.kind != CurvePointKind::Aligned || left || right {
                parts.push(curve_kind_name(point.kind).to_owned());
            }
            for (name, differs, handle) in
                [("left", left, point.left), ("right", right, point.right)]
            {
                if differs {
                    parts.push(format!(
                        "{name} = vec2f({}, {})",
                        number(handle.x)?,
                        number(handle.y)?
                    ));
                }
            }
            items.push(format!("point({})", parts.join(", ")));
        }
        Ok(vec![Post::Text(format!("points = [{}]", items.join(", ")))])
    }

    /// `stops = [stop(position, colour), …]`, unless the ramp is the default one: black to white.
    fn ramp_post(&mut self, i: usize) -> Result<Vec<Post>, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let data = &nodes[i].data;
        let stops = color_ramp_stops(data);
        let descriptor = build_color_ramp_descriptor(data);
        let mut plain = stops.len() == default_ramp().len()
            && stops
                .iter()
                .zip(default_ramp())
                .all(|(stop, default)| stop.position == default.position);
        let mut written = Vec::new();
        for stop in &stops {
            let default = descriptor.default_value(&stop.id).copied();
            let feeds: Vec<&'a GraphEdge> = self.order.incoming[i]
                .iter()
                .copied()
                .filter(|e| e.target_handle == stop.id)
                .collect();
            let feed = match feeds.as_slice() {
                [] => {
                    let value = data
                        .values
                        .get(&stop.id)
                        .copied()
                        .or(default)
                        .unwrap_or_else(|| InputValue::vector(&[0.0, 0.0, 0.0, 0.0]));
                    self.stored_feed(i, &stop.id, value)
                }
                [edge] => self.feed_of(edge),
                _ => return Err("a color ramp's stop takes one link".to_owned()),
            };
            if !matches!(&feed, Feed::Literal(value) if Some(*value) == default) {
                plain = false;
            }
            written.push((stop.position, feed));
        }
        Ok(if plain {
            Vec::new()
        } else {
            vec![Post::Stops(written)]
        })
    }

    /// The asset of an Image, Video or Audio In node, by its name when one asset of its
    /// kind has it and by its id otherwise, and a video's playback where it isn't the default.
    fn media_parts(&self, i: usize) -> Result<(Vec<String>, Vec<Post>), String> {
        let data = &self.order.nodes[i].data;
        let mut pre = Vec::new();
        let mut post = Vec::new();
        if let Some(id) = &data.asset {
            let kind = [AssetKind::Image, AssetKind::Video, AssetKind::Audio]
                .into_iter()
                .find(|k| media_node_of(*k) == Some(self.order.nodes[i].node_type.as_str()));
            let of_kind = |a: &&Asset| Some(a.kind()) == kind;
            let named = self
                .context
                .assets
                .iter()
                .filter(of_kind)
                .find(|a| a.id() == id)
                .filter(|a| {
                    self.context
                        .assets
                        .iter()
                        .filter(of_kind)
                        .filter(|other| other.name() == a.name())
                        .count()
                        == 1
                });
            match named {
                Some(asset) => pre.push(quoted(asset.name())),
                None => post.push(Post::Text(format!("asset = {}", quoted(id)))),
            }
        }
        if let Some(playback) = data.playback.filter(|p| *p != DEFAULT_PLAYBACK) {
            let VideoPlayback { start, speed, end } = playback;
            if start != DEFAULT_PLAYBACK.start {
                post.push(Post::Text(format!("start = {}", number(start)?)));
            }
            if speed != DEFAULT_PLAYBACK.speed {
                post.push(Post::Text(format!("speed = {}", number(speed)?)));
            }
            if end != DEFAULT_PLAYBACK.end {
                post.push(Post::Text(format!(
                    "end = {}",
                    match end {
                        VideoEnd::Loop => "loop",
                        VideoEnd::Hold => "hold",
                        VideoEnd::Transparent => "transparent",
                    }
                )));
            }
        }
        Ok((pre, post))
    }

    /// A registry node as a call: positional arguments in socket order, then named
    /// ones, with its settings and its type argument.
    fn call_args(
        &mut self,
        i: usize,
        descriptor: &crate::types::NodeDescriptor,
        inputs: Vec<(String, bool, Vec<Feed>)>,
        outputs: Vec<(String, String)>,
        named_only: bool,
    ) -> Result<Plan, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let node = &nodes[i];
        let mut args = Vec::new();
        let mut positional = !named_only;
        for (id, variadic, feeds) in inputs {
            let variants =
                descriptor
                    .inputs
                    .iter()
                    .find(|d| d.id == id)
                    .and_then(|d| match &d.control {
                        Some(InputControl::Enum { variants }) => Some(variants.as_slice()),
                        _ => None,
                    });
            let feeds = variant_feeds(feeds, variants);
            if feeds.is_empty() {
                positional = false;
                continue;
            }
            if variadic {
                if !positional {
                    return Err(format!(
                        "{}'s {id} is linked out of order",
                        descriptor.type_id
                    ));
                }
                args.extend(feeds.into_iter().map(|feed| Arg { name: None, feed }));
                continue;
            }
            if feeds.len() != 1 {
                return Err(format!("{}'s {id} takes one link", descriptor.type_id));
            }
            let feed = feeds
                .into_iter()
                .next()
                .unwrap_or(Feed::Literal(InputValue::from(0.0)));
            if positional {
                args.push(Arg { name: None, feed });
            } else {
                args.push(Arg {
                    name: Some(id),
                    feed,
                });
            }
        }
        let mut type_arg = None;
        for (family, ty) in &node.data.types {
            match &descriptor.type_family {
                Some(f) if f.key == *family => type_arg = Some(*ty),
                _ => {
                    return Err(format!(
                        "{}'s {family} type can't be written yet",
                        descriptor.type_id
                    ));
                }
            }
        }
        let settings: Vec<(String, String)> = node
            .data
            .settings
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        Ok(Plan::Call {
            name: ident(&descriptor.type_id),
            type_arg,
            args,
            settings,
            pre: Vec::new(),
            post: Vec::new(),
            outputs,
        })
    }

    /// Plans every node, then decides which are written inline.
    fn analyse(&mut self) -> Result<(), String> {
        let n = self.order.nodes.len();
        for i in 0..n {
            self.plans[i] = self.plan(i)?;
        }
        for (oi, output) in self.doc.outputs.iter().enumerate() {
            let feed = match self.order.home_of(oi) {
                Ok(home) => match self.order.incoming[home]
                    .iter()
                    .copied()
                    .find(|e| e.target_handle == output.id)
                {
                    Some(edge) => Some(self.feed_of(edge)),
                    None => self.order.nodes[home]
                        .data
                        .values
                        .get(&output.id)
                        .cloned()
                        .map(|value| self.stored_feed(home, &output.id, value)),
                },
                Err(_) => None,
            };
            self.output_feeds.push(feed);
        }
        self.zone_feeds = self.collect_zone_feeds()?;
        self.count_mentions();
        if self.document.is_some() {
            self.decide_inline_document();
        } else {
            self.decide_inline()?;
        }
        Ok(())
    }

    fn check_paired(&self, z: usize) -> Result<(), String> {
        let nodes = self.order.nodes;
        let paired = nodes
            .get(z + 1)
            .filter(|n| is_zone_input(&n.node_type))
            .and_then(|n| n.data.paired_output.as_deref());
        if paired == Some(nodes[z].id.as_str()) {
            Ok(())
        } else {
            Err(format!("zone {} has no input after it", nodes[z].id))
        }
    }

    /// The feeds each zone reads: its count, and per item its initial value, sizes and next value.
    fn collect_zone_feeds(&mut self) -> Result<HashMap<usize, ZoneFeeds>, String> {
        let mut found = HashMap::new();
        for z in 0..self.order.nodes.len() {
            let Some(kind) = self.zone_at(z) else {
                continue;
            };
            let input = z + 1;
            self.check_paired(z)?;
            let count = match kind {
                ZoneKind::Simulation | ZoneKind::Compute => None,
                _ => Some(
                    self.feeds_into(input, ITERATIONS_HANDLE)
                        .into_iter()
                        .next()
                        .ok_or_else(|| {
                            format!("zone {} has no iterations", self.order.nodes[z].id)
                        })?,
                ),
            };
            let items = self.order.nodes[z].data.items.clone().unwrap_or_default();
            let mut item_feeds = Vec::new();
            for item in &items {
                let handles = item_size_handles(&item.id);
                let first = |this: &mut Self, handle: &str| {
                    this.feeds_into(z, handle)
                        .into_iter()
                        .chain(this.feeds_into(input, handle))
                        .next()
                };
                item_feeds.push(ItemFeeds {
                    initial: self.feeds_into(input, &item.id).into_iter().next(),
                    scale: first(self, &handles.scale),
                    like: first(self, &handles.like),
                    pixels: first(self, &handles.pixels),
                    next: self.feeds_into(z, &item.id).into_iter().next(),
                    index: match item.buffer {
                        Some(_) => first(self, &buffer_index_handle(&item.id)),
                        None => first(self, &texture_position_handle(&item.id)),
                    },
                    length: first(self, &buffer_length_handle(&item.id)),
                });
            }
            let domain = (kind == ZoneKind::Compute)
                .then(|| self.feeds_into(z, DOMAIN_SIZE_HANDLE).into_iter().next())
                .flatten();
            found.insert(
                z,
                ZoneFeeds {
                    count,
                    domain,
                    items: item_feeds,
                },
            );
        }
        Ok(found)
    }

    /// A Separate Vector's plan: the base of its swizzles. A Separate Vector is never a
    /// node of its own in the text, so this only records the plan.
    fn separate_plan(&mut self, i: usize) -> Option<Plan> {
        if self.order.nodes[i].node_type != SEPARATE {
            return None;
        }
        let input = registered(SEPARATE)?.inputs.first()?.id.clone();
        let base = self.feeds_into(i, &input).into_iter().next()?;
        Some(Plan::Separate { base })
    }

    fn count_mentions(&mut self) {
        let n = self.order.nodes.len();
        let mut mentions = vec![0usize; n];
        let mut owners: Vec<Vec<Owner>> = vec![Vec::new(); n];
        let note =
            |feed: &Feed, owner: Owner, mentions: &mut Vec<usize>, owners: &mut Vec<Vec<Owner>>| {
                let source = match feed {
                    Feed::Node { node, .. } => Some(*node),
                    Feed::Component { separate, .. } => Some(*separate),
                    _ => None,
                };
                if let Some(source) = source {
                    mentions[source] += 1;
                    if !owners[source].contains(&owner) {
                        owners[source].push(owner);
                    }
                }
            };
        for i in 0..n {
            let Some(plan) = self.plans[i].clone() else {
                continue;
            };
            for feed in plan.feeds() {
                note(feed, Owner::Node(i), &mut mentions, &mut owners);
                if let Feed::Component {
                    separate,
                    component,
                } = feed
                {
                    self.first_component.entry(*separate).or_insert(*component);
                }
            }
        }
        for (oi, feed) in self.output_feeds.clone().iter().enumerate() {
            if let Some(feed) = feed {
                note(feed, Owner::Output(oi), &mut mentions, &mut owners);
            }
        }
        for (z, zone) in &self.zone_feeds {
            let outer = zone.count.iter().chain(&zone.domain);
            let feeds = outer.chain(zone.items.iter().flat_map(|item| {
                [
                    &item.index,
                    &item.length,
                    &item.initial,
                    &item.scale,
                    &item.like,
                    &item.pixels,
                    &item.next,
                ]
                .into_iter()
                .flatten()
            }));
            for feed in feeds {
                note(feed, Owner::Zone(*z), &mut mentions, &mut owners);
            }
        }
        self.mentions = mentions;
        self.owners = owners;
    }

    /// Chooses the inline nodes. A node is inline when it has one owner that reads
    /// it once (a Separate Vector may have several, and the first is its owner), and
    /// building the owner's expression makes it at the point the builder did. That
    /// holds when the inline operands of the owner are made back to back just before
    /// it, and no statement comes between them.
    fn decide_inline(&mut self) -> Result<(), String> {
        let n = self.order.nodes.len();
        let mut candidate = vec![false; n];
        // Levels of inline nodes in each node's expression, its own included.
        let mut depth = vec![1usize; n];
        for k in 0..n {
            let Some(plan) = self.plans[k].clone() else {
                continue;
            };
            let data = &self.order.nodes[k].data;
            if !plan.inlinable() || data.label.is_some() || data.hide_unlinked == Some(true) {
                continue;
            }
            let owners = self.owners[k].clone();
            let owner = match owners.as_slice() {
                [] => continue,
                [only] if matches!(plan, Plan::Separate { .. }) || self.mentions[k] == 1 => *only,
                many if matches!(plan, Plan::Separate { .. }) => {
                    match many.iter().find(|o| matches!(o, Owner::Node(_))) {
                        Some(first) if many.iter().all(|o| matches!(o, Owner::Node(_))) => *first,
                        _ => continue,
                    }
                }
                _ => continue,
            };
            if let Owner::Node(j) = owner
                && self.order.frame_of[k] != self.order.frame_of[j]
            {
                continue;
            }
            candidate[k] = true;
            self.owner[k] = Some(owner);
        }
        // A Separate Vector read more than once keeps its base as a name.
        for k in 0..n {
            if let Some(Plan::Separate {
                base: Feed::Node { node, .. },
            }) = &self.plans[k]
                && self.mentions[k] > 1
            {
                candidate[*node] = false;
            }
        }
        for j in 0..n {
            let Some(plan) = self.plans[j].clone() else {
                continue;
            };
            // A source read twice in one expression (two swizzles of a Separate Vector)
            // is made once, where it's first read.
            let mut sources: Vec<usize> = Vec::new();
            for source in plan.feeds().into_iter().filter_map(|f| match f {
                Feed::Node { node, .. } => Some(*node),
                Feed::Component { separate, .. } => Some(*separate),
                _ => None,
            }) {
                if !sources.contains(&source) {
                    sources.push(source);
                }
            }
            let mut accepted = Vec::new();
            let mut roots = Vec::new();
            let mut first = None;
            let mut expect: Option<usize> = None;
            let mut contiguous = true;
            for &k in &sources {
                if candidate[k] && self.owner[k] == Some(Owner::Node(j)) {
                    let lo = self.start[k];
                    match expect {
                        None => first = Some(lo),
                        Some(e) if e != lo => contiguous = false,
                        Some(_) => {}
                    }
                    expect = Some(self.next_opaque(k));
                    accepted.push(k);
                } else {
                    roots.push(k);
                }
            }
            if accepted.is_empty() {
                continue;
            }
            let lo = first.unwrap_or(j);
            let deepest = accepted.iter().map(|&k| depth[k]).max().unwrap_or(0);
            let fits = contiguous
                && expect == Some(j)
                && roots.iter().all(|&r| r < lo)
                && deepest < MAX_GROUP_INLINE_DEPTH;
            if fits {
                for k in accepted {
                    self.inline[k] = true;
                }
                self.start[j] = lo;
                depth[j] = deepest + 1;
            }
        }
        // Outputs: an inline source ends just before its output's position.
        for (oi, feed) in self.output_feeds.clone().iter().enumerate() {
            let source = match feed {
                Some(Feed::Node { node, .. }) => *node,
                Some(Feed::Component { separate, .. }) => *separate,
                _ => continue,
            };
            if !candidate[source] || self.owner[source] != Some(Owner::Output(oi)) {
                continue;
            }
            let position = self.output_position(oi)?;
            let home = self.order.home_of(oi)?;
            let same_frame = self.order.frame_of[source] == self.order.frame_of[home];
            if source == position || (self.next_opaque(source) == position && same_frame) {
                self.inline[source] = true;
            }
        }
        Ok(())
    }

    /// Whether node `i` is made by what's built around it rather than by a statement:
    /// a Group Input (made at the first link from it) or an auto literal (made by the
    /// node it feeds). They don't break the run of nodes an expression makes.
    fn transparent(&self, i: usize) -> bool {
        self.order.nodes[i].is(GROUP_INPUT) || self.order.auto[i]
    }

    /// The first node after `k` that is not transparent.
    fn next_opaque(&self, k: usize) -> usize {
        let mut next = k + 1;
        while next < self.order.nodes.len() && self.transparent(next) {
            next += 1;
        }
        next
    }

    /// The node after which output `oi` is written: where the builder made it.
    fn output_position(&self, oi: usize) -> Result<usize, String> {
        self.order
            .pending
            .iter()
            .find(|(_, o)| *o == oi)
            .map(|(p, _)| *p)
            .ok_or_else(|| format!("output {oi} isn't in the order"))
    }
}

fn curve_kind_name(kind: CurvePointKind) -> &'static str {
    match kind {
        CurvePointKind::Vector => "vector",
        CurvePointKind::Free => "free",
        CurvePointKind::Aligned => "aligned",
        CurvePointKind::Mirrored => "mirrored",
    }
}

fn static_op(op: &str) -> &'static str {
    match op {
        "&" => "&",
        "|" => "|",
        "^" => "^",
        "<<" => "<<",
        _ => ">>",
    }
}

const SEPARATE: &str = "separate-vector";

/// The `as T` after a match's scrutinee, when its cases are converted to a type.
fn as_text(typed: Option<WgslType>) -> String {
    typed.map_or(String::new(), |ty| format!(" as {}", ty.id()))
}

impl<'a, 'c> Printer<'a, 'c> {
    fn render(&mut self, meta: &GroupMeta<'_>) -> Result<String, String> {
        let nodes_len = self.order.nodes.len();
        for input in &self.doc.inputs {
            let key = self.input_name(&input.id)?;
            self.used.insert(key);
        }
        let mut last_in_frame = HashMap::new();
        for k in 0..nodes_len {
            if let (Some(_), false, Some(frame)) = (
                self.plans[k].as_ref(),
                self.inline[k],
                self.order.frame_of[k],
            ) {
                last_in_frame.insert(frame, k);
            }
        }
        self.frame_last = last_in_frame
            .into_iter()
            .map(|(frame, k)| (k, frame))
            .collect();
        for z in 0..nodes_len {
            if let Some(kind) = self.zone_at(z) {
                self.name_zone(z, kind);
            }
        }
        for k in 0..nodes_len {
            if self.plans[k].is_some() && !self.inline[k] {
                let base = self.base_name(k)?;
                let name = self.alloc(&base);
                self.names.insert(k, name);
            }
        }
        // A node that feeds an output is named after it, when it has no label of its own.
        for k in 0..nodes_len {
            let Some(name) = self.names.get(&k).cloned() else {
                continue;
            };
            let Some(oi) = self.owners[k].iter().find_map(|o| match o {
                Owner::Output(oi) => Some(*oi),
                Owner::Node(_) | Owner::Zone(_) => None,
            }) else {
                continue;
            };
            if self.order.nodes[k].data.label.is_some() {
                continue;
            }
            let key = handle_key(&self.doc.outputs[oi]);
            if key != name {
                self.used.remove(&name);
                let named = self.alloc(&key);
                self.names.insert(k, named);
            }
        }
        let mut out = String::new();
        out.push_str(&header(meta, self.widget_attr()?)?);
        for variable in &self.doc.type_variables {
            // A variable saved without a key is named by its name, as the text reads it back.
            let key = variable
                .key
                .clone()
                .unwrap_or_else(|| variable.name.to_lowercase());
            if key != variable.name.to_lowercase() {
                return Err(format!(
                    "type variable {} is keyed {key}; text names it by its name in lower case",
                    variable.name
                ));
            }
            let types: Vec<String> = variable.types.iter().map(|t| t.id()).collect();
            let _ = writeln!(out, "  type {} = {}", variable.name, types.join(" | "));
        }
        for input in &self.doc.inputs {
            let line = self.input_line(input)?;
            let _ = writeln!(out, "  {line}");
        }
        self.walk(&mut out, 0, nodes_len, 1)?;
        out.push_str("}\n");
        Ok(out)
    }

    /// Whether `name` may be bound to a value an enum socket can be linked to, so
    /// that written there it reads as the binding rather than as a variant. True
    /// where the value's type isn't known.
    fn binds_number(&self, name: &str) -> bool {
        if !self.used.contains(name) {
            return false;
        }
        let takes = |ty: WgslType| is_connection_compatible(ty, WgslType::U32);
        let input = self
            .doc
            .inputs
            .iter()
            .find(|i| self.keys.get(&i.id).is_some_and(|key| key == name));
        if let Some(input) = input {
            return match input.ty {
                HandleType::Fixed(ty) => takes(ty),
                _ => true,
            };
        }
        let Some((&node, _)) = self.names.iter().find(|(_, n)| *n == name) else {
            return true;
        };
        let outputs = node_output_types(self.doc, &self.order.nodes[node].id);
        outputs.is_empty() || matches!(outputs.as_slice(), [(_, ty)] if takes(*ty))
    }

    fn alloc(&mut self, base: &str) -> String {
        let mut stem = if base.is_empty() {
            "value".to_owned()
        } else {
            base.to_owned()
        };
        if self.callable.contains(&stem) {
            stem.push_str("_value");
        }
        let mut name = stem.clone();
        let mut n = 2;
        while self.used.contains(&name) || reserved(&name) {
            name = format!("{stem}{n}");
            n += 1;
        }
        self.used.insert(name.clone());
        name
    }

    /// The name a node's `let` is given, before it's made unique: its label, the frame
    /// it ends, the swizzle it reads, or the type it is.
    fn base_name(&self, k: usize) -> Result<String, String> {
        let node = &self.order.nodes[k];
        if let Some(label) = node.data.label.as_deref() {
            return Ok(ident(label));
        }
        if let Some(label) = self
            .frame_last
            .get(&k)
            .and_then(|f| self.order.nodes[*f].data.label.as_deref())
        {
            return Ok(ident(label));
        }
        Ok(match self.plans[k].as_ref() {
            Some(Plan::Separate { base }) => {
                let component = self.first_component.get(&k).copied().unwrap_or('x');
                match self.feed_name(base) {
                    Some(source) => format!("{source}_{component}"),
                    None => component.to_string(),
                }
            }
            Some(Plan::Constant { .. }) => "constant".to_owned(),
            Some(Plan::Match { .. } | Plan::WidthMatch { .. }) => "choice".to_owned(),
            Some(Plan::Index { .. }) => "item".to_owned(),
            Some(Plan::Select { .. }) => "chosen".to_owned(),
            Some(Plan::Render { .. }) => "textures".to_owned(),
            Some(Plan::Custom { .. }) => "custom".to_owned(),
            Some(Plan::Vector { .. }) => "vector".to_owned(),
            _ if node.is(NODE_GROUP) => {
                let reference = node
                    .group
                    .as_ref()
                    .map(|g| g.definition_ref.clone())
                    .unwrap_or_default();
                let stem = reference.split('@').next().unwrap_or_default();
                ident(stem.trim_start_matches("std-"))
            }
            _ => ident(&node.node_type),
        })
    }

    /// The name of what a feed reads, when it has one: an input's key or a named node's name.
    fn feed_name(&self, feed: &Feed) -> Option<String> {
        match feed {
            Feed::Input(handle) => self.input_name(handle).ok(),
            Feed::Node { node, .. } => self.names.get(node).cloned(),
            _ => None,
        }
    }

    fn input_line(&self, input: &GroupHandleDef) -> Result<String, String> {
        let key = self.input_name(&input.id)?;
        check_text_name(&key)?;
        let mut attrs = Vec::new();
        if let Some(min) = input.min {
            attrs.push(format!("@min({})", number(min)?));
        }
        if let Some(max) = input.max {
            attrs.push(format!("@max({})", number(max)?));
        }
        if input.compiled == Some(true) {
            attrs.push("@compiled".to_owned());
        }
        match input.display {
            Some(ColorDisplay::Swatch) => attrs.push("@display(swatch)".to_owned()),
            Some(ColorDisplay::Wheel) => attrs.push("@display(wheel)".to_owned()),
            None => {}
        }
        if let Some(owner) = &input.owner {
            let enum_input = self
                .doc
                .inputs
                .iter()
                .find(|h| h.id == owner.enum_id)
                .ok_or_else(|| format!("{key} is shown by an input that isn't in the group"))?;
            let enum_key = self.input_name(&enum_input.id)?;
            if enum_input
                .variants
                .as_ref()
                .is_some_and(|v| *v == toggle_variants())
            {
                attrs.push(match owner.values.as_slice() {
                    [1] => format!("@show_if({enum_key})"),
                    [0] => format!("@show_if(!{enum_key})"),
                    _ => {
                        return Err(format!(
                            "{key} is shown by a value its bool input doesn't have"
                        ));
                    }
                });
            } else {
                let mut names = Vec::with_capacity(owner.values.len());
                for value in &owner.values {
                    let variant = enum_input
                        .variants
                        .as_ref()
                        .and_then(|vs| vs.iter().find(|v| v.value == *value))
                        .ok_or_else(|| {
                            format!("{key} is shown by a value its input doesn't have")
                        })?;
                    names.push(variant_name(variant)?);
                }
                attrs.push(match names.as_slice() {
                    [name] => format!("@show_if({enum_key} == {name})"),
                    _ => format!("@show_if({enum_key}: {})", names.join(" | ")),
                });
            }
        }
        if let Some(owner) = &input.type_owner {
            let variable = self
                .doc
                .type_variables
                .iter()
                .find(|v| v.id == owner.variable)
                .ok_or_else(|| {
                    format!("{key} is shown by a type variable that isn't in the group")
                })?;
            let types: Vec<String> = owner.types.iter().map(|t| t.id()).collect();
            attrs.push(format!(
                "@show_if({}: {})",
                variable.name,
                types.join(" | ")
            ));
        }
        let mut line = String::new();
        for attr in &attrs {
            line.push_str(attr);
            line.push(' ');
        }
        let default = self.doc.defaults.get(&input.id);
        let label = if input.label != key {
            format!(" {}", quoted(&input.label))
        } else {
            String::new()
        };
        match (&input.variants, &input.ty) {
            (Some(variants), _) if *variants == toggle_variants() => {
                let initial = match default.map(|d| d.component(0)) {
                    Some(v) => v != 0.0,
                    None => false,
                };
                let _ = write!(line, "in {key}: bool{label} = {initial}");
            }
            (Some(variants), _) => {
                let mut items = Vec::new();
                let mut expected = 0;
                for variant in variants {
                    let mut item = String::new();
                    if let Some(fallback) = variant.falls_back_to {
                        let target = variants
                            .iter()
                            .find(|v| v.value == fallback)
                            .ok_or_else(|| {
                                format!(
                                    "the variant \"{}\" of {key} falls back to a value no variant has",
                                    variant.label
                                )
                            })?;
                        let _ = write!(item, "@falls_back_to({}) ", variant_name(target)?);
                    }
                    item.push_str(&variant_name(variant)?);
                    if let Some(types) = &variant.types {
                        let names: Vec<String> = types.iter().map(|t| t.id()).collect();
                        let _ = write!(item, "({})", names.join(" | "));
                    }
                    if variant.value != expected {
                        let _ = write!(item, " = {}", variant.value);
                    }
                    if default_label(&variant_name(variant)?) != variant.label {
                        let _ = write!(item, " {}", quoted(&variant.label));
                    }
                    items.push(item);
                    expected = variant.value + 1;
                }
                let param = match &input.variants_by {
                    Some(var) => {
                        let name = self
                            .doc
                            .type_variables
                            .iter()
                            .find(|v| v.id == *var)
                            .map(|v| v.name.clone())
                            .ok_or_else(|| {
                                format!(
                                    "{key} is enum over a type variable that isn't in the group"
                                )
                            })?;
                        format!("({name})")
                    }
                    None => String::new(),
                };
                let first = variants.first().map(|v| v.value);
                let initial = match default {
                    Some(value) => {
                        let value = value.component(0) as i64;
                        match variants.iter().find(|v| v.value == value) {
                            Some(v) if Some(value) != first => {
                                format!(" = {}", variant_name(v)?)
                            }
                            Some(_) => String::new(),
                            None => format!(" = {value}"),
                        }
                    }
                    None => String::new(),
                };
                let _ = write!(
                    line,
                    "in {key}: enum{param} {{ {} }}{label}{initial}",
                    items.join(", ")
                );
            }
            (None, HandleType::Fixed(WgslType::Bool)) => {
                return Err(format!(
                    "input {key} is a plain bool; the text writes bools as toggles, and plain bools are waiting on a decision"
                ));
            }
            (None, HandleType::Fixed(ty)) => {
                let default_text = match default {
                    Some(value) => format!(" = {}", value_text(value)?),
                    None => String::new(),
                };
                let _ = write!(line, "in {key}: {}{label}{default_text}", ty.id());
            }
            (None, HandleType::Variable { variable }) => {
                let name = self
                    .doc
                    .type_variables
                    .iter()
                    .find(|v| v.id == *variable)
                    .map(|v| v.name.clone())
                    .ok_or_else(|| {
                        format!("{key} is typed by a type variable that isn't in the group")
                    })?;
                let default_text = match default {
                    Some(value) => format!(" = {}", value_text(value)?),
                    None => String::new(),
                };
                let _ = write!(line, "in {key}: {name}{label}{default_text}");
            }
            (None, HandleType::Inferred) => return Err(format!("input {key} has no type")),
        }
        Ok(line)
    }

    /// The statements of the nodes in `from..to`, at `depth`, each followed by the outputs
    /// the builder made right after it. A frame's outputs are written inside it.
    fn walk(&self, out: &mut String, from: usize, to: usize, depth: usize) -> Result<(), String> {
        let mut i = from;
        while i < to {
            if self.order.kind(i)? == Kind::Frame {
                let end = self.order.frame_end(i, to);
                self.frame_header(out, i, depth)?;
                if let Some(visible) = &self.visible {
                    visible.borrow_mut().frames.push(i);
                }
                self.walk(out, i + 1, end, depth + 1)?;
                if let Some(visible) = &self.visible {
                    visible.borrow_mut().frames.pop();
                }
                indent(out, depth);
                out.push_str("}\n");
                i = end;
            } else if let Kind::Zone(_) = self.order.kind(i)? {
                let end = self.zone(out, i, to, depth)?;
                self.outputs(out, i, end, depth)?;
                i = end;
            } else {
                self.statement(out, i, depth)?;
                self.outputs(out, i, i + 1, depth)?;
                i += 1;
            }
        }
        Ok(())
    }

    /// The kind of the zone whose output node is `z`, if it is one.
    fn zone_at(&self, z: usize) -> Option<ZoneKind> {
        let ty = self.order.nodes[z].node_type.as_str();
        if is_zone_output(ty) {
            zone_kind_of(ty)
        } else {
            None
        }
    }

    /// Names a zone's clock and its items: a state's name is also its result's, after the block.
    fn name_zone(&mut self, z: usize, kind: ZoneKind) {
        let (clock_base, clock) = match kind {
            ZoneKind::Simulation => ("dt", DELTA_TIME_HANDLE),
            ZoneKind::Compute => ("cell", ""),
            _ => ("i", ITERATION_HANDLE),
        };
        let name = self.alloc(clock_base);
        if kind == ZoneKind::Compute {
            self.compute_clocks.insert(z + 1, name);
        } else {
            self.item_names.insert((z + 1, clock.to_owned()), name);
        }
        let items = self.order.nodes[z].data.items.clone().unwrap_or_default();
        // A state item is named from its label, made unique: two zones' items can share a
        // label, and a later zone's name would hide the earlier zone's result.
        for item in items {
            let name = self.alloc(&ident(&item.label));
            self.item_names.insert((z, item.id.clone()), name.clone());
            self.item_names.insert((z + 1, item.id), name);
        }
    }

    /// The node after a zone's last one: the zone's body runs to the last node its links reach.
    fn zone_end(&self, z: usize, limit: usize) -> usize {
        let arranged = self.document.as_ref().map(|layout| &layout.zone_ends);
        if let Some(ends) = arranged.or(self.zone_ends.as_ref()) {
            return ends.get(&z).copied().unwrap_or(limit);
        }
        let input = z + 1;
        let mut last = input;
        let mut seen = HashSet::new();
        let mut stack = vec![z, input];
        while let Some(node) = stack.pop() {
            for &edge in &self.order.incoming[node] {
                let source = self.order.source_index(edge);
                if source > input && source < limit && seen.insert(source) {
                    last = last.max(source);
                    stack.push(source);
                }
            }
        }
        last + 1
    }

    /// Writes the zone whose output node is `z`: its header, each state item
    /// declared before the body nodes that read it, the body, and the next value
    /// of each item. Returns the node after the zone.
    fn zone(
        &self,
        out: &mut String,
        z: usize,
        limit: usize,
        depth: usize,
    ) -> Result<usize, String> {
        let nodes = self.order.nodes;
        let input = z + 1;
        let Kind::Zone(kind) = self.order.kind(z)? else {
            return Err(format!("node {} isn't a zone", nodes[z].id));
        };
        let feeds = self
            .zone_feeds
            .get(&z)
            .ok_or_else(|| format!("zone {} has no feeds", nodes[z].id))?;
        let end = self.zone_end(z, limit);
        let clock = match kind {
            ZoneKind::Simulation => DELTA_TIME_HANDLE,
            _ => ITERATION_HANDLE,
        };
        let mut cursor = z + 2;
        let domain = match &feeds.domain {
            Some(Feed::Node { node, .. }) => Some(*node),
            Some(Feed::Component { separate, .. }) => Some(*separate),
            _ => None,
        };
        if let Some(need) = domain.filter(|&source| source >= cursor && source < end) {
            self.walk(out, cursor, need + 1, depth)?;
            cursor = need + 1;
        }
        let header = match (kind, &feeds.count) {
            (ZoneKind::Compute, _) => {
                let clock_name = self
                    .compute_clocks
                    .get(&input)
                    .ok_or_else(|| format!("compute zone {} has no clock", nodes[z].id))?;
                format!("{} as {clock_name} {{", self.zone_header(z)?)
            }
            (ZoneKind::Simulation, _) => {
                let clock_name = self.item_name(input, clock)?;
                format!("simulate as {clock_name} {{")
            }
            (ZoneKind::Passes, Some(count)) => {
                let clock_name = self.item_name(input, clock)?;
                format!("passes {} as {clock_name} {{", self.feed_text(count, None)?)
            }
            (_, Some(count)) => {
                let clock_name = self.item_name(input, clock)?;
                let mut attrs = String::new();
                if kind == ZoneKind::Repeat {
                    if nodes[input].data.unroll == Some(true) {
                        attrs.push_str("@unroll ");
                    }
                    // Stated also where the count written out is over it: without
                    // the attribute that text is refused.
                    let max = zone_max_iterations(&nodes[input]);
                    let over = matches!(
                        count,
                        Feed::Literal(InputValue::Scalar(ScalarValue::Num(n)))
                            if *n > f64::from(max)
                    );
                    if max != DEFAULT_MAX_ITERATIONS || over {
                        let _ = write!(attrs, "@max_iterations({max}) ");
                    }
                }
                format!(
                    "{attrs}repeat {} as {clock_name} {{",
                    self.feed_text(count, None)?
                )
            }
            (_, None) => return Err(format!("zone {} has no count", nodes[z].id)),
        };
        indent(out, depth);
        out.push_str(&zone_attrs(&nodes[input], &nodes[z]));
        out.push_str(&header);
        out.push('\n');
        self.check_frame(z)?;
        if let Some(visible) = &self.visible {
            visible.borrow_mut().blocks.push(HashSet::from([input]));
        }

        let items = nodes[z].data.items.as_deref().unwrap_or(&[]);
        for (item, item_feeds) in items.iter().zip(&feeds.items) {
            let sources = [
                &item_feeds.scale,
                &item_feeds.like,
                &item_feeds.pixels,
                &item_feeds.length,
            ]
            .into_iter()
            .flatten()
            .filter_map(|feed| match feed {
                Feed::Node { node, .. } => Some(*node),
                Feed::Component { separate, .. } => Some(*separate),
                _ => None,
            })
            .filter(|&source| source >= cursor && source < end)
            .max();
            if let Some(need) = sources {
                self.walk(out, cursor, need + 1, depth + 1)?;
                cursor = need + 1;
            }
            indent(out, depth + 1);
            out.push_str(&self.state_line(z, item, item_feeds)?);
            out.push('\n');
        }
        self.walk(out, cursor, end, depth + 1)?;

        // An assignment changes its item's name from then on, so an item whose next value
        // reads another item's start value is assigned before that item.
        let reads: Vec<Option<usize>> = feeds
            .items
            .iter()
            .map(|item_feeds| match &item_feeds.next {
                Some(Feed::Node { node, handle }) if *node == input => {
                    items.iter().position(|item| item.id == *handle)
                }
                _ => None,
            })
            .collect();
        let mut pending: Vec<usize> = (0..items.len()).collect();
        while !pending.is_empty() {
            let ready = pending
                .iter()
                .position(|&i| !pending.iter().any(|&j| j != i && reads[j] == Some(i)))
                .ok_or_else(|| {
                    format!("zone {} has state items that read each other's start values; text can't say that yet", nodes[z].id)
                })?;
            let i = pending.remove(ready);
            let (item, item_feeds) = (&items[i], &feeds.items[i]);
            // A repeat or simulation item with no next value is left as it starts: no
            // assignment is written. A compute item has no start value to keep.
            let Some(next) = item_feeds.next.as_ref() else {
                if matches!(kind, ZoneKind::Compute) {
                    return Err(format!(
                        "compute zone {} has an item with no value: the dispatch writes it",
                        nodes[z].id
                    ));
                }
                continue;
            };
            let name = self.item_name(z, &item.id)?;
            indent(out, depth + 1);
            let element = match &item_feeds.index {
                Some(index) => format!("[{}]", self.feed_text(index, None)?),
                None if item.buffer.is_some() => "[0]".to_owned(),
                None => String::new(),
            };
            let _ = writeln!(out, "{name}{element} = {}", self.feed_text(next, None)?);
        }
        indent(out, depth);
        out.push_str("}\n");
        if let Some(visible) = &self.visible {
            let mut visible = visible.borrow_mut();
            visible.blocks.pop();
            visible.state(z);
        }
        Ok(end)
    }

    /// `compute` with the attributes a zone's settings differ from the defaults by.
    fn zone_header(&self, z: usize) -> Result<String, String> {
        let node = &self.order.nodes[z];
        let domain = self.zone_feeds.get(&z).and_then(|f| f.domain.as_ref());
        let size = self.domain_text(node, domain)?;
        self.compute_header(node, size, |item| self.item_name(z, &item.id))
    }

    /// The size `@domain(…)` gives the dispatch of `node`, when it has one of its own.
    fn domain_text(&self, node: &GraphNode, feed: Option<&Feed>) -> Result<Option<String>, String> {
        Ok(match feed {
            Some(feed) => Some(self.pixels_text(feed)?),
            // Asked for and left at the default.
            None if node.data.settings.get(DOMAIN_SETTING).map(String::as_str)
                == Some(DOMAIN_OF_SIZE) =>
            {
                Some(format!("px({DEFAULT_DOMAIN_SIZE}, {DEFAULT_DOMAIN_SIZE})"))
            }
            None => None,
        })
    }

    /// `compute` with the attributes the settings of `node`, a compute zone's output or a
    /// Custom Compute node, differ from the defaults by. `name` is an item's.
    fn compute_header(
        &self,
        node: &GraphNode,
        size: Option<String>,
        name: impl Fn(&ZoneItem) -> Result<String, String>,
    ) -> Result<String, String> {
        let settings = &node.data.settings;
        let mut header = String::from("compute");
        let workgroup = settings
            .get(WORKGROUP_SETTING)
            .map_or(DEFAULT_WORKGROUP, String::as_str);
        if workgroup != DEFAULT_WORKGROUP {
            let [w, h] = parse_size_setting(workgroup);
            let _ = write!(header, " @workgroup({w}, {h})");
        }
        let texels = settings
            .get(TEXELS_SETTING)
            .map_or(workgroup, String::as_str);
        if texels != workgroup {
            let [w, h] = parse_size_setting(texels);
            let _ = write!(header, " @texels({w}, {h})");
        }
        if let Some(size) = size {
            let _ = write!(header, " @domain({size})");
        } else if let Some(domain) = settings.get(DOMAIN_SETTING) {
            let item = node
                .data
                .items
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .find(|item| item.id == *domain)
                .ok_or_else(|| format!("compute zone {} domain isn't one of its items", node.id))?;
            let name = name(item)?;
            let _ = write!(header, " @domain({name})");
        }
        Ok(header)
    }

    /// `@format(…) @size(…) state name: type = initial` for one zone item.
    fn state_line(&self, z: usize, item: &ZoneItem, feeds: &ItemFeeds) -> Result<String, String> {
        let name = self.item_name(z + 1, &item.id)?;
        let ty = match &item.ty {
            HandleType::Fixed(ty) => ty.id().to_owned(),
            HandleType::Variable { variable } => self
                .doc
                .type_variables
                .iter()
                .find(|v| v.id == *variable)
                .map(|v| v.name.clone())
                .ok_or_else(|| {
                    format!(
                        "zone item {} is typed by a type variable that isn't in the group",
                        item.label
                    )
                })?,
            HandleType::Inferred => {
                let key = (self.order.nodes[z].id.clone(), item.id.clone());
                let resolved = self.document.as_ref().and_then(|d| d.item_types.get(&key));
                match resolved {
                    Some(ty) => ty.id().to_owned(),
                    None => return Err(format!("zone item {} has no type", item.label)),
                }
            }
        };
        let mut line = String::new();
        if name != item.label {
            let _ = write!(line, "@label({}) ", quoted(&item.label));
        }
        if let Some(length) = &feeds.length {
            let _ = write!(line, "@length({}) ", self.feed_text(length, None)?);
        }
        let ty = match item.buffer {
            Some(mode) => {
                if mode != BufferMode::Write {
                    let _ = write!(line, "@mode({}) ", mode.id());
                }
                format!("buffer<{ty}>")
            }
            None => ty,
        };
        line.push_str(&self.item_attrs(item.format.as_deref(), feeds)?);
        let _ = write!(line, "state {name}: {ty}");
        // Without an initial value the item starts at its type's default.
        if let Some(initial) = &feeds.initial {
            let _ = write!(line, " = {}", self.feed_text(initial, None)?);
        }
        Ok(line)
    }

    /// `@format(…) @size(…) `, what an item written to a texture has of them.
    fn item_attrs(&self, format: Option<&str>, feeds: &ItemFeeds) -> Result<String, String> {
        let mut attrs = String::new();
        if let Some(format) = format {
            let _ = write!(attrs, "@format({format}) ");
        }
        if let Some(size) = self.size_text(feeds)? {
            let _ = write!(attrs, "@size({size}) ");
        }
        Ok(attrs)
    }

    /// `px(…)`, or `scale(…)` with its `like`, the size an item's feeds give.
    fn size_text(&self, feeds: &ItemFeeds) -> Result<Option<String>, String> {
        match (&feeds.scale, &feeds.pixels) {
            (Some(scale), None) => {
                let scale = self.feed_text(scale, None)?;
                Ok(Some(match &feeds.like {
                    Some(like) => format!("scale({scale}, like = {})", self.feed_text(like, None)?),
                    None => format!("scale({scale})"),
                }))
            }
            (None, Some(pixels)) if feeds.like.is_none() => {
                Ok(Some(format!("px({})", self.feed_text(pixels, None)?)))
            }
            (None, None) if feeds.like.is_none() => Ok(None),
            _ => Err("a zone item's size is a scale, a scale like a texture, or pixels".to_owned()),
        }
    }

    /// `px(…)` of a domain's feed, a vec2i.
    fn pixels_text(&self, feed: &Feed) -> Result<String, String> {
        let text = self.feed_text(feed, None)?;
        let parts = text
            .strip_prefix("vec2i(")
            .or_else(|| text.strip_prefix("vec2f("))
            .and_then(|parts| parts.strip_suffix(')'))
            .filter(|parts| !parts.contains('('));
        Ok(format!("px({})", parts.unwrap_or(&text)))
    }

    fn item_name(&self, node: usize, handle: &str) -> Result<String, String> {
        self.item_names
            .get(&(node, handle.to_owned()))
            .cloned()
            .ok_or_else(|| format!("zone socket {handle} of node {node} has no name"))
    }

    fn frame_header(&self, out: &mut String, f: usize, depth: usize) -> Result<(), String> {
        let node = &self.order.nodes[f];
        indent(out, depth);
        if let Some(tint) = node.data.tint {
            let _ = write!(out, "@tint({}) ", tint_name(tint));
        }
        out.push_str(&shown_attrs(node));
        match (&node.data.label, &node.data.note) {
            (Some(label), note) => {
                let _ = write!(out, "frame {}", quoted(label));
                if let Some(note) = note {
                    let _ = write!(out, " {}", quoted(note));
                }
            }
            // The text after `frame` is its title, so a note alone is stated before it.
            (None, Some(note)) => {
                let _ = write!(out, "@note({}) frame", quoted(note));
            }
            (None, None) => out.push_str("frame"),
        }
        out.push_str(" {\n");
        Ok(())
    }

    fn outputs(
        &self,
        out: &mut String,
        from: usize,
        to: usize,
        depth: usize,
    ) -> Result<(), String> {
        for &(position, oi) in &self.order.pending {
            if position < from || position >= to {
                continue;
            }
            let output = &self.doc.outputs[oi];
            let key = handle_key(output);
            check_text_name(&key)?;
            let ty = match &output.ty {
                HandleType::Fixed(ty) => format!(": {}", ty.id()),
                HandleType::Variable { variable } => {
                    let name = self
                        .doc
                        .type_variables
                        .iter()
                        .find(|v| v.id == *variable)
                        .map(|v| v.name.clone())
                        .ok_or_else(|| {
                            format!(
                                "output {key} is typed by a type variable that isn't in the group"
                            )
                        })?;
                    format!(": {name}")
                }
                HandleType::Inferred => String::new(),
            };
            let label = if output.label != key {
                format!(" {}", quoted(&output.label))
            } else {
                String::new()
            };
            if self
                .visible
                .as_ref()
                .is_some_and(|visible| !visible.borrow().blocks.is_empty())
            {
                return Err(format!(
                    "output {key} would be given inside a zone's block; text can't say that yet"
                ));
            }
            indent(out, depth);
            match &self.output_feeds[oi] {
                Some(feed) => {
                    let source = self.feed_text(feed, None)?;
                    let _ = writeln!(out, "out {key}{ty}{label} = {source}");
                }
                None => {
                    let _ = writeln!(out, "out {key}{ty}{label}");
                }
            }
        }
        Ok(())
    }

    /// A node's statement, when it's one: a `let`, with the label or wireless attribute
    /// it has. Inline nodes and skipped kinds have none.
    fn statement(&self, out: &mut String, k: usize, depth: usize) -> Result<(), String> {
        let Some(plan) = self.plans[k].as_ref() else {
            return Ok(());
        };
        if self.inline[k] {
            return Ok(());
        }
        if self.is_sink(k) {
            let node = &self.order.nodes[k];
            let label = node
                .data
                .label
                .as_deref()
                .map_or_else(String::new, |label| format!("@label({}) ", quoted(label)));
            indent(out, depth);
            let _ = writeln!(out, "{label}{}{}", shown_attrs(node), self.plan_text(plan)?);
            return Ok(());
        }
        let name = self
            .names
            .get(&k)
            .cloned()
            .ok_or_else(|| format!("node {k} has no name"))?;
        self.check_frame(k)?;
        if let Plan::Render { size, mips, items } = plan {
            self.render_statement(out, depth, k, size.as_ref(), *mips, items)?;
            self.state_node(k);
            return Ok(());
        }
        let node = &self.order.nodes[k];
        let attr = match (plan, node.data.label.as_deref()) {
            (Plan::Wireless { .. }, Some(label)) => {
                if default_label(&name) == label {
                    "@wireless ".to_owned()
                } else {
                    format!("@wireless({}) ", quoted(label))
                }
            }
            (_, Some(label)) => format!("@label({}) ", quoted(label)),
            _ => String::new(),
        } + &shown_attrs(node);
        let rhs = match plan {
            Plan::Separate { base } => {
                let component = self.first_component.get(&k).copied().unwrap_or('x');
                format!("{}.{component}", self.feed_text(base, Some(PREC_MEMBER))?)
            }
            Plan::Wireless { source } => self.feed_text(source, None)?,
            Plan::Constant { ty, value } => constant_text(*ty, value)?,
            other => self.plan_text(other)?,
        };
        indent(out, depth);
        let _ = writeln!(out, "{attr}let {name} = {rhs}");
        self.state_node(k);
        Ok(())
    }

    fn state_node(&self, k: usize) {
        if let Some(visible) = &self.visible {
            visible.borrow_mut().state(k);
        }
    }

    fn check_frame(&self, k: usize) -> Result<(), String> {
        match &self.visible {
            Some(visible) if visible.borrow().frames.last() != self.order.frame_of[k].as_ref() => {
                Err(format!(
                    "node {} can't be written in its frame; text can't say that yet",
                    self.order.nodes[k].id
                ))
            }
            _ => Ok(()),
        }
    }

    /// Refuses to name `node` where the text written so far doesn't.
    fn check_named(&self, node: usize) -> Result<(), String> {
        match &self.visible {
            Some(visible) if !visible.borrow().names(node) => Err(format!(
                "node {} is read where text has no name for it: before it's made, or outside the block it's made in",
                self.order.nodes[node].id
            )),
            _ => Ok(()),
        }
    }

    fn plan_text(&self, plan: &Plan) -> Result<String, String> {
        match plan {
            Plan::Infix {
                symbol,
                precedence,
                operands,
            } => {
                let mut parts = Vec::new();
                for operand in operands {
                    parts.push(self.feed_text(operand, Some(*precedence))?);
                }
                Ok(parts.join(&format!(" {symbol} ")))
            }
            Plan::Prefix { symbol, operand } => {
                // A prefix operand takes prefixes and atoms unparenthesised, and only the
                // infix operators, which bind looser than a prefix, need parentheses.
                let text = self.feed_text(operand, Some(PREC_MUL))?;
                let gap = if text.starts_with('-') { " " } else { "" };
                Ok(format!("{symbol}{gap}{text}"))
            }
            Plan::Call {
                name,
                type_arg,
                args,
                settings,
                pre,
                post,
                ..
            } => {
                let mut items = pre.clone();
                for arg in args {
                    let value = self.feed_text(&arg.feed, None)?;
                    items.push(match &arg.name {
                        Some(name) => format!("{name} = {value}"),
                        None => value,
                    });
                }
                for (key, value) in settings {
                    items.push(format!("{key} = {}", setting_text(value)));
                }
                for item in post {
                    items.push(match item {
                        Post::Text(text) => text.clone(),
                        Post::Stops(stops) => {
                            let mut parts = Vec::new();
                            for (position, feed) in stops {
                                parts.push(format!(
                                    "stop({}, {})",
                                    number(*position)?,
                                    self.feed_text(feed, None)?
                                ));
                            }
                            format!("stops = [{}]", parts.join(", "))
                        }
                    });
                }
                let targ = match type_arg {
                    Some(ty) => format!("<{}>", ty.id()),
                    None => String::new(),
                };
                Ok(format!("{name}{targ}({})", items.join(", ")))
            }
            Plan::Vector { ty, parts } => self.vector_text(*ty, parts),
            Plan::Constant { ty, value } => constant_text(*ty, value),
            Plan::Match {
                selector,
                typed,
                arms,
            } => {
                let mut parts = Vec::new();
                for (names, feed) in arms {
                    parts.push(format!(
                        "{} => {}",
                        names.join(" | "),
                        self.feed_text(feed, None)?
                    ));
                }
                Ok(format!(
                    "match {}{} {{ {} }}",
                    self.feed_text(selector, None)?,
                    as_text(*typed),
                    parts.join(", ")
                ))
            }
            Plan::WidthMatch { value, typed, arms } => {
                let mut parts = Vec::new();
                for (widths, feed) in arms {
                    let names: Vec<String> = widths.iter().map(usize::to_string).collect();
                    parts.push(format!(
                        "{} => {}",
                        names.join(" | "),
                        self.feed_text(feed, None)?
                    ));
                }
                Ok(format!(
                    "match width({}){} {{ {} }}",
                    self.feed_text(value, None)?,
                    as_text(*typed),
                    parts.join(", ")
                ))
            }
            Plan::Index { index, ty, cases } => {
                let mut items = Vec::new();
                for case in cases {
                    items.push(self.index_case_text(case, *ty)?);
                }
                Ok(format!(
                    "[{}][{}]",
                    items.join(", "),
                    self.feed_text(index, None)?
                ))
            }
            Plan::Select {
                condition,
                when_false,
                when_true,
            } => Ok(format!(
                "select({}, {}, {})",
                self.feed_text(when_false, None)?,
                self.feed_text(when_true, None)?,
                self.feed_text(condition, None)?
            )),
            Plan::Custom {
                kernel,
                module,
                code,
                inputs,
                outputs,
            } => {
                let mut args = Vec::new();
                for (name, feed) in inputs {
                    args.push(format!("{name} = {}", self.feed_text(feed, None)?));
                }
                let mut outs = Vec::with_capacity(outputs.len());
                for (k, (_, name, ty)) in outputs.iter().enumerate() {
                    let item = kernel.as_ref().and_then(|kernel| kernel.items.get(k));
                    let mut ty = ty.id().to_owned();
                    let attrs = match item {
                        Some((KernelAttr::Format(format), size)) => {
                            self.item_attrs(format.as_deref(), size)?
                        }
                        Some((KernelAttr::Mode(mode), feeds)) => {
                            let mut attrs = String::new();
                            if let Some(length) = &feeds.length {
                                let text = self.feed_text(length, None)?;
                                let _ = write!(attrs, "@length({text}) ");
                            }
                            if *mode != BufferMode::Write {
                                let _ = write!(attrs, "@mode({}) ", mode.id());
                            }
                            ty = format!("buffer<{ty}>");
                            attrs
                        }
                        None => String::new(),
                    };
                    outs.push(format!("{attrs}{name}: {ty}"));
                }
                let keyword = if let Some(kernel) = kernel {
                    let node = &self.order.nodes[kernel.node];
                    let size = self.domain_text(node, kernel.domain.as_ref())?;
                    let header = self.compute_header(node, size, |item| Ok(item.label.clone()))?;
                    format!("{header} wgsl")
                } else {
                    "wgsl".to_owned()
                };
                let module = if module.is_empty() {
                    String::new()
                } else {
                    format!(" module \"\"\"{module}\"\"\"")
                };
                Ok(format!(
                    "{keyword}({}) -> ({}){module} \"\"\"{code}\"\"\"",
                    args.join(", "),
                    outs.join(", ")
                ))
            }
            Plan::Render { .. } => Err("a render is a statement, not an expression".to_owned()),
            Plan::Wireless { .. } | Plan::Separate { .. } => {
                Err("a statement can't be an expression".to_owned())
            }
        }
    }

    /// A constructor, or the swizzle of a whole vector when its parts are one
    /// Separate Vector's components in order. A swizzle reads back as a vector of
    /// floats, so any other vector keeps its constructor.
    fn vector_text(&self, ty: WgslType, parts: &[Feed]) -> Result<String, String> {
        let components = ty.components();
        if parts.len() == 1 {
            return Ok(format!("{}({})", ty.id(), self.feed_text(&parts[0], None)?));
        }
        if let Some(Feed::Component { separate, .. }) = parts.first()
            && ty.kind() == ScalarKind::F32
            && self.inline[*separate]
            && parts.len() == components
            && parts.iter().enumerate().all(|(i, p)| matches!(p, Feed::Component { separate: s, component } if s == separate && *component == COMPONENTS[i]))
        {
            let base = self.separate_base(*separate)?;
            return Ok(format!("{}.{}", self.feed_text(&base, Some(PREC_MEMBER))?, COMPONENTS[..components].iter().collect::<String>()));
        }
        let mut items = Vec::new();
        let mut i = 0;
        while i < parts.len() {
            if let Feed::Component { separate, .. } = &parts[i]
                && self.inline[*separate]
            {
                let mut run = String::new();
                let mut j = i;
                while j < parts.len() {
                    match &parts[j] {
                        Feed::Component {
                            separate: s,
                            component,
                        } if s == separate => {
                            run.push(*component);
                            j += 1;
                        }
                        _ => break,
                    }
                }
                let base = self.separate_base(*separate)?;
                items.push(format!(
                    "{}.{run}",
                    self.feed_text(&base, Some(PREC_MEMBER))?
                ));
                i = j;
                continue;
            }
            items.push(self.feed_text(&parts[i], None)?);
            i += 1;
        }
        Ok(format!("{}({})", ty.id(), items.join(", ")))
    }

    fn separate_base(&self, separate: usize) -> Result<Feed, String> {
        match self.plans[separate].as_ref() {
            Some(Plan::Separate { base }) => Ok(base.clone()),
            _ => Err(format!("node {separate} isn't a Separate Vector")),
        }
    }

    /// A feed as an expression. An inline node is written in place; anything else by its name.
    fn feed_text(&self, feed: &Feed, parent: Option<u8>) -> Result<String, String> {
        if let Feed::Node { node, handle } = feed
            && let Some(name) = self.item_names.get(&(*node, handle.clone()))
        {
            self.check_named(*node)?;
            return Ok(name.clone());
        }
        if let Feed::Node { node, handle } = feed
            && let Some(clock) = self.compute_clocks.get(node)
            && (handle == TEXEL_HANDLE || handle == UV_HANDLE)
        {
            self.check_named(*node)?;
            return Ok(format!("{clock}.{handle}"));
        }
        match feed {
            Feed::Input(handle) => self.input_name(handle),
            Feed::Literal(value) => value_text(value),
            Feed::Typed(value, ty) => typed_text(value, *ty),
            Feed::Variant(name, value) => {
                if self.binds_number(name) {
                    value_text(&InputValue::from(*value))
                } else {
                    Ok(name.clone())
                }
            }
            Feed::Node { node, handle } => {
                let plan = self.plans[*node]
                    .as_ref()
                    .ok_or_else(|| format!("node {node} isn't written"))?;
                let member = self.member_of(*node, handle)?;
                if self.inline[*node] {
                    let text = self.plan_text(plan)?;
                    // WGSL needs parentheses around a bitwise operand of any other operator.
                    // `&&` and `||` never mix without parentheses, so either inside the other is wrapped.
                    let wrap = parent.is_some_and(|p| {
                        plan.precedence() <= p
                            || plan.precedence() == PREC_BITWISE
                            || (p <= PREC_LOGIC && plan.precedence() <= PREC_LOGIC)
                    }) || (!member.is_empty() && plan.precedence() < PREC_ATOM);
                    Ok(if wrap {
                        format!("({text}){member}")
                    } else {
                        format!("{text}{member}")
                    })
                } else {
                    self.check_named(*node)?;
                    let name = self
                        .names
                        .get(node)
                        .ok_or_else(|| format!("node {node} has no name"))?;
                    Ok(format!("{name}{member}"))
                }
            }
            Feed::Component {
                separate,
                component,
            } => {
                if !self.inline[*separate] && self.first_component.get(separate) == Some(component)
                {
                    self.check_named(*separate)?;
                    let name = self
                        .names
                        .get(separate)
                        .ok_or_else(|| format!("node {separate} has no name"))?;
                    return Ok(name.clone());
                }
                let base = self.separate_base(*separate)?;
                Ok(format!(
                    "{}.{component}",
                    self.feed_text(&base, Some(PREC_MEMBER))?
                ))
            }
        }
    }

    /// The `.name` that reads one of a node's outputs, where it has several.
    fn member_of(&self, node: usize, handle: &str) -> Result<String, String> {
        let outputs: Vec<(String, String)> = match self.plans[node].as_ref() {
            Some(Plan::Call { outputs, .. }) => outputs.clone(),
            Some(Plan::Render { items, .. }) => items
                .iter()
                .map(|item| (item.handle.clone(), item.name.clone()))
                .collect(),
            Some(Plan::Custom { outputs, .. }) => outputs
                .iter()
                .map(|(handle, name, _)| (handle.clone(), name.clone()))
                .collect(),
            _ => return Ok(String::new()),
        };
        if outputs.len() < 2 {
            return Ok(String::new());
        }
        let (_, name) = outputs
            .iter()
            .find(|(id, _)| id == handle)
            .ok_or_else(|| format!("node {node} has no output {handle}"))?;
        Ok(format!(".{name}"))
    }
}

const COMPONENTS: [char; 4] = ['x', 'y', 'z', 'w'];

fn indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

/// A group handle's name in text: its key, or else its label in snake case for a handle
/// saved without one.
/// The text name of a group's interface socket: its key, or its label in snake case
/// for a socket made in the editor, which has none.
pub fn handle_key(handle: &GroupHandleDef) -> String {
    handle.key.clone().unwrap_or_else(|| ident(&handle.label))
}

fn check_text_name(name: &str) -> Result<(), String> {
    if !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit())
    {
        Ok(())
    } else {
        Err(format!(
            "\"{name}\" isn't a name the group text can write: keys are snake case (lower-case letters, digits and underscores)"
        ))
    }
}

fn tint_name(tint: FrameTint) -> &'static str {
    tint.id()
}

/// A literal that states `ty`: a suffixed integer, a bool, or a constructor. An
/// f32 scalar is a plain number, which is one already.
fn typed_text(value: &InputValue, ty: WgslType) -> Result<String, String> {
    if ty.components() > 1 {
        let mut vector = crate::types::VectorValue::default();
        for (k, s) in crate::types::stored_components(value)
            .take(ty.components())
            .enumerate()
        {
            vector.set(k, s);
        }
        return match value {
            InputValue::Vector(_) => constant_text(ty, &InputValue::Vector(vector)),
            InputValue::Scalar(_) => constant_text(ty, value),
        };
    }
    let n = value.component(0);
    let whole = scalar_text(ScalarValue::Num(n))?;
    Ok(match ty.kind() {
        ScalarKind::Bool => (n != 0.0).to_string(),
        ScalarKind::F32 => f32_text(ScalarValue::Num(n))?,
        ScalarKind::U32 => format!("{whole}u"),
        // The one i32 a suffixed literal can't write.
        ScalarKind::I32 if n == f64::from(i32::MIN) => format!("i32({whole})"),
        ScalarKind::I32 => format!("{whole}i"),
    })
}

fn constant_text(ty: WgslType, value: &InputValue) -> Result<String, String> {
    let text = if ty.kind() == ScalarKind::F32 {
        f32_text
    } else {
        scalar_text
    };
    match value {
        InputValue::Scalar(scalar) => Ok(format!("{}({})", ty.id(), text(*scalar)?)),
        InputValue::Vector(vector) => {
            let mut parts = Vec::new();
            for k in 0..4 {
                match vector.component(k) {
                    Some(scalar) => parts.push(text(scalar)?),
                    None => break,
                }
            }
            Ok(format!("{}({})", ty.id(), parts.join(", ")))
        }
    }
}

/// The header of a group: its attributes, and its `group` line.
fn header(meta: &GroupMeta<'_>, widget: Option<String>) -> Result<String, String> {
    check_text_name(&meta.id.replace('-', "_"))?;
    let mut attrs: Vec<String> = widget.into_iter().collect();
    if !meta.category.is_empty() {
        attrs.push(format!("@category({})", setting_text(meta.category)));
    }
    if !meta.aliases.is_empty() {
        let names: Vec<String> = meta.aliases.iter().map(|a| quoted(a)).collect();
        attrs.push(format!("@aliases({})", names.join(", ")));
    }
    let helper = meta.section.len() > 1
        && meta.section.first().map(String::as_str) == Some("Helpers")
        && meta.search_section == Some("Helpers");
    if helper {
        attrs.push(format!("@helper({})", quoted(&meta.section[1..].join("/"))));
    } else {
        if !meta.section.is_empty() {
            attrs.push(format!("@section({})", quoted(&meta.section.join("/"))));
        }
        if let Some(search) = meta.search_section {
            attrs.push(format!("@search({})", quoted(search)));
        }
    }
    let default = default_label(&meta.id.trim_start_matches("std-").replace('-', "_"));
    let label = if meta.label != default {
        format!(" {}", quoted(meta.label))
    } else {
        String::new()
    };
    let mut out = String::new();
    if !attrs.is_empty() {
        out.push_str(&attrs.join(" "));
        out.push('\n');
    }
    let _ = writeln!(out, "group {}{label} {{", meta.id);
    Ok(out)
}

/// Every node type and library group the text can call, each as a signature:
/// `name<T: …>(socket: type = default, …) -> type`, and a group's outputs named in
/// `-> (name: type, …)`. Sorted by name.
pub fn signatures() -> Vec<String> {
    signature_entries()
        .into_iter()
        .map(|(_, _, signature)| signature)
        .collect()
}

/// The signatures of `signatures()`, keyed by the add menu's entry key of the node
/// type or library group (`node:<type>`, `group:<library id>`).
pub fn signatures_by_key() -> BTreeMap<String, String> {
    signature_entries()
        .into_iter()
        .map(|(_, key, signature)| (key, signature))
        .collect()
}

/// `(name, catalog key, signature)` for every signature, sorted by name.
pub fn signature_entries() -> Vec<(String, String, String)> {
    let mut found: Vec<(String, String, String)> = Vec::new();
    for descriptor in registered_nodes() {
        if descriptor.dev || descriptor.hidden || !node_is_writable(&descriptor.type_id) {
            continue;
        }
        found.push((
            ident(&descriptor.type_id),
            format!("node:{}", descriptor.type_id),
            node_signature(descriptor),
        ));
    }
    for entry in library::entries() {
        let name = ident(entry.id.trim_start_matches("std-"));
        let resolved = output_types(&entry.reference, entry.definition());
        let signature = group_signature(&name, entry.definition(), &resolved);
        found.push((name, format!("group:{}", entry.id), signature));
    }
    found.sort();
    found
}

/// `(name, definition key, signature)` of each group of the project a call can name,
/// sorted by name. The outputs are resolved in one scratch model holding the whole
/// project, so a group that calls another project group gets its types.
pub fn project_signature_entries(project: &GraphProject) -> Vec<(String, String, String)> {
    let names = project_group_names(project);
    // The root is emptied: the instances added below take ids from a new source, which
    // would repeat the ids of the root's own nodes.
    let mut scratch = project.clone();
    scratch
        .definitions
        .insert(crate::graph::ROOT_ID.to_owned(), GraphDocument::default());
    let mut model = GraphModel::with_ids(scratch, IdSource::sequential());
    let mut found = Vec::new();
    for (key, doc) in &project.definitions {
        let Some(name) = names.get(key) else {
            continue;
        };
        let resolved: Vec<(String, WgslType)> = model
            .add_group_instance(key, Point::default())
            .map(|instance| {
                model
                    .resolve_node_outputs(&instance)
                    .into_iter()
                    .map(|o| (o.id, o.ty))
                    .collect()
            })
            .unwrap_or_default();
        let signature = group_signature(name, doc, &resolved);
        found.push((name.clone(), key.clone(), signature));
    }
    found.sort();
    found
}

/// Whether group text can write a node type: not one it refuses or doesn't write yet.
fn node_is_writable(type_id: &str) -> bool {
    let refused = REFUSED.iter().any(|(t, _)| *t == type_id);
    let structural = [
        MATCH,
        WIDTH_SWITCH,
        INDEX_SWITCH,
        RENDER_TEXTURE,
        CUSTOM_WGSL,
        CUSTOM_COMPUTE,
        SWITCH,
        LAYOUT_FRAME,
        REROUTE,
        GROUP_INPUT,
        GROUP_OUTPUT,
        NODE_GROUP,
    ]
    .contains(&type_id);
    !refused && !structural && !is_zone_input(type_id) && !is_zone_output(type_id)
}

/// `name: type = default`, or `name: type` without a default.
fn parameter(name: &str, ty: &str, default: Option<String>) -> String {
    match default {
        Some(default) => format!("{name}: {ty} = {default}"),
        None => format!("{name}: {ty}"),
    }
}

/// The variants of an enum as the text names them, joined as a union.
fn variant_union(variants: &[EnumVariant]) -> String {
    variants
        .iter()
        .filter_map(|v| variant_name(v).ok())
        .collect::<Vec<_>>()
        .join(" | ")
}

/// An enum's default, written as its variant's name.
fn variant_default(variants: &[EnumVariant], value: &InputValue) -> Option<String> {
    let InputValue::Scalar(ScalarValue::Num(n)) = value else {
        return None;
    };
    variants
        .iter()
        .find(|v| v.value as f64 == *n)
        .and_then(|v| variant_name(v).ok())
}

/// An output's type in a signature. Where the node's output follows its family, it
/// is `T` (or the one type every member of the family gives it); otherwise its declared type.
fn output_text(
    descriptor: &NodeDescriptor,
    output: &NodeOutputDef,
    family: Option<&[WgslType]>,
) -> String {
    let Some(family) = family.filter(|_| !descriptor.static_output_types) else {
        return output.ty.id().to_owned();
    };
    let resolved: Vec<WgslType> = family
        .iter()
        .map(|t| match &descriptor.resolve_output_type {
            Some(resolve) => resolve(*t, &BTreeMap::new()),
            None => *t,
        })
        .collect();
    if family.iter().zip(&resolved).all(|(t, r)| t == r) {
        "T".to_owned()
    } else if resolved.windows(2).all(|pair| pair[0] == pair[1]) {
        resolved
            .first()
            .map_or_else(|| output.ty.id().to_owned(), |t| t.id().to_owned())
    } else {
        output.ty.id().to_owned()
    }
}

/// The signature of a registry node: its inputs (enums by their variant names), its
/// settings, and its outputs. Inputs that share a type, or that the node's type family
/// decides, are written as `T`, with the union of their types in the header.
fn node_signature(descriptor: &NodeDescriptor) -> String {
    let mut family_types: Vec<WgslType> = Vec::new();
    let mut in_family = Vec::new();
    for input in &descriptor.inputs {
        let key = input_family_key(input, &descriptor.inputs);
        let shared = descriptor
            .inputs
            .iter()
            .filter(|other| input_family_key(other, &descriptor.inputs) == key)
            .count();
        let polymorphic = input.types.len() > 1 || shared > 1;
        let family = (input.control.is_none() && polymorphic)
            || descriptor
                .type_family
                .as_ref()
                .is_some_and(|f| f.key == key);
        in_family.push(family);
        if family {
            for ty in &input.types {
                if !family_types.contains(ty) {
                    family_types.push(*ty);
                }
            }
        }
    }
    if let Some(family) = &descriptor.type_family {
        for ty in &family.types {
            if !family_types.contains(ty) {
                family_types.push(*ty);
            }
        }
    }
    let generic = !family_types.is_empty() && in_family.iter().any(|f| *f);

    let mut params = Vec::new();
    if MEDIA_NODE_TYPES.contains(&descriptor.type_id.as_str()) {
        params.push(parameter("asset", "string", Some("none".to_owned())));
    }
    for (input, in_family) in descriptor.inputs.iter().zip(in_family) {
        if descriptor.type_id == COLOR_RAMP && is_ramp_stop_id(&input.id) {
            continue;
        }
        let value = descriptor.default_value(&input.id);
        let (ty, default) = match &input.control {
            Some(InputControl::Enum { variants }) => (
                variant_union(variants),
                value.and_then(|v| variant_default(variants, v)),
            ),
            Some(InputControl::Toggle { .. }) => {
                ("bool".to_owned(), value.and_then(|v| value_text(v).ok()))
            }
            _ => {
                let ty = if in_family && generic {
                    "T".to_owned()
                } else {
                    union(input.types.iter().map(|t| t.id()))
                };
                (ty, value.and_then(|v| value_text(v).ok()))
            }
        };
        params.push(parameter(&input.id, &ty, default));
    }
    for setting in &descriptor.settings {
        let options = union(setting.options.iter().map(|(value, _)| *value));
        let default = descriptor.default_data.settings.get(setting.key).cloned();
        params.push(parameter(setting.key, &options, default));
    }
    match descriptor.type_id.as_str() {
        "curve" => params.push(parameter(
            "points",
            "[point(x, y, kind, left, right)]",
            Some("[point(0, 0), point(1, 1)]".to_owned()),
        )),
        COLOR_RAMP => params.push(parameter(
            "stops",
            "[stop(position, color)]",
            Some("[stop(0, vec4f(0, 0, 0, 1)), stop(1, vec4f(1, 1, 1, 1))]".to_owned()),
        )),
        VIDEO => {
            params.push(parameter("start", "f32", Some("0".to_owned())));
            params.push(parameter("speed", "f32", Some("1".to_owned())));
            params.push(parameter(
                "end",
                "loop | hold | transparent",
                Some("loop".to_owned()),
            ));
        }
        _ => {}
    }
    let header = if generic {
        format!("<T: {}>", union(family_types.iter().map(|t| t.id())))
    } else {
        String::new()
    };
    let output =
        |o: &NodeOutputDef| output_text(descriptor, o, generic.then_some(family_types.as_slice()));
    let returns = match descriptor.outputs.as_slice() {
        [] => String::new(),
        [only] => format!(" -> {}", output(only)),
        many => {
            let outputs: Vec<String> = many
                .iter()
                .map(|o| format!("{}: {}", o.id, output(o)))
                .collect();
            format!(" -> ({})", outputs.join(", "))
        }
    };
    format!(
        "{}{header}({}){returns}",
        ident(&descriptor.type_id),
        params.join(", ")
    )
}

/// The signature of a library group: its type variables, its inputs (with their types,
/// variants and defaults), and its outputs by name.
fn group_signature(name: &str, doc: &GraphDocument, resolved: &[(String, WgslType)]) -> String {
    let variable_name = |id: &str| {
        doc.type_variables
            .iter()
            .find(|v| v.id == id)
            .map(|v| v.name.clone())
            .unwrap_or_else(|| "?".to_owned())
    };
    let header = if doc.type_variables.is_empty() {
        String::new()
    } else {
        let variables: Vec<String> = doc
            .type_variables
            .iter()
            .map(|v| format!("{}: {}", v.name, union(v.types.iter().map(|t| t.id()))))
            .collect();
        format!("<{}>", variables.join(", "))
    };
    let mut params = Vec::new();
    for input in &doc.inputs {
        let key = handle_key(input);
        let default = doc.defaults.get(&input.id);
        let (ty, default) = match (&input.variants, &input.ty) {
            (Some(variants), _) if *variants == toggle_variants() => (
                "bool".to_owned(),
                default.map(|v| {
                    if v.component(0) != 0.0 {
                        "true"
                    } else {
                        "false"
                    }
                    .to_owned()
                }),
            ),
            (Some(variants), _) => (
                variant_union(variants),
                default.and_then(|v| variant_default(variants, v)),
            ),
            (None, HandleType::Fixed(ty)) => {
                (ty.id().to_owned(), default.and_then(|v| value_text(v).ok()))
            }
            (None, HandleType::Variable { variable }) => (
                variable_name(variable),
                default.and_then(|v| value_text(v).ok()),
            ),
            (None, HandleType::Inferred) => ("?".to_owned(), None),
        };
        params.push(parameter(&key, &ty, default));
    }
    let outputs: Vec<String> = doc
        .outputs
        .iter()
        .map(|output| {
            let key = handle_key(output);
            let ty = match &output.ty {
                HandleType::Fixed(ty) => ty.id().to_owned(),
                HandleType::Variable { variable } => variable_name(variable),
                HandleType::Inferred => resolved
                    .iter()
                    .find(|(id, _)| *id == output.id)
                    .map_or("?".to_owned(), |(_, ty)| ty.id().to_owned()),
            };
            format!("{key}: {ty}")
        })
        .collect();
    format!(
        "{name}{header}({}) -> ({})",
        params.join(", "),
        outputs.join(", ")
    )
}

/// The type each output of a group resolves to, by output id, as the core builds it.
fn output_types(reference: &str, doc: &GraphDocument) -> Vec<(String, WgslType)> {
    let mut project = GraphProject::default();
    project
        .definitions
        .insert(reference.to_owned(), doc.clone());
    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    let Some(instance) = model.add_group_instance(reference, Point::default()) else {
        return Vec::new();
    };
    model
        .resolve_node_outputs(&instance)
        .into_iter()
        .map(|o| (o.id, o.ty))
        .collect()
}

/// The type each output of the node `id` of a group resolves to, by output id.
fn node_output_types(doc: &GraphDocument, id: &str) -> Vec<(String, WgslType)> {
    const REFERENCE: &str = "printed";
    let mut project = GraphProject::default();
    project
        .definitions
        .insert(REFERENCE.to_owned(), doc.clone());
    let mut model = GraphModel::with_ids(project, IdSource::sequential());
    let Some(instance) = model.add_group_instance(REFERENCE, Point::default()) else {
        return Vec::new();
    };
    model
        .resolve_node_outputs_at(id, &[instance])
        .into_iter()
        .map(|o| (o.id, o.ty))
        .collect()
}

/// The members of a union, joined as `a | b`.
fn union(members: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    members
        .into_iter()
        .map(|m| m.as_ref().to_owned())
        .collect::<Vec<_>>()
        .join(" | ")
}

impl<'a, 'c> Printer<'a, 'c> {
    /// The one feed a handle of node `node` is linked or set to.
    fn one_feed(&mut self, node: usize, handle: &str, what: &str) -> Result<Feed, String> {
        let mut feeds = self.feeds_into(node, handle);
        if feeds.is_empty() {
            // A switch's socket is written even when it's left at its default, since its value is what it reads.
            if let Some(value) = self.order.nodes[node]
                .data
                .values
                .get(handle)
                .copied()
                .or_else(|| self.default_of(node, handle))
            {
                return Ok(self.stored_feed(node, handle, value));
            }
        }
        if feeds.len() == 1 {
            Ok(feeds.remove(0))
        } else {
            Err(format!("{what} isn't linked or set"))
        }
    }

    /// A match on an enum input: its arms, the variants that share a value written together.
    fn match_plan(&mut self, i: usize) -> Result<Plan, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let node = &nodes[i];
        let edge = self.order.incoming[i]
            .iter()
            .copied()
            .find(|e| e.target_handle == MATCH_SELECTOR)
            .ok_or_else(|| "a match has no selector".to_owned())?;
        let selector = self.feed_of(edge);
        let Feed::Input(handle) = &selector else {
            return Err("a match selects by a group's enum input".to_owned());
        };
        let variants = self
            .doc
            .inputs
            .iter()
            .find(|h| h.id == *handle)
            .and_then(|h| h.variants.clone())
            .ok_or_else(|| "a match selects by an input that isn't an enum".to_owned())?;
        let mut arms: Vec<(Vec<String>, Feed)> = Vec::new();
        for variant in &variants {
            let Some(feed) = self
                .feeds_into(i, &case_handle(variant.value))
                .into_iter()
                .next()
            else {
                continue;
            };
            let name = variant_name(variant)?;
            match arms.iter_mut().find(|(_, f)| *f == feed) {
                Some((names, _)) => names.push(name),
                None => arms.push((vec![name], feed)),
            }
        }
        Ok(Plan::Match {
            selector,
            typed: node.data.types.get(CASES_FAMILY).copied(),
            arms,
        })
    }

    /// A width match: each width's case, the widths that share one written together.
    fn width_plan(&mut self, i: usize) -> Result<Plan, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let node = &nodes[i];
        let value = self.one_feed(i, WIDTH_SWITCH_VALUE, "a width match's value")?;
        // `as T` converts every case, so it's written only where all four have that type.
        let case_type = |width: i64| node.data.types.get(&case_handle(width)).copied();
        let typed = case_type(1).filter(|&ty| (2..=4).all(|w| case_type(w) == Some(ty)));
        let mut arms: Vec<(Vec<usize>, Feed)> = Vec::new();
        for width in 1..=4usize {
            let handle = case_handle(width as i64);
            let what = format!("the case for {width} components");
            let feed = match self.one_feed(i, &handle, &what)? {
                Feed::Literal(value) if typed.is_none() => match self.picked_integer(i, &handle) {
                    Some(ty) => Feed::Typed(value, ty),
                    None => Feed::Literal(value),
                },
                other => other,
            };
            match arms.iter_mut().find(|(_, f)| *f == feed) {
                Some((widths, _)) => widths.push(width),
                None => arms.push((vec![width], feed)),
            }
        }
        Ok(Plan::WidthMatch { value, typed, arms })
    }

    fn index_plan(&mut self, i: usize) -> Result<Plan, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let node = &nodes[i];
        // An unlinked index reads as zero, which is written as the index.
        let mut index_feeds = self.feeds_into(i, INDEX_SWITCH_INDEX);
        let index = match index_feeds.len() {
            0 => Feed::Literal(zero_value(WgslType::I32)),
            1 => index_feeds.remove(0),
            _ => return Err("an index switch's index takes one link".to_owned()),
        };
        // Unpicked and unlinked, a switch's type is the f32 it defaults to.
        let ty = node
            .data
            .types
            .get(CASES_FAMILY)
            .copied()
            .unwrap_or(WgslType::F32);
        let mut cases = Vec::new();
        for n in 0..node.data.cases.unwrap_or(0) as i64 {
            let mut feeds = self.feeds_into(i, &case_handle(n));
            let feed = match feeds.len() {
                0 => Feed::Literal(zero_value(ty)),
                1 => feeds.remove(0),
                _ => return Err(format!("case {n} isn't linked or set")),
            };
            cases.push(feed);
        }
        Ok(Plan::Index { index, ty, cases })
    }

    fn select_plan(&mut self, i: usize) -> Result<Plan, String> {
        Ok(Plan::Select {
            condition: self.one_feed(i, "condition", "a select's condition")?,
            when_false: self.one_feed(i, "false", "a select's false value")?,
            when_true: self.one_feed(i, "true", "a select's true value")?,
        })
    }

    fn render_plan(&mut self, i: usize) -> Result<Plan, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let node = &nodes[i];
        let mode = node
            .data
            .settings
            .get("mode")
            .map_or("scale", String::as_str);
        let size = if mode == "pixels" {
            Some(SizeFeed::Pixels(self.one_feed(
                i,
                RENDER_PIXELS,
                "a render's pixels",
            )?))
        } else {
            let scale = self.feeds_into(i, RENDER_SCALE).into_iter().next();
            let like = self.feeds_into(i, RENDER_LIKE).into_iter().next();
            (scale.is_some() || like.is_some()).then_some(SizeFeed::Scale { scale, like })
        };
        let mut items = Vec::new();
        for item in node.data.items.clone().unwrap_or_default() {
            let HandleType::Fixed(ty) = item.ty else {
                return Err(format!(
                    "render output {} is typed by a type variable; text can't say that yet",
                    item.label
                ));
            };
            let value = self.one_feed(i, &item.id, &format!("render output {}", item.label))?;
            items.push(RenderPart {
                handle: item.id.clone(),
                name: ident(&item.label),
                label: item.label.clone(),
                ty,
                format: item
                    .format
                    .clone()
                    .unwrap_or_else(|| DEFAULT_RENDER_FORMAT.id().to_owned()),
                value,
            });
        }
        let mips = node.data.settings.get("mips").map(String::as_str) == Some("on");
        Ok(Plan::Render { size, mips, items })
    }

    fn custom_plan(&mut self, i: usize) -> Result<Plan, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let node = &nodes[i];
        let sockets = node
            .data
            .sockets
            .clone()
            .ok_or_else(|| "a custom WGSL node has no sockets".to_owned())?;
        let code = node.data.code.clone().unwrap_or_default();
        let module = node.data.module.clone().unwrap_or_default();
        if code.contains("\"\"\"") || module.contains("\"\"\"") {
            return Err("a custom WGSL node's code can't hold a triple quote".to_owned());
        }
        let mut inputs = Vec::new();
        for socket in &sockets.inputs {
            let mut feeds = self.feeds_into(i, &socket.id);
            match feeds.len() {
                0 => {}
                1 => inputs.push((socket.label.clone(), feeds.remove(0))),
                _ => return Err(format!("wgsl's {} takes one link", socket.label)),
            }
        }
        let outputs = sockets
            .outputs
            .iter()
            .map(|socket| (socket.id.clone(), socket.label.clone(), socket.ty))
            .collect();
        Ok(Plan::Custom {
            kernel: None,
            module,
            code,
            inputs,
            outputs,
        })
    }

    /// A Custom Compute node: its inputs and code as a Custom WGSL node's, its outputs its items.
    fn kernel_plan(&mut self, i: usize) -> Result<Plan, String> {
        let nodes: &'a [GraphNode] = self.order.nodes;
        let items = compute_items(&nodes[i].data);
        let Plan::Custom {
            module,
            code,
            inputs,
            ..
        } = self.custom_plan(i)?
        else {
            return Err("a kernel is custom code".to_owned());
        };
        let mut kernel = Vec::with_capacity(items.len());
        let mut outputs = Vec::with_capacity(items.len());
        for item in items {
            let handles = item_size_handles(&item.id);
            let mut first = |handle: &str| self.feeds_into(i, handle).into_iter().next();
            let buffer = item.buffer.is_some();
            let size = ItemFeeds {
                initial: None,
                scale: first(&handles.scale).filter(|_| !buffer),
                like: first(&handles.like).filter(|_| !buffer),
                pixels: first(&handles.pixels).filter(|_| !buffer),
                next: None,
                index: None,
                length: first(&buffer_length_handle(&item.id)).filter(|_| buffer),
            };
            let ty = item.ty.fixed().unwrap_or(WgslType::F32);
            let attr = match item.buffer {
                Some(mode) => KernelAttr::Mode(mode),
                None => {
                    KernelAttr::Format(item.format.filter(|f| *f != DEFAULT_RENDER_FORMAT.id()))
                }
            };
            kernel.push((attr, size));
            outputs.push((item.id, item.label, ty));
        }
        let domain = self.feeds_into(i, DOMAIN_SIZE_HANDLE).into_iter().next();
        Ok(Plan::Custom {
            kernel: Some(Kernel {
                node: i,
                items: kernel,
                domain,
            }),
            module,
            code,
            inputs,
            outputs,
        })
    }

    /// A case of an index switch. A bare number of a switch that isn't f32 is written
    /// with the switch's type, so it's read back as that type.
    fn index_case_text(&self, case: &Feed, ty: WgslType) -> Result<String, String> {
        match case {
            Feed::Literal(InputValue::Scalar(scalar)) if ty != WgslType::F32 => {
                Ok(format!("{}({})", ty.id(), scalar_text(*scalar)?))
            }
            // Components past the type's width can be stored, but aren't read.
            Feed::Literal(value @ InputValue::Vector(_)) if ty.components() > 1 => {
                typed_text(value, ty)
            }
            _ => self.feed_text(case, None),
        }
    }

    /// A Render Texture's statement: its size and mips on the head, one `out` per item.
    fn render_statement(
        &self,
        out: &mut String,
        depth: usize,
        k: usize,
        size: Option<&SizeFeed>,
        mips: bool,
        items: &[RenderPart],
    ) -> Result<(), String> {
        let name = self
            .names
            .get(&k)
            .ok_or_else(|| format!("node {k} has no name"))?;
        let label = self.order.nodes[k].data.label.as_deref();
        let mut head = String::from("render");
        if let Some(size) = size {
            let _ = write!(head, " @size({})", self.render_size_text(size)?);
        }
        if mips {
            head.push_str(" @mips");
        }
        indent(out, depth);
        let attr = label.map_or_else(String::new, |label| format!("@label({}) ", quoted(label)))
            + &shown_attrs(&self.order.nodes[k]);
        let _ = writeln!(out, "{attr}let {name} = {head} {{");
        for part in items {
            check_text_name(&part.name)?;
            indent(out, depth + 1);
            if part.format != DEFAULT_RENDER_FORMAT.id() {
                let _ = write!(out, "@format({}) ", part.format);
            }
            let ty = if part.ty == WgslType::Vec4f {
                String::new()
            } else {
                format!(": {}", part.ty.id())
            };
            let label = if part.label != part.name {
                format!(" {}", quoted(&part.label))
            } else {
                String::new()
            };
            let _ = writeln!(
                out,
                "out {}{ty}{label} = {}",
                part.name,
                self.feed_text(&part.value, None)?
            );
        }
        indent(out, depth);
        out.push_str("}\n");
        Ok(())
    }

    /// `px(…)`, or `scale(…)` with its scale and `like`, as the render's size reads.
    fn render_size_text(&self, size: &SizeFeed) -> Result<String, String> {
        match size {
            SizeFeed::Pixels(Feed::Literal(InputValue::Vector(vector))) => {
                let mut parts = Vec::new();
                for k in 0..4 {
                    match vector.component(k) {
                        Some(scalar) => parts.push(scalar_text(scalar)?),
                        None => break,
                    }
                }
                Ok(format!("px(vec2u({}))", parts.join(", ")))
            }
            SizeFeed::Pixels(feed) => Ok(format!("px({})", self.feed_text(feed, None)?)),
            SizeFeed::Scale { scale, like } => {
                let mut args = Vec::new();
                if let Some(scale) = scale {
                    args.push(self.feed_text(scale, None)?);
                }
                if let Some(like) = like {
                    args.push(format!("like = {}", self.feed_text(like, None)?));
                }
                Ok(format!("scale({})", args.join(", ")))
            }
        }
    }

    /// The `@widget(mode, rgb(red, green, blue), …)` of a group's colour widget: each
    /// entry is the variant of the mode input that is its colour space.
    fn widget_attr(&self) -> Result<Option<String>, String> {
        let Some(GroupWidget::Color { mode, modes }) = &self.doc.widget else {
            return Ok(None);
        };
        let mode_input = self
            .doc
            .inputs
            .iter()
            .find(|h| h.id == *mode)
            .ok_or_else(|| "the widget's mode isn't a group input".to_owned())?;
        let mode_key = self.input_name(&mode_input.id)?;
        let variants = mode_input
            .variants
            .as_ref()
            .ok_or_else(|| "the widget's mode isn't an enum input".to_owned())?;
        let mut sorted: Vec<(i64, &ColorWidgetMode)> = Vec::new();
        for (value, colour) in modes {
            let value: i64 = value
                .parse()
                .map_err(|_| format!("the widget's mode value {value} isn't a number"))?;
            sorted.push((value, colour));
        }
        sorted.sort_by_key(|(value, _)| *value);
        let mut entries = Vec::new();
        for (value, colour) in sorted {
            let variant = variants
                .iter()
                .find(|v| v.value == value)
                .ok_or_else(|| format!("the widget's mode has no value {value}"))?;
            let name = variant_name(variant)?;
            if name != colour.space {
                return Err(format!(
                    "the variant {name} is the colour mode {}, which text can't name",
                    colour.space
                ));
            }
            let mut components = Vec::new();
            for component in &colour.components {
                let key = self.input_name(component)?;
                check_text_name(&key)?;
                components.push(key);
            }
            entries.push(format!("{name}({})", components.join(", ")));
        }
        Ok(Some(format!("@widget({mode_key}, {})", entries.join(", "))))
    }
}

/// Where a document's nodes go in its text: the handle of each node, the end of each
/// zone's body, and the innermost frame or zone each node sits in.
#[derive(Clone, Debug)]
pub struct DocumentLayout {
    /// By node index, in the printed order.
    handles: Vec<String>,
    /// By the printed index of a zone's output node, the printed index after the zone's last node.
    zone_ends: HashMap<usize, usize>,
    /// By node index, the innermost container the node is written in.
    containers: Vec<Option<Container>>,
    /// The resolved type of each zone item whose stored type is inferred, by its output node's id and the item's id.
    pub item_types: HashMap<(String, String), WgslType>,
    /// The resolved type of each Declare whose stored type is missing, by node id.
    pub declare_types: HashMap<String, WgslType>,
}

/// A container a node is written inside: a frame by its node's index in the document,
/// or a zone by its input node's id.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Container {
    Frame(usize),
    Zone(String),
}

/// The nodes of a document in the order they're written in, with its layout. Each
/// frame's nodes and each zone's body follow their frame node or zone output, so a
/// container is a run of the list. A node is written after the nodes it reads.
pub fn arrange_document(
    doc: &GraphDocument,
    zones: &ZoneAnalysis,
) -> Result<(Vec<GraphNode>, DocumentLayout), String> {
    let source = doc.nodes();
    let index: HashMap<&str, usize> = source
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    let frame_of = |i: usize| -> Result<Option<usize>, String> {
        match &source[i].frame {
            Some(id) => index.get(id.as_str()).copied().map(Some).ok_or_else(|| {
                format!(
                    "node {} is in a frame that isn't in the document",
                    source[i].id
                )
            }),
            None => Ok(None),
        }
    };
    // The frames a node is inside, outermost first.
    let frame_chain = |i: usize| -> Result<Vec<usize>, String> {
        let mut chain = Vec::new();
        let mut current = frame_of(i)?;
        while let Some(f) = current {
            chain.push(f);
            current = frame_of(f)?;
        }
        chain.reverse();
        Ok(chain)
    };
    // A name means a zone's start inside its block and its end after it, so one node
    // reading both can't be written.
    for node in source {
        let mut starts: Vec<&str> = Vec::new();
        let mut ends: Vec<&str> = Vec::new();
        for edge in doc.edges().iter().filter(|e| e.target == node.id) {
            let Some(zone) = zones.zone_of(&edge.source) else {
                continue;
            };
            if edge.source == zone.input_id {
                starts.push(&zone.id);
            } else if edge.source == zone.output_id {
                ends.push(&zone.id);
            }
        }
        if let Some(zone) = starts.iter().find(|z| ends.contains(z)) {
            return Err(format!(
                "node {} reads both the start and the end of zone {zone}; the text names both the same way, so it can't say which",
                node.id
            ));
        }
    }
    let zone_of = |i: usize| zones.node_zone.get(&source[i].id).cloned();
    type PathEntry = ((usize, u8, usize), Container);
    let mut paths: Vec<Vec<PathEntry>> = Vec::with_capacity(source.len());
    for (i, node) in source.iter().enumerate() {
        let mut path = Vec::new();
        for f in frame_chain(i)? {
            path.push((frame_depth(&frame_chain(f)?), Container::Frame(f)));
        }
        if node.is(LAYOUT_FRAME) {
            path.push((frame_depth(&frame_chain(i)?), Container::Frame(i)));
        }
        let mut zone = zone_of(i);
        let mut zone_path = Vec::new();
        while let Some(id) = zone {
            let z = zones
                .zones
                .get(&id)
                .ok_or_else(|| format!("zone {id} isn't in the document"))?;
            zone_path.push(z);
            zone = z.parent.clone();
        }
        for z in zone_path.into_iter().rev() {
            let input = index[z.input_id.as_str()];
            let frames = frame_chain(input)?.len();
            path.push(((frames, 1, z.depth), Container::Zone(z.id.clone())));
        }
        path.sort_by_key(|(key, _)| *key);
        paths.push(path);
    }
    let path_of =
        |i: usize| -> Vec<Container> { paths[i].iter().map(|(_, c)| c.clone()).collect() };
    let headers = |c: &Container| -> Result<Vec<usize>, String> {
        match c {
            Container::Frame(f) => Ok(vec![*f]),
            Container::Zone(id) => {
                let z = zones
                    .zones
                    .get(id)
                    .ok_or_else(|| format!("zone {id} isn't in the document"))?;
                Ok(vec![
                    index[z.output_id.as_str()],
                    index[z.input_id.as_str()],
                ])
            }
        }
    };
    let edges: Vec<(usize, usize)> = doc
        .edges()
        .iter()
        .filter_map(|e| {
            Some((
                *index.get(e.source.as_str())?,
                *index.get(e.target.as_str())?,
            ))
        })
        .collect();

    let mut order = Vec::with_capacity(source.len());
    let all: Vec<usize> = (0..source.len()).collect();
    arrange_level(&all, 0, &path_of, &headers, &edges, &mut order)?;
    if order.len() != source.len() {
        return Err("the document's frames and zones can't be put in an order".to_owned());
    }

    let mut printed_at = vec![0; source.len()];
    for (p, &i) in order.iter().enumerate() {
        printed_at[i] = p;
    }
    let mut zone_ends: HashMap<usize, usize> = HashMap::new();
    for (p, &i) in order.iter().enumerate() {
        for (_, container) in &paths[i] {
            if let Container::Zone(id) = container {
                let output = zone_output_index(zones, &index, id)?;
                let end = zone_ends.entry(printed_at[output]).or_insert(0);
                *end = (*end).max(p + 1);
            }
        }
    }
    let nodes: Vec<GraphNode> = order.iter().map(|&i| source[i].clone()).collect();
    let containers = order
        .iter()
        .map(|&i| paths[i].last().map(|(_, c)| c.clone()))
        .collect();
    let stored: Vec<&str> = source.iter().map(|node| node.id.as_str()).collect();
    let by_stored = handles_for(&stored)?;
    let handles: Vec<String> = order.iter().map(|&i| by_stored[i].clone()).collect();
    Ok((
        nodes,
        DocumentLayout {
            handles,
            zone_ends,
            containers,
            item_types: HashMap::new(),
            declare_types: HashMap::new(),
        },
    ))
}

/// The sort key of a frame among a node's containers: its depth in frames, before the zones in it.
fn frame_depth(enclosing: &[usize]) -> (usize, u8, usize) {
    (enclosing.len() + 1, 0, 0)
}

fn zone_output_index(
    zones: &ZoneAnalysis,
    index: &HashMap<&str, usize>,
    id: &str,
) -> Result<usize, String> {
    let z = zones
        .zones
        .get(id)
        .ok_or_else(|| format!("zone {id} isn't in the document"))?;
    Ok(index[z.output_id.as_str()])
}

/// Puts `members` in order, at `level` of their containers: the nodes directly in
/// this level, and each container's run, with its headers first.
fn arrange_level(
    members: &[usize],
    level: usize,
    path_of: &dyn Fn(usize) -> Vec<Container>,
    headers: &dyn Fn(&Container) -> Result<Vec<usize>, String>,
    edges: &[(usize, usize)],
    out: &mut Vec<usize>,
) -> Result<(), String> {
    let member_set: HashSet<usize> = members.iter().copied().collect();
    let mut unit_of: HashMap<usize, usize> = HashMap::new();
    // Each unit: its nodes, and the container it is when it's a run.
    let mut units: Vec<(Vec<usize>, Option<Container>)> = Vec::new();
    let mut run_unit: HashMap<Container, usize> = HashMap::new();
    for &n in members {
        let path = path_of(n);
        match path.get(level) {
            None => {
                unit_of.insert(n, units.len());
                units.push((vec![n], None));
            }
            Some(container) => {
                let u = *run_unit.entry(container.clone()).or_insert_with(|| {
                    units.push((Vec::new(), Some(container.clone())));
                    units.len() - 1
                });
                units[u].0.push(n);
                unit_of.insert(n, u);
            }
        }
    }
    let mut waiting = vec![0usize; units.len()];
    let mut next: Vec<Vec<usize>> = vec![Vec::new(); units.len()];
    for &(s, t) in edges {
        if !member_set.contains(&s) || !member_set.contains(&t) {
            continue;
        }
        let (a, b) = (unit_of[&s], unit_of[&t]);
        if a != b {
            next[a].push(b);
            waiting[b] += 1;
        }
    }
    let key = |u: usize| units[u].0.iter().copied().min().unwrap_or(usize::MAX);
    let mut ready: std::collections::BTreeSet<(usize, usize)> = (0..units.len())
        .filter(|&u| waiting[u] == 0)
        .map(|u| (key(u), u))
        .collect();
    let mut placed = 0;
    while let Some((_, u)) = ready.pop_first() {
        placed += 1;
        let (nodes, container) = &units[u];
        match container {
            None => out.push(nodes[0]),
            Some(container) => {
                let heads = headers(container)?;
                let mut rest: Vec<usize> = Vec::new();
                for &h in &heads {
                    if nodes.contains(&h) {
                        out.push(h);
                    }
                }
                for &n in nodes {
                    if !heads.contains(&n) {
                        rest.push(n);
                    }
                }
                arrange_level(&rest, level + 1, path_of, headers, edges, out)?;
            }
        }
        for &v in &next[u] {
            waiting[v] -= 1;
            if waiting[v] == 0 {
                ready.insert((key(v), v));
            }
        }
    }
    if placed != units.len() {
        return Err("the document's frames and zones can't be put in an order".to_owned());
    }
    Ok(())
}

/// Handles for nodes: `_` and two or three lowercase letters from a hash of the id.
/// Nodes are settled in the order given, the document's stored order, each taking its
/// first free handle: a node added later never takes an earlier node's handle, so
/// handles only move when a node before them is removed and a collision is freed.
fn handles_for(ids: &[&str]) -> Result<Vec<String>, String> {
    let mut taken: HashSet<String> = HashSet::new();
    let mut out = vec![String::new(); ids.len()];
    for i in 0..ids.len() {
        let hash = fnv1a(ids[i]);
        let mut probe = 0u32;
        loop {
            let letters = match probe {
                0 => letters(hash, 2),
                1 => letters(hash, 3),
                _ => letters(fnv1a(&format!("{}#{probe}", ids[i])), 3),
            };
            let handle = format!("_{letters}");
            if taken.insert(handle.clone()) {
                out[i] = handle;
                break;
            }
            probe += 1;
            if probe > 100_000 {
                return Err("no free handle for a node".to_owned());
            }
        }
    }
    Ok(out)
}

fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// `n` letters, each a base-26 digit of `value`.
fn letters(mut value: u64, n: usize) -> String {
    (0..n)
        .map(|_| {
            let digit = (value % 26) as u8;
            value /= 26;
            char::from(b'a' + digit)
        })
        .collect()
}

/// The handle the printer gives each node of a document, by node id. A handle
/// comes from the node's id, so it's the same whenever the document is printed.
pub fn node_handles(doc: &GraphDocument) -> Result<HashMap<String, String>, String> {
    let ids: Vec<&str> = doc.nodes().iter().map(|n| n.id.as_str()).collect();
    let handles = handles_for(&ids)?;
    Ok(ids.into_iter().map(str::to_owned).zip(handles).collect())
}

/// Whether a name can name a node in group text: a snake-case identifier the text can
/// bind, not a keyword or a type, and not one of the printer's handles.
pub fn check_node_name(name: &str) -> Result<(), String> {
    let snake = name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if name.is_empty() || !name.starts_with(|c: char| c.is_ascii_lowercase()) || !snake {
        return Err(format!(
            "\"{name}\" isn't a node name: use a snake-case identifier starting with a lower-case letter"
        ));
    }
    if reserved(name) {
        return Err(format!(
            "\"{name}\" is a keyword or a type, not a node name"
        ));
    }
    Ok(())
}

/// A document as group text: its nodes as statements, without an interface. Each
/// node is a `let` named by its name or handle, or inline in its one reader; sinks
/// are calls. Pass the `arrange_document` result for the same document.
pub fn document_as_text<'a>(
    doc: &'a GraphDocument,
    nodes: &'a [GraphNode],
    layout: DocumentLayout,
    lookup: Lookup<'a>,
    names: HashMap<String, String>,
    assets: &'a [Asset],
) -> Result<String, String> {
    if !doc.inputs.is_empty() || !doc.outputs.is_empty() {
        return Err(
            "this document has an interface, so it's a group: print it as a group".to_owned(),
        );
    }
    let mut context = Context {
        lookup,
        defined: HashSet::new(),
        names,
        assets,
        preamble: String::new(),
    };
    let text = {
        let mut printer = Printer::new(&mut context, doc, nodes, Some(layout))?;
        printer.analyse()?;
        printer.render_document()?
    };
    Ok(context.preamble + &text)
}

/// The nesting a document's inline expressions may reach, in levels of operators.
const INLINE_DEPTH: usize = 3;

/// The nesting a group's inline expressions may reach, in levels of inline nodes. Past it, a node
/// is a `let` of its own, so a long chain prints as several expressions. Each level takes a few
/// of the parser's nesting levels (its limit is 256), so this leaves room.
const MAX_GROUP_INLINE_DEPTH: usize = 32;

impl<'a, 'c> Printer<'a, 'c> {
    /// Whether node `k` is a sink: a node with no outputs, written as a call statement.
    fn is_sink(&self, k: usize) -> bool {
        if self.document.is_none() {
            return false;
        }
        let node = &self.order.nodes[k];
        match node.definition_ref() {
            Some(reference) => {
                let definition = library::entry_for_ref(reference)
                    .map(|entry| entry.definition().as_ref())
                    .or_else(|| (self.context.lookup)(reference));
                definition.is_some_and(|d| d.outputs.is_empty())
            }
            None => registered(&node.node_type).is_some_and(|d| d.outputs.is_empty()),
        }
    }

    fn container(&self, k: usize) -> Option<&Container> {
        self.document.as_ref()?.containers.get(k)?.as_ref()
    }

    /// Chooses a document's inline nodes: an unnamed expression read by exactly one node
    /// in the same container, as long as its expression stays within `INLINE_DEPTH`
    /// levels. A Separate Vector is always inline, and its base is inline only when
    /// its readers are in the Separate's container.
    fn decide_inline_document(&mut self) {
        let n = self.order.nodes.len();
        let mut candidate = vec![false; n];
        for k in 0..n {
            let Some(plan) = self.plans[k].clone() else {
                continue;
            };
            let data = &self.order.nodes[k].data;
            if matches!(plan, Plan::Separate { .. })
                && data.hide_unlinked != Some(true)
                && data.label.is_none()
            {
                self.inline[k] = true;
                continue;
            }
            // A constant isn't inlined: read back inline it would be a literal value, not a node.
            // A node that states a label or how it shows is a statement, which says it.
            if !plan.inlinable()
                || data.name.is_some()
                || data.label.is_some()
                || data.hide_unlinked == Some(true)
                || self.mentions[k] != 1
            {
                continue;
            }
            let [Owner::Node(j)] = self.owners[k].as_slice() else {
                continue;
            };
            if self.container(k) != self.container(*j) {
                continue;
            }
            candidate[k] = true;
        }
        for k in 0..n {
            if let Some(Plan::Separate {
                base: Feed::Node { node, .. },
            }) = &self.plans[k]
            {
                let readers_here = self.owners[k].iter().all(|o| match o {
                    Owner::Node(j) => self.container(*j) == self.container(k),
                    _ => false,
                });
                if self.mentions[k] > 1 || !readers_here {
                    candidate[*node] = false;
                }
            }
        }
        for k in 0..n {
            if self.plans[k].is_some() && !candidate[k] && !self.inline[k] {
                self.visit_document(k, INLINE_DEPTH, &candidate);
            }
        }
    }

    /// Marks the inline nodes read by node `k`, whose expression has `budget` levels left.
    fn visit_document(&mut self, k: usize, budget: usize, candidate: &[bool]) {
        let Some(plan) = self.plans[k].clone() else {
            return;
        };
        for feed in plan.feeds() {
            let source = match feed {
                Feed::Node { node, .. } => *node,
                Feed::Component { separate, .. } => {
                    self.visit_separate_base(*separate, budget, candidate);
                    continue;
                }
                _ => continue,
            };
            if !candidate[source] || self.inline[source] {
                continue;
            }
            if budget >= 2 {
                self.inline[source] = true;
                self.visit_document(source, budget - 1, candidate);
            } else {
                // Out of depth, it's a statement of its own, and its inputs start a fresh expression.
                self.visit_document(source, INLINE_DEPTH, candidate);
            }
        }
    }

    fn visit_separate_base(&mut self, separate: usize, budget: usize, candidate: &[bool]) {
        let Some(Plan::Separate {
            base: Feed::Node { node, .. },
        }) = self.plans[separate].clone()
        else {
            return;
        };
        if !candidate[node] || self.inline[node] {
            return;
        }
        if budget >= 2 {
            self.inline[node] = true;
            self.visit_document(node, budget - 1, candidate);
        } else {
            self.visit_document(node, INLINE_DEPTH, candidate);
        }
    }

    /// Names a document's nodes and writes its statements, in order.
    fn render_document(&mut self) -> Result<String, String> {
        let n = self.order.nodes.len();
        for k in 0..n {
            if self.plans[k].is_none() || self.inline[k] || self.is_sink(k) {
                continue;
            }
            let layout = self.document.as_ref().ok_or("no document layout")?;
            let name = self.order.nodes[k]
                .data
                .name
                .clone()
                .unwrap_or_else(|| layout.handles[k].clone());
            self.used.insert(name.clone());
            self.names.insert(k, name);
        }
        for z in 0..n {
            if let Some(kind) = self.zone_at(z) {
                self.name_zone(z, kind);
            }
        }
        let mut out = String::new();
        self.walk(&mut out, 0, n, 0)?;
        Ok(out)
    }
}

#[cfg(test)]
mod handle_tests {
    use super::handles_for;

    #[test]
    fn a_new_node_changes_no_other_handle() {
        let ids: Vec<String> = (0..150u32)
            .map(|k| format!("{:08x}-node", k.wrapping_mul(2_654_435_761)))
            .collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let base = handles_for(&refs).expect("handles");
        for k in 0..50u32 {
            let added = format!("{:08x}-new", k.wrapping_mul(40_503).wrapping_add(7));
            let mut more = refs.clone();
            more.push(&added);
            let after = handles_for(&more).expect("handles");
            assert_eq!(
                base[..],
                after[..base.len()],
                "adding {added} moved a handle"
            );
        }
    }

    #[test]
    fn handles_are_underscore_and_two_or_three_letters_and_unique() {
        let ids: Vec<String> = (0..300u32).map(|k| format!("id-{k}")).collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let handles = handles_for(&refs).expect("handles");
        let unique: std::collections::HashSet<&String> = handles.iter().collect();
        assert_eq!(unique.len(), handles.len());
        for h in &handles {
            assert!(h.starts_with('_') && (h.len() == 3 || h.len() == 4), "{h}");
            assert!(h[1..].bytes().all(|b| b.is_ascii_lowercase()), "{h}");
        }
    }
}
