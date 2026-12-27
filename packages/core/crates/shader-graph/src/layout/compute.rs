//! The ELK graph of a document's nodes and of the blocks they're grouped in,
//! and the positions read back from ELK's output.

use rustc_hash::{FxHashMap, FxHashSet};

use super::binary::{Endpoint, GraphWriter, NONE, Options};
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

    let mut specs: FxHashMap<&str, Laid<'_>> = FxHashMap::default();
    for node in nodes {
        if is_frame_block(input.frames, node, &ids) {
            continue;
        }
        let Some(geometry) = geometries.get(node.id.as_str()) else {
            continue;
        };
        let (width, height) = empty_frame_size(node, geometry);
        let mut ports = Vec::with_capacity(geometry.inputs.len() + geometry.outputs.len());
        for (handle, y) in &geometry.inputs {
            add_port(&mut ports, false, handle, *y);
        }
        for (handle, y) in &geometry.outputs {
            add_port(&mut ports, true, handle, *y);
        }
        // Links to handles the geometry doesn't know of still get a port.
        for e in touching.get(node.id.as_str()).into_iter().flatten() {
            if e.target == node.id {
                add_port(&mut ports, false, &e.target_handle, height / 2.0);
            }
            if e.source == node.id {
                add_port(&mut ports, true, &e.source_handle, height / 2.0);
            }
        }
        specs.insert(
            node.id.as_str(),
            Laid {
                width,
                height,
                ports,
            },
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
        if !specs.contains_key(node.id.as_str()) {
            continue;
        }
        let container = blocks.of_node.get(&node.id).copied().flatten();
        children
            .entry(container)
            .or_default()
            .push(Child::Node(node.id.as_str()));
    }
    let mut writer = GraphWriter::default();
    let root_options = record(&mut writer, &root_options(spacing));
    let root = writer.node(None, None, root_options);
    let mut builder = Builder {
        blocks: &blocks.list,
        children,
        specs: &specs,
        node_options: writer.options(&[("elk.portConstraints", "FIXED_POS")]),
        west: writer.options(&[("elk.port.side", "WEST")]),
        east: writer.options(&[("elk.port.side", "EAST")]),
        placed: FxHashMap::default(),
        writer,
    };
    builder.build(None, root);
    let Builder {
        mut writer, placed, ..
    } = builder;

    for e in &links {
        let source = placed_port(&specs, &placed, &e.source, true, &e.source_handle)?;
        let target = placed_port(&specs, &placed, &e.target, false, &e.target_handle)?;
        writer.edge(source, target);
    }
    // Keeps a zone's input left of its output, even with nothing in between.
    for block in &blocks.list {
        if block.kind != BlockKind::Zone {
            continue;
        }
        if let Some(zone) = input.zones.zones.get(&block.id) {
            writer.edge(
                placed_node(&placed, &zone.input_id)?,
                placed_node(&placed, &zone.output_id)?,
            );
        }
    }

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
    let slots: Vec<u32> = nodes
        .iter()
        .map(|n| placed.get(n.id.as_str()).map_or(NONE, |(index, _)| *index))
        .collect();
    let graph = ElkGraph {
        graph: writer.finish(&slots),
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
    /// The graph in the engine's binary form, framed with where its nodes are (see `binary`).
    pub graph: Vec<u8>,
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

/// What a node is laid out as: its size and its ports, in the order ELK gets them.
struct Laid<'a> {
    width: f64,
    height: f64,
    ports: Vec<PortSpec<'a>>,
}

struct PortSpec<'a> {
    /// On the right of the node, else on its left.
    output: bool,
    handle: &'a str,
    /// Offset from the top of the node.
    y: f64,
}

/// A port, unless the node has it already.
fn add_port<'a>(ports: &mut Vec<PortSpec<'a>>, output: bool, handle: &'a str, y: f64) {
    if !ports
        .iter()
        .any(|p| p.output == output && p.handle == handle)
    {
        ports.push(PortSpec { output, handle, y });
    }
}

/// Where the nodes and ports went in the graph: for each node, its index and that of its first
/// port.
type Placed<'a> = FxHashMap<&'a str, (u32, u32)>;

fn placed_node(placed: &Placed<'_>, id: &str) -> Result<Endpoint, LayoutError> {
    placed
        .get(id)
        .map(|(index, _)| Endpoint::node(*index))
        .ok_or_else(|| LayoutError::Elk(format!("the node \"{id}\" isn't in the graph")))
}

