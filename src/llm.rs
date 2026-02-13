use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::time::Duration;
use tokio::process::Command;
use tracing::{debug, error, instrument, trace, warn};

pub struct LlmClient {
    pub model: String,
}

impl LlmClient {
    pub fn new(model: &str) -> Self {
        Self {
            model: model.to_string(),
        }
    }

    /// Make a plain text LLM call via claude CLI.
    #[instrument(skip(self, system_prompt, user_prompt), fields(model = %self.model, prompt_len = user_prompt.len()))]
    pub async fn call(&self, system_prompt: &str, user_prompt: &str) -> Result<String> {
        let mut last_err = None;
        for attempt in 0..3u32 {
            if attempt > 0 {
                let delay = Duration::from_secs(2u64 << attempt);
                warn!(
                    attempt = attempt + 1,
                    delay_secs = delay.as_secs(),
                    "retrying LLM call after failure"
                );
                trace!("sleeping before retry");
                tokio::time::sleep(delay).await;
                trace!("retry sleep complete");
            }

            match self.call_once(system_prompt, user_prompt).await {
                Ok(result) => {
                    debug!(
                        attempt = attempt + 1,
                        response_len = result.len(),
                        "LLM call succeeded"
                    );
                    return Ok(result);
                }
                Err(e) => {
                    warn!(attempt = attempt + 1, error = %e, "LLM call failed");
                    last_err = Some(e);
                }
            }
        }
        let err = last_err.unwrap();
        error!(error = %err, "LLM call exhausted all retries");
        Err(err)
    }

    /// Make a structured LLM call that parses the response as JSON type T.
    #[instrument(skip(self, system_prompt, user_prompt), fields(model = %self.model, type_name = std::any::type_name::<T>()))]
    pub async fn call_structured<T: DeserializeOwned>(
        &self,
        system_prompt: &str,
        user_prompt: &str,
    ) -> Result<T> {
        let text = self.call(system_prompt, user_prompt).await?;
        let json_str = extract_json(&text);
        debug!(
            raw_len = text.len(),
            extracted_len = json_str.len(),
            "parsing structured response"
        );
        serde_json::from_str::<T>(json_str)
            .with_context(|| format!("Failed to parse LLM response as structured JSON: {}", text))
    }

    async fn call_once(&self, system_prompt: &str, user_prompt: &str) -> Result<String> {
        trace!(
            system_prompt_len = system_prompt.len(),
            user_prompt_len = user_prompt.len(),
            "spawning claude CLI process"
        );

        let mut cmd = Command::new("claude");
        cmd.arg("-p")
            .arg("--output-format")
            .arg("json")
            .arg("--model")
            .arg(&self.model)
            .arg("--tools")
            .arg("")
            .arg("--system-prompt")
            .arg(system_prompt);

        cmd.stdin(std::process::Stdio::piped());
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());

        let mut child = cmd.spawn().context("Failed to spawn claude CLI")?;
        trace!("claude CLI process spawned");

        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt;
            trace!("writing user prompt to stdin");
            stdin
                .write_all(user_prompt.as_bytes())
                .await
                .context("Failed to write to claude stdin")?;
            drop(stdin);
            trace!("stdin written and closed");
        }

        trace!("waiting for claude CLI to finish");
        let output = child
            .wait_with_output()
            .await
            .context("Failed to wait for claude CLI")?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            error!(
                exit_code = ?output.status.code(),
                stderr = %stderr,
                "claude CLI exited with non-zero status"
            );
            bail!(
                "claude CLI exited with status {}: {}",
                output.status,
                stderr
            );
        }

        let stdout =
            String::from_utf8(output.stdout).context("claude CLI output is not valid UTF-8")?;

        trace!(stdout_len = stdout.len(), "parsing claude CLI JSON output");

        let parsed: Value =
            serde_json::from_str(&stdout).context("Failed to parse claude CLI JSON output")?;

        // Handle both formats:
        //   Single object: {"result": "...", ...}
        //   Verbose array: [{"type":"system",...}, ..., {"type":"result","result":"..."}]
        let result_text = if let Some(result) = parsed.get("result").and_then(|v| v.as_str()) {
            // Single-object format
            result.to_string()
        } else if let Some(arr) = parsed.as_array() {
            // Array format — find the entry with "type": "result"
            arr.iter()
                .find(|v| v.get("type").and_then(|t| t.as_str()) == Some("result"))
                .and_then(|v| v.get("result").and_then(|r| r.as_str()))
                .map(|s| s.to_string())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "claude CLI JSON array has no 'result' entry: {}",
                        &stdout[..stdout.len().min(500)]
                    )
                })?
        } else {
            error!(stdout_prefix = %&stdout[..stdout.len().min(500)], "unexpected claude CLI output format");
            bail!(
                "claude CLI output is neither object nor array: {}",
                &stdout[..stdout.len().min(500)]
            );
        };

        debug!(result_len = result_text.len(), "extracted result from CLI output");
        Ok(result_text)
    }
}

/// Extract JSON from a string, handling markdown code blocks.
fn extract_json(text: &str) -> &str {
    let trimmed = text.trim();
    if let Some(start) = trimmed.find("```json") {
        let json_start = start + 7;
        if let Some(end) = trimmed[json_start..].find("```") {
            trace!("extracted JSON from ```json code block");
            return trimmed[json_start..json_start + end].trim();
        }
    }
    if let Some(start) = trimmed.find("```") {
        let json_start = start + 3;
        if let Some(end) = trimmed[json_start..].find("```") {
            let inner = trimmed[json_start..json_start + end].trim();
            if inner.starts_with('{') || inner.starts_with('[') {
                trace!("extracted JSON from ``` code block");
                return inner;
            }
        }
    }
    trimmed
}
