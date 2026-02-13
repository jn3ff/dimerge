use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tracing::{debug, error, info, instrument, trace, warn};

use crate::analysis::analyze_record;
use crate::format::{parse_tweets, print_cost_estimate};
use crate::llm::LlmClient;
use crate::merge::merge_syntheses;
use crate::types::{AnalyzedRecord, FormattedRecord, MergeMode, MergeTree};

pub struct Pipeline {
    pub llm: Arc<LlmClient>,
    pub semaphore: Arc<Semaphore>,
    pub data_path: String,
    pub output_dir: String,
}

impl Pipeline {
    pub fn new(model: &str, concurrency: usize, data_path: &str, output_dir: &str) -> Self {
        debug!(
            model = %model,
            concurrency = concurrency,
            data_path = %data_path,
            output_dir = %output_dir,
            "creating pipeline"
        );
        Self {
            llm: Arc::new(LlmClient::new(model)),
            semaphore: Arc::new(Semaphore::new(concurrency)),
            data_path: data_path.to_string(),
            output_dir: output_dir.to_string(),
        }
    }

    fn formatted_path(&self) -> PathBuf {
        Path::new(&self.output_dir).join("formatted.json")
    }

    fn analyzed_dir(&self) -> PathBuf {
        Path::new(&self.output_dir).join("analyzed")
    }

    fn tree_path(&self) -> PathBuf {
        Path::new(&self.output_dir).join("tree.json")
    }

    // --- Stage 1: Format ---

    #[instrument(skip(self), fields(data_path = %self.data_path, output_dir = %self.output_dir))]
    pub fn run_format(&self) -> Result<Vec<FormattedRecord>> {
        info!("starting format stage");
        let records = parse_tweets(&self.data_path)?;

        std::fs::create_dir_all(&self.output_dir)
            .context("Failed to create output directory")?;

        let json = serde_json::to_string_pretty(&records)
            .context("Failed to serialize formatted records")?;
        let path = self.formatted_path();
        atomic_write(&path, json.as_bytes())?;

        info!(
            record_count = records.len(),
            output_path = %path.display(),
            "format stage complete"
        );
        print_cost_estimate(records.len());

        Ok(records)
    }

    // --- Stage 2: Analysis ---

    #[instrument(skip(self), fields(output_dir = %self.output_dir))]
    pub async fn run_analysis(&self, since: Option<&str>) -> Result<()> {
        info!("starting analysis stage");

        // Load formatted records
        let formatted_path = self.formatted_path();
        debug!(path = %formatted_path.display(), "loading formatted records");
        let raw = std::fs::read_to_string(&formatted_path)
            .with_context(|| format!("Failed to read {}. Run --stage format first.", formatted_path.display()))?;
        let all_records: Vec<FormattedRecord> =
            serde_json::from_str(&raw).context("Failed to parse formatted.json")?;
        debug!(record_count = all_records.len(), "loaded formatted records");

        // Apply --since date filter
        let records: Vec<FormattedRecord> = if let Some(date) = since {
            let cutoff = format!("{date}T00:00:00Z");
            let filtered: Vec<FormattedRecord> = all_records
                .into_iter()
                .filter(|r| r.timestamp.as_str() >= cutoff.as_str())
                .collect();
            info!(
                since = %date,
                filtered_count = filtered.len(),
                "applied --since date filter"
            );
            filtered
        } else {
            all_records
        };

        // Create analyzed directory
        let analyzed_dir = self.analyzed_dir();
        std::fs::create_dir_all(&analyzed_dir)
            .context("Failed to create analyzed directory")?;

        // Create partial directory if --since is active
        let partial_dir: Option<PathBuf> = if let Some(date) = since {
            let dir = analyzed_dir.join(format!("partial-{date}"));
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("Failed to create partial directory {}", dir.display()))?;
            info!(partial_dir = %dir.display(), "created partial output directory");
            Some(dir)
        } else {
            None
        };

