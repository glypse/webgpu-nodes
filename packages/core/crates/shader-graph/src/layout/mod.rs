//! Left-to-right layout of a document's nodes, computed by ELK. Each zone
//! and frame is laid out as a block around the nodes it holds.

mod binary;
mod branches;
mod compute;
mod elk;
mod geometry;

pub use branches::{RerouteBranches, reroute_branches};
pub use compute::{ElkGraph, LayoutInput, compute_layout, finish_layout};
pub(crate) use elk::layout_positions;
pub use geometry::{
    DEFAULT_WIDTH, InputRow, NodeGeometry, NodeRows, ROW, SOCKET_BUTTON, editor_height,
    estimate_node_geometry,
};

use std::cell::RefCell;

use serde::{Deserialize, Serialize};

use crate::graph::GraphNode;

#[derive(Debug, thiserror::Error)]
pub enum LayoutError {
    #[error("the layout engine failed: {0}")]
    Elk(String),
    #[error(
        "this build has no layout engine: ask for the graphs to lay out (`layoutGraphs`), lay them out, and give the answer with the command"
    )]
    NoEngine,
    #[error("no placement was given for the document \"{0}\"")]
    Missing(String),
    #[error("the placement of the document \"{0}\" doesn't fit it: {1}")]
    Misfit(String, String),
}

/// What a document's layout asks of the layout engine, for a build that has none: the ELK graph
/// in the engine's binary form (as base64 text), the nodes it holds (their ids, in the order the
/// answer numbers them) with their sizes (`width, height` for each), and the ids the layout made
/// for the reroutes that split branching outputs, in the order it made them.
#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LayoutGraph {
    pub definition_ref: String,
    pub graph: String,
    pub nodes: Vec<String>,
    pub sizes: Vec<f64>,
    pub ids: Vec<String>,
}

/// The engine's answer to a `LayoutGraph`: the question without its graph, and the top-left
/// corner of each node (`x, y` for each, in the order of `nodes`; `null` where ELK placed none).
/// The command that applies it makes the same reroutes, from `ids`.
#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LayoutPlacement {
    pub definition_ref: String,
    pub nodes: Vec<String>,
    pub sizes: Vec<f64>,
    pub ids: Vec<String>,
    pub positions: Vec<Option<f64>>,
}

/// What lays the ELK graphs out.
#[derive(Clone, Copy, Default)]
pub enum LayoutEngine<'a> {
    /// ELK, built in (the `layout` feature).
    #[default]
    Builtin,
    /// None: the graphs the layout would send are collected, and nothing is laid out. The model
    /// it runs on is changed, so it is a copy.
    Ask(&'a RefCell<Vec<LayoutGraph>>),
    /// The placements made elsewhere, one for each document that has nodes to lay out.
    Answers(&'a [LayoutPlacement]),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutSpacing {
    /// Horizontal gap between consecutive columns of nodes.
    pub between_layers: f64,
    /// Vertical gap between nodes of a column.
    pub between_nodes: f64,
    /// Room kept around the nodes of a repeat zone, for its bubble.
    pub zone_padding: f64,
}

impl Default for LayoutSpacing {
    fn default() -> Self {
        Self {
            between_layers: 80.0,
            between_nodes: 32.0,
            zone_padding: 40.0,
        }
    }
}

/// A node's size as drawn. Handles keep their estimated offsets: the front
/// end measures sizes, not handle positions.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NodeSize {
    pub width: f64,
    pub height: f64,
}

/// Gives a node's drawn size (`None` to fall back on an estimate), called
/// with the key of the document the node is in.
pub type Measure<'a> = &'a dyn Fn(&str, &GraphNode) -> Option<NodeSize>;

#[derive(Default)]
pub struct LayoutOptions<'a> {
    pub measure: Option<Measure<'a>>,
    pub spacing: LayoutSpacing,
    pub engine: LayoutEngine<'a>,
}

/// Where a layout's new ids come from: the ids of an answer to replay, else the model's source.
/// Every id handed out is kept, to go with the graph it was made for.
pub(crate) struct Mint<'a> {
    replay: Option<RefCell<std::slice::Iter<'a, String>>>,
    made: RefCell<Vec<String>>,
}

impl<'a> Mint<'a> {
    pub(crate) fn new(replay: Option<&'a [String]>) -> Self {
        Self {
            replay: replay.map(|ids| RefCell::new(ids.iter())),
            made: RefCell::new(Vec::new()),
        }
    }

    pub(crate) fn next(&self, source: &crate::graph::IdSource) -> String {
        let replayed = self
            .replay
            .as_ref()
            .and_then(|ids| ids.borrow_mut().next().cloned());
        let id = replayed.unwrap_or_else(|| source.next_id());
        self.made.borrow_mut().push(id.clone());
        id
    }

    pub(crate) fn made(&self) -> Vec<String> {
        self.made.borrow().clone()
    }
}
