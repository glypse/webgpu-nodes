//! Topological order by Kahn's algorithm. The queue is explicit, so a chain of
//! thousands of links can't overflow WASM's small stack.

use std::collections::VecDeque;
use std::hash::Hash;

use rustc_hash::FxHashMap;

/// The ids that can be ordered, sources before targets, ties in `ids` order.
/// Ids on a cycle are left out, so the result is shorter than `ids` exactly
/// when there is one. Edges naming an id outside `ids` are ignored.
pub fn topological_order<T: Copy + Eq + Hash>(ids: &[T], edges: &[(T, T)]) -> Vec<T> {
    let index: FxHashMap<T, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let mut adjacency: Vec<Vec<usize>> = vec![Vec::new(); ids.len()];
    let mut in_degree = vec![0usize; ids.len()];
    for (s, t) in edges {
        let (Some(&s), Some(&t)) = (index.get(s), index.get(t)) else {
            continue;
        };
        adjacency[s].push(t);
        in_degree[t] += 1;
    }
    let mut queue: VecDeque<usize> = (0..ids.len()).filter(|&i| in_degree[i] == 0).collect();
    let mut order = Vec::with_capacity(ids.len());
    while let Some(i) = queue.pop_front() {
        order.push(ids[i]);
        for &next in &adjacency[i] {
            in_degree[next] -= 1;
            if in_degree[next] == 0 {
                queue.push_back(next);
            }
        }
    }
    order
}
