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
}
