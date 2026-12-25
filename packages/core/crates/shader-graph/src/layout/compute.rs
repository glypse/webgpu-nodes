//! The ELK graph of a document's nodes and of the blocks they're grouped in,
//! and the positions read back from ELK's output.

use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::{Value, json};

use super::{LayoutError, LayoutSpacing, NodeGeometry};
use crate::graph::{
    Bounds, EMPTY_FRAME_SIZE, FRAME_PADDING, FrameAnalysis, GraphEdge, GraphNode, LAYOUT_FRAME,
    Point, Size, frame_rects,
};
use crate::zones::ZoneAnalysis;

pub struct LayoutInput<'a> {
    pub nodes: &'a [GraphNode],
    pub edges: &'a [GraphEdge],
    pub zones: &'a ZoneAnalysis,
    pub frames: &'a FrameAnalysis,
    /// A frame's geometry is that of its header (label and note).
    pub geometry: &'a dyn Fn(&GraphNode) -> NodeGeometry,
    pub spacing: LayoutSpacing,
}

/// Left-to-right layered layout of `input.nodes`. Links run between handles,
/// so crossings are minimised with the handles' order, and each zone and
/// frame is laid out as a block holding its nodes. Only links between the
/// given nodes count. Returns the new top-left corner of every node laid out.
///
/// `engine` lays out the ELK graph and gives the corner of each of its nodes; `None` is its answer
/// when it keeps the graph for later, which gives no positions.
pub fn compute_layout(
    input: &LayoutInput<'_>,
    engine: &mut dyn FnMut(ElkGraph) -> Result<Option<Vec<Option<Point>>>, LayoutError>,
) -> Result<FxHashMap<String, Point>, LayoutError> {
    let nodes = input.nodes;
    if nodes.is_empty() {
        return Ok(FxHashMap::default());
    }
    let spacing = input.spacing;
    let ids: FxHashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    let links: Vec<&GraphEdge> = input
        .edges
        .iter()
        .filter(|e| ids.contains(e.source.as_str()) && ids.contains(e.target.as_str()))
        .collect();
    let mut touching: FxHashMap<&str, Vec<&GraphEdge>> = FxHashMap::default();
    for e in &links {
        touching.entry(e.source.as_str()).or_default().push(e);
        if e.target != e.source {
            touching.entry(e.target.as_str()).or_default().push(e);
        }
    }
    let geometries: FxHashMap<&str, NodeGeometry> = nodes
        .iter()
        .map(|n| (n.id.as_str(), (input.geometry)(n)))
        .collect();

    let mut elk_nodes: FxHashMap<&str, Value> = FxHashMap::default();
    for node in nodes {
        if is_frame_block(input.frames, node, &ids) {
            continue;
        }
        let Some(geometry) = geometries.get(node.id.as_str()).cloned() else {
            continue;
        };
        let geometry = empty_frame_size(node, geometry);
        let mut ports = Ports::default();
        for (handle, y) in &geometry.inputs {
            ports.add(input_port(&node.id, handle, *y));
        }
        for (handle, y) in &geometry.outputs {
            ports.add(output_port(&node.id, handle, *y, geometry.width));
        }
        // Links to handles the geometry doesn't know of still get a port.
        for e in touching.get(node.id.as_str()).into_iter().flatten() {
            if e.target == node.id {
                ports.add(input_port(
                    &node.id,
                    &e.target_handle,
                    geometry.height / 2.0,
                ));
            }
            if e.source == node.id {
                ports.add(output_port(
                    &node.id,
                    &e.source_handle,
                    geometry.height / 2.0,
                    geometry.width,
                ));
            }
        }
        elk_nodes.insert(
            node.id.as_str(),
            object([
                ("id", Value::from(node.id.clone())),
                ("width", Value::from(geometry.width)),
                ("height", Value::from(geometry.height)),
                ("ports", Value::Array(ports.into_values())),
                (
                    "layoutOptions",
                    json!({ "elk.portConstraints": "FIXED_POS" }),
                ),
            ]),
        );
    }

    let blocks = layout_blocks(input, &ids, &geometries);
    let mut children: FxHashMap<Option<usize>, Vec<Child>> = FxHashMap::default();
    for (index, parent) in blocks.parent.iter().enumerate() {
        children
            .entry(*parent)
            .or_default()
            .push(Child::Block(index));
    }
    for node in nodes {
        if !elk_nodes.contains_key(node.id.as_str()) {
            continue;
        }
        let container = blocks.of_node.get(&node.id).copied().flatten();
        children
            .entry(container)
            .or_default()
            .push(Child::Node(node.id.as_str()));
    }
    let mut builder = Builder {
        blocks: &blocks.list,
        children,
        elk_nodes,
    };
    let root_children = builder.build(None);

    let mut elk_edges: Vec<Value> = links
        .iter()
        .map(|e| {
            json!({
                "id": e.id,
                "sources": [port_key(&e.source, "out", &e.source_handle)],
                "targets": [port_key(&e.target, "in", &e.target_handle)],
            })
        })
        .collect();
    // Keeps a zone's input left of its output, even with nothing in between.
    for block in &blocks.list {
        if block.kind != BlockKind::Zone {
            continue;
        }
        if let Some(zone) = input.zones.zones.get(&block.id) {
            elk_edges.push(json!({
                "id": format!("zone-link:{}", zone.id),
                "sources": [zone.input_id],
                "targets": [zone.output_id],
            }));
        }
    }

    let root = object([
        ("id", Value::from("root")),
        ("layoutOptions", root_options(spacing)),
        ("children", Value::Array(root_children)),
        ("edges", Value::Array(elk_edges)),
    ]);
    let sizes: Vec<f64> = nodes
        .iter()
        .flat_map(|n| {
            let size = geometries.get(n.id.as_str());
            [
                size.map_or(0.0, |g| g.width),
                size.map_or(0.0, |g| g.height),
            ]
        })
        .collect();
    let graph = ElkGraph {
        root,
        nodes: nodes.iter().map(|n| n.id.clone()).collect(),
        sizes: sizes.clone(),
    };
    let Some(at) = engine(graph)? else {
        return Ok(FxHashMap::default());
    };
    let positions = nodes
        .iter()
        .zip(at)
        .filter_map(|(node, at)| Some((node.id.clone(), at?)))
        .collect();
    Ok(finish_layout(nodes, &sizes, input.frames, positions))
}

