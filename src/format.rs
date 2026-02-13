use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use tracing::{debug, info, instrument, trace, warn};

use crate::types::{FormattedRecord, RawTweet, TweetWrapper};

/// Parse tweets.js, compose self-threads, discard replies to others.
#[instrument(skip_all, fields(path = %path))]
pub fn parse_tweets(path: &str) -> Result<Vec<FormattedRecord>> {
    let raw = std::fs::read_to_string(path).context("Failed to read tweets.js")?;
    debug!(file_size_bytes = raw.len(), "read tweets file");

    // Strip the JS variable assignment prefix to get raw JSON
    let json_start = raw
        .find('[')
        .context("No '[' found in tweets.js - unexpected format")?;
    let json_str = &raw[json_start..];
    trace!(json_offset = json_start, "stripped JS prefix");

    let wrappers: Vec<TweetWrapper> =
        serde_json::from_str(json_str).context("Failed to parse tweets JSON")?;

    info!(raw_tweet_count = wrappers.len(), "parsed raw tweets from archive");

    // Index all tweets by id
    let tweets: HashMap<String, RawTweet> = wrappers
        .into_iter()
        .map(|w| (w.tweet.id_str.clone(), w.tweet))
        .collect();

    // Detect the user's own screen name
    let own_screen_name = detect_screen_name(&tweets);
    info!(screen_name = %own_screen_name, "detected account owner");

    // Classify tweets
    let mut thread_roots: Vec<String> = Vec::new();
    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    let mut included_ids: HashSet<String> = HashSet::new();
    let mut orphaned_count = 0usize;
    let mut rt_count = 0usize;
    let mut reply_no_screen_count = 0usize;
    let mut reply_screen_no_status_count = 0usize;

    for (id, tweet) in &tweets {
        // Skip retweets
        if tweet.full_text.starts_with("RT @") {
            rt_count += 1;
            trace!(tweet_id = %id, "skipping retweet");
            continue;
        }

        match (
            &tweet.in_reply_to_screen_name,
            &tweet.in_reply_to_status_id_str,
        ) {
            // Truly standalone: no reply metadata at all
            (None, None) => {
                thread_roots.push(id.clone());
                included_ids.insert(id.clone());
            }
            // Has reply status but missing screen name — still a reply, discard
            (None, Some(parent_id)) => {
                reply_no_screen_count += 1;
                trace!(tweet_id = %id, parent_id = %parent_id, "discarding reply with missing screen name");
            }
            // Has screen name but no status id
            (Some(screen_name), None) => {
                if screen_name == &own_screen_name {
                    // Self-mention without a parent — treat as standalone
                    thread_roots.push(id.clone());
                    included_ids.insert(id.clone());
                } else {
                    reply_screen_no_status_count += 1;
                    trace!(tweet_id = %id, reply_to = %screen_name, "discarding reply (has screen name, no status id)");
                }
            }
            // Both fields present
            (Some(screen_name), Some(parent_id)) => {
                if screen_name == &own_screen_name {
                    if tweets.contains_key(parent_id) {
                        children
                            .entry(parent_id.clone())
                            .or_default()
                            .push(id.clone());
                        included_ids.insert(id.clone());
                    } else {
                        // Orphaned self-reply - parent not in archive
                        orphaned_count += 1;
                        thread_roots.push(id.clone());
                        included_ids.insert(id.clone());
                        trace!(tweet_id = %id, parent_id = %parent_id, "orphaned self-reply treated as standalone");
                    }
                }
                // reply-to-other: skip entirely
            }
        }
    }

    if rt_count > 0 {
        info!(count = rt_count, "retweets discarded");
    }
    if orphaned_count > 0 {
        warn!(count = orphaned_count, "orphaned self-replies (parent not in archive) treated as standalone");
    }
    if reply_no_screen_count > 0 {
        debug!(count = reply_no_screen_count, "replies discarded (had status id but no screen name)");
    }
    if reply_screen_no_status_count > 0 {
        debug!(count = reply_screen_no_status_count, "replies discarded (had screen name but no status id)");
    }

    // Sort children by created_at
    for kids in children.values_mut() {
        kids.sort_by(|a, b| {
            let ta = parse_twitter_date(&tweets[a].created_at);
            let tb = parse_twitter_date(&tweets[b].created_at);
            ta.cmp(&tb)
        });
    }

    // Remove thread_roots that are children of other tweets
    let child_set: HashSet<String> = children.values().flatten().cloned().collect();
    thread_roots.retain(|id| !child_set.contains(id));

    // Build formatted records by walking thread chains
    let mut records: Vec<FormattedRecord> = Vec::new();

    for root_id in &thread_roots {
        let mut chain_texts: Vec<String> = Vec::new();
        let mut stack = vec![root_id.clone()];
        let mut ordered = Vec::new();

        // BFS to collect chain in order
        while let Some(current) = stack.first().cloned() {
            stack.remove(0);
            ordered.push(current.clone());
            if let Some(kids) = children.get(&current) {
                for kid in kids {
                    stack.push(kid.clone());
                }
            }
        }

        if ordered.len() > 1 {
            trace!(root_id = %root_id, thread_length = ordered.len(), "composing self-thread");
        }

        for id in &ordered {
            if let Some(tweet) = tweets.get(id) {
                let text = clean_self_mention(&tweet.full_text, &own_screen_name);
                chain_texts.push(text);
            }
        }

        let root_tweet = &tweets[root_id];
        let timestamp = parse_twitter_date(&root_tweet.created_at)
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();

        records.push(FormattedRecord {
            id: root_id.clone(),
            content: chain_texts.join("\n\n"),
            timestamp,
        });
    }

    // Sort by timestamp
    records.sort_by(|a, b| a.timestamp.cmp(&b.timestamp));

    let reply_count = tweets.len() - included_ids.len();
    let thread_count = records.iter().filter(|r| r.content.contains("\n\n")).count();
    info!(
        record_count = records.len(),
        standalone_and_thread_roots = thread_roots.len(),
        multi_part_threads = thread_count,
        continuations_joined = child_set.len(),
        replies_discarded = reply_count,
        "formatting complete"
    );

    Ok(records)
}

