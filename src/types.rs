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
