use anyhow::Result;
use tracing::{debug, info, instrument, trace};

use crate::llm::LlmClient;
use crate::types::{AnalyzedRecord, Classification, FormattedRecord};

/// Run the full 5-call Hegelian dialectical analysis on a single record.
#[instrument(skip(client, record), fields(tweet_id = %record.id, content_len = record.content.len()))]
pub async fn analyze_record(
    client: &LlmClient,
    record: &FormattedRecord,
) -> Result<AnalyzedRecord> {
    let content = &record.content;
    debug!(tweet_id = %record.id, "starting 5-call dialectical analysis");

    // Call 5 (meaningful check) runs independently in parallel with the sequential chain 1→2→3→4
    let meaningful_fut = check_meaningful(client, content);

    let chain_fut = async {
        // Call 1: Classification
        trace!(tweet_id = %record.id, step = 1, "calling classify");
        let initial_class = classify(client, content).await?;
        debug!(tweet_id = %record.id, classification = %initial_class, "classification complete");

        // Call 2: Opposite read
        trace!(tweet_id = %record.id, step = 2, direction = %initial_class, "calling opposite read");
        let (pov_good, pov_bad) = match initial_class {
            Classification::Good => {
                let bad_read = opposite_read_bad(client, content).await?;
                debug!(tweet_id = %record.id, response_len = bad_read.len(), "opposite bad read complete");
                (String::new(), bad_read)
            }
            Classification::Bad => {
                let good_read = opposite_read_good(client, content).await?;
                debug!(tweet_id = %record.id, response_len = good_read.len(), "opposite good read complete");
                (good_read, String::new())
            }
        };

        // Call 3: Defense of original classification
        trace!(tweet_id = %record.id, step = 3, defending = %initial_class, "calling defense");
        let defense = match initial_class {
            Classification::Good => {
                defend_original(client, content, Classification::Good, &pov_bad).await?
            }
            Classification::Bad => {
                defend_original(client, content, Classification::Bad, &pov_good).await?
            }
        };
        debug!(tweet_id = %record.id, defense_len = defense.len(), "defense complete");

        let (pov_good, pov_bad) = match initial_class {
            Classification::Good => (defense, pov_bad),
            Classification::Bad => (pov_good, defense),
        };

        // Call 4: Synthesis
        trace!(tweet_id = %record.id, step = 4, "calling synthesis");
        let synthesis = synthesize(client, content, &pov_good, &pov_bad).await?;
        debug!(tweet_id = %record.id, synthesis_len = synthesis.len(), "synthesis complete");

        Ok::<_, anyhow::Error>((initial_class, pov_good, pov_bad, synthesis))
    };

    let (chain_result, meaningful_result) = tokio::join!(chain_fut, meaningful_fut);
    let (initial_class, pov_good, pov_bad, pov_synthesis) = chain_result?;
    let determined_meaningful = meaningful_result?;

    info!(
        tweet_id = %record.id,
        classification = %initial_class,
        meaningful = determined_meaningful,
        synthesis_len = pov_synthesis.len(),
        "analysis complete"
    );

    Ok(AnalyzedRecord {
        id: record.id.clone(),
        content: record.content.clone(),
        timestamp: record.timestamp.clone(),
        initial_class,
        pov_good,
        pov_bad,
        pov_synthesis,
        determined_meaningful,
    })
}

#[instrument(skip_all, fields(content_len = content.len()))]
async fn classify(client: &LlmClient, content: &str) -> Result<Classification> {
    let system = "You are analyzing social media posts to understand the psychology of their author. Classify whether you expect the author to be fundamentally Good or Bad. Respond with JSON: {\"classification\": \"good\"} or {\"classification\": \"bad\"}.";
    let user = format!("Analyze this post:\n\n{}", content);

    #[derive(serde::Deserialize)]
    struct ClassResponse {
        classification: Classification,
    }

    let resp: ClassResponse = client.call_structured(system, &user).await?;
    Ok(resp.classification)
}

#[instrument(skip_all, fields(content_len = content.len()))]
async fn opposite_read_bad(client: &LlmClient, content: &str) -> Result<String> {
    let system = "You are a critical psychoanalyst. A post has been assessed as suggesting its author is Good. Provide a thorough reading of how this content actually reveals the author to be Bad -- manipulative, narcissistic, performative, or otherwise psychologically troubled. Be specific, reference the content directly.";
    let user = format!(
        "This post was classified as written by someone Good. Argue the opposite:\n\n{}",
        content
    );
    client.call(system, &user).await
}

#[instrument(skip_all, fields(content_len = content.len()))]
async fn opposite_read_good(client: &LlmClient, content: &str) -> Result<String> {
    let system = "You are a compassionate psychoanalyst. A post has been assessed as suggesting its author is Bad. Provide a thorough reading of how this content actually reveals the author to be Good -- empathetic, self-aware, struggling authentically, or otherwise psychologically healthy beneath the surface. Be specific, reference the content directly.";
    let user = format!(
        "This post was classified as written by someone Bad. Argue the opposite:\n\n{}",
        content
    );
    client.call(system, &user).await
}

#[instrument(skip_all, fields(original = %original))]
async fn defend_original(
    client: &LlmClient,
    content: &str,
    original: Classification,
    opposing_argument: &str,
) -> Result<String> {
    let system = format!(
        "You previously assessed this author as {}. A colleague provided the following opposing argument. Explain why your original assessment was more accurate while acknowledging the valid points in the opposing view.",
        original
    );
    let user = format!(
        "Original content:\n{}\n\nOpposing argument:\n{}",
        content, opposing_argument
    );
    client.call(&system, &user).await
}

#[instrument(skip_all, fields(good_len = pov_good.len(), bad_len = pov_bad.len()))]
async fn synthesize(
    client: &LlmClient,
    content: &str,
    pov_good: &str,
    pov_bad: &str,
) -> Result<String> {
    let system = "You are a Hegelian psychoanalyst. Given opposing Good and Bad readings of the same content, synthesize a unified psychological portrait that transcends the binary. What does the tension between these readings reveal?";
    let user = format!(
        "Original content:\n{}\n\nGood reading:\n{}\n\nBad reading:\n{}",
        content, pov_good, pov_bad
    );
    client.call(system, &user).await
}

#[instrument(skip_all, fields(content_len = content.len()))]
async fn check_meaningful(client: &LlmClient, content: &str) -> Result<bool> {
    let system = "Evaluate whether this social media post reveals anything psychologically meaningful about its author. Some posts are trivially informational or too generic for inference. Respond with JSON: {\"meaningful\": true} or {\"meaningful\": false}.";
    let user = format!("Evaluate this post:\n\n{}", content);

    #[derive(serde::Deserialize)]
    struct MeaningfulResponse {
        meaningful: bool,
    }

    let resp: MeaningfulResponse = client.call_structured(system, &user).await?;
    debug!(meaningful = resp.meaningful, "meaningful check result");
    Ok(resp.meaningful)
}
