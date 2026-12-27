//! The one place the core calls ELK, which is the `graph-layout` crate (the `layout` feature).
//! Its input is the graph in the engine's binary form, so the rest of the layout is independent
//! of the engine.

use super::LayoutError;
use super::compute::ElkGraph;
use crate::graph::Point;

/// Lays `graph` out and reads the corner of each of its nodes, in the order of `graph.nodes`.
#[cfg(feature = "layout")]
pub fn layout_positions(graph: &ElkGraph) -> Result<Vec<Option<Point>>, LayoutError> {
    let at = graph_layout::layout_positions(&graph.graph).map_err(LayoutError::Elk)?;
    Ok(at
        .as_chunks::<2>()
        .0
        .iter()
        .map(|xy| (!xy[0].is_nan()).then(|| Point::new(xy[0], xy[1])))
        .collect())
}

#[cfg(not(feature = "layout"))]
pub fn layout_positions(_: &ElkGraph) -> Result<Vec<Option<Point>>, LayoutError> {
    Err(LayoutError::NoEngine)
}
