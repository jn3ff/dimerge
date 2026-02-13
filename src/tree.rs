use std::collections::HashMap;
use tracing::{debug, info, trace, warn};
use uuid::Uuid;

use crate::types::{AnalyzedRecord, ExtractedRecord, MergeMode, MergeTree, TreeNode};

impl MergeTree {
    /// Create a new tree from analyzed records, filtering to only meaningful ones.
    /// Records must already be sorted by timestamp.
    pub fn from_analyzed(records: &[AnalyzedRecord]) -> Self {
        let mut nodes = HashMap::new();
        let mut leaf_order = Vec::new();
        let mut skipped = 0usize;

        for record in records {
            if !record.determined_meaningful {
                skipped += 1;
                debug!(tweet_id = %record.id, "skipping non-meaningful record");
                continue;
            }
            let id = Uuid::new_v4().to_string();
            let node = TreeNode::Leaf {
                id: id.clone(),
                analysis_id: record.id.clone(),
                synthesis: record.pov_synthesis.clone(),
            };
            nodes.insert(id.clone(), node);
            leaf_order.push(id);
        }

        let current_level = leaf_order.clone();

        info!(
            total_records = records.len(),
            meaningful = leaf_order.len(),
            skipped = skipped,
            "created merge tree from analyzed records"
        );

        MergeTree {
            nodes,
            root: None,
            leaf_order,
            current_level,
        }
    }

    /// Create a new tree from extracted records, using pov_synthesis_cleaned.
    /// All extracted records are meaningful (filtered during extract stage).
    pub fn from_extracted(records: &[ExtractedRecord]) -> Self {
        let mut nodes = HashMap::new();
        let mut leaf_order = Vec::new();

        for record in records {
            let id = Uuid::new_v4().to_string();
            let node = TreeNode::Leaf {
                id: id.clone(),
                analysis_id: record.id.clone(),
                synthesis: record.pov_synthesis_cleaned.clone(),
            };
            nodes.insert(id.clone(), node);
            leaf_order.push(id);
        }

        let current_level = leaf_order.clone();

        info!(
            total_records = records.len(),
            meaningful = leaf_order.len(),
            "created merge tree from extracted records"
        );

        MergeTree {
            nodes,
            root: None,
            leaf_order,
            current_level,
        }
    }

    /// Take pairs for the current round according to the merge mode.
    /// Returns (pairs, optional bye node that carries over).
    pub fn take_round_pairs(
        &self,
        mode: MergeMode,
    ) -> (Vec<(String, String)>, Option<String>) {
        let level = &self.current_level;
        let len = level.len();

        if len <= 1 {
            return (vec![], level.first().cloned());
        }

        let (pairs, bye) = match mode {
            MergeMode::Proximal => pair_proximal(level),
            MergeMode::Halfway => pair_halfway(level),
            MergeMode::OutToIn => pair_out_to_in(level),
        };

        debug!(
            mode = %mode,
            level_size = len,
            pair_count = pairs.len(),
            has_bye = bye.is_some(),
            "prepared round pairs"
        );

        (pairs, bye)
    }

    /// Record a completed merge operation. Returns the new node's ID.
    pub fn record_merge(&mut self, left_id: &str, right_id: &str, synthesis: String) -> String {
        let id = Uuid::new_v4().to_string();
        trace!(
            merge_node_id = %id,
            left_id = %left_id,
            right_id = %right_id,
            synthesis_len = synthesis.len(),
            "recording merge node"
        );
        let node = TreeNode::Merge {
            id: id.clone(),
            left: left_id.to_string(),
            right: right_id.to_string(),
            synthesis,
        };
        self.nodes.insert(id.clone(), node);
        id
    }

    /// Finish a round: replace current_level with the new merge node IDs + bye.
    pub fn finish_round(&mut self, merge_ids: Vec<String>, bye: Option<String>) {
        let mut next_level = merge_ids;
        if let Some(ref b) = bye {
            trace!(bye_node = %b, "carrying bye node to next round");
            next_level.push(b.clone());
        }

        debug!(
            previous_level_size = self.current_level.len(),
            next_level_size = next_level.len(),
            total_nodes = self.nodes.len(),
            "round finished"
        );

        self.current_level = next_level;

        if self.current_level.len() == 1 {
            self.root = Some(self.current_level[0].clone());
            info!(root_id = %self.current_level[0], "merge tree root established");
        }
    }

