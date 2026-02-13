# twit-merge-analysis

## High level description

This project takes a dump of tweets, formats them (excludes replies & RTs, merges threads), and runs a dialectical analysis against each tweet individually, initially classifying as Good or Bad, and then doing a thesis, antithesis, synthesis. Then, we merge syntheses in an attempt to create a rich psychological profile of a poaster. Be warned - this will fuck up your rate limit. format.rs includes a cost estimate, but it's pretty shitty

## Technical description

Hegelian dialectical analysis of a Twitter archive. Processes tweets through three stages:

1. **Format** — Parse tweets, compose self-threads, discard replies to others
2. **Analysis** — 5 LLM calls per tweet: classify → opposite read → defense → synthesis + meaningful check
3. **Merge** — Binary tree of incremental psychological synthesis into a single portrait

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
cargo run --release -- --stage analysis
cargo run --release -- --stage merge
```

### Options

| Flag | Description | Default |
|------|-------------|---------|
| `-s, --stage` | `format`, `analysis`, `merge`, or `full` | `full` |
| `-m, --model` | Model name passed to `claude -p` | `opus` |
| `-j, --concurrency` | Max concurrent LLM calls | `5` |
| `-d, --data` | Path to `tweets.js` | `data/tweets.js` |
| `-o, --output` | Output directory | `output` |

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

### Stage 3: Merge

Filters to meaningful tweets, then performs a binary tree merge: pairs of synthesis fragments are merged into deeper portraits, round by round, until a single root synthesis remains. Tree state is checkpointed to `output/tree.json` after every round. Safe to interrupt and resume.

## Output

```
output/
  formatted.json        # Stage 1: all formatted records
  analyzed/             # Stage 2: one JSON file per tweet
    {tweet_id}.json
  tree.json             # Stage 3: full merge tree with all nodes
```
