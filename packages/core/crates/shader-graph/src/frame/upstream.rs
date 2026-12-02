//! Walks what a node depends on without recursing: the explicit-stack form of
//! TS's `visitUpstream`.

use rustc_hash::{FxHashSet};
use std::hash::Hash;

/// Calls `visit` on each node `root` depends on, transitively, each after the
/// nodes it depends on, so a memoised computation started on `root` then finds
/// them known and stays shallow however long the chain behind it. `done` holds
/// for nodes not to be visited, and `root` itself isn't visited.
pub fn visit_upstream<T: Clone + Eq + Hash>(
    root: T,
    mut dependencies: impl FnMut(&T) -> Vec<T>,
    mut done: impl FnMut(&T) -> bool,
    mut visit: impl FnMut(&T),
) {
    let mut seen = FxHashSet::from_iter([root.clone()]);
    let mut stack: Vec<(T, std::vec::IntoIter<T>)> =
        vec![(root.clone(), dependencies(&root).into_iter())];
    while let Some((_, next)) = stack.last_mut() {
        if let Some(dependency) = next.next() {
            if seen.contains(&dependency) || done(&dependency) {
                continue;
            }
            seen.insert(dependency.clone());
            let below = dependencies(&dependency).into_iter();
            stack.push((dependency, below));
        } else if let Some((node, _)) = stack.pop()
            && !stack.is_empty()
        {
            visit(&node);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::visit_upstream;

    #[test]
    fn dependencies_are_visited_before_their_dependents_once() {
        // 3 needs 1 and 2; 2 needs 1; root 0 needs 3.
        let deps = |n: &u32| match n {
            0 => vec![3],
            3 => vec![1, 2],
            2 => vec![1],
            _ => vec![],
        };
        let mut order = Vec::new();
        visit_upstream(0u32, deps, |_| false, |n| order.push(*n));
        assert_eq!(order, vec![1, 2, 3]);
    }
}