    /// Check if the merge tree is complete (single root).
    pub fn is_complete(&self) -> bool {
        self.current_level.len() <= 1 && self.root.is_some()
    }

    /// Get the root node's synthesis text.
    pub fn root_synthesis(&self) -> Option<&str> {
        self.root
            .as_ref()
            .and_then(|id| self.nodes.get(id))
            .map(|node| node.synthesis())
    }

    /// Rebuild the tree state on resume: figure out current_level from existing nodes.
    /// Preserves chronological ordering by sorting frontier nodes according to
    /// their earliest leaf descendant's position in leaf_order.
    pub fn rebuild_current_level(&mut self) {
        if self.is_complete() {
            debug!("tree already complete, skipping rebuild");
            return;
        }

        // Build leaf_order position index for fast lookup
        let leaf_pos: HashMap<&str, usize> = self
            .leaf_order
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();

        // Find all node IDs that are referenced as children of merge nodes
        let mut referenced: std::collections::HashSet<String> = std::collections::HashSet::new();
        for node in self.nodes.values() {
            if let TreeNode::Merge { left, right, .. } = node {
                referenced.insert(left.clone());
                referenced.insert(right.clone());
            }
        }

        // Nodes not referenced as children are the current frontier
        let mut frontier: Vec<String> = self
            .nodes
            .keys()
            .filter(|id| !referenced.contains(*id))
            .cloned()
            .collect();

        // Sort frontier by earliest leaf descendant position (chronological order)
        frontier.sort_by_key(|id| self.min_leaf_position(id, &leaf_pos).unwrap_or(usize::MAX));

        if frontier.len() == 1 {
            self.root = Some(frontier[0].clone());
        }

        let merge_count = self
            .nodes
            .values()
            .filter(|n| matches!(n, TreeNode::Merge { .. }))
            .count();
        let leaf_count = self
            .nodes
            .values()
            .filter(|n| matches!(n, TreeNode::Leaf { .. }))
            .count();

        if frontier.len() != self.current_level.len() {
            warn!(
                previous_level_size = self.current_level.len(),
                rebuilt_frontier_size = frontier.len(),
                total_nodes = self.nodes.len(),
                merge_nodes = merge_count,
                leaf_nodes = leaf_count,
                "current level rebuilt from node graph (state diverged from saved level)"
            );
        } else {
            info!(
                frontier_size = frontier.len(),
                total_nodes = self.nodes.len(),
                merge_nodes = merge_count,
                leaf_nodes = leaf_count,
                "current level rebuilt from node graph"
            );
        }

        self.current_level = frontier;
    }

    /// Find the minimum leaf_order position reachable from a node.
    /// Used to maintain chronological ordering through merge nodes.
    fn min_leaf_position(&self, node_id: &str, leaf_pos: &HashMap<&str, usize>) -> Option<usize> {
        match self.nodes.get(node_id)? {
            TreeNode::Leaf { id, .. } => leaf_pos.get(id.as_str()).copied(),
            TreeNode::Merge { left, right, .. } => {
                let l = self.min_leaf_position(left, leaf_pos);
                let r = self.min_leaf_position(right, leaf_pos);
                match (l, r) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                }
            }
        }
    }
}

/// Proximal: pair adjacent items. (0,1), (2,3), (4,5), ...
/// Last item is bye if odd count.
fn pair_proximal(level: &[String]) -> (Vec<(String, String)>, Option<String>) {
    let mut pairs = Vec::new();
    let mut i = 0;
    while i + 1 < level.len() {
        pairs.push((level[i].clone(), level[i + 1].clone()));
        i += 2;
    }
    let bye = if i < level.len() {
        Some(level[i].clone())
    } else {
        None
    };
    (pairs, bye)
}

/// Halfway: split in half, pair corresponding positions.
/// (0, N/2), (1, N/2+1), (2, N/2+2), ...
/// Middle element is bye if odd count.
fn pair_halfway(level: &[String]) -> (Vec<(String, String)>, Option<String>) {
    let len = level.len();
    let half = len / 2;
    let mut pairs = Vec::new();

    for i in 0..half {
        pairs.push((level[i].clone(), level[half + i + (len % 2)].clone()));
    }

    let bye = if len % 2 == 1 {
        Some(level[half].clone())
    } else {
        None
    };

    (pairs, bye)
}

