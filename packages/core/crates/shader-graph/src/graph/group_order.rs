//! The order a group's nodes were made in, read off its document. Writers of a group
//! as source (the TypeScript facade's calls, group text) both follow it: a node's id
//! comes from the order the builder made it, so the source must make the nodes in
//! this order, and a link's id from the order its links were made.
//!
//! A node is created when its statement runs, and a literal for a variadic input
//! creates its Declare right after the node that takes it. Group Input and Group
//! Output nodes are made where they're first used, and the branch reroutes the
//! builder adds to a fan-out are left out, since building the source adds them again.

use std::collections::{BTreeSet, HashMap};

use crate::enums::{MATCH, WIDTH_SWITCH};
use crate::graph::group_source::component_scalar;
use crate::graph::{
    GROUP_INPUT, GROUP_OUTPUT, GraphDocument, GraphEdge, GraphNode, LAYOUT_FRAME, NODE_GROUP,
    REROUTE,
};
use crate::nodes::{CUSTOM_WGSL, INDEX_SWITCH, RENDER_TEXTURE, registered};
use crate::types::{InputValue, WgslType};
use crate::zones::{ZoneKind, is_zone_input, is_zone_output, zone_kind_of};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A Group Input, or a branch reroute the builder adds again.
    Skip,
    /// A Group Output node: its outputs are given where it sits.
    Outputs,
    Frame,
    Zone(ZoneKind),
    Wireless,
    Declare,
    Call,
    Match,
    WidthSwitch,
    IndexSwitch,
    RenderTexture,
    Custom,
    Generic,
}

/// A group's nodes and links, indexed for the order they're written in.
pub(crate) struct Order<'a> {
    pub doc: &'a GraphDocument,
    pub nodes: &'a [GraphNode],
    pub index: HashMap<&'a str, usize>,
    /// The edges into each node, in the order the document has them.
    pub incoming: Vec<Vec<&'a GraphEdge>>,
    /// The edges each node is the source of.
    pub outgoing: Vec<Vec<&'a GraphEdge>>,
    /// The handles of each node that an edge leaves.
    pub used: Vec<BTreeSet<&'a str>>,
    /// The frame node each node is in, by index.
    pub frame_of: Vec<Option<usize>>,
    /// Whether each Declare is the literal a variadic input makes.
    pub auto: Vec<bool>,
    /// The outputs still to write, as `(position, index into doc.outputs)`: each
    /// goes after the later of its Group Output node and its source.
    pub pending: Vec<(usize, usize)>,
}

impl<'a> Order<'a> {
    pub fn new(doc: &'a GraphDocument) -> Result<Self, String> {
        Self::with_nodes(doc, doc.nodes())
    }

