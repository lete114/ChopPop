//! Tree-specific log search.
//!
//! Ordinary blocks use the shared 26-neighbour `find_vein` path. Logs use this module so that
//! diagonal trunks (acacia, cherry, mangrove and friends) are followed with exact block matching
//! and a configurable cap. Neither path has a radius limit.

use std::collections::{HashSet, VecDeque};

/// The smallest log cap the player may choose.
pub(crate) const MIN_TREE_MAX_LOGS: usize = 16;
/// The largest log cap the player may choose.
pub(crate) const MAX_TREE_MAX_LOGS: usize = 2048;
/// The slider step for the log cap.
pub(crate) const TREE_MAX_LOGS_STEP: usize = 16;
/// The log cap used when the setting is missing, the origin included.
pub(crate) const DEFAULT_TREE_MAX_LOGS: usize = 1024;

/// The tree-specific search budget.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TreeLimits {
    pub(crate) max_logs: usize,
}

impl Default for TreeLimits {
    fn default() -> Self {
        Self {
            max_logs: DEFAULT_TREE_MAX_LOGS,
        }
    }
}

/// The result of one tree search. A failure never carries a partial log list.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TreeResult {
    Complete(Vec<[i32; 3]>),
    TooLarge,
    Incomplete,
}

/// The minimal level reads the tree search needs, so the BFS can be tested without a game host.
pub(crate) trait TreeProbe {
    type Block: Copy + Eq;

    fn is_loaded(&mut self, pos: [i32; 3]) -> bool;
    fn block(&mut self, pos: [i32; 3]) -> Option<Self::Block>;
}

/// Finds the connected logs of one tree through 26-neighbour adjacency.
///
/// The caller has already checked that `origin` is a log and passes its exact `BlockKey`. The
/// search only follows that same block. The origin is always the first item of a completed list.
/// A cap or an unloaded frontier position returns a failure so the caller can abort the chain
/// before breaking any extra blocks.
pub(crate) fn find_tree<P: TreeProbe>(
    probe: &mut P,
    origin: [i32; 3],
    origin_block: P::Block,
    limits: TreeLimits,
) -> TreeResult {
    let mut logs = Vec::new();
    let mut seen = HashSet::new();
    let mut queue = VecDeque::new();
    seen.insert(origin);
    queue.push_back(origin);

    while let Some(pos) = queue.pop_front() {
        if logs.len() >= limits.max_logs {
            return TreeResult::TooLarge;
        }
        logs.push(pos);

        for [dx, dy, dz] in crate::NEIGHBOURS_26 {
            let next = [pos[0] + dx, pos[1] + dy, pos[2] + dz];

            if !probe.is_loaded(next) {
                return TreeResult::Incomplete;
            }
            if probe.block(next) != Some(origin_block) {
                continue;
            }
            if seen.insert(next) {
                queue.push_back(next);
            }
        }
    }

    TreeResult::Complete(logs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    struct FakeTree {
        blocks: HashMap<[i32; 3], u8>,
        unloaded: HashSet<[i32; 3]>,
    }

    impl FakeTree {
        fn new() -> Self {
            Self {
                blocks: HashMap::new(),
                unloaded: HashSet::new(),
            }
        }

        fn put(&mut self, pos: [i32; 3], block: u8) {
            self.blocks.insert(pos, block);
        }

        fn unload(&mut self, pos: [i32; 3]) {
            self.unloaded.insert(pos);
        }

        fn line(&mut self, len: i32) {
            for x in 0..len {
                self.put([x, 0, 0], 1);
            }
        }
    }

    impl TreeProbe for FakeTree {
        type Block = u8;

        fn is_loaded(&mut self, pos: [i32; 3]) -> bool {
            !self.unloaded.contains(&pos)
        }

        fn block(&mut self, pos: [i32; 3]) -> Option<u8> {
            if !self.is_loaded(pos) {
                return None;
            }
            self.blocks.get(&pos).copied()
        }
    }

    #[test]
    fn finds_diagonal_logs() {
        let mut tree = FakeTree::new();
        for pos in [[0, 0, 0], [1, 1, 0], [2, 2, 0]] {
            tree.put(pos, 1);
        }

        let result = find_tree(&mut tree, [0, 0, 0], 1, TreeLimits::default());

        assert_eq!(
            result,
            TreeResult::Complete(vec![[0, 0, 0], [1, 1, 0], [2, 2, 0]])
        );
    }

    #[test]
    fn rejects_different_block() {
        let mut tree = FakeTree::new();
        tree.put([0, 0, 0], 1);
        tree.put([1, 0, 0], 1);
        tree.put([2, 0, 0], 2);

        let result = find_tree(&mut tree, [0, 0, 0], 1, TreeLimits::default());

        assert_eq!(result, TreeResult::Complete(vec![[0, 0, 0], [1, 0, 0]]));
    }

    #[test]
    fn exactly_max_logs_completes() {
        let mut tree = FakeTree::new();
        tree.line(4);

        let result = find_tree(&mut tree, [0, 0, 0], 1, TreeLimits { max_logs: 4 });

        let TreeResult::Complete(logs) = result else {
            panic!("expected complete tree, got {result:?}");
        };
        assert_eq!(logs.len(), 4);
    }

    #[test]
    fn too_large_returns_no_partial() {
        let mut tree = FakeTree::new();
        tree.line(5);

        let result = find_tree(&mut tree, [0, 0, 0], 1, TreeLimits { max_logs: 4 });

        assert_eq!(result, TreeResult::TooLarge);
    }

    #[test]
    fn beyond_old_radius_completes() {
        let mut tree = FakeTree::new();
        tree.line(100);

        let result = find_tree(&mut tree, [0, 0, 0], 1, TreeLimits { max_logs: 128 });

        let TreeResult::Complete(logs) = result else {
            panic!("expected complete tree, got {result:?}");
        };
        assert_eq!(logs.len(), 100);
    }

    #[test]
    fn unloaded_frontier_is_incomplete() {
        let mut tree = FakeTree::new();
        tree.put([0, 0, 0], 1);
        tree.unload([1, 0, 0]);

        let result = find_tree(&mut tree, [0, 0, 0], 1, TreeLimits::default());

        assert_eq!(result, TreeResult::Incomplete);
    }

    #[test]
    fn origin_is_first_and_unique() {
        let mut tree = FakeTree::new();
        for pos in [[0, 0, 0], [1, 0, 0], [0, 0, 1], [1, 0, 1]] {
            tree.put(pos, 1);
        }

        let result = find_tree(&mut tree, [0, 0, 0], 1, TreeLimits::default());

        let TreeResult::Complete(logs) = result else {
            panic!("expected complete tree, got {result:?}");
        };
        assert_eq!(logs.first(), Some(&[0, 0, 0]));
        assert_eq!(logs.len(), 4);
        assert_eq!(logs.iter().copied().collect::<HashSet<_>>().len(), 4);
    }
}
