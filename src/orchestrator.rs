use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tracing::{debug, error, info, instrument, trace, warn};

use crate::analysis::analyze_record;
use crate::extract::extract_insights;
use crate::format::{parse_tweets, print_cost_estimate};
use crate::llm::LlmClient;
use crate::merge::merge_syntheses;
use crate::types::{AnalyzedRecord, ExtractedRecord, FormattedRecord, MergeMode, MergeTree};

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

    fn extracted_dir(&self) -> PathBuf {
        Path::new(&self.output_dir).join("extracted")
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

    // --- Stage 2.5: Extract ---

    #[instrument(skip(self), fields(output_dir = %self.output_dir))]
    pub async fn run_extract(&self, partial: Option<&str>) -> Result<()> {
        info!("starting extract stage");

        // Determine source (analyzed) and destination (extracted) directories
        let (analyzed_dir, extracted_dir) = if let Some(name) = partial {
            let a = self.analyzed_dir().join(name);
            let e = self.extracted_dir().join(name);
            info!(
                analyzed_dir = %a.display(),
                extracted_dir = %e.display(),
                "using partial paths for extract"
            );
            (a, e)
        } else {
            (self.analyzed_dir(), self.extracted_dir())
        };

        std::fs::create_dir_all(&extracted_dir)
            .context("Failed to create extracted directory")?;

        // Load analyzed records
        let records = load_analyzed_records(&analyzed_dir)?;
        info!(record_count = records.len(), "loaded analyzed records for extraction");

        // Filter to meaningful only
        let meaningful: Vec<&AnalyzedRecord> = records
            .iter()
            .filter(|r| r.determined_meaningful)
            .collect();
        let skipped = records.len() - meaningful.len();
        info!(
            meaningful = meaningful.len(),
            skipped_not_meaningful = skipped,
            "meaningful filter applied"
        );

        // Scan for already-extracted
        let completed: std::collections::HashSet<String> = std::fs::read_dir(&extracted_dir)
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

        let remaining: Vec<&&AnalyzedRecord> = meaningful
            .iter()
            .filter(|r| !completed.contains(&r.id))
            .collect();

        info!(
            total_meaningful = meaningful.len(),
            already_extracted = completed.len(),
            remaining = remaining.len(),
            "extract checkpoint scan"
        );

        if remaining.is_empty() {
            info!("all meaningful records already extracted, nothing to do");
            return Ok(());
        }

        let done_count = Arc::new(std::sync::atomic::AtomicUsize::new(completed.len()));
        let total = meaningful.len();
        let mut handles = Vec::new();

        for record in remaining {
            let record: AnalyzedRecord = (*record).clone();
            let llm = self.llm.clone();
            let sem = self.semaphore.clone();
            let dir = extracted_dir.clone();
            let done = done_count.clone();

            let handle = tokio::spawn(async move {
                let id = record.id.clone();
                trace!(tweet_id = %id, "waiting for semaphore permit (extract)");
                let _permit = sem.acquire().await.expect("semaphore closed");
                trace!(tweet_id = %id, "semaphore permit acquired (extract)");

                debug!(tweet_id = %id, "starting extraction");
                match extract_insights(&llm, &record).await {
                    Ok(cleaned) => {
                        let extracted = ExtractedRecord {
                            id: record.id.clone(),
                            content: record.content.clone(),
                            timestamp: record.timestamp.clone(),
                            initial_class: record.initial_class,
                            pov_good: record.pov_good.clone(),
                            pov_bad: record.pov_bad.clone(),
                            pov_synthesis: record.pov_synthesis.clone(),
                            pov_synthesis_cleaned: cleaned,
                            determined_meaningful: record.determined_meaningful,
                        };

                        let json = serde_json::to_string_pretty(&extracted)
                            .expect("Failed to serialize extracted record");

                        let path = dir.join(format!("{}.json", id));
                        trace!(tweet_id = %id, path = %path.display(), "writing extracted checkpoint");
                        if let Err(e) = atomic_write(&path, json.as_bytes()) {
                            error!(tweet_id = %id, error = %e, "failed to write extracted checkpoint");
                            return;
                        }

                        let count = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                        info!(
                            tweet_id = %id,
                            progress_done = count,
                            progress_total = total,
                            cleaned_len = extracted.pov_synthesis_cleaned.len(),
                            "tweet extracted and checkpointed"
                        );
                    }
                    Err(e) => {
                        error!(tweet_id = %id, error = %e, "failed to extract insights");
                    }
                }
            });
            handles.push(handle);
        }

        trace!(task_count = handles.len(), "all extract tasks spawned, awaiting completion");

        for handle in handles {
            let _ = handle.await;
        }

        let final_count = done_count.load(std::sync::atomic::Ordering::Relaxed);
        info!(
            extracted = final_count,
            total_meaningful = total,
            "extract stage complete"
        );

        Ok(())
    }

    // --- Stage 3: Merge ---

    #[instrument(skip(self), fields(output_dir = %self.output_dir, merge_mode = %merge_mode))]
    pub async fn run_merge(&self, merge_mode: MergeMode, partial: Option<&str>) -> Result<()> {
        info!(mode = %merge_mode, partial = ?partial, "starting merge stage");

        let (tree_path, source_dir, use_extracted) = if let Some(name) = partial {
            let tree = Path::new(&self.output_dir).join(format!("tree-{name}.json"));
            let extracted = self.extracted_dir().join(name);
            let analyzed = self.analyzed_dir().join(name);
            if extracted.exists() {
                info!(
                    tree_path = %tree.display(),
                    source_dir = %extracted.display(),
                    "using partial extracted paths"
                );
                (tree, extracted, true)
            } else {
                info!(
                    tree_path = %tree.display(),
                    source_dir = %analyzed.display(),
                    "using partial analyzed paths (no extracted dir)"
                );
                (tree, analyzed, false)
            }
        } else {
            let extracted = self.extracted_dir();
            if extracted.exists() {
                info!(
                    source_dir = %extracted.display(),
                    "using extracted directory for merge"
                );
                (self.tree_path(), extracted, true)
            } else {
                info!(
                    source_dir = %self.analyzed_dir().display(),
                    "using analyzed directory for merge (no extracted dir)"
                );
                (self.tree_path(), self.analyzed_dir(), false)
            }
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
        } else if use_extracted {
            debug!(dir = %source_dir.display(), "loading extracted records");
            let records = load_extracted_records(&source_dir)?;
            info!(record_count = records.len(), "loaded extracted records");

            let tree = MergeTree::from_extracted(&records);
            info!(leaf_count = tree.current_level.len(), "merge tree initialized from extracted");
            tree
        } else {
            // Load all analyzed records
            debug!(dir = %source_dir.display(), "loading analyzed records");
            let records = load_analyzed_records(&source_dir)?;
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

/// Load all extracted record JSON files from a directory.
#[instrument(skip_all, fields(dir = %dir.display()))]
fn load_extracted_records(dir: &Path) -> Result<Vec<ExtractedRecord>> {
    let mut records = Vec::new();
    for entry in std::fs::read_dir(dir).context("Failed to read extracted directory")? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "json") {
            trace!(path = %path.display(), "loading extracted record");
            let raw = std::fs::read_to_string(&path)
                .with_context(|| format!("Failed to read {}", path.display()))?;
            let record: ExtractedRecord = serde_json::from_str(&raw)
                .with_context(|| format!("Failed to parse {}", path.display()))?;
            records.push(record);
        }
    }
    records.sort_by(|a, b| a.timestamp.cmp(&b.timestamp));
    debug!(count = records.len(), "loaded and sorted extracted records");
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Classification;

    // --- Pipeline path helpers ---

    #[test]
    fn pipeline_path_helpers() {
        let p = Pipeline::new("opus", 5, "data/tweets.js", "output");
        assert_eq!(p.formatted_path(), PathBuf::from("output/formatted.json"));
        assert_eq!(p.analyzed_dir(), PathBuf::from("output/analyzed"));
        assert_eq!(p.extracted_dir(), PathBuf::from("output/extracted"));
        assert_eq!(p.tree_path(), PathBuf::from("output/tree.json"));
    }

    #[test]
    fn pipeline_path_helpers_custom_dir() {
        let p = Pipeline::new("sonnet", 10, "other/tweets.js", "/tmp/results");
        assert_eq!(
            p.formatted_path(),
            PathBuf::from("/tmp/results/formatted.json")
        );
        assert_eq!(p.analyzed_dir(), PathBuf::from("/tmp/results/analyzed"));
        assert_eq!(p.extracted_dir(), PathBuf::from("/tmp/results/extracted"));
        assert_eq!(p.tree_path(), PathBuf::from("/tmp/results/tree.json"));
    }

    #[test]
    fn pipeline_new_stores_fields() {
        let p = Pipeline::new("haiku", 3, "my/data.js", "my/output");
        assert_eq!(p.llm.model, "haiku");
        assert_eq!(p.data_path, "my/data.js");
        assert_eq!(p.output_dir, "my/output");
    }

    // --- atomic_write ---

    #[test]
    fn atomic_write_creates_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.json");
        atomic_write(&path, b"hello").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello");
        // tmp file should not remain
        assert!(!dir.path().join("test.json.tmp").exists());
    }

    #[test]
    fn atomic_write_overwrites_existing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.json");
        atomic_write(&path, b"first").unwrap();
        atomic_write(&path, b"second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
    }

    #[test]
    fn atomic_write_empty_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty.json");
        atomic_write(&path, b"").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
    }

    // --- load_analyzed_records ---

    fn write_analyzed_record(dir: &std::path::Path, record: &AnalyzedRecord) {
        let json = serde_json::to_string_pretty(record).unwrap();
        let path = dir.join(format!("{}.json", record.id));
        std::fs::write(path, json).unwrap();
    }

    fn make_analyzed(id: &str, ts: &str, meaningful: bool) -> AnalyzedRecord {
        AnalyzedRecord {
            id: id.into(),
            content: format!("content-{id}"),
            timestamp: ts.into(),
            initial_class: Classification::Good,
            pov_good: "good".into(),
            pov_bad: "bad".into(),
            pov_synthesis: format!("synthesis-{id}"),
            determined_meaningful: meaningful,
        }
    }

    #[test]
    fn load_analyzed_records_loads_and_sorts() {
        let dir = tempfile::tempdir().unwrap();
        let r1 = make_analyzed("a", "2024-06-01T00:00:00Z", true);
        let r2 = make_analyzed("b", "2024-01-01T00:00:00Z", true);
        let r3 = make_analyzed("c", "2024-03-15T00:00:00Z", false);
        write_analyzed_record(dir.path(), &r1);
        write_analyzed_record(dir.path(), &r2);
        write_analyzed_record(dir.path(), &r3);

        let records = load_analyzed_records(dir.path()).unwrap();
        assert_eq!(records.len(), 3);
        // Should be sorted by timestamp
        assert_eq!(records[0].id, "b"); // Jan
        assert_eq!(records[1].id, "c"); // Mar
        assert_eq!(records[2].id, "a"); // Jun
    }

    #[test]
    fn load_analyzed_records_ignores_non_json() {
        let dir = tempfile::tempdir().unwrap();
        let r1 = make_analyzed("a", "2024-01-01T00:00:00Z", true);
        write_analyzed_record(dir.path(), &r1);
        // Write a non-json file
        std::fs::write(dir.path().join("notes.txt"), "not json").unwrap();

        let records = load_analyzed_records(dir.path()).unwrap();
        assert_eq!(records.len(), 1);
    }

    #[test]
    fn load_analyzed_records_empty_dir() {
        let dir = tempfile::tempdir().unwrap();
        let records = load_analyzed_records(dir.path()).unwrap();
        assert!(records.is_empty());
    }

    // --- load_extracted_records ---

    fn write_extracted_record(dir: &std::path::Path, record: &ExtractedRecord) {
        let json = serde_json::to_string_pretty(record).unwrap();
        let path = dir.join(format!("{}.json", record.id));
        std::fs::write(path, json).unwrap();
    }

    fn make_extracted(id: &str, ts: &str) -> ExtractedRecord {
        ExtractedRecord {
            id: id.into(),
            content: format!("content-{id}"),
            timestamp: ts.into(),
            initial_class: Classification::Good,
            pov_good: "good".into(),
            pov_bad: "bad".into(),
            pov_synthesis: format!("synthesis-{id}"),
            pov_synthesis_cleaned: format!("cleaned-{id}"),
            determined_meaningful: true,
        }
    }

    #[test]
    fn load_extracted_records_loads_and_sorts() {
        let dir = tempfile::tempdir().unwrap();
        let r1 = make_extracted("x", "2024-12-01T00:00:00Z");
        let r2 = make_extracted("y", "2024-02-01T00:00:00Z");
        write_extracted_record(dir.path(), &r1);
        write_extracted_record(dir.path(), &r2);

        let records = load_extracted_records(dir.path()).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].id, "y"); // Feb first
        assert_eq!(records[1].id, "x"); // Dec second
    }

    #[test]
    fn load_extracted_records_empty_dir() {
        let dir = tempfile::tempdir().unwrap();
        let records = load_extracted_records(dir.path()).unwrap();
        assert!(records.is_empty());
    }

    // --- run_format integration ---

    #[test]
    fn run_format_writes_formatted_json() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();

        // Create a minimal tweets.js
        let tweets = serde_json::json!([
            {
                "tweet": {
                    "id_str": "1",
                    "full_text": "hello world",
                    "created_at": "Mon Jan 01 10:00:00 +0000 2024",
                    "in_reply_to_status_id_str": null,
                    "in_reply_to_screen_name": null
                }
            }
        ]);
        let tweets_path = data_dir.join("tweets.js");
        std::fs::write(
            &tweets_path,
            format!(
                "window.YTD.tweets.part0 = {}",
                serde_json::to_string(&tweets).unwrap()
            ),
        )
        .unwrap();

        let output_dir = dir.path().join("output");
        let pipeline = Pipeline::new(
            "opus",
            5,
            tweets_path.to_str().unwrap(),
            output_dir.to_str().unwrap(),
        );

        let records = pipeline.run_format().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].content, "hello world");

        // Check that formatted.json was written
        let formatted_path = output_dir.join("formatted.json");
        assert!(formatted_path.exists());
        let written: Vec<FormattedRecord> =
            serde_json::from_str(&std::fs::read_to_string(formatted_path).unwrap()).unwrap();
        assert_eq!(written.len(), 1);
    }
}