/// What a document's layout sends to ELK: its graph, and the nodes it holds with their sizes
/// (`width, height` for each), in one order.
pub struct ElkGraph {
    pub root: Value,
    pub nodes: Vec<String>,
    pub sizes: Vec<f64>,
}

/// The positions ELK gave `nodes`, finished: frames go around what they hold, and everything
/// keeps the top-left corner the nodes had. `sizes` are `width, height` for each node.
pub fn finish_layout(
    nodes: &[GraphNode],
    sizes: &[f64],
    frames: &FrameAnalysis,
    mut positions: FxHashMap<String, Point>,
) -> FxHashMap<String, Point> {
    let ids: FxHashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    // Frames go where they're drawn: around what they hold, once it's moved.
    let placed: FxHashMap<&str, (Point, Size)> = nodes
        .iter()
        .zip(sizes.as_chunks::<2>().0)
        .map(|(n, size)| {
            let at = positions.get(&n.id).copied().unwrap_or(n.position);
            (
                n.id.as_str(),
                (
                    at,
                    Size {
                        width: size[0],
                        height: size[1],
                    },
                ),
            )
        })
        .collect();
    let rects = frame_rects(
        frames,
        |id| {
            placed.get(id).map(|(at, size)| Bounds {
                x: at.x,
                y: at.y,
                width: size.width,
                height: size.height,
            })
        },
        |id| placed.get(id).map_or(Size::default(), |(_, size)| *size),
        |_| Vec::new(),
    );
    for (id, rect) in rects {
        if ids.contains(id.as_str()) {
            positions.insert(id, Point::new(rect.x, rect.y));
        }
    }

    // Keep the nodes where they were: same top-left corner as before.
    let (Some(before), Some(after)) = (
        top_left(nodes.iter().map(|n| n.position)),
        top_left(positions.values().copied()),
    ) else {
        log::warn!("the layout gave no positions for {} nodes", nodes.len());
        return FxHashMap::default();
    };
    let (dx, dy) = (before.x - after.x, before.y - after.y);
    for p in positions.values_mut() {
        *p = Point::new(p.x + dx, p.y + dy);
    }
    positions
}

