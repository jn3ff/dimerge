use anyhow::Result;
use tracing::{debug, instrument};

use crate::llm::LlmClient;

/// Merge two psychological synthesis fragments into a deeper, unified portrait.
#[instrument(skip_all, fields(left_len = left.len(), right_len = right.len()))]
pub async fn merge_syntheses(client: &LlmClient, left: &str, right: &str) -> Result<String> {
    let system = "You are building a cumulative psychological portrait from social media analysis. Given two portrait fragments about the same person, merge them into a single richer portrait. Identify recurring themes, contradictions, and deepening patterns. Don't merely concatenate -- find the emergent whole.";
    let user = format!(
        "Portrait fragment A:\n{}\n\nPortrait fragment B:\n{}",
        left, right
    );
    let result = client.call(system, &user).await?;
    debug!(result_len = result.len(), "merge synthesis complete");
    Ok(result)
}
