# dimerge

## How to use

1. Clone this repo
2. You will need to have claude cli installed & auth'd https://code.claude.com/docs/en/overview
3. Download a dump of your data from Twitter/X
4. From that folder, move tweets.js into data/
5. To just run the entire pipeline (expensive!) do ```cargo run --release -- --stage full```
  - I recommend making a subset with --since
  - for more options, read below
6. Run the viewer app to explore
```bash
cargo build --bin viewer --release
./target/release/viewer --output output --port 3002
```

## High level description

This project takes a dump of tweets, formats them (excludes replies & RTs, merges threads), and runs a dialectical analysis against each tweet individually, initially classifying as Good or Bad, and then doing a thesis, antithesis, synthesis. The raw syntheses tend to be heavy on meta-commentary about the dialectical process itself, so an extraction stage distills them down to concrete psychological insights. Then, we merge the cleaned syntheses in an attempt to create a rich psychological profile of a poaster. Be warned - this will fuck up your rate limit. format.rs includes a cost estimate, but it's pretty shitty

## Technical description

Hegelian dialectical analysis of a Twitter archive. Processes tweets through four stages:

1. **Format** — Parse tweets, compose self-threads, discard replies to others
2. **Analysis** — 5 LLM calls per tweet: classify → opposite read → defense → synthesis + meaningful check
3. **Extract** — 1 LLM call per meaningful tweet: strip meta-commentary, distill concrete psychological insights
4. **Merge** — Binary tree of incremental psychological synthesis into a single portrait

Uses `claude -p` (Claude CLI) for all LLM calls — leveraging subscription rate limits for frontier model access at zero marginal cost.

## Setup

```
cargo build --release
```

Place your Twitter archive's `tweets.js` in `data/`.

## Usage

```
# Run all stages
cargo run --release -- --stage full

# Or run individually
cargo run --release -- --stage format
cargo run --release -- --stage analysis -j 10
cargo run --release -- --stage extract -j 10
cargo run --release -- --stage merge --merge-mode halfway

# Partial pipeline: only tweets from a date onward
cargo run --release -- --stage analysis --since 2024-06-01 -j 10
cargo run --release -- --stage extract --partial partial-2024-06-01 -j 10
cargo run --release -- --stage merge --partial partial-2024-06-01 --merge-mode halfway

# Full pipeline with date filter (auto-derives --partial from --since)
cargo run --release -- --stage full --since 2024-06-01 -j 10
```

### Options

| Flag | Description | Default |
|------|-------------|---------|
| `-s, --stage` | `format`, `analysis`, `extract`, `merge`, or `full` | `full` |
| `-m, --model` | Model name passed to `claude -p` | `opus` |
| `-j, --concurrency` | Max concurrent LLM calls | `5` |
| `-d, --data` | Path to `tweets.js` | `data/tweets.js` |
| `-o, --output` | Output directory | `output` |
| `--since` | Only analyze tweets on or after this date (YYYY-MM-DD) | — |
| `--partial` | Use a subfolder of `analyzed/`/`extracted/` (e.g. `partial-2024-06-01`) | — |
| `--merge-mode` | Pairing strategy: `proximal`, `halfway`, or `out-to-in` | `proximal` |

## Pipeline

### Stage 1: Format

Parses `tweets.js`, auto-detects the account owner's screen name, builds self-reply thread chains, strips self-mentions from continuations, and discards replies to other users. Outputs `output/formatted.json`.

### Stage 2: Analysis

For each formatted record, runs 5 LLM calls:

1. **Classification** — Good or Bad?
2. **Opposite read** — argue the other side
3. **Defense** — defend the original classification against the opposing argument
4. **Synthesis** — Hegelian unification of both readings
5. **Meaningful check** — is there anything psychologically inferrable? (runs in parallel with 1–4)

Each completed analysis is written atomically to `output/analyzed/{id}.json`. Safe to interrupt and resume — already-completed tweets are skipped on restart.

### Stage 3: Extract

For each meaningful analyzed tweet, makes a single LLM call that receives only the original content and the `pov_synthesis` (never the biased Good/Bad readings). The LLM distills the synthesis down to concrete psychological observations, stripping all meta-commentary about the dialectical process, readings, Hegel, and interpretation itself. Output written atomically to `output/extracted/{id}.json`. Safe to interrupt and resume.

### Stage 4: Merge

Performs a binary tree merge: pairs of synthesis fragments are merged into deeper portraits, round by round, until a single root synthesis remains. Prefers cleaned syntheses from `output/extracted/` when available, falls back to `output/analyzed/`. Tree state is checkpointed to `output/tree.json` after every round. Safe to interrupt and resume.

## Viewer

Browse analyzed and extracted data in a local web UI:

```
cargo build --release --bin viewer
./target/release/viewer --output output --port 3000
```

Open http://localhost:3000. The viewer loads all JSON into memory at startup for instant search and navigation.

| Flag | Description | Default |
|------|-------------|---------|
| `-o, --output` | Output directory | `output` |
| `-p, --port` | HTTP port | `3000` |

**Keyboard shortcuts:** `↑`/`↓` or `j`/`k` to navigate entries, `1`–`5` to switch tabs (Tweet, Good, Bad, Synthesis, Cleaned), `/` to focus search, `Esc` to unfocus.

## Output

```
output/
  formatted.json        # Stage 1: all formatted records
  analyzed/             # Stage 2: one JSON file per tweet
    {tweet_id}.json
  extracted/            # Stage 3: cleaned syntheses (meaningful only)
    {tweet_id}.json
  tree.json             # Stage 4: full merge tree with all nodes
```