/// A JSON object of `entries`, moved in: `json!` would copy a value it is given through
/// serialisation, which copies every port and node of the graph again.
fn object<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

/// A port's id and its JSON; a port id given twice is kept once.
#[derive(Default)]
struct Ports(Vec<(String, Value)>);

impl Ports {
    fn add(&mut self, (id, port): (String, Value)) {
        if !self.0.iter().any(|(existing, _)| *existing == id) {
            self.0.push((id, port));
        }
    }

    fn into_values(self) -> Vec<Value> {
        self.0.into_iter().map(|(_, port)| port).collect()
    }
}

fn port_key(node_id: &str, side: &str, handle_id: &str) -> String {
    format!("{node_id}:{side}:{handle_id}")
}

fn input_port(node_id: &str, handle_id: &str, y: f64) -> (String, Value) {
    let id = port_key(node_id, "in", handle_id);
    let port = json!({
        "id": id,
        "x": 0,
        "y": y,
        "width": 0,
        "height": 0,
        "layoutOptions": { "elk.port.side": "WEST" },
    });
    (id, port)
}

fn output_port(node_id: &str, handle_id: &str, y: f64, width: f64) -> (String, Value) {
    let id = port_key(node_id, "out", handle_id);
    let port = json!({
        "id": id,
        "x": width,
        "y": y,
        "width": 0,
        "height": 0,
        "layoutOptions": { "elk.port.side": "EAST" },
    });
    (id, port)
}

fn root_options(spacing: LayoutSpacing) -> Value {
    json!({
        "elk.algorithm": "layered",
        "elk.direction": "RIGHT",
        "elk.hierarchyHandling": "INCLUDE_CHILDREN",
        "elk.layered.spacing.nodeNodeBetweenLayers": spacing.between_layers.to_string(),
        "elk.spacing.nodeNode": spacing.between_nodes.to_string(),
        "elk.spacing.componentComponent": spacing.between_layers.to_string(),
        "elk.layered.nodePlacement.strategy": "NETWORK_SIMPLEX",
        // More tries at ordering each column (default 7): measured on the
        // Voronoi groups, up to a quarter fewer crossings for under half again
        // the time.
        "elk.layered.thoroughness": "30",
        // Links are drawn by the front end: only node positions matter.
        "elk.edgeRouting": "POLYLINE",
    })
}

/// Whether `node` is a frame holding nodes laid out: it's laid out as a block around them.
fn is_frame_block(frames: &FrameAnalysis, node: &GraphNode, ids: &FxHashSet<&str>) -> bool {
    frames
        .frames
        .get(&node.id)
        .is_some_and(|frame| frame.descendants.iter().any(|id| ids.contains(id.as_str())))
}

/// An empty frame is laid out as a node of the size it's drawn at.
fn empty_frame_size(node: &GraphNode, geometry: NodeGeometry) -> NodeGeometry {
    if !node.is(LAYOUT_FRAME) {
        return geometry;
    }
    NodeGeometry {
        width: geometry.width.max(EMPTY_FRAME_SIZE.width),
        height: geometry.height + EMPTY_FRAME_SIZE.height,
        ..geometry
    }
}

