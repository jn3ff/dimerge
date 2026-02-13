# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Build & Test

```bash
cargo build --release
cargo test                        # unit tests (pairing strategies in tree.rs)
```

Run stages individually or together:
```bash
cargo run --release -- --stage format
cargo run --release -- --stage analysis -j 10
cargo run --release -- --stage merge --merge-mode halfway
cargo run --release -- --stage full

# Partial analysis: only tweets from 2024-06-01 onward
cargo run --release -- --stage analysis --since 2024-06-01 -j 10

# Merge a partial subset
cargo run --release -- --stage merge --partial partial-2024-06-01 --merge-mode halfway

# Full pipeline with date filter (auto-derives --partial from --since)
cargo run --release -- --stage full --since 2024-06-01
```

Control log level via `RUST_LOG` (default `info`). Logs are structured JSON on stdout.

## Architecture

Three-stage pipeline orchestrated by `orchestrator.rs`, all LLM calls via `claude -p` subprocess.

**Data flow:** `tweets.js` → format → `formatted.json` → analysis → `analyzed/{id}.json` → merge → `tree.json`

### Stage 1: Format (`format.rs`)
Parses Twitter archive JS (strips `window.YTD.tweets.part0 = ` prefix to get JSON). Auto-detects account screen name by finding the most frequent `in_reply_to_screen_name` whose parent tweet is also in the archive. Filters out RTs, replies to others, and orphaned replies. Composes self-reply thread chains via BFS, strips leading self-mentions from continuations, joins with `\n\n`. Output sorted chronologically.

### Stage 2: Analysis (`analysis.rs`)
5 LLM calls per tweet: classification (structured JSON) → opposite read → defense → synthesis, with a meaningful check running in parallel via `tokio::join!`. Calls 1-4 are sequential because each depends on the previous result. Concurrency across tweets controlled by a tokio `Semaphore`. `--since YYYY-MM-DD` filters to tweets on or after that date; results are dual-written to both `analyzed/` and `analyzed/partial-<date>/`. Already-analyzed tweets in `analyzed/` are copied (not re-analyzed) into the partial dir.

### Stage 3: Merge (`tree.rs`, `merge.rs`)
Binary tree merge of syntheses filtered to meaningful-only. Three pairing modes in `tree.rs`: proximal (adjacent), halfway (split-and-zip), out-to-in (extremes inward). Odd counts produce a bye node that carries to the next round. Chronological ordering preserved through merges via `min_leaf_position` recursive lookup. `--partial <folder>` overrides the analyzed source dir to `analyzed/<folder>/` and writes the tree checkpoint to `tree-<folder>.json`.

### LLM Client (`llm.rs`)
Spawns `claude -p --output-format json --model {model} --tools "" --system-prompt "..."` with user prompt piped to stdin. Parses both single-object (`{"result":"..."}`) and verbose-array (`[..., {"type":"result","result":"..."}]`) response formats. 3 retries with exponential backoff (4s, 8s). `call_structured<T>` extracts JSON from response text (handles markdown code blocks) and deserializes.

## Checkpoint Strategy

This is critical to the design since CLI-based LLM calls are slow and interruptions are expected.

- **Analysis:** One file per tweet (`analyzed/{id}.json`), atomic write via `.tmp` + rename. Resume scans directory, skips completed IDs. All-or-nothing per tweet (no partial 5-call state). With `--since`, results are mirrored to `analyzed/partial-<date>/`; existing analyses are copied rather than re-run.
- **Merge:** `tree.json` rewritten atomically after every round. On resume, `rebuild_current_level()` reconstructs the frontier from the node graph (finds unreferenced nodes, sorts by leaf descendant position).

## Logging Levels

- **TRACE:** subprocess lifecycle, semaphore waits, atomic write steps, individual record loads
- **DEBUG:** sizes/lengths, detection candidates, per-step results, skip reasons, constructor args
- **INFO:** stage start/complete, record counts, progress counters, checkpoints, cost estimates, final synthesis
- **WARN:** retries, orphaned data, date parse failures, state divergence on rebuild
- **ERROR:** retries exhausted, CLI failures, checkpoint write failures, analysis failures