fn placed_port(
    specs: &FxHashMap<&str, Laid<'_>>,
    placed: &Placed<'_>,
    id: &str,
    output: bool,
    handle: &str,
) -> Result<Endpoint, LayoutError> {
    let spec = specs.get(id).zip(placed.get(id));
    let port = spec.and_then(|(spec, (_, first))| {
        let at = spec
            .ports
            .iter()
            .position(|p| p.output == output && p.handle == handle)?;
        Some(first + at as u32)
    });
    port.map(Endpoint::port)
        .ok_or_else(|| LayoutError::Elk(format!("the port \"{id}:{handle}\" isn't in the graph")))
}

/// Records options whose values are made here.
fn record(writer: &mut GraphWriter, options: &[(&str, String)]) -> Options {
    let borrowed: Vec<(&str, &str)> = options.iter().map(|(k, v)| (*k, v.as_str())).collect();
    writer.options(&borrowed)
}

fn root_options(spacing: LayoutSpacing) -> [(&'static str, String); 9] {
    [
        ("elk.algorithm", "layered".to_owned()),
        ("elk.direction", "RIGHT".to_owned()),
        ("elk.hierarchyHandling", "INCLUDE_CHILDREN".to_owned()),
        (
            "elk.layered.spacing.nodeNodeBetweenLayers",
            spacing.between_layers.to_string(),
        ),
        ("elk.spacing.nodeNode", spacing.between_nodes.to_string()),
        (
            "elk.spacing.componentComponent",
            spacing.between_layers.to_string(),
        ),
        (
            "elk.layered.nodePlacement.strategy",
            "NETWORK_SIMPLEX".to_owned(),
        ),
        // More tries at ordering each column (default 7): measured on the
        // Voronoi groups, up to a quarter fewer crossings for under half again
        // the time.
        ("elk.layered.thoroughness", "30".to_owned()),
        // Links are drawn by the front end: only node positions matter.
        ("elk.edgeRouting", "POLYLINE".to_owned()),
    ]
}

/// Whether `node` is a frame holding nodes laid out: it's laid out as a block around them.
fn is_frame_block(frames: &FrameAnalysis, node: &GraphNode, ids: &FxHashSet<&str>) -> bool {
    frames
        .frames
        .get(&node.id)
        .is_some_and(|frame| frame.descendants.iter().any(|id| ids.contains(id.as_str())))
}

/// An empty frame is laid out as a node of the size it's drawn at.
fn empty_frame_size(node: &GraphNode, geometry: &NodeGeometry) -> (f64, f64) {
    if !node.is(LAYOUT_FRAME) {
        return (geometry.width, geometry.height);
    }
    (
        geometry.width.max(EMPTY_FRAME_SIZE.width),
        geometry.height + EMPTY_FRAME_SIZE.height,
    )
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
    /// The nodes laid out inside it, at any depth.
    members: FxHashSet<String>,
    options: [(&'static str, String); 3],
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

/// Writes the ELK graph: each container lists its blocks, then its nodes.
struct Builder<'a, 'b> {
    blocks: &'b [Block],
    children: FxHashMap<Option<usize>, Vec<Child<'a>>>,
    specs: &'b FxHashMap<&'a str, Laid<'a>>,
    writer: GraphWriter,
    node_options: Options,
    west: Options,
    east: Options,
    placed: Placed<'a>,
}

impl Builder<'_, '_> {
    fn build(&mut self, container: Option<usize>, parent: u32) {
        let Some(children) = self.children.remove(&container) else {
            return;
        };
        for child in children {
            match child {
                Child::Block(index) => {
                    let Some(block) = self.blocks.get(index) else {
                        continue;
                    };
                    let options = record(&mut self.writer, &block.options);
                    let at = self.writer.node(Some(parent), None, options);
                    self.build(Some(index), at);
                }
                Child::Node(id) => {
                    let Some(spec) = self.specs.get(id) else {
                        continue;
                    };
                    let size = Some((spec.width, spec.height));
                    let at = self.writer.node(Some(parent), size, self.node_options);
                    let first = self.writer.next_port();
                    for port in &spec.ports {
                        let (x, options) = if port.output {
                            (spec.width, self.east)
                        } else {
                            (0.0, self.west)
                        };
                        self.writer.port(at, x, port.y, options);
                    }
                    self.placed.insert(id, (at, first));
                }
            }
        }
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
            // A frame straddling zones is pulled into each of them, so it lies within them.
            for zone_index in straddling {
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

fn pad(top: f64, side: f64, min_width: f64) -> [(&'static str, String); 3] {
    [
        (
            "elk.padding",
            format!("[top={top},left={side},bottom={side},right={side}]"),
        ),
        ("elk.nodeSize.constraints", "[MINIMUM_SIZE]".to_owned()),
        ("elk.nodeSize.minimum", format!("({min_width}, 0)")),
    ]
}
