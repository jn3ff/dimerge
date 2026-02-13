use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// --- Raw tweet structures from Twitter archive ---

#[derive(Debug, Deserialize)]
pub struct TweetWrapper {
    pub tweet: RawTweet,
}

#[derive(Debug, Deserialize)]
pub struct RawTweet {
    pub id_str: String,
    pub full_text: String,
    pub created_at: String,
    pub in_reply_to_status_id_str: Option<String>,
    pub in_reply_to_screen_name: Option<String>,
}

// --- Formatted output ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormattedRecord {
    pub id: String,
    pub content: String,
    pub timestamp: String,
}

// --- Analysis types ---

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Classification {
    Good,
    Bad,
}

impl std::fmt::Display for Classification {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Classification::Good => write!(f, "Good"),
            Classification::Bad => write!(f, "Bad"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyzedRecord {
    pub id: String,
    pub content: String,
    pub timestamp: String,
    pub initial_class: Classification,
    pub pov_good: String,
    pub pov_bad: String,
    pub pov_synthesis: String,
    pub determined_meaningful: bool,
}

// --- Extracted (cleaned synthesis) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedRecord {
    pub id: String,
    pub content: String,
    pub timestamp: String,
    pub initial_class: Classification,
    pub pov_good: String,
    pub pov_bad: String,
    pub pov_synthesis: String,
    pub pov_synthesis_cleaned: String,
    pub determined_meaningful: bool,
}

// --- Merge strategy ---

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum MergeMode {
    /// Merge chronologically adjacent items: (0,1), (2,3), (4,5), ...
    Proximal,
    /// Split in half, merge corresponding positions: (0,N/2), (1,N/2+1), ...
    Halfway,
    /// Merge from outside in: (first,last), (second,second-to-last), ...
    OutToIn,
}

impl std::fmt::Display for MergeMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MergeMode::Proximal => write!(f, "proximal"),
            MergeMode::Halfway => write!(f, "halfway"),
            MergeMode::OutToIn => write!(f, "out-to-in"),
        }
    }
}

// --- Merge tree types ---

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum TreeNode {
    Leaf {
        id: String,
        analysis_id: String,
        synthesis: String,
    },
    Merge {
        id: String,
        left: String,
        right: String,
        synthesis: String,
    },
}

impl TreeNode {
    #[cfg(test)]
    pub fn id(&self) -> &str {
        match self {
            TreeNode::Leaf { id, .. } => id,
            TreeNode::Merge { id, .. } => id,
        }
    }

