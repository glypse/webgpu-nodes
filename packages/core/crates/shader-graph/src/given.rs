//! Whether an input is given a value. Fallback, Sample Texture's `uv` and a compute zone's
//! texel position decide what they do by this, and every analysis, the shader and the CPU
//! evaluators ask it of the same rule.
//!
//! An input is given a value when a link feeds it (through reroutes), and only then: an input
//! that falls back never holds a value of its own. A link from a group input is given where
//! the group node's own input is: its link, or its caller's in turn. An input of a group node
//! that doesn't fall back has its default or the value stored on the node, so it is given.

use std::borrow::Cow;

use crate::graph::{GROUP_INPUT, GraphEdge, GraphNode, REROUTE};

/// A document as computed for one group node, which `is_given` follows out of.
pub trait Place: Sized + Clone {
    fn node(&self, id: &str) -> Option<&GraphNode>;
    /// The link into a node's input here.
    fn link_into<'a>(&'a self, node: &'a str, input: &str) -> Option<&'a GraphEdge>;
    /// Whether a node's input is one that falls back where it is given nothing: any other
    /// input of a group node has its default or the value stored on the node.
    fn falls_back(&self, node: &str, input: &str) -> bool;
    /// The inputs of a node a link feeds here.
    fn linked_inputs(&self, node: &str) -> Vec<String>;
    /// The place this one is computed in, and the id of the group node it is computed for.
    fn outward(&self) -> Option<(Self, String)>;
}

/// Whether `input` of the node `node` of `place` is given a value.
pub fn is_given<P: Place>(place: P, node: &str, input: &str) -> bool {
    // Owned only once a group's own input is followed outward.
    let mut place = place;
    let mut node = Cow::Borrowed(node);
    let mut input = Cow::Borrowed(input);
    loop {
        let Some(mut edge) = place.link_into(&node, &input) else {
            return false;
        };
        while place.node(&edge.source).is_some_and(|n| n.is(REROUTE)) {
            match place.link_into(&edge.source, "in") {
                Some(before) => edge = before,
                None => return false,
            }
        }
        if !place.node(&edge.source).is_some_and(|n| n.is(GROUP_INPUT)) {
            return true;
        }
        let handle = edge.source_handle.clone();
        let Some((outer, group)) = place.outward() else {
            return false;
        };
        if !outer.falls_back(&group, &handle) {
            return true;
        }
        (place, node, input) = (outer, Cow::Owned(group), Cow::Owned(handle));
    }
}

/// The inputs of `node` that a step records as present: those a link feeds that are given a
/// value.
pub fn given_inputs<P: Place>(place: &P, node: &GraphNode) -> Vec<String> {
    let mut linked = place.linked_inputs(&node.id);
    linked.retain(|input| is_given(place.clone(), &node.id, input));
    linked
}
