//! Walks what a node depends on without recursing, so long chains can't
//! overflow the stack.

use rustc_hash::FxHashSet;
use std::hash::Hash;

/// Calls `visit` on each node `root` depends on, transitively, each after the
/// nodes it depends on, so a memoised computation started on `root` then finds
/// them known and stays shallow however long the chain behind it. `done` holds
/// for nodes not to be visited, and `root` itself isn't visited. `dependencies`
/// pushes what a node depends on onto the vector it is given.
pub fn visit_upstream<T: Clone + Eq + Hash>(
    root: T,
    mut dependencies: impl FnMut(&T, &mut Vec<T>),
    mut done: impl FnMut(&T) -> bool,
    mut visit: impl FnMut(&T),
) {
    // Each stack entry's dependencies are a range of `pending`: the ranges nest, so the top
    // one ends where `pending` does, and popping the entry cuts `pending` back to its start.
    struct Entry<T> {
        node: T,
        next: usize,
        end: usize,
        start: usize,
    }
    let mut seen = FxHashSet::from_iter([root.clone()]);
    let mut pending: Vec<T> = Vec::new();
    dependencies(&root, &mut pending);
    let mut stack = vec![Entry {
        node: root,
        next: 0,
        end: pending.len(),
        start: 0,
    }];
    while let Some(top) = stack.last_mut() {
        if top.next < top.end {
            let dependency = pending[top.next].clone();
            top.next += 1;
            if seen.contains(&dependency) || done(&dependency) {
                continue;
            }
            seen.insert(dependency.clone());
            let start = pending.len();
            dependencies(&dependency, &mut pending);
            stack.push(Entry {
                node: dependency,
                next: start,
                end: pending.len(),
                start,
            });
        } else if let Some(entry) = stack.pop() {
            pending.truncate(entry.start);
            if !stack.is_empty() {
                visit(&entry.node);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::visit_upstream;

    #[test]
    fn dependencies_are_visited_before_their_dependents_once() {
        // 3 needs 1 and 2; 2 needs 1; root 0 needs 3.
        let deps = |n: &u32, into: &mut Vec<u32>| match n {
            0 => into.push(3),
            3 => into.extend([1, 2]),
            2 => into.push(1),
            _ => {}
        };
        let mut order = Vec::new();
        visit_upstream(0u32, deps, |_| false, |n| order.push(*n));
        assert_eq!(order, vec![1, 2, 3]);
    }
}