    pub fn synthesis(&self) -> &str {
        match self {
            TreeNode::Leaf { synthesis, .. } => synthesis,
            TreeNode::Merge { synthesis, .. } => synthesis,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeTree {
    pub nodes: HashMap<String, TreeNode>,
    pub root: Option<String>,
    pub leaf_order: Vec<String>,
    pub current_level: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- Classification ---

    #[test]
    fn classification_serde_roundtrip() {
        let good = Classification::Good;
        let bad = Classification::Bad;
        assert_eq!(serde_json::to_string(&good).unwrap(), "\"good\"");
        assert_eq!(serde_json::to_string(&bad).unwrap(), "\"bad\"");
        assert_eq!(
            serde_json::from_str::<Classification>("\"good\"").unwrap(),
            Classification::Good
        );
        assert_eq!(
            serde_json::from_str::<Classification>("\"bad\"").unwrap(),
            Classification::Bad
        );
    }

    #[test]
    fn classification_display() {
        assert_eq!(format!("{}", Classification::Good), "Good");
        assert_eq!(format!("{}", Classification::Bad), "Bad");
    }

    #[test]
    fn classification_rejects_invalid() {
        assert!(serde_json::from_str::<Classification>("\"neutral\"").is_err());
    }

    // --- MergeMode ---

    #[test]
    fn merge_mode_display() {
        assert_eq!(format!("{}", MergeMode::Proximal), "proximal");
        assert_eq!(format!("{}", MergeMode::Halfway), "halfway");
        assert_eq!(format!("{}", MergeMode::OutToIn), "out-to-in");
    }

    #[test]
    fn merge_mode_serde_kebab_case() {
        assert_eq!(
            serde_json::to_string(&MergeMode::Proximal).unwrap(),
            "\"proximal\""
        );
        assert_eq!(
            serde_json::to_string(&MergeMode::Halfway).unwrap(),
            "\"halfway\""
        );
        assert_eq!(
            serde_json::to_string(&MergeMode::OutToIn).unwrap(),
            "\"out-to-in\""
        );
        assert_eq!(
            serde_json::from_str::<MergeMode>("\"out-to-in\"").unwrap(),
            MergeMode::OutToIn
        );
    }

    // --- TreeNode ---

    #[test]
    fn tree_node_leaf_accessors() {
        let leaf = TreeNode::Leaf {
            id: "leaf-1".into(),
            analysis_id: "tweet-42".into(),
            synthesis: "some synthesis".into(),
        };
        assert_eq!(leaf.id(), "leaf-1");
        assert_eq!(leaf.synthesis(), "some synthesis");
    }

    #[test]
    fn tree_node_merge_accessors() {
        let merge = TreeNode::Merge {
            id: "merge-1".into(),
            left: "a".into(),
            right: "b".into(),
            synthesis: "merged text".into(),
        };
        assert_eq!(merge.id(), "merge-1");
        assert_eq!(merge.synthesis(), "merged text");
    }

    #[test]
    fn tree_node_serde_tagged() {
        let leaf = TreeNode::Leaf {
            id: "l1".into(),
            analysis_id: "a1".into(),
            synthesis: "syn".into(),
        };
        let json = serde_json::to_string(&leaf).unwrap();
        assert!(json.contains("\"type\":\"Leaf\""));

        let merge = TreeNode::Merge {
            id: "m1".into(),
            left: "l".into(),
            right: "r".into(),
            synthesis: "ms".into(),
        };
        let json = serde_json::to_string(&merge).unwrap();
        assert!(json.contains("\"type\":\"Merge\""));

        // Roundtrip
        let roundtrip: TreeNode = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip.id(), "m1");
        assert_eq!(roundtrip.synthesis(), "ms");
    }

    // --- FormattedRecord ---

    #[test]
    fn formatted_record_serde_roundtrip() {
        let record = FormattedRecord {
            id: "123".into(),
            content: "hello world".into(),
            timestamp: "2024-01-15T10:00:00Z".into(),
        };
        let json = serde_json::to_string(&record).unwrap();
        let back: FormattedRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(back.id, "123");
        assert_eq!(back.content, "hello world");
        assert_eq!(back.timestamp, "2024-01-15T10:00:00Z");
    }

    // --- AnalyzedRecord ---

    #[test]
    fn analyzed_record_serde_roundtrip() {
        let record = AnalyzedRecord {
            id: "456".into(),
            content: "test content".into(),
            timestamp: "2024-06-01T12:00:00Z".into(),
            initial_class: Classification::Bad,
            pov_good: "good read".into(),
            pov_bad: "bad read".into(),
            pov_synthesis: "synthesis".into(),
            determined_meaningful: true,
        };
        let json = serde_json::to_string(&record).unwrap();
        let back: AnalyzedRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(back.id, "456");
        assert_eq!(back.initial_class, Classification::Bad);
        assert!(back.determined_meaningful);
    }

    // --- ExtractedRecord ---

    #[test]
    fn extracted_record_serde_roundtrip() {
        let record = ExtractedRecord {
            id: "789".into(),
            content: "content".into(),
            timestamp: "2024-08-01T00:00:00Z".into(),
            initial_class: Classification::Good,
            pov_good: "g".into(),
            pov_bad: "b".into(),
            pov_synthesis: "original synthesis".into(),
            pov_synthesis_cleaned: "cleaned synthesis".into(),
            determined_meaningful: true,
        };
        let json = serde_json::to_string(&record).unwrap();
        let back: ExtractedRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(back.pov_synthesis_cleaned, "cleaned synthesis");
        assert_eq!(back.pov_synthesis, "original synthesis");
    }

    // --- MergeTree ---

    #[test]
    fn merge_tree_serde_roundtrip() {
        let mut nodes = HashMap::new();
        nodes.insert(
            "leaf1".into(),
            TreeNode::Leaf {
                id: "leaf1".into(),
                analysis_id: "a1".into(),
                synthesis: "s1".into(),
            },
        );
        let tree = MergeTree {
            nodes,
            root: None,
            leaf_order: vec!["leaf1".into()],
            current_level: vec!["leaf1".into()],
        };
        let json = serde_json::to_string(&tree).unwrap();
        let back: MergeTree = serde_json::from_str(&json).unwrap();
        assert_eq!(back.leaf_order, vec!["leaf1".to_string()]);
        assert!(back.root.is_none());
        assert!(back.nodes.contains_key("leaf1"));
    }
}