/// Out-to-in: pair first with last, second with second-to-last, etc.
/// (0, N-1), (1, N-2), (2, N-3), ...
/// Middle element is bye if odd count.
fn pair_out_to_in(level: &[String]) -> (Vec<(String, String)>, Option<String>) {
    let len = level.len();
    let pair_count = len / 2;
    let mut pairs = Vec::new();

    for i in 0..pair_count {
        pairs.push((level[i].clone(), level[len - 1 - i].clone()));
    }

    let bye = if len % 2 == 1 {
        Some(level[len / 2].clone())
    } else {
        None
    };

    (pairs, bye)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("n{}", i)).collect()
    }

    // --- Pairing strategy tests (original) ---

    #[test]
    fn proximal_even() {
        let level = ids(6);
        let (pairs, bye) = pair_proximal(&level);
        assert_eq!(
            pairs,
            vec![
                ("n0".into(), "n1".into()),
                ("n2".into(), "n3".into()),
                ("n4".into(), "n5".into()),
            ]
        );
        assert_eq!(bye, None);
    }

    #[test]
    fn proximal_odd() {
        let level = ids(5);
        let (pairs, bye) = pair_proximal(&level);
        assert_eq!(
            pairs,
            vec![
                ("n0".into(), "n1".into()),
                ("n2".into(), "n3".into()),
            ]
        );
        assert_eq!(bye, Some("n4".into()));
    }

    #[test]
    fn halfway_even() {
        let level = ids(6);
        let (pairs, bye) = pair_halfway(&level);
        assert_eq!(
            pairs,
            vec![
                ("n0".into(), "n3".into()),
                ("n1".into(), "n4".into()),
                ("n2".into(), "n5".into()),
            ]
        );
        assert_eq!(bye, None);
    }

    #[test]
    fn halfway_odd() {
        let level = ids(7);
        let (pairs, bye) = pair_halfway(&level);
        // half=3, bye=level[3]="n3", pairs: (0,4), (1,5), (2,6)
        assert_eq!(
            pairs,
            vec![
                ("n0".into(), "n4".into()),
                ("n1".into(), "n5".into()),
                ("n2".into(), "n6".into()),
            ]
        );
        assert_eq!(bye, Some("n3".into()));
    }

    #[test]
    fn out_to_in_even() {
        let level = ids(6);
        let (pairs, bye) = pair_out_to_in(&level);
        assert_eq!(
            pairs,
            vec![
                ("n0".into(), "n5".into()),
                ("n1".into(), "n4".into()),
                ("n2".into(), "n3".into()),
            ]
        );
        assert_eq!(bye, None);
    }

    #[test]
    fn out_to_in_odd() {
        let level = ids(5);
        let (pairs, bye) = pair_out_to_in(&level);
        assert_eq!(
            pairs,
            vec![
                ("n0".into(), "n4".into()),
                ("n1".into(), "n3".into()),
            ]
        );
        assert_eq!(bye, Some("n2".into()));
    }

    // --- Pairing edge cases ---

    #[test]
    fn proximal_two_items() {
        let level = ids(2);
        let (pairs, bye) = pair_proximal(&level);
        assert_eq!(pairs, vec![("n0".into(), "n1".into())]);
        assert_eq!(bye, None);
    }

    #[test]
    fn proximal_single_item() {
        let level = ids(1);
        let (pairs, bye) = pair_proximal(&level);
        assert!(pairs.is_empty());
        assert_eq!(bye, Some("n0".into()));
    }

    #[test]
    fn halfway_two_items() {
        let level = ids(2);
        let (pairs, bye) = pair_halfway(&level);
        assert_eq!(pairs, vec![("n0".into(), "n1".into())]);
        assert_eq!(bye, None);
    }

    #[test]
    fn out_to_in_two_items() {
        let level = ids(2);
        let (pairs, bye) = pair_out_to_in(&level);
        assert_eq!(pairs, vec![("n0".into(), "n1".into())]);
        assert_eq!(bye, None);
    }

    // --- from_analyzed ---

    fn make_analyzed(id: &str, meaningful: bool) -> AnalyzedRecord {
        AnalyzedRecord {
            id: id.into(),
            content: format!("content-{id}"),
            timestamp: format!("2024-01-0{id}T00:00:00Z"),
            initial_class: crate::types::Classification::Good,
            pov_good: "good".into(),
            pov_bad: "bad".into(),
            pov_synthesis: format!("synthesis-{id}"),
            determined_meaningful: meaningful,
        }
    }

    fn make_extracted(id: &str) -> ExtractedRecord {
        ExtractedRecord {
            id: id.into(),
            content: format!("content-{id}"),
            timestamp: format!("2024-01-0{id}T00:00:00Z"),
            initial_class: crate::types::Classification::Good,
            pov_good: "good".into(),
            pov_bad: "bad".into(),
            pov_synthesis: format!("synthesis-{id}"),
            pov_synthesis_cleaned: format!("cleaned-{id}"),
            determined_meaningful: true,
        }
    }

    #[test]
    fn from_analyzed_filters_non_meaningful() {
        let records = vec![
            make_analyzed("1", true),
            make_analyzed("2", false),
            make_analyzed("3", true),
        ];
        let tree = MergeTree::from_analyzed(&records);
        assert_eq!(tree.leaf_order.len(), 2);
        assert_eq!(tree.current_level.len(), 2);
        assert!(tree.root.is_none());
        // Verify all leaf nodes exist with correct synthesis
        for leaf_id in &tree.leaf_order {
            let node = tree.nodes.get(leaf_id).unwrap();
            match node {
                TreeNode::Leaf { synthesis, .. } => {
                    assert!(synthesis.starts_with("synthesis-"));
                }
                _ => panic!("expected Leaf"),
            }
        }
    }

    #[test]
    fn from_analyzed_all_non_meaningful() {
        let records = vec![make_analyzed("1", false), make_analyzed("2", false)];
        let tree = MergeTree::from_analyzed(&records);
        assert!(tree.leaf_order.is_empty());
        assert!(tree.current_level.is_empty());
    }

    #[test]
    fn from_analyzed_empty() {
        let tree = MergeTree::from_analyzed(&[]);
        assert!(tree.leaf_order.is_empty());
        assert!(tree.nodes.is_empty());
    }

    // --- from_extracted ---

    #[test]
    fn from_extracted_uses_cleaned_synthesis() {
        let records = vec![make_extracted("1"), make_extracted("2")];
        let tree = MergeTree::from_extracted(&records);
        assert_eq!(tree.leaf_order.len(), 2);
        // Verify synthesis is the cleaned version
        for leaf_id in &tree.leaf_order {
            let node = tree.nodes.get(leaf_id).unwrap();
            match node {
                TreeNode::Leaf { synthesis, .. } => {
                    assert!(synthesis.starts_with("cleaned-"));
                }
                _ => panic!("expected Leaf"),
            }
        }
    }

    #[test]
    fn from_extracted_empty() {
        let tree = MergeTree::from_extracted(&[]);
        assert!(tree.leaf_order.is_empty());
    }

    // --- record_merge ---

    #[test]
    fn record_merge_creates_merge_node() {
        let records = vec![make_analyzed("1", true), make_analyzed("2", true)];
        let mut tree = MergeTree::from_analyzed(&records);
        let left_id = tree.leaf_order[0].clone();
        let right_id = tree.leaf_order[1].clone();

        let merge_id = tree.record_merge(&left_id, &right_id, "merged synthesis".into());
        assert!(tree.nodes.contains_key(&merge_id));

        match tree.nodes.get(&merge_id).unwrap() {
            TreeNode::Merge {
                left,
                right,
                synthesis,
                ..
            } => {
                assert_eq!(left, &left_id);
                assert_eq!(right, &right_id);
                assert_eq!(synthesis, "merged synthesis");
            }
            _ => panic!("expected Merge node"),
        }
    }

    // --- finish_round ---

    #[test]
    fn finish_round_updates_current_level() {
        let records = vec![
            make_analyzed("1", true),
            make_analyzed("2", true),
            make_analyzed("3", true),
            make_analyzed("4", true),
        ];
        let mut tree = MergeTree::from_analyzed(&records);
        assert_eq!(tree.current_level.len(), 4);
        assert!(!tree.is_complete());

        // Simulate a round of merges
        let l0 = tree.leaf_order[0].clone();
        let l1 = tree.leaf_order[1].clone();
        let l2 = tree.leaf_order[2].clone();
        let l3 = tree.leaf_order[3].clone();

        let m1 = tree.record_merge(&l0, &l1, "merge-1".into());
        let m2 = tree.record_merge(&l2, &l3, "merge-2".into());

        tree.finish_round(vec![m1.clone(), m2.clone()], None);
        assert_eq!(tree.current_level.len(), 2);
        assert_eq!(tree.current_level, vec![m1, m2]);
        assert!(!tree.is_complete());
    }

    #[test]
    fn finish_round_with_bye() {
        let records = vec![
            make_analyzed("1", true),
            make_analyzed("2", true),
            make_analyzed("3", true),
        ];
        let mut tree = MergeTree::from_analyzed(&records);
        let l0 = tree.leaf_order[0].clone();
        let l1 = tree.leaf_order[1].clone();
        let l2 = tree.leaf_order[2].clone();

        let m1 = tree.record_merge(&l0, &l1, "merge-1".into());
        tree.finish_round(vec![m1.clone()], Some(l2.clone()));
        assert_eq!(tree.current_level.len(), 2);
        assert_eq!(tree.current_level, vec![m1, l2]);
    }

    #[test]
    fn finish_round_sets_root_when_single() {
        let records = vec![make_analyzed("1", true), make_analyzed("2", true)];
        let mut tree = MergeTree::from_analyzed(&records);
        let l0 = tree.leaf_order[0].clone();
        let l1 = tree.leaf_order[1].clone();

        let m1 = tree.record_merge(&l0, &l1, "final synthesis".into());
        tree.finish_round(vec![m1.clone()], None);

        assert!(tree.is_complete());
        assert_eq!(tree.root, Some(m1));
        assert_eq!(tree.root_synthesis(), Some("final synthesis"));
    }

    // --- is_complete ---

    #[test]
    fn is_complete_false_for_new_tree() {
        let records = vec![make_analyzed("1", true), make_analyzed("2", true)];
        let tree = MergeTree::from_analyzed(&records);
        assert!(!tree.is_complete());
    }

    #[test]
    fn is_complete_single_leaf() {
        let records = vec![make_analyzed("1", true)];
        let tree = MergeTree::from_analyzed(&records);
        // Single leaf: current_level has 1, but root is None
        assert!(!tree.is_complete());
    }

    // --- root_synthesis ---

    #[test]
    fn root_synthesis_none_when_incomplete() {
        let records = vec![make_analyzed("1", true), make_analyzed("2", true)];
        let tree = MergeTree::from_analyzed(&records);
        assert_eq!(tree.root_synthesis(), None);
    }

    // --- take_round_pairs ---

    #[test]
    fn take_round_pairs_empty_returns_no_pairs() {
        let tree = MergeTree::from_analyzed(&[]);
        let (pairs, bye) = tree.take_round_pairs(MergeMode::Proximal);
        assert!(pairs.is_empty());
        assert!(bye.is_none());
    }

    #[test]
    fn take_round_pairs_single_returns_bye() {
        let records = vec![make_analyzed("1", true)];
        let tree = MergeTree::from_analyzed(&records);
        let (pairs, bye) = tree.take_round_pairs(MergeMode::Proximal);
        assert!(pairs.is_empty());
        assert!(bye.is_some());
    }

    #[test]
    fn take_round_pairs_respects_mode() {
        let records = vec![
            make_analyzed("1", true),
            make_analyzed("2", true),
            make_analyzed("3", true),
            make_analyzed("4", true),
        ];
        let tree = MergeTree::from_analyzed(&records);

        // Proximal: (0,1), (2,3)
        let (pairs_p, _) = tree.take_round_pairs(MergeMode::Proximal);
        assert_eq!(pairs_p.len(), 2);
        assert_eq!(pairs_p[0].0, tree.current_level[0]);
        assert_eq!(pairs_p[0].1, tree.current_level[1]);

        // Halfway: (0,2), (1,3)
        let (pairs_h, _) = tree.take_round_pairs(MergeMode::Halfway);
        assert_eq!(pairs_h.len(), 2);
        assert_eq!(pairs_h[0].0, tree.current_level[0]);
        assert_eq!(pairs_h[0].1, tree.current_level[2]);

        // OutToIn: (0,3), (1,2)
        let (pairs_o, _) = tree.take_round_pairs(MergeMode::OutToIn);
        assert_eq!(pairs_o.len(), 2);
        assert_eq!(pairs_o[0].0, tree.current_level[0]);
        assert_eq!(pairs_o[0].1, tree.current_level[3]);
    }

    // --- rebuild_current_level ---

    #[test]
    fn rebuild_current_level_after_partial_merge() {
        let records = vec![
            make_analyzed("1", true),
            make_analyzed("2", true),
            make_analyzed("3", true),
            make_analyzed("4", true),
        ];
        let mut tree = MergeTree::from_analyzed(&records);

        // Merge first pair only
        let l0 = tree.leaf_order[0].clone();
        let l1 = tree.leaf_order[1].clone();
        let l2 = tree.leaf_order[2].clone();
        let l3 = tree.leaf_order[3].clone();
        let m1 = tree.record_merge(&l0, &l1, "m1".into());
        let m2 = tree.record_merge(&l2, &l3, "m2".into());
        tree.finish_round(vec![m1.clone(), m2.clone()], None);

        // Corrupt current_level to simulate a bad resume
        tree.current_level = vec![];
        tree.rebuild_current_level();

        // Should reconstruct frontier: m1 and m2 (sorted by min leaf position)
        assert_eq!(tree.current_level.len(), 2);
        assert_eq!(tree.current_level[0], m1);
        assert_eq!(tree.current_level[1], m2);
    }

    #[test]
    fn rebuild_current_level_complete_tree() {
        let records = vec![make_analyzed("1", true), make_analyzed("2", true)];
        let mut tree = MergeTree::from_analyzed(&records);
        let l0 = tree.leaf_order[0].clone();
        let l1 = tree.leaf_order[1].clone();
        let m = tree.record_merge(&l0, &l1, "root".into());
        tree.finish_round(vec![m.clone()], None);

        // Already complete — rebuild should be a no-op
        tree.rebuild_current_level();
        assert!(tree.is_complete());
        assert_eq!(tree.root, Some(m));
    }

    #[test]
    fn rebuild_preserves_chronological_order() {
        let records = vec![
            make_analyzed("1", true),
            make_analyzed("2", true),
            make_analyzed("3", true),
            make_analyzed("4", true),
            make_analyzed("5", true),
            make_analyzed("6", true),
        ];
        let mut tree = MergeTree::from_analyzed(&records);
        let leaves: Vec<String> = tree.leaf_order.clone();

        // Merge (0,1) and (4,5), leaving (2) and (3) unmerged
        let m1 = tree.record_merge(&leaves[0], &leaves[1], "m-01".into());
        let m2 = tree.record_merge(&leaves[4], &leaves[5], "m-45".into());
        tree.finish_round(vec![m1.clone(), m2.clone()], None);

        // Now add a middle merge
        let m3 = tree.record_merge(&leaves[2], &leaves[3], "m-23".into());

        // Manually build a frontier state
        tree.current_level = vec![];
        tree.rebuild_current_level();

        // Frontier should be m1 (leaves 0,1), m3 (leaves 2,3), m2 (leaves 4,5) — chronological
        assert_eq!(tree.current_level.len(), 3);
        assert_eq!(tree.current_level[0], m1);
        assert_eq!(tree.current_level[1], m3);
        assert_eq!(tree.current_level[2], m2);
    }

    // --- Full merge lifecycle ---

    #[test]
    fn full_merge_lifecycle_four_leaves() {
        let records = vec![
            make_analyzed("1", true),
            make_analyzed("2", true),
            make_analyzed("3", true),
            make_analyzed("4", true),
        ];
        let mut tree = MergeTree::from_analyzed(&records);
        assert_eq!(tree.leaf_order.len(), 4);
        assert!(!tree.is_complete());

        // Round 1: 4 → 2
        let (pairs, bye) = tree.take_round_pairs(MergeMode::Proximal);
        assert_eq!(pairs.len(), 2);
        assert!(bye.is_none());

        let mut merge_ids = Vec::new();
        for (left, right) in &pairs {
            let id = tree.record_merge(left, right, format!("merge({left},{right})"));
            merge_ids.push(id);
        }
        tree.finish_round(merge_ids, bye);
        assert_eq!(tree.current_level.len(), 2);
        assert!(!tree.is_complete());

        // Round 2: 2 → 1
        let (pairs, bye) = tree.take_round_pairs(MergeMode::Proximal);
        assert_eq!(pairs.len(), 1);
        assert!(bye.is_none());

        let mut merge_ids = Vec::new();
        for (left, right) in &pairs {
            let id = tree.record_merge(left, right, "final".into());
            merge_ids.push(id);
        }
        tree.finish_round(merge_ids, bye);
        assert!(tree.is_complete());
        assert_eq!(tree.root_synthesis(), Some("final"));
    }

    #[test]
    fn full_merge_lifecycle_five_leaves_with_bye() {
        let records = vec![
            make_analyzed("1", true),
            make_analyzed("2", true),
            make_analyzed("3", true),
            make_analyzed("4", true),
            make_analyzed("5", true),
        ];
        let mut tree = MergeTree::from_analyzed(&records);
        assert_eq!(tree.leaf_order.len(), 5);

        // Round 1: 5 → 3 (2 pairs + 1 bye)
        let (pairs, bye) = tree.take_round_pairs(MergeMode::Proximal);
        assert_eq!(pairs.len(), 2);
        assert!(bye.is_some());

        let mut merge_ids = Vec::new();
        for (left, right) in &pairs {
            let id = tree.record_merge(left, right, "r1".into());
            merge_ids.push(id);
        }
        tree.finish_round(merge_ids, bye);
        assert_eq!(tree.current_level.len(), 3);

        // Round 2: 3 → 2 (1 pair + 1 bye)
        let (pairs, bye) = tree.take_round_pairs(MergeMode::Proximal);
        assert_eq!(pairs.len(), 1);
        assert!(bye.is_some());

        let mut merge_ids = Vec::new();
        for (left, right) in &pairs {
            let id = tree.record_merge(left, right, "r2".into());
            merge_ids.push(id);
        }
        tree.finish_round(merge_ids, bye);
        assert_eq!(tree.current_level.len(), 2);

        // Round 3: 2 → 1
        let (pairs, bye) = tree.take_round_pairs(MergeMode::Proximal);
        assert_eq!(pairs.len(), 1);
        assert!(bye.is_none());

        let mut merge_ids = Vec::new();
        for (left, right) in &pairs {
            let id = tree.record_merge(left, right, "final".into());
            merge_ids.push(id);
        }
        tree.finish_round(merge_ids, bye);
        assert!(tree.is_complete());
        assert_eq!(tree.root_synthesis(), Some("final"));
    }

    // --- Serde roundtrip for tree state ---

    #[test]
    fn tree_serde_roundtrip_preserves_state() {
        let records = vec![
            make_analyzed("1", true),
            make_analyzed("2", true),
            make_analyzed("3", true),
        ];
        let mut tree = MergeTree::from_analyzed(&records);

        // Do one round
        let (pairs, bye) = tree.take_round_pairs(MergeMode::Proximal);
        let mut merge_ids = Vec::new();
        for (left, right) in &pairs {
            let id = tree.record_merge(left, right, "merged".into());
            merge_ids.push(id);
        }
        tree.finish_round(merge_ids, bye);

        // Serialize and deserialize
        let json = serde_json::to_string_pretty(&tree).unwrap();
        let mut restored: MergeTree = serde_json::from_str(&json).unwrap();

        assert_eq!(restored.leaf_order.len(), tree.leaf_order.len());
        assert_eq!(restored.nodes.len(), tree.nodes.len());
        assert_eq!(restored.current_level.len(), tree.current_level.len());

        // Rebuild should work on restored tree
        restored.rebuild_current_level();
        assert_eq!(restored.current_level.len(), tree.current_level.len());
    }
}