fn top_left(points: impl Iterator<Item = Point>) -> Option<Point> {
    let mut found = false;
    let (mut x, mut y) = (f64::INFINITY, f64::INFINITY);
    for p in points {
        found = true;
        x = x.min(p.x);
        y = y.min(p.y);
    }
    found.then_some(Point::new(x, y))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockKind {
    Zone,
    Frame,
}

/// A zone or a frame, laid out as a box holding its nodes.
struct Block {
    kind: BlockKind,
    /// The zone's or frame's id.
    id: String,
    /// The ELK id of the block.
    key: String,
    /// The nodes laid out inside it, at any depth.
    members: FxHashSet<String>,
    options: Value,
}

struct Blocks {
    list: Vec<Block>,
    /// The index in `list` of the block each block sits in, if any.
    parent: Vec<Option<usize>>,
    /// The block each laid-out node sits in, if any.
    of_node: FxHashMap<String, Option<usize>>,
}

enum Child<'a> {
    Block(usize),
    Node(&'a str),
}

/// Builds the ELK tree: each container lists its blocks, then its nodes.
struct Builder<'a> {
    blocks: &'a [Block],
    children: FxHashMap<Option<usize>, Vec<Child<'a>>>,
    elk_nodes: FxHashMap<&'a str, Value>,
}

impl Builder<'_> {
    fn build(&mut self, container: Option<usize>) -> Vec<Value> {
        let Some(children) = self.children.remove(&container) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(children.len());
        for child in children {
            match child {
                Child::Block(index) => {
                    let Some(block) = self.blocks.get(index) else {
                        continue;
                    };
                    let inner = self.build(Some(index));
                    out.push(object([
                        ("id", Value::from(block.key.clone())),
                        ("layoutOptions", block.options.clone()),
                        ("children", Value::Array(inner)),
                    ]));
                }
                Child::Node(id) => {
                    if let Some(node) = self.elk_nodes.remove(id) {
                        out.push(node);
                    }
                }
            }
        }
        out
    }
}

