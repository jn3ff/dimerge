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
