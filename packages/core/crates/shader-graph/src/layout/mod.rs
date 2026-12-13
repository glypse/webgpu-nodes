//! Left-to-right layout of a document's nodes, computed by ELK. Each zone
//! and frame is laid out as a block around the nodes it holds.

mod branches;
mod compute;
mod elk;
mod geometry;

pub use branches::{RerouteBranches, reroute_branches};
pub use compute::{LayoutInput, compute_layout};
pub use geometry::{InputRow, NodeGeometry, NodeRows, estimate_node_geometry};

use serde::Deserialize;

use crate::graph::GraphNode;

#[derive(Debug, thiserror::Error)]
pub enum LayoutError {
    #[error("the layout engine failed: {0}")]
    Elk(String),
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
}
