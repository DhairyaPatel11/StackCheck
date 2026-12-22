//! Strongly connected components, shared by both call graphs.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

/// Maps every node to a representative of its cycle. Nodes that are not in a
/// cycle represent themselves. Kosaraju's algorithm, iterative so that a deep
/// call chain in an untrusted file cannot overflow our own stack.
pub fn components<K, I>(nodes: &[K], targets: impl Fn(K) -> I) -> HashMap<K, K>
where
    K: Copy + Eq + Hash,
    I: IntoIterator<Item = K>,
{
    let mut order = Vec::new();
    let mut seen = HashSet::new();
    let mut callers: HashMap<K, Vec<K>> = HashMap::new();
    for start in nodes.iter().copied() {
        if !seen.insert(start) {
            continue;
        }
        let mut stack = vec![(start, targets(start).into_iter())];
        while let Some((node, rest)) = stack.last_mut() {
            let node = *node;
            match rest.next() {
                Some(to) => {
                    callers.entry(to).or_default().push(node);
                    if seen.insert(to) {
                        stack.push((to, targets(to).into_iter()));
                    }
                }
                None => {
                    order.push(node);
                    stack.pop();
                }
            }
        }
    }
    let mut group = HashMap::new();
    for root in order.into_iter().rev() {
        let mut queue = vec![root];
        while let Some(node) = queue.pop() {
            if group.contains_key(&node) {
                continue;
            }
            group.insert(node, root);
            queue.extend(callers.get(&node).into_iter().flatten());
        }
    }
    group
}
