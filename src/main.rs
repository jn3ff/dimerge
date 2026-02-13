mod analysis;
mod extract;
mod format;
mod llm;
mod merge;
mod orchestrator;
mod tree;
mod types;

use clap::Parser;
use tracing::info;
use tracing_subscriber::{EnvFilter, fmt, prelude::*};
use types::MergeMode;

#[derive(Parser)]
#[command(name = "twit-merge-analysis")]
#[command(about = "Hegelian dialectical analysis of a Twitter archive")]
struct Cli {
    /// Pipeline stage to run
    #[arg(short, long, default_value = "full")]
    stage: String,

    /// Model name for claude CLI
    #[arg(short, long, default_value = "opus")]
    model: String,

    /// Max concurrent LLM calls
    #[arg(short = 'j', long, default_value = "5")]
    concurrency: usize,

    /// Path to tweets.js
    #[arg(short, long, default_value = "data/tweets.js")]
    data: String,

    /// Output directory
    #[arg(short, long, default_value = "output")]
    output: String,

    /// Merge pairing strategy
    #[arg(long, value_enum, default_value = "proximal")]
    merge_mode: MergeMode,

    /// Only analyze tweets on or after this date (YYYY-MM-DD).
    /// Results are written to both analyzed/ and analyzed/partial-<date>/.
    #[arg(long)]
    since: Option<String>,

    /// Load analyses from this subfolder of analyzed/ for merging
    /// (e.g. "partial-2024-06-01"). Tree checkpoint also stored separately.
    #[arg(long)]
    partial: Option<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with(fmt::layer().json().with_target(true))
        .init();

    info!(
        stage = %cli.stage,
        model = %cli.model,
        concurrency = cli.concurrency,
        data_path = %cli.data,
        output_dir = %cli.output,
        merge_mode = %cli.merge_mode,
        "starting pipeline"
    );

    let pipeline =
        orchestrator::Pipeline::new(&cli.model, cli.concurrency, &cli.data, &cli.output);

    match cli.stage.as_str() {
        "format" => {
            pipeline.run_format()?;
        }
        "analysis" => {
            pipeline.run_analysis(cli.since.as_deref()).await?;
        }
        "extract" => {
            pipeline.run_extract(cli.partial.as_deref()).await?;
        }
        "merge" => {
            pipeline.run_merge(cli.merge_mode, cli.partial.as_deref()).await?;
        }
        "full" => {
            pipeline.run_format()?;
            pipeline.run_analysis(cli.since.as_deref()).await?;
            let partial = cli.since.as_ref().map(|d| format!("partial-{d}"));
            pipeline.run_extract(partial.as_deref()).await?;
            pipeline.run_merge(cli.merge_mode, partial.as_deref()).await?;
        }
        other => {
            anyhow::bail!(
                "Unknown stage '{}'. Use: format, analysis, extract, merge, full",
                other
            );
        }
    }

    info!(stage = %cli.stage, "pipeline finished");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn cli_defaults() {
        let cli = Cli::try_parse_from(["twit-merge-analysis"]).unwrap();
        assert_eq!(cli.stage, "full");
        assert_eq!(cli.model, "opus");
        assert_eq!(cli.concurrency, 5);
        assert_eq!(cli.data, "data/tweets.js");
        assert_eq!(cli.output, "output");
        assert_eq!(cli.merge_mode, MergeMode::Proximal);
        assert!(cli.since.is_none());
        assert!(cli.partial.is_none());
    }

    #[test]
    fn cli_stage_format() {
        let cli = Cli::try_parse_from(["twit-merge-analysis", "--stage", "format"]).unwrap();
        assert_eq!(cli.stage, "format");
    }

    #[test]
    fn cli_stage_analysis() {
        let cli = Cli::try_parse_from(["twit-merge-analysis", "-s", "analysis"]).unwrap();
        assert_eq!(cli.stage, "analysis");
    }

    #[test]
    fn cli_concurrency_short_flag() {
        let cli = Cli::try_parse_from(["twit-merge-analysis", "-j", "10"]).unwrap();
        assert_eq!(cli.concurrency, 10);
    }

    #[test]
    fn cli_model_flag() {
        let cli = Cli::try_parse_from(["twit-merge-analysis", "-m", "sonnet"]).unwrap();
        assert_eq!(cli.model, "sonnet");
    }

    #[test]
    fn cli_data_path() {
        let cli =
            Cli::try_parse_from(["twit-merge-analysis", "-d", "my/custom/tweets.js"]).unwrap();
        assert_eq!(cli.data, "my/custom/tweets.js");
    }

    #[test]
    fn cli_output_dir() {
        let cli = Cli::try_parse_from(["twit-merge-analysis", "-o", "/tmp/results"]).unwrap();
        assert_eq!(cli.output, "/tmp/results");
    }

    #[test]
    fn cli_merge_mode_halfway() {
        let cli =
            Cli::try_parse_from(["twit-merge-analysis", "--merge-mode", "halfway"]).unwrap();
        assert_eq!(cli.merge_mode, MergeMode::Halfway);
    }

    #[test]
    fn cli_merge_mode_out_to_in() {
        let cli =
            Cli::try_parse_from(["twit-merge-analysis", "--merge-mode", "out-to-in"]).unwrap();
        assert_eq!(cli.merge_mode, MergeMode::OutToIn);
    }

    #[test]
    fn cli_since_flag() {
        let cli =
            Cli::try_parse_from(["twit-merge-analysis", "--since", "2024-06-01"]).unwrap();
        assert_eq!(cli.since, Some("2024-06-01".into()));
    }

    #[test]
    fn cli_partial_flag() {
        let cli = Cli::try_parse_from([
            "twit-merge-analysis",
            "--partial",
            "partial-2024-06-01",
        ])
        .unwrap();
        assert_eq!(cli.partial, Some("partial-2024-06-01".into()));
    }

    #[test]
    fn cli_full_pipeline_combo() {
        let cli = Cli::try_parse_from([
            "twit-merge-analysis",
            "-s",
            "full",
            "-m",
            "haiku",
            "-j",
            "20",
            "-d",
            "archive/tweets.js",
            "-o",
            "results",
            "--merge-mode",
            "halfway",
            "--since",
            "2024-01-01",
        ])
        .unwrap();
        assert_eq!(cli.stage, "full");
        assert_eq!(cli.model, "haiku");
        assert_eq!(cli.concurrency, 20);
        assert_eq!(cli.data, "archive/tweets.js");
        assert_eq!(cli.output, "results");
        assert_eq!(cli.merge_mode, MergeMode::Halfway);
        assert_eq!(cli.since, Some("2024-01-01".into()));
    }

    #[test]
    fn cli_invalid_merge_mode_rejected() {
        let result = Cli::try_parse_from(["twit-merge-analysis", "--merge-mode", "random"]);
        assert!(result.is_err());
    }

    #[test]
    fn full_stage_derives_partial_from_since() {
        // Test the logic in main that derives partial from since
        let since = Some("2024-06-01".to_string());
        let partial = since.as_ref().map(|d| format!("partial-{d}"));
        assert_eq!(partial, Some("partial-2024-06-01".to_string()));
    }

    #[test]
    fn full_stage_no_since_no_partial() {
        let since: Option<String> = None;
        let partial = since.as_ref().map(|d| format!("partial-{d}"));
        assert_eq!(partial, None);
    }
}