/// The blocks to lay out: each zone with both its boundaries laid out, and
/// each frame holding nodes laid out, unless it holds part of a zone only
/// (zones decide what's in them, frames give way). Blocks nest as their
/// nodes do; a frame holding exactly a zone's nodes goes around it.
fn layout_blocks(
    input: &LayoutInput<'_>,
    ids: &FxHashSet<&str>,
    geometries: &FxHashMap<&str, NodeGeometry>,
) -> Blocks {
    let frames = input.frames;
    let spacing = input.spacing;

    let mut zone_blocks: Vec<Block> = Vec::new();
    for zone in input.zones.zones.values() {
        if !ids.contains(zone.input_id.as_str()) || !ids.contains(zone.output_id.as_str()) {
            continue;
        }
        let members: FxHashSet<String> = [&zone.input_id, &zone.output_id]
            .into_iter()
            .chain(zone.members.iter())
            .filter(|id| ids.contains(id.as_str()))
            .cloned()
            .collect();
        let p = spacing.zone_padding;
        zone_blocks.push(Block {
            kind: BlockKind::Zone,
            id: zone.id.clone(),
            key: format!("zone:{}", zone.id),
            members,
            options: pad(p, p, 0.0),
        });
    }

    let block_frames: Vec<&GraphNode> = input
        .nodes
        .iter()
        .filter(|n| is_frame_block(frames, n, ids))
        .collect();
    let block_frame_ids: FxHashSet<&str> = block_frames.iter().map(|n| n.id.as_str()).collect();
    let members_of = |frame_id: &str| -> FxHashSet<String> {
        frames
            .frames
            .get(frame_id)
            .map(|frame| {
                frame
                    .descendants
                    .iter()
                    .filter(|d| ids.contains(d.as_str()) && !block_frame_ids.contains(d.as_str()))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    };

    // Pulling nodes into a zone can make a frame around them straddle it in turn.
    let mut pulled = true;
    while pulled {
        pulled = false;
        for node in &block_frames {
            let members = members_of(&node.id);
            let straddling: Vec<usize> = (0..zone_blocks.len())
                .filter(|&i| straddles(&zone_blocks[i], &members))
                .collect();
            // Only a frame straddling exactly one zone is pulled in.
            let &[zone_index] = straddling.as_slice() else {
                continue;
            };
            let zone = &zone_blocks[zone_index];
            let outside: Vec<String> = members
                .iter()
                .filter(|m| !zone.members.contains(*m))
                .cloned()
                .collect();
            // Nodes of another zone can only join one it goes around.
            let blocked = outside.iter().any(|m| {
                zone_blocks
                    .iter()
                    .any(|z| z.members.contains(m) && !z.members.is_superset(&zone.members))
            });
            if blocked {
                continue;
            }
            zone_blocks[zone_index].members.extend(outside);
            pulled = true;
        }
    }

    let mut frame_blocks: Vec<Block> = Vec::new();
    for node in block_frames {
        let Some(frame) = frames.frames.get(&node.id) else {
            continue;
        };
        let members = members_of(&node.id);
        if zone_blocks.iter().any(|z| straddles(z, &members)) {
            continue;
        }
        let Some(header) = geometries.get(node.id.as_str()) else {
            continue;
        };
        frame_blocks.push(Block {
            kind: BlockKind::Frame,
            id: frame.id.clone(),
            key: format!("frame:{}", frame.id),
            members,
            options: pad(FRAME_PADDING + header.height, FRAME_PADDING, header.width),
        });
    }

    let list: Vec<Block> = zone_blocks.into_iter().chain(frame_blocks).collect();
    let parent: Vec<Option<usize>> = (0..list.len())
        .map(|inner| {
            let around: Vec<usize> = (0..list.len())
                .filter(|&outer| holds(&list, frames, outer, inner))
                .collect();
            innermost(&list, frames, &around)
        })
        .collect();
    let mut of_node = FxHashMap::default();
    for id in ids {
        let around: Vec<usize> = list
            .iter()
            .enumerate()
            .filter(|(_, b)| b.members.contains(*id))
            .map(|(index, _)| index)
            .collect();
        of_node.insert((*id).to_owned(), innermost(&list, frames, &around));
    }
    Blocks {
        list,
        parent,
        of_node,
    }
}

/// Whether a frame's members share some, but not all, of a zone's members,
/// so the frame would cut through the zone.
fn straddles(zone: &Block, members: &FxHashSet<String>) -> bool {
    let shared = zone
        .members
        .iter()
        .filter(|id| members.contains(*id))
        .count();
    shared > 0 && shared < zone.members.len() && shared < members.len()
}

/// Whether block `outer` goes around block `inner`.
fn holds(list: &[Block], frames: &FrameAnalysis, outer: usize, inner: usize) -> bool {
    let (Some(o), Some(i)) = (list.get(outer), list.get(inner)) else {
        return false;
    };
    if outer == inner || i.members.iter().any(|id| !o.members.contains(id)) {
        return false;
    }
    if i.members.len() < o.members.len() {
        return true;
    }
    if o.kind == BlockKind::Frame && i.kind == BlockKind::Zone {
        return true;
    }
    o.kind == BlockKind::Frame && is_ancestor_frame(frames, &o.id, &i.id)
}

fn is_ancestor_frame(frames: &FrameAnalysis, outer: &str, inner: &str) -> bool {
    let mut up = frames.frame_of.get(inner);
    while let Some(frame) = up {
        if frame == outer {
            return true;
        }
        up = frames.frame_of.get(frame);
    }
    false
}

/// Of blocks around something, the innermost: the one all the others hold.
fn innermost(list: &[Block], frames: &FrameAnalysis, around: &[usize]) -> Option<usize> {
    around.iter().copied().find(|&b| {
        around
            .iter()
            .all(|&other| other == b || holds(list, frames, other, b))
    })
}

fn pad(top: f64, side: f64, min_width: f64) -> Value {
    json!({
        "elk.padding": format!("[top={top},left={side},bottom={side},right={side}]"),
        "elk.nodeSize.constraints": "[MINIMUM_SIZE]",
        "elk.nodeSize.minimum": format!("({min_width}, 0)"),
    })
}