        // Scan for already-completed analyses (always scan the main dir)
        let completed: std::collections::HashSet<String> = std::fs::read_dir(&analyzed_dir)
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok())
                    .filter_map(|e| {
                        let name = e.file_name().to_string_lossy().to_string();
                        if name.ends_with(".json") {
                            Some(name.trim_end_matches(".json").to_string())
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        // For already-analyzed tweets that are in our filtered set: copy to partial dir
        if let Some(ref p_dir) = partial_dir {
            let mut copied = 0usize;
            for record in &records {
                if completed.contains(&record.id) {
                    let src = analyzed_dir.join(format!("{}.json", record.id));
                    let dst = p_dir.join(format!("{}.json", record.id));
                    if src.exists() && !dst.exists() {
                        std::fs::copy(&src, &dst).with_context(|| {
                            format!("Failed to copy {} to partial dir", src.display())
                        })?;
                        copied += 1;
                    }
                }
            }
            if copied > 0 {
                info!(copied = copied, "copied existing analyses to partial directory");
            }
        }

        let total = records.len();
        let remaining: Vec<&FormattedRecord> =
            records.iter().filter(|r| !completed.contains(&r.id)).collect();

        info!(
            total = total,
            already_complete = completed.len(),
            remaining = remaining.len(),
            "analysis checkpoint scan"
        );

        if remaining.is_empty() {
            info!("all records already analyzed, nothing to do");
            return Ok(());
        }

        let done_count = Arc::new(std::sync::atomic::AtomicUsize::new(completed.len()));
        let mut handles = Vec::new();

        for record in remaining {
            let record = record.clone();
            let llm = self.llm.clone();
            let sem = self.semaphore.clone();
            let dir = analyzed_dir.clone();
            let p_dir = partial_dir.clone();
            let done = done_count.clone();
            let total = total;

            let handle = tokio::spawn(async move {
                let id = record.id.clone();
                trace!(tweet_id = %id, "waiting for semaphore permit");
                let _permit = sem.acquire().await.expect("semaphore closed");
                trace!(tweet_id = %id, "semaphore permit acquired");

                debug!(tweet_id = %id, "starting analysis");
                match analyze_record(&llm, &record).await {
                    Ok(analyzed) => {
                        let json = serde_json::to_string_pretty(&analyzed)
                            .expect("Failed to serialize analyzed record");
                        let bytes = json.as_bytes();

                        // Write to main analyzed/ dir
                        let path = dir.join(format!("{}.json", id));
                        trace!(tweet_id = %id, path = %path.display(), "writing analysis checkpoint");
                        if let Err(e) = atomic_write(&path, bytes) {
                            error!(tweet_id = %id, error = %e, "failed to write analysis checkpoint");
                            return;
                        }

                        // Write to partial dir if active
                        if let Some(ref p_dir) = p_dir {
                            let partial_path = p_dir.join(format!("{}.json", id));
                            trace!(tweet_id = %id, path = %partial_path.display(), "writing partial checkpoint");
                            if let Err(e) = atomic_write(&partial_path, bytes) {
                                error!(tweet_id = %id, error = %e, "failed to write partial checkpoint");
                            }
                        }

                        let count = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                        info!(
                            tweet_id = %id,
                            progress_done = count,
                            progress_total = total,
                            meaningful = analyzed.determined_meaningful,
                            classification = %analyzed.initial_class,
                            "tweet analyzed and checkpointed"
                        );
                    }
                    Err(e) => {
                        error!(tweet_id = %id, error = %e, "failed to analyze tweet");
                    }
                }
            });
            handles.push(handle);
        }

        trace!(task_count = handles.len(), "all analysis tasks spawned, awaiting completion");

        for handle in handles {
            let _ = handle.await;
        }

        let final_count = done_count.load(std::sync::atomic::Ordering::Relaxed);
        info!(
            analyzed = final_count,
            total = total,
            "analysis stage complete"
        );

        Ok(())
    }

    // --- Stage 3: Merge ---

    #[instrument(skip(self), fields(output_dir = %self.output_dir, merge_mode = %merge_mode))]
    pub async fn run_merge(&self, merge_mode: MergeMode, partial: Option<&str>) -> Result<()> {
        info!(mode = %merge_mode, partial = ?partial, "starting merge stage");

        let (tree_path, analyzed_dir) = if let Some(name) = partial {
            let tree = Path::new(&self.output_dir).join(format!("tree-{name}.json"));
            let dir = self.analyzed_dir().join(name);
            info!(
                tree_path = %tree.display(),
                analyzed_dir = %dir.display(),
                "using partial paths"
            );
            (tree, dir)
        } else {
            (self.tree_path(), self.analyzed_dir())
        };

        // Load or create the merge tree
        let mut tree = if tree_path.exists() {
            info!(path = %tree_path.display(), "resuming merge from existing tree checkpoint");
            let raw = std::fs::read_to_string(&tree_path)
                .context("Failed to read tree.json")?;
            let mut tree: MergeTree =
                serde_json::from_str(&raw).context("Failed to parse tree.json")?;
            tree.rebuild_current_level();
            tree
        } else {
            // Load all analyzed records
            debug!(dir = %analyzed_dir.display(), "loading analyzed records");
            let records = load_analyzed_records(&analyzed_dir)?;
            info!(record_count = records.len(), "loaded analyzed records");

            let meaningful_count = records.iter().filter(|r| r.determined_meaningful).count();
            let filtered_count = records.len() - meaningful_count;
            info!(
                meaningful = meaningful_count,
                filtered = filtered_count,
                "meaningful/filtered split"
            );

            let tree = MergeTree::from_analyzed(&records);
            info!(leaf_count = tree.current_level.len(), "merge tree initialized");
            tree
        };

        if tree.is_complete() {
            info!("merge already complete");
            if let Some(synthesis) = tree.root_synthesis() {
                info!(synthesis_len = synthesis.len(), synthesis = %synthesis, "final root synthesis");
            }
            return Ok(());
        }

        let mut round = 0u32;
        while !tree.is_complete() {
            round += 1;
            let level_size = tree.current_level.len();
            let target_size = (level_size + 1) / 2;
            info!(
                round = round,
                level_size = level_size,
                target_size = target_size,
                "starting merge round"
            );

            let (pairs, bye) = tree.take_round_pairs(merge_mode);

            if let Some(ref bye_id) = bye {
                debug!(bye_node_id = %bye_id, round = round, "odd node gets bye, carries to next round");
            }

            // Process pairs concurrently with semaphore
            let mut merge_results: Vec<(usize, String, String, String)> = Vec::new();
            let mut handles = Vec::new();

            for (idx, (left_id, right_id)) in pairs.iter().enumerate() {
                let llm = self.llm.clone();
                let sem = self.semaphore.clone();
                let left_synthesis = tree.nodes[left_id].synthesis().to_string();
                let right_synthesis = tree.nodes[right_id].synthesis().to_string();
                let left_id = left_id.clone();
                let right_id = right_id.clone();
                let pair_round = round;

                let handle = tokio::spawn(async move {
                    trace!(round = pair_round, pair = idx + 1, "waiting for semaphore permit");
                    let _permit = sem.acquire().await.expect("semaphore closed");
                    trace!(round = pair_round, pair = idx + 1, "semaphore permit acquired");

                    debug!(
                        round = pair_round,
                        pair = idx + 1,
                        left_id = %left_id,
                        right_id = %right_id,
                        left_len = left_synthesis.len(),
                        right_len = right_synthesis.len(),
                        "merging pair"
                    );
                    let synthesis = merge_syntheses(&llm, &left_synthesis, &right_synthesis).await?;
                    debug!(
                        round = pair_round,
                        pair = idx + 1,
                        synthesis_len = synthesis.len(),
                        "pair merge complete"
                    );
                    Ok::<_, anyhow::Error>((idx, left_id, right_id, synthesis))
                });
                handles.push(handle);
            }

            trace!(round = round, task_count = handles.len(), "all merge tasks spawned for round");

            for handle in handles {
                match handle.await? {
                    Ok((idx, left_id, right_id, synthesis)) => {
                        merge_results.push((idx, left_id, right_id, synthesis));
                    }
                    Err(e) => {
                        error!(round = round, error = %e, "merge pair failed, saving checkpoint and bailing");
                        let json = serde_json::to_string_pretty(&tree)?;
                        atomic_write(&tree_path, json.as_bytes())?;
                        return Err(e.into());
                    }
                }
            }

            // Sort by original index to maintain order
            merge_results.sort_by_key(|(idx, _, _, _)| *idx);

            let mut new_ids = Vec::new();
            for (_, left_id, right_id, synthesis) in merge_results {
                let new_id = tree.record_merge(&left_id, &right_id, synthesis);
                new_ids.push(new_id);
            }

            tree.finish_round(new_ids, bye);

            // Checkpoint after each round
            let json = serde_json::to_string_pretty(&tree)?;
            atomic_write(&tree_path, json.as_bytes())?;
            info!(
                round = round,
                nodes_after = tree.current_level.len(),
                total_tree_nodes = tree.nodes.len(),
                checkpoint_path = %tree_path.display(),
                "merge round complete, tree checkpointed"
            );
        }

        info!(total_rounds = round, total_nodes = tree.nodes.len(), "merge complete");
        if let Some(synthesis) = tree.root_synthesis() {
            info!(synthesis_len = synthesis.len(), synthesis = %synthesis, "final root synthesis");
        }

        Ok(())
    }
}

/// Load all analyzed record JSON files from a directory.
#[instrument(skip_all, fields(dir = %dir.display()))]
fn load_analyzed_records(dir: &Path) -> Result<Vec<AnalyzedRecord>> {
    let mut records = Vec::new();
    for entry in std::fs::read_dir(dir).context("Failed to read analyzed directory")? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "json") {
            trace!(path = %path.display(), "loading analyzed record");
            let raw = std::fs::read_to_string(&path)
                .with_context(|| format!("Failed to read {}", path.display()))?;
            let record: AnalyzedRecord = serde_json::from_str(&raw)
                .with_context(|| format!("Failed to parse {}", path.display()))?;
            records.push(record);
        }
    }
    // Sort by timestamp for consistent ordering
    records.sort_by(|a, b| a.timestamp.cmp(&b.timestamp));
    debug!(count = records.len(), "loaded and sorted analyzed records");
    Ok(records)
}

/// Atomic write: write to .tmp file then rename.
fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    let tmp_path = path.with_extension("json.tmp");
    trace!(
        tmp_path = %tmp_path.display(),
        final_path = %path.display(),
        data_len = data.len(),
        "atomic write"
    );
    std::fs::write(&tmp_path, data)
        .with_context(|| format!("Failed to write {}", tmp_path.display()))?;
    std::fs::rename(&tmp_path, path)
        .with_context(|| format!("Failed to rename {} → {}", tmp_path.display(), path.display()))?;
    Ok(())
}