/// Remove leading @mention from self-thread continuations.
fn clean_self_mention(text: &str, screen_name: &str) -> String {
    let mention = format!("@{}", screen_name);
    let trimmed = text.trim();
    if trimmed.starts_with(&mention) {
        trimmed[mention.len()..].trim_start().to_string()
    } else {
        trimmed.to_string()
    }
}

/// Detect the account owner's screen name from the tweet archive.
fn detect_screen_name(tweets: &HashMap<String, RawTweet>) -> String {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for tweet in tweets.values() {
        if let (Some(screen_name), Some(parent_id)) = (
            &tweet.in_reply_to_screen_name,
            &tweet.in_reply_to_status_id_str,
        ) {
            if tweets.contains_key(parent_id) {
                *counts.entry(screen_name.clone()).or_default() += 1;
            }
        }
    }

    debug!(
        candidates = ?counts,
        "screen name detection candidates (reply-to-self with parent in archive)"
    );

    counts
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map(|(name, _)| name)
        .unwrap_or_else(|| {
            warn!("could not detect screen name from self-reply chains, defaulting to 'unknown'");
            "unknown".to_string()
        })
}

/// Parse Twitter's date format: "Wed Jan 21 22:46:55 +0000 2026"
fn parse_twitter_date(s: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_str(s, "%a %b %d %H:%M:%S %z %Y")
        .map(|dt| dt.with_timezone(&chrono::Utc))
        .unwrap_or_else(|e| {
            warn!(date_str = %s, error = %e, "failed to parse twitter date, using now()");
            chrono::Utc::now()
        })
}

/// Log cost estimates for different models.
pub fn print_cost_estimate(record_count: usize) {
    let analysis_input_per_tweet = 2500u64;
    let analysis_output_per_tweet = 1500u64;
    let merge_count = if record_count > 1 {
        record_count - 1
    } else {
        0
    };
    let merge_input_per = 2000u64;
    let merge_output_per = 500u64;

    let total_input =
        (record_count as u64 * analysis_input_per_tweet) + (merge_count as u64 * merge_input_per);
    let total_output = (record_count as u64 * analysis_output_per_tweet)
        + (merge_count as u64 * merge_output_per);

    let models = [
        ("opus_4_6", 15.0f64, 75.0f64),
        ("sonnet_4_5", 3.0, 15.0),
        ("haiku_4_5", 0.80, 4.0),
    ];

    for (name, input_price, output_price) in &models {
        let cost = (total_input as f64 / 1_000_000.0) * input_price
            + (total_output as f64 / 1_000_000.0) * output_price;
        info!(
            model = name,
            estimated_cost_usd = format!("{:.2}", cost),
            input_per_mtok_usd = input_price,
            output_per_mtok_usd = output_price,
            "cost estimate (subscription = $0 actual)"
        );
    }

    info!(
        record_count = record_count,
        merge_count = merge_count,
        est_input_tokens = total_input,
        est_output_tokens = total_output,
        "token estimates"
    );
}
