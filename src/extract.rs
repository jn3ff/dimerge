use anyhow::Result;
use tracing::{debug, instrument};

use crate::llm::LlmClient;
use crate::types::AnalyzedRecord;

/// Extract key psychological insights from a synthesis, stripping meta-commentary.
///
/// The LLM only sees the original content and the pov_synthesis — never the
/// biased Good/Bad readings — and is asked to distill concrete psychological
/// observations while removing all self-referential commentary about the
/// dialectical process.
#[instrument(skip_all, fields(tweet_id = %record.id, synthesis_len = record.pov_synthesis.len()))]
pub async fn extract_insights(client: &LlmClient, record: &AnalyzedRecord) -> Result<String> {
    let system = "\
You are an editor distilling psychological insights from an analysis of a social media post's author. \
The analysis you will receive contains genuine insights buried under layers of meta-commentary about \
the analytical process itself. Your job:\n\
\n\
EXTRACT only concrete psychological observations about the author — their motivations, coping mechanisms, \
identity patterns, emotional tendencies, relational style, and behavioral traits.\n\
\n\
STRIP AWAY all of the following:\n\
- References to \"readings\", \"interpretations\", \"the Good reading\", \"the Bad reading\"\n\
- Commentary on the nature of analysis, hermeneutics, or dialectics\n\
- References to Hegel, synthesis, thesis/antithesis, or the analytical framework\n\
- Discussion of what \"the tension reveals\" about interpretation itself\n\
- Meta-observations about the analyst or the act of analyzing\n\
- Framing devices like \"the real subject is...\" or \"what this reveals about interpretation...\"\n\
\n\
Preserve the substantive psychological portrait in clear, direct language. \
Write as though you are simply describing this person — no hedging about methodology.";

    let user = format!(
        "Original post:\n{}\n\nPsychological analysis:\n{}",
        record.content, record.pov_synthesis
    );

    let result = client.call(system, &user).await?;
    debug!(result_len = result.len(), "extraction complete");
    Ok(result)
}