    /// The order of `doc`'s links over `nodes`, its nodes in the order to write them in.
    pub fn with_nodes(doc: &'a GraphDocument, nodes: &'a [GraphNode]) -> Result<Self, String> {
        let index: HashMap<&str, usize> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id.as_str(), i))
            .collect();
        let mut incoming: Vec<Vec<&GraphEdge>> = vec![Vec::new(); nodes.len()];
        let mut outgoing: Vec<Vec<&GraphEdge>> = vec![Vec::new(); nodes.len()];
        let mut used: Vec<BTreeSet<&str>> = vec![BTreeSet::new(); nodes.len()];
        for edge in doc.edges() {
            let (Some(&source), Some(&target)) = (
                index.get(edge.source.as_str()),
                index.get(edge.target.as_str()),
            ) else {
                return Err(format!(
                    "the link {} joins a node that isn't in the group",
                    edge.id
                ));
            };
            incoming[target].push(edge);
            outgoing[source].push(edge);
            used[source].insert(edge.source_handle.as_str());
        }
        let mut frame_of = Vec::with_capacity(nodes.len());
        for node in nodes {
            let frame = match &node.frame {
                Some(id) => Some(*index.get(id.as_str()).ok_or_else(|| {
                    format!("node {} is in a frame that isn't in the group", node.id)
                })?),
                None => None,
            };
            frame_of.push(frame);
        }
        let mut order = Order {
            doc,
            nodes,
            index,
            incoming,
            outgoing,
            used,
            frame_of,
            auto: vec![false; nodes.len()],
            pending: Vec::new(),
        };
        for i in 0..nodes.len() {
            order.auto[i] = order.is_auto_literal(i);
        }
        for (oi, output) in doc.outputs.iter().enumerate() {
            let home = (0..nodes.len()).find(|&j| {
                nodes[j].is(GROUP_OUTPUT)
                    && (order.incoming[j]
                        .iter()
                        .any(|e| e.target_handle == output.id)
                        || nodes[j].data.values.contains_key(&output.id))
            });
            // An unlinked output is written after the nodes, with nothing to read.
            let Some(home) = home else {
                order.pending.push((nodes.len().saturating_sub(1), oi));
                continue;
            };
            let edge = order.incoming[home]
                .iter()
                .find(|e| e.target_handle == output.id)
                .copied();
            let position = match edge {
                Some(edge) => home.max(order.source_index(edge)),
                None => home,
            };
            order.pending.push((position, oi));
        }
        // Outputs are called in the order the list holds them, so none is written before the one before it.
        let mut latest = 0;
        for (position, _) in &mut order.pending {
            latest = latest.max(*position);
            *position = latest;
        }
        Ok(order)
    }

    pub(crate) fn kind(&self, i: usize) -> Result<Kind, String> {
        let node = &self.nodes[i];
        let ty = node.node_type.as_str();
        Ok(match ty {
            GROUP_INPUT => Kind::Skip,
            GROUP_OUTPUT => Kind::Outputs,
            LAYOUT_FRAME => Kind::Frame,
            REROUTE => {
                if node.data.label.is_some() {
                    Kind::Wireless
                } else {
                    Kind::Skip
                }
            }
            "declare" => Kind::Declare,
            NODE_GROUP => Kind::Call,
            MATCH => Kind::Match,
            WIDTH_SWITCH => Kind::WidthSwitch,
            INDEX_SWITCH => Kind::IndexSwitch,
            RENDER_TEXTURE => Kind::RenderTexture,
            CUSTOM_WGSL => Kind::Custom,
            _ if is_zone_output(ty) => match zone_kind_of(ty) {
                Some(kind) => Kind::Zone(kind),
                None => return Err(format!("zone node {ty} has no kind")),
            },
            _ if is_zone_input(ty) => {
                return Err(format!("zone input {} has no output", node.id));
            }
            _ if registered(ty).is_some() => Kind::Generic,
            _ => return Err(format!("a {ty} node can't be written yet")),
        })
    }

    /// The nodes a node's links reach, passing through unlabelled reroutes.
    pub(crate) fn consumers(&self, node: usize) -> Vec<usize> {
        let mut found = Vec::new();
        for edge in &self.outgoing[node] {
            let target = self.index[edge.target.as_str()];
            let t = &self.nodes[target];
            if t.is(REROUTE) && t.data.label.is_none() {
                found.extend(self.consumers(target));
            } else {
                found.push(target);
            }
        }
        found
    }

    /// The end of the frame `f`'s nodes, which run to the first node outside it.
    pub(crate) fn frame_end(&self, f: usize, limit: usize) -> usize {
        // A group boundary belongs to the top-level frame, so it doesn't end a
        // nested frame: the nodes after it may still be in this one.
        let mut j = f + 1;
        while j < limit && (self.inside(j, f) || self.is_boundary_of(j, f)) {
            j += 1;
        }
        j
    }

    /// Whether node `j` is a group boundary made in the top-level frame that frame `f` is in.
    pub(crate) fn is_boundary_of(&self, j: usize, f: usize) -> bool {
        let boundary = self.nodes[j].is(GROUP_INPUT) || self.nodes[j].is(GROUP_OUTPUT);
        boundary && self.frame_of[j].is_some_and(|t| t == f || self.inside(f, t))
    }

    pub(crate) fn inside(&self, node: usize, frame: usize) -> bool {
        let mut current = self.frame_of[node];
        while let Some(f) = current {
            if f == frame {
                return true;
            }
            current = self.frame_of[f];
        }
        false
    }

    /// The Group Output node an output's link or value is in.
    pub(crate) fn home_of(&self, oi: usize) -> Result<usize, String> {
        let output = &self.doc.outputs[oi];
        (0..self.nodes.len())
            .find(|&j| {
                self.nodes[j].is(GROUP_OUTPUT)
                    && (self.incoming[j]
                        .iter()
                        .any(|e| e.target_handle == output.id)
                        || self.nodes[j].data.values.contains_key(&output.id))
            })
            .ok_or_else(|| format!("output \"{}\" has no source", output.id))
    }

    pub(crate) fn primary_output(&self, i: usize) -> Option<&'a str> {
        let node = &self.nodes[i];
        let ty = node.node_type.as_str();
        if let Some(descriptor) = registered(ty) {
            return descriptor.outputs.first().map(|o| o.id.as_str()).map(|id| {
                // The descriptor's id outlives this borrow: the node type's own table.
                Box::leak(id.to_owned().into_boxed_str()) as &str
            });
        }
        match ty {
            REROUTE => Some("out"),
            "declare" | NODE_GROUP | MATCH | WIDTH_SWITCH | INDEX_SWITCH | RENDER_TEXTURE => {
                Some("out")
            }
            _ => None,
        }
    }

    /// Whether the Declare at `i` is the literal a variadic input of a node
    /// creates: its only link goes to a variadic input of a node made before it.
    pub(crate) fn is_auto_literal(&self, i: usize) -> bool {
        let node = &self.nodes[i];
        if node.node_type != "declare"
            || node.data.label.is_some()
            || node.data.name.is_some()
            || !node.data.settings.is_empty()
        {
            return false;
        }
        if node.data.types.len() != 1 || !node.data.types.contains_key("declare") {
            return false;
        }
        if node.data.types.get("declare") != Some(&WgslType::F32) {
            return false;
        }
        let mut consumers = self.doc.edges().iter().filter(|e| e.source == node.id);
        let (Some(edge), None) = (consumers.next(), consumers.next()) else {
            return false;
        };
        // The builder's order is the document's own array, which a printed document's
        // arranged `nodes` don't keep.
        let built = |id: &str| self.doc.nodes().iter().position(|n| n.id == id);
        let (Some(made), Some(consumer)) = (built(&node.id), built(&edge.target)) else {
            return false;
        };
        if consumer >= made {
            return false;
        }
        let Some(&consumer) = self.index.get(edge.target.as_str()) else {
            return false;
        };
        registered(&self.nodes[consumer].node_type).is_some_and(|d| {
            d.inputs
                .iter()
                .any(|input| input.id == edge.target_handle && input.variadic)
        })
    }

    /// The index of the node a link really comes from.
    pub(crate) fn source_index(&self, edge: &'a GraphEdge) -> usize {
        self.index[self.origin(edge).source.as_str()]
    }

    /// The edge a link really comes from: an unlabelled reroute passes its own source on.
    pub(crate) fn origin(&self, edge: &'a GraphEdge) -> &'a GraphEdge {
        let source = self.index[edge.source.as_str()];
        if self.nodes[source].is(REROUTE)
            && self.nodes[source].data.label.is_none()
            && let Some(upstream) = self.incoming[source].first().copied()
        {
            return self.origin(upstream);
        }
        edge
    }

    /// The value a variadic input's literal Declare holds: its scalar, or its vector's components.
    pub(crate) fn declared_value(&self, declare: usize) -> Result<InputValue, String> {
        let values = &self.nodes[declare].data.values;
        let mut components = Vec::new();
        for c in ["x", "y", "z", "w"] {
            match values.get(c).and_then(component_scalar) {
                Some(s) => components.push(s),
                None => break,
            }
        }
        if components.len() == 4 && components.windows(2).all(|w| w[0] == w[1]) {
            return Ok(InputValue::Scalar(components[0]));
        }
        let mut vector = crate::types::VectorValue::default();
        for (k, s) in components.iter().enumerate() {
            vector.set(k, *s);
        }
        Ok(InputValue::Vector(vector))
    }
}
