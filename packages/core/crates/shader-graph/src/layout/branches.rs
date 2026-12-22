//! Splitting branching outputs at reroutes, so each branch leaves from a point of its own.

use crate::graph::{GraphEdge, GraphNode, Point, REROUTE};
use crate::nodes::WORKGROUP_SHARE;
use rustc_hash::{FxHashMap, FxHashSet};

/// Where a reroute goes, right of the output it splits.
const REROUTE_OFFSET: f64 = 240.0;

#[derive(Default)]
pub struct RerouteBranches {
    pub reroutes: Vec<GraphNode>,
    /// The links from each output to its reroute.
    pub links: Vec<GraphEdge>,
    /// The links moved to leave from a reroute (same ids, new source).
    pub moved: Vec<GraphEdge>,
}

/// One reroute after each output linked to several inputs, its links then
/// leaving from the reroute. Only outputs and inputs of nodes `among` takes
/// count; reroutes, which already are such points, and links in `skipped`
/// (broken ones) are left alone. `new_id` gives a fresh id for each node and
/// link added.
pub fn reroute_branches(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    among: impl Fn(&str) -> bool,
    mut new_id: impl FnMut() -> String,
    skipped: &FxHashSet<String>,
) -> RerouteBranches {
    let by_id: FxHashMap<&str, &GraphNode> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    // Outputs in the order of their first link, so the reroutes come out in document order.
    let mut groups: Vec<Vec<&GraphEdge>> = Vec::new();
    let mut slot_of: FxHashMap<(&str, &str), usize> = FxHashMap::default();
    for edge in edges {
        // Workgroup memory is read where it is, so no reroute carries it.
        if by_id
            .get(edge.source.as_str())
            .is_some_and(|s| s.is(REROUTE) || s.is(WORKGROUP_SHARE))
            || skipped.contains(&edge.id)
            || !among(&edge.source)
            || !among(&edge.target)
        {
            continue;
        }
        let slot = *slot_of
            .entry((edge.source.as_str(), edge.source_handle.as_str()))
            .or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
        groups[slot].push(edge);
    }

    let mut out = RerouteBranches::default();
    for group in groups {
        let Some(&first) = group.first() else {
            continue;
        };
        if group.len() < 2 {
            continue;
        }
        let Some(source) = by_id.get(first.source.as_str()) else {
            continue;
        };
        let id = new_id();
        let mut reroute = GraphNode::new(
            id.clone(),
            REROUTE,
            Point::new(source.position.x + REROUTE_OFFSET, source.position.y),
        );
        reroute.frame = source.frame.clone();
        out.reroutes.push(reroute);
        out.links.push(GraphEdge {
            id: new_id(),
            source: first.source.clone(),
            source_handle: first.source_handle.clone(),
            target: id.clone(),
            target_handle: "in".to_owned(),
        });
        for edge in group {
            out.moved.push(GraphEdge {
                source: id.clone(),
                source_handle: "out".to_owned(),
                ..(*edge).clone()
            });
        }
    }
    out
}
